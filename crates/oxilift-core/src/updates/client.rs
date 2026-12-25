use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::time::{Duration, Instant};

use reqwest::{header, redirect, RequestBuilder, Response, Url};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use sha1::{Digest, Sha1};
use tokio::sync::watch;

use super::{
    classify, download, source, zsync, DownloadProgress, Source, Support, Tag, UpdateError,
};
use crate::appimage::{Arch, ARCH_ALIASES};
use crate::{appimage, library::AppRecord};

mod providers;
mod suggestion;
pub use suggestion::{GithubSuggestion, SuggestionIdentity};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Checksum {
    Sha256(String),
    Sha1(String),
}

/// An update found by a check. Serializable so a UI can keep what the
/// last check found across restarts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Available {
    pub app_id: String,
    pub current_version: Option<String>,
    pub new_version: Option<String>,
    pub url: String,
    #[serde(default)]
    pub(super) filename: Option<String>,
    /// GitHub release asset ID, when available. Changes when the publisher
    /// replaces an asset in place.
    #[serde(default)]
    pub asset_id: Option<u64>,
    pub size: Option<u64>,
    pub checksum: Option<Checksum>,
    pub zsync_url: Option<String>,
    pub source_label: String,
    pub(super) installed: Box<InstalledIdentity>,
}

impl Available {
    /// Gets the GitHub release page for this asset, including cached updates.
    pub fn github_release_page(&self) -> Option<Url> {
        github_release_page(&self.url)
    }

    /// Whether this candidate has no published checksum and incomparable version
    /// labels, so it needs an on-demand file comparison before counting as an update.
    pub fn needs_verification(&self) -> bool {
        self.checksum.is_none()
            && !matching_versions(&self.current_version, &self.new_version)
            && !comparable_versions(&self.current_version, &self.new_version)
    }

    /// Whether this was found for the app as it is installed now (same
    /// file, same update source, compatible asset).
    pub fn still_applies(&self, app: &AppRecord) -> bool {
        self.validate(app).is_ok()
    }

    pub(super) fn validate(&self, app: &AppRecord) -> Result<(), UpdateError> {
        self.installed.validate(app)?;
        // A saved release may predate recognition of its architecture alias.
        if matches!(
            classify(app),
            Support::Supported(
                Source::GithubReleases { .. }
                    | Source::GithubDirect { .. }
                    | Source::GithubAsset { .. }
                    | Source::Codeberg { .. }
                    | Source::GitLab { .. }
            )
        ) {
            let arch = match &self.filename {
                Some(name) => asset_arch(name),
                None => Url::parse(&self.url)
                    .ok()
                    .and_then(|url| asset_arch(url.path_segments()?.next_back()?)),
            };
            if let Some(actual) = arch.filter(|arch| *arch != app.arch) {
                return Err(UpdateError::WrongArchitecture {
                    expected: app.arch,
                    actual,
                });
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstalledIdentity {
    sha256: String,
    source: Option<String>,
}

impl InstalledIdentity {
    pub fn from_record(app: &AppRecord) -> Self {
        Self {
            sha256: app.sha256.clone(),
            source: app.update_source().map(str::to_owned),
        }
    }

    pub fn validate(&self, app: &AppRecord) -> Result<(), UpdateError> {
        if app.self_updating {
            return Err(UpdateError::SelfUpdating);
        }
        if self.sha256 != app.sha256 {
            return Err(UpdateError::AppChanged(app.id.clone()));
        }
        if self.source.as_deref() != app.update_source() {
            return Err(UpdateError::SourceChanged(app.id.clone()));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Comparison {
    SameFile,
    DifferentFile,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CheckOutcome {
    UpToDate,
    Available(Box<Available>),
    /// No published checksum and incomparable version labels; downloading the
    /// release file on demand checks whether its bytes match the installed app.
    NeedsVerification(Box<Available>),
}

#[derive(Debug, Clone)]
pub struct Client {
    http: reqwest::Client,
    pub(super) download_read_timeout: Duration,
    api_base: String,
    #[cfg(test)]
    pub(super) forge_api_base: Option<String>,
    authorization: Option<header::HeaderValue>,
    suggestion_pause: Option<watch::Receiver<bool>>,
}

const MAX_RELEASE_JSON: usize = 8 * 1024 * 1024;
const READ_TIMEOUT: Duration = Duration::from_secs(60);

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    body: Option<String>,
    assets: Vec<Asset>,
}

#[derive(Deserialize)]
struct Asset {
    #[serde(default)]
    id: Option<u64>,
    name: String,
    browser_download_url: String,
    size: Option<u64>,
    digest: Option<String>,
}

impl Client {
    pub fn new(token: Option<String>) -> Result<Self, UpdateError> {
        Self::with_read_timeout(token, READ_TIMEOUT)
    }

    pub(super) fn with_read_timeout(
        token: Option<String>,
        read_timeout: Duration,
    ) -> Result<Self, UpdateError> {
        let authorization = token.filter(|token| !token.is_empty()).and_then(|token| {
            let Ok(mut value) = header::HeaderValue::from_str(&format!("Bearer {token}")) else {
                tracing::warn!("ignoring a GitHub token that cannot be used in an HTTP header");
                return None;
            };
            value.set_sensitive(true);
            Some(value)
        });
        Ok(Self {
            http: reqwest::Client::builder()
                .user_agent(concat!("Oxilift/", env!("CARGO_PKG_VERSION")))
                .connect_timeout(Duration::from_secs(15))
                .redirect(redirect::Policy::custom(|attempt| {
                    if secure_redirect(attempt.url(), attempt.previous()) {
                        redirect::Policy::limited(10).redirect(attempt)
                    } else {
                        attempt.error("insecure update redirect")
                    }
                }))
                .build()?,
            download_read_timeout: read_timeout,
            api_base: "https://api.github.com".into(),
            #[cfg(test)]
            forge_api_base: None,
            authorization,
            suggestion_pause: None,
        })
    }

    pub fn with_api_base(mut self, base: impl Into<String>) -> Self {
        self.api_base = base.into();
        self
    }

    pub async fn check(&self, app: &AppRecord) -> Result<CheckOutcome, UpdateError> {
        let source = checkable_source(app).await?;
        let with_zsync = matches!(source, Source::GithubReleases { zsync: true, .. });
        match source {
            Source::GithubReleases {
                owner,
                repo,
                tag,
                pattern,
                ..
            }
            | Source::GithubDirect {
                owner,
                repo,
                tag,
                pattern,
            } => {
                let release = self.release(&owner, &repo, &tag).await?;
                self.release_update(
                    app,
                    &release,
                    ReleaseSelection {
                        pattern: &pattern,
                        with_zsync,
                        release_version: None,
                        source_label: format!("GitHub · {owner}/{repo}"),
                    },
                )
                .await
            }
            Source::GithubAsset {
                owner,
                repo,
                template,
            } => {
                self.check_github_asset(app, (&owner, &repo), &template)
                    .await
            }
            Source::Codeberg {
                owner,
                repo,
                pattern,
            } => self.check_codeberg(app, (&owner, &repo), &pattern).await,
            Source::GitLab { project, pattern } => self.check_gitlab(app, &project, &pattern).await,
            Source::Https { url, checksum_url } => {
                self.check_https(app, url, checksum_url.as_ref()).await
            }
            Source::Zsync { url } => self.direct_update(app, url).await,
        }
    }

    /// Downloads the release asset on demand without keeping it on disk,
    /// computes its SHA-256, and reports whether its bytes match the installed
    /// AppImage.
    pub async fn compare_file(
        &self,
        app: &AppRecord,
        candidate: &Available,
        on_progress: impl FnMut(DownloadProgress),
    ) -> Result<Comparison, UpdateError> {
        candidate.validate(app)?;
        verify_installed_image_async(app).await?;
        let request = self.comparison_request(app, candidate)?;
        let sha256 = download::compare(self, candidate, request, on_progress).await?;
        verify_installed_image_async(app).await?;
        Ok(if sha256.eq_ignore_ascii_case(&app.sha256) {
            Comparison::SameFile
        } else {
            Comparison::DifferentFile
        })
    }

    fn comparison_request(
        &self,
        app: &AppRecord,
        candidate: &Available,
    ) -> Result<RequestBuilder, UpdateError> {
        let Some(asset_id) = candidate.asset_id else {
            return self.get(&candidate.url);
        };
        let (owner, repo) = match classify(app) {
            Support::Supported(
                Source::GithubReleases { owner, repo, .. }
                | Source::GithubDirect { owner, repo, .. }
                | Source::GithubAsset { owner, repo, .. },
            ) => (owner, repo),
            _ => return Err(UpdateError::UnknownSource),
        };
        let url = self.api_url(&[
            "repos",
            &owner,
            &repo,
            "releases",
            "assets",
            &asset_id.to_string(),
        ])?;
        Ok(self.github_request(url, "application/octet-stream"))
    }

    fn api_url(&self, segments: &[&str]) -> Result<Url, UpdateError> {
        let invalid = || UpdateError::InvalidSource("invalid GitHub API base".into());
        let mut url = Url::parse(&self.api_base).map_err(|_| invalid())?;
        if !source::secure_url(&url) {
            return Err(invalid());
        }
        url.path_segments_mut()
            .map_err(|_| invalid())?
            .pop_if_empty()
            .extend(segments);
        Ok(url)
    }

    fn github_request(&self, url: Url, accept: &'static str) -> RequestBuilder {
        let mut request = self.http.get(url).header(header::ACCEPT, accept);
        if let Some(value) = &self.authorization {
            request = request.header(header::AUTHORIZATION, value);
        }
        request
    }

    async fn github_json<T: DeserializeOwned>(&self, url: Url) -> Result<T, UpdateError> {
        release_json(self.github_request(url, "application/vnd.github+json"))
            .await
            .map_err(|error| match error {
                UpdateError::ReleaseResponseTooLarge { limit } => {
                    UpdateError::GithubResponseTooLarge { limit }
                }
                UpdateError::ReleaseResponse(error) => UpdateError::GithubResponse(error),
                error => error,
            })
    }

    /// Fetch notes for a specific published release.
    pub async fn release_notes(
        &self,
        owner: &str,
        repo: &str,
        tag: String,
    ) -> Result<Option<String>, UpdateError> {
        let release = self.release(owner, repo, &Tag::Named(tag)).await?;
        Ok(release.body.filter(|body| !body.trim().is_empty()))
    }

    async fn release(&self, owner: &str, repo: &str, tag: &Tag) -> Result<Release, UpdateError> {
        let base = ["repos", owner, repo, "releases"];
        match tag {
            Tag::Latest => {
                self.github_json(self.api_url(&[&base[..], &["latest"]].concat())?)
                    .await
            }
            Tag::Named(tag) => {
                self.github_json(self.api_url(&[&base[..], &["tags", tag]].concat())?)
                    .await
            }
            Tag::LatestPre | Tag::LatestAll => {
                let releases: Vec<Release> = self.github_json(self.api_url(&base)?).await?;
                releases
                    .into_iter()
                    .find(|r| !r.draft && (r.prerelease || *tag == Tag::LatestAll))
                    .ok_or_else(|| {
                        UpdateError::NoAsset(format!("{owner}/{repo} (no published release)"))
                    })
            }
        }
    }

    async fn release_update(
        &self,
        app: &AppRecord,
        release: &Release,
        selection: ReleaseSelection<'_>,
    ) -> Result<CheckOutcome, UpdateError> {
        let full_tag = strip_v(release.tag_name.trim());
        // Tags such as `app-v1.2.3` or `release-1.2.3` name the version after a prefix.
        let tag_version = source::release_version(full_tag).unwrap_or(full_tag);
        let version = selection.release_version.unwrap_or(tag_version);
        let matches_full_tag = || {
            app.version.as_deref().is_some_and(|installed| {
                [full_tag, tag_version]
                    .iter()
                    .any(|tag| !tag.is_empty() && same_version(installed, tag))
            })
        };
        let new_version = (!version.is_empty()).then(|| version.to_owned());
        let Some(asset) = selection.find(&release.assets, app.arch) else {
            return if matches_full_tag() || matching_versions(&app.version, &new_version) {
                Ok(CheckOutcome::UpToDate)
            } else {
                Err(UpdateError::NoAsset(selection.pattern.into()))
            };
        };
        secure_request_url(&asset.browser_download_url)?;
        let control_name = format!("{}.zsync", asset.name);
        let control = release.assets.iter().find(|a| a.name == control_name);
        let zsync_url = control.map(|a| a.browser_download_url.clone());
        let mut checksum = self.release_sha256(&release.assets, asset).await;
        if let (None, Some(url)) = (&checksum, &zsync_url) {
            checksum = self
                .read_zsync_header(url)
                .await
                .and_then(|bytes| Ok(zsync::Header::parse(&bytes)?.sha1()))
                .unwrap_or_else(|error| {
                    tracing::debug!(%error, "could not read zsync checksum");
                    None
                })
                .map(Checksum::Sha1);
        }
        if checksum.is_none() && matches_full_tag() {
            return Ok(CheckOutcome::UpToDate);
        }
        let update = Available {
            app_id: app.id.clone(),
            current_version: app.version.clone(),
            new_version,
            url: asset.browser_download_url.clone(),
            filename: Some(asset.name.clone()),
            asset_id: asset.id,
            size: asset.size,
            checksum,
            zsync_url,
            source_label: selection.source_label,
            installed: Box::new(InstalledIdentity::from_record(app)),
        };
        check_content(app, update).await
    }

    async fn release_sha256(&self, assets: &[Asset], asset: &Asset) -> Option<Checksum> {
        if let Some(hash) = published_sha256(asset) {
            return Some(Checksum::Sha256(hash));
        }

        let sibling = format!("{}.sha256", asset.name);
        let candidates = assets.iter().filter(|a| a.name == sibling).chain(
            assets
                .iter()
                .filter(|a| a.name.starts_with("SHA256SUMS") || a.name.ends_with(".sha256sum")),
        );
        for sums in candidates {
            let sidecar = sums.name == sibling
                || sums.name.strip_suffix(".sha256sum") == Some(asset.name.as_str());
            match self
                .read_checksum(&sums.browser_download_url, &asset.name, sidecar)
                .await
            {
                Ok(Some(hash)) => return Some(Checksum::Sha256(hash)),
                Ok(None) => {}
                Err(error) => {
                    tracing::debug!(%error, asset = %sums.name, "could not read checksums")
                }
            }
        }
        None
    }

    async fn read_checksum(
        &self,
        url: &str,
        filename: &str,
        sidecar: bool,
    ) -> Result<Option<String>, UpdateError> {
        let mut response = self.metadata_request(url).await?;
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await? {
            if bytes.len() + chunk.len() > 1024 * 1024 {
                return Ok(None);
            }
            bytes.extend_from_slice(&chunk);
        }
        Ok(std::str::from_utf8(&bytes).ok().and_then(|text| {
            text.lines()
                .find_map(|line| checksum_line(line, filename, sidecar))
        }))
    }

    async fn direct_update(
        &self,
        app: &AppRecord,
        url: String,
    ) -> Result<CheckOutcome, UpdateError> {
        let bytes = self.read_zsync_header(&url).await?;
        let header = zsync::Header::parse(&bytes)?;
        // Like zsync2, resolve against the configured URL. Hosts such as
        // GitHub redirect to opaque paths that cannot serve sibling files.
        let base = secure_request_url(&url)?;
        let checksum = header.sha1().map(Checksum::Sha1);
        let update = Available {
            app_id: app.id.clone(),
            current_version: if checksum.is_none() {
                installed_zsync_version(app).await?
            } else {
                app.version.clone()
            },
            new_version: header
                .get("Filename")
                .and_then(|filename| Path::new(filename).file_name()?.to_str())
                .and_then(appimage::version_from_filename),
            url: header.url(&base)?.into(),
            filename: header
                .get("Filename")
                .filter(|name| super::valid_image_filename(Path::new(name)))
                .map(str::to_owned),
            asset_id: None,
            size: header.length(),
            checksum,
            zsync_url: Some(url),
            source_label: format!("zsync · {}", base.host_str().unwrap_or_default()),
            installed: Box::new(InstalledIdentity::from_record(app)),
        };
        check_content(app, update).await
    }

    pub(super) fn get(&self, url: &str) -> Result<RequestBuilder, UpdateError> {
        Ok(self.http.get(secure_request_url(url)?))
    }

    async fn metadata_request(&self, url: &str) -> Result<Response, UpdateError> {
        Ok(self
            .get(url)?
            .timeout(Duration::from_secs(30))
            .send()
            .await?
            .error_for_status()?)
    }

    async fn read_zsync_header(&self, url: &str) -> Result<Vec<u8>, UpdateError> {
        let mut response = self.metadata_request(url).await?;
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await? {
            let scanned = bytes.len();
            let take = chunk.len().min(zsync::MAX_HEADER - scanned);
            bytes.extend_from_slice(&chunk[..take]);
            if zsync::header_end(&bytes, scanned).is_some() {
                return Ok(bytes);
            }
            if bytes.len() == zsync::MAX_HEADER {
                break;
            }
        }
        Err(UpdateError::Zsync("missing header terminator"))
    }
}

async fn release_json<T: DeserializeOwned>(request: RequestBuilder) -> Result<T, UpdateError> {
    let mut response = request
        .timeout(Duration::from_secs(30))
        .send()
        .await?
        .error_for_status()?;
    let too_large = || UpdateError::ReleaseResponseTooLarge {
        limit: MAX_RELEASE_JSON,
    };
    if response
        .content_length()
        .is_some_and(|len| len > MAX_RELEASE_JSON as u64)
    {
        return Err(too_large());
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        if chunk.len() > MAX_RELEASE_JSON - bytes.len() {
            return Err(too_large());
        }
        bytes.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&bytes).map_err(UpdateError::ReleaseResponse)
}

pub(super) async fn checkable_source(app: &AppRecord) -> Result<Source, UpdateError> {
    let source = match classify(app) {
        Support::Supported(source) => source,
        Support::Unavailable => return Err(UpdateError::SelfUpdating),
        Support::Unknown => return Err(UpdateError::UnknownSource),
    };
    let path = app.path.clone();
    tokio::task::spawn_blocking(move || check_installed_image(&path)).await??;
    Ok(source)
}

fn check_installed_image(path: &Path) -> Result<(), UpdateError> {
    let result = std::fs::metadata(path);
    let observed_at = Instant::now();
    match result {
        Ok(file) if file.is_file() => Ok(()),
        Ok(_) => Err(UpdateError::MissingImage { observed_at }),
        Err(error) if crate::fsutil::path_is_missing(&error) => {
            Err(UpdateError::MissingImage { observed_at })
        }
        Err(error) => Err(error.into()),
    }
}

async fn verify_installed_image_async(app: &AppRecord) -> Result<(), UpdateError> {
    let path = app.path.clone();
    let expected = app.sha256.clone();
    let id = app.id.clone();
    tokio::task::spawn_blocking(move || verify_installed_image(&path, &expected, &id)).await?
}

fn verify_installed_image(
    path: &Path,
    expected_sha256: &str,
    app_id: &str,
) -> Result<(), UpdateError> {
    let missing = || UpdateError::MissingImage {
        observed_at: Instant::now(),
    };
    let read_error = |error| {
        if crate::fsutil::path_is_missing(&error) {
            missing()
        } else {
            error.into()
        }
    };
    let file = crate::fsutil::open_regular_follow(path)
        .map_err(read_error)?
        .ok_or_else(missing)?;
    let before = file_metadata(&file.metadata()?);
    let digest = appimage::sha256_at(&file)?;
    let after = std::fs::metadata(path).map_err(read_error)?;
    if digest != expected_sha256 || file_metadata(&after) != before {
        return Err(UpdateError::AppChanged(app_id.to_owned()));
    }
    Ok(())
}

fn file_metadata(meta: &std::fs::Metadata) -> (u64, u64, u64, i64, i64) {
    (
        meta.dev(),
        meta.ino(),
        meta.len(),
        meta.ctime(),
        meta.ctime_nsec(),
    )
}

pub(super) fn secure_request_url(url: &str) -> Result<Url, UpdateError> {
    Url::parse(url)
        .ok()
        .filter(source::secure_url)
        .ok_or_else(|| {
            UpdateError::InvalidSource("update URL must use HTTPS without credentials".into())
        })
}

fn secure_redirect(url: &Url, previous: &[Url]) -> bool {
    source::secure_url(url)
        && (url.scheme() == "https" || previous.iter().all(|url| url.scheme() == "http"))
}

fn published_sha256(asset: &Asset) -> Option<String> {
    asset
        .digest
        .as_deref()
        .and_then(|digest| digest.strip_prefix("sha256:"))
        .and_then(|hash| valid_hash(hash, 64))
}

fn github_release_page(asset_url: &str) -> Option<Url> {
    let mut url = Url::parse(asset_url).ok()?;
    if !source::secure_url(&url) || (url.host_str(), url.port()) != (Some("github.com"), None) {
        return None;
    }
    let path: Vec<_> = url.path().strip_prefix('/')?.splitn(5, '/').collect();
    let [owner, repo, "releases", "download", download] = path[..] else {
        return None;
    };
    let (tag, filename) = download.rsplit_once('/')?;
    if !source::valid_repo(owner, repo) || matches!((tag, filename), ("", _) | (_, "")) {
        return None;
    }
    url.set_path(&format!("/{owner}/{repo}/releases/tag/{tag}"));
    url.set_query(None);
    url.set_fragment(None);
    Some(url)
}

fn appimage_asset(name: &str) -> bool {
    name.rsplit_once('.')
        .is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("appimage"))
}

fn asset_arch(name: &str) -> Option<Arch> {
    if !appimage_asset(name) {
        return None;
    }
    let name = name.to_ascii_lowercase();
    ARCH_ALIASES.into_iter().find_map(|(arch, aliases)| {
        aliases
            .iter()
            .any(|alias| has_arch_alias(&name, alias))
            .then_some(arch)
    })
}

fn has_arch_alias(name: &str, alias: &str) -> bool {
    name.match_indices(alias).any(|(start, _)| {
        let tail = &name[start + alias.len()..];
        let word = |c: char| c.is_ascii_alphanumeric();
        !name[..start].ends_with(word)
            && !tail.starts_with(word)
            && (alias != "x86" || !(tail.starts_with("_64") || tail.starts_with("-64")))
    })
}

struct ReleaseSelection<'a> {
    pattern: &'a str,
    with_zsync: bool,
    release_version: Option<&'a str>,
    source_label: String,
}

impl ReleaseSelection<'_> {
    fn find<'a>(&self, assets: &'a [Asset], arch: Arch) -> Option<&'a Asset> {
        assets
            .iter()
            .filter_map(|asset| self.matching_image(assets, asset))
            .filter_map(|asset| {
                let named_arch = asset_arch(&asset.name);
                named_arch
                    .is_none_or(|named| named == arch)
                    .then_some((named_arch.is_none(), asset))
            })
            // Prefer a named match to an unmarked asset, keeping release order on ties.
            .min_by_key(|(unmarked, _)| *unmarked)
            .map(|(_, asset)| asset)
    }

    fn matching_image<'a>(&self, assets: &'a [Asset], asset: &'a Asset) -> Option<&'a Asset> {
        if !self.with_zsync {
            return (appimage_asset(&asset.name) && source::glob(self.pattern, &asset.name))
                .then_some(asset);
        }
        let name = asset.name.strip_suffix(".zsync")?;
        if !appimage_asset(name) || !source::glob(self.pattern, &asset.name) {
            return None;
        }
        assets.iter().find(|image| image.name == name)
    }
}

pub(super) fn valid_hash(hash: &str, digits: usize) -> Option<String> {
    (hash.len() == digits && hash.bytes().all(|b| b.is_ascii_hexdigit()))
        .then(|| hash.to_ascii_lowercase())
}

fn checksum_line(line: &str, target: &str, sidecar: bool) -> Option<String> {
    let line = line.trim();
    let (name, hash) = if let Some(bsd) = line.strip_prefix("SHA256 (") {
        bsd.rsplit_once(") = ")?
    } else if let Some((hash, name)) = line.split_once(char::is_whitespace) {
        (name.trim_start().trim_start_matches('*'), hash)
    } else {
        return sidecar.then(|| valid_hash(line, 64)).flatten();
    };
    if target.is_empty() || name.strip_prefix("./").unwrap_or(name) != target {
        return None;
    }
    valid_hash(hash, 64)
}

fn strip_v(version: &str) -> &str {
    version.strip_prefix(['v', 'V']).unwrap_or(version)
}

fn matching_versions(current: &Option<String>, next: &Option<String>) -> bool {
    current
        .as_deref()
        .zip(next.as_deref())
        .is_some_and(|(a, b)| same_version(a, b))
}

pub(super) fn same_version(a: &str, b: &str) -> bool {
    let (a, b) = (strip_v(a.trim()), strip_v(b.trim()));
    if a == b {
        return true;
    }
    version_parts(a)
        .zip(version_parts(b))
        .is_some_and(|(a, b)| a == b)
}

pub(super) fn comparable_versions(current: &Option<String>, next: &Option<String>) -> bool {
    current
        .as_deref()
        .zip(next.as_deref())
        .is_some_and(|(a, b)| version_parts(a).is_some() && version_parts(b).is_some())
}

fn version_parts(version: &str) -> Option<(Vec<&str>, &str)> {
    let version = strip_v(version.trim());
    let end = version
        .find(|c: char| !c.is_ascii_digit() && c != '.')
        .unwrap_or(version.len());
    let head = &version[..end];
    let tail = &version[end..];
    let mut numbers = head.split('.').collect::<Vec<_>>();
    if numbers.contains(&"") {
        return None;
    }
    if !valid_version_shape(&numbers, head, tail) {
        return None;
    }
    for number in &mut numbers {
        *number = number.trim_start_matches('0');
    }
    while numbers.last() == Some(&"") {
        numbers.pop();
    }
    Some((numbers, tail))
}

fn valid_version_shape(numbers: &[&str], head: &str, tail: &str) -> bool {
    if numbers.len() == 1 {
        if head.len() > 4 {
            return false;
        }
        return tail.is_empty()
            || tail
                .strip_prefix(['-', '+', '~'])
                .is_some_and(|rest| rest.starts_with(|c: char| c.is_ascii_alphabetic()));
    }
    tail.is_empty()
        || tail.starts_with(['-', '+', '~'])
        || tail.starts_with(|c: char| c.is_ascii_alphabetic())
}

// Older records may have lost the build suffix. Reinspect only ambiguous
// filenames so an embedded version still takes precedence.
async fn installed_zsync_version(app: &AppRecord) -> Result<Option<String>, UpdateError> {
    let filename_version = app
        .path
        .file_name()
        .and_then(|name| name.to_str())
        .and_then(appimage::version_from_filename);
    if filename_version != app.version && filename_version.is_some_and(|v| v.contains('+')) {
        let path = app.path.clone();
        let inspected = tokio::task::spawn_blocking(move || appimage::inspect(&path)).await?;
        if let Some(info) = inspected.ok().filter(|info| info.sha256 == app.sha256) {
            return Ok(info.version);
        }
    }
    Ok(app.version.clone())
}

async fn check_content(app: &AppRecord, update: Available) -> Result<CheckOutcome, UpdateError> {
    match &update.checksum {
        Some(Checksum::Sha256(hash)) => Ok(if hash.eq_ignore_ascii_case(&app.sha256) {
            CheckOutcome::UpToDate
        } else {
            CheckOutcome::Available(Box::new(update))
        }),
        Some(Checksum::Sha1(hash)) => {
            let path = app.path.clone();
            let local = tokio::task::spawn_blocking(move || sha1_file(&path)).await??;
            Ok(if hash.eq_ignore_ascii_case(&local) {
                CheckOutcome::UpToDate
            } else {
                CheckOutcome::Available(Box::new(update))
            })
        }
        None if matching_versions(&update.current_version, &update.new_version) => {
            Ok(CheckOutcome::UpToDate)
        }
        None if comparable_versions(&update.current_version, &update.new_version) => {
            Ok(CheckOutcome::Available(Box::new(update)))
        }
        None => Ok(CheckOutcome::NeedsVerification(Box::new(update))),
    }
}

fn sha1_file(path: &Path) -> io::Result<String> {
    let mut digest = digest_io::IoWrapper(Sha1::new());
    io::copy(&mut std::fs::File::open(path)?, &mut digest)?;
    Ok(hex::encode(digest.0.finalize()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn release_page_links_to_the_assets_exact_tag() {
        let url = github_release_page(
            "https://github.com/publisher/project/releases/download/beta%2Fv2/My%20App.AppImage?download=1#asset",
        )
        .unwrap();
        assert_eq!(
            url.as_str(),
            "https://github.com/publisher/project/releases/tag/beta%2Fv2"
        );
        for url in [
            "https://example.com/publisher/project/releases/download/v2/My.AppImage",
            "https://user@github.com/publisher/project/releases/download/v2/My.AppImage",
            "https://github.com/publisher/project/releases/latest/download/My.AppImage",
            "https://github.com/publisher/project/releases/download/v2/",
        ] {
            assert!(github_release_page(url).is_none());
        }
    }

    #[test]
    fn malformed_optional_github_token_does_not_prevent_client_creation() {
        let client = Client::new(Some("audit\nplaceholder".into())).unwrap();
        assert!(client.authorization.is_none());
    }

    #[test]
    fn https_redirect_cannot_downgrade_even_to_test_loopback() {
        let origin = Url::parse("https://example.test/control.zsync").unwrap();
        let loopback = Url::parse("http://127.0.0.1/control.zsync").unwrap();
        assert!(source::secure_url(&loopback));
        assert!(!secure_redirect(&loopback, std::slice::from_ref(&origin)));
        assert!(secure_redirect(&origin, &[loopback]));
    }
}
