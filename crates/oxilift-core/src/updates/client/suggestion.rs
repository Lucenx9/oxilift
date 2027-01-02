use super::{
    asset_arch, classify, file_metadata, published_sha256, source, Asset, CheckOutcome, Client,
    InstalledIdentity, Release, ReleaseSelection, Source, Support, Tag, UpdateError, ARCH_ALIASES,
};
use crate::appimage::{self, Arch};
use crate::library::{AppRecord, Library, LibraryError};
use crate::updates::GithubRepository;
use reqwest::{header, StatusCode};
use serde::Deserialize;
use std::collections::HashSet;
use std::ffi::OsString;
use std::path::Path;
use std::time::Duration;

#[derive(Deserialize)]
struct SearchResult {
    items: Vec<Repository>,
}

#[derive(Deserialize)]
struct Repository {
    full_name: String,
}

#[derive(Debug, Clone)]
pub struct GithubSuggestion {
    pub owner: String,
    pub repo: String,
    pub filename: String,
    template: String,
    app_id: String,
    identity: SuggestionIdentity,
}

/// The installed state a suggestion can describe, including the names used to find it.
#[derive(Debug, Clone)]
pub struct SuggestionIdentity {
    installed: InstalledIdentity,
    name: String,
    filename: Option<OsString>,
}

impl SuggestionIdentity {
    pub fn from_record(app: &AppRecord) -> Self {
        Self {
            installed: InstalledIdentity::from_record(app),
            name: app.name.clone(),
            filename: app.path.file_name().map(OsString::from),
        }
    }

    pub fn validate(&self, app: &AppRecord) -> Result<(), UpdateError> {
        self.installed.validate(app)?;
        if self.name != app.name || self.filename.as_deref() != app.path.file_name() {
            return Err(UpdateError::AppChanged(app.id.clone()));
        }
        Ok(())
    }
}

impl GithubSuggestion {
    pub fn app_id(&self) -> &str {
        &self.app_id
    }

    pub fn applies_to(&self, app: &AppRecord) -> bool {
        self.app_id == app.id && self.identity.validate(app).is_ok()
    }

    pub fn source(&self) -> Source {
        Source::GithubAsset {
            owner: self.owner.clone(),
            repo: self.repo.clone(),
            template: self.template.clone(),
        }
    }

    pub fn accept(&self, library: &mut Library) -> Result<(), UpdateError> {
        let app = library
            .get(&self.app_id)
            .ok_or_else(|| LibraryError::NotFound(self.app_id.clone()))?;
        self.identity.validate(app)?;
        let file = crate::fsutil::open_regular_follow(&app.path)?
            .ok_or_else(|| UpdateError::AppChanged(app.id.clone()))?;
        let before = file_metadata(&file.metadata()?);
        if appimage::sha256_at(&file)? != app.sha256 {
            return Err(UpdateError::AppChanged(app.id.clone()));
        }
        if file_metadata(&std::fs::metadata(&app.path)?) != before {
            return Err(UpdateError::AppChanged(app.id.clone()));
        }
        library.update_settings(&self.app_id, |settings| {
            settings.update_source = Some(self.source().to_string());
        })?;
        Ok(())
    }
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Evidence {
    Name,
    InstalledFilename,
    Digest,
}

struct Candidate {
    evidence: Evidence,
    suggestion: GithubSuggestion,
    unmarked_url: Option<String>,
}

enum Selection {
    NoMatch,
    Uncertain,
    Found(Box<GithubSuggestion>),
}

impl Selection {
    fn suggestion(self) -> Option<GithubSuggestion> {
        match self {
            Self::Found(suggestion) => Some(*suggestion),
            _ => None,
        }
    }
}

impl Client {
    /// Defers new GitHub suggestion requests while `paused` is true.
    pub fn with_suggestion_pause(mut self, paused: tokio::sync::watch::Receiver<bool>) -> Self {
        self.suggestion_pause = Some(paused);
        self
    }

    /// Suggest a unique release file for a specific installed AppImage.
    pub async fn suggest_github(
        &self,
        app: &AppRecord,
    ) -> Result<Option<GithubSuggestion>, UpdateError> {
        if app.name.trim().is_empty() || classify(app) != Support::Unknown {
            return Ok(None);
        }
        let (path, sha256) = (app.path.clone(), app.sha256.clone());
        let urls =
            tokio::task::spawn_blocking(move || appimage::update_source_urls(&path, &sha256))
                .await
                .unwrap_or_default();
        if let Some(repo) = repository_hint(&urls) {
            let mut candidates = self
                .repository_candidates(app, &repo.owner, &repo.name)
                .await?;
            candidates.retain(|candidate| candidate.evidence >= Evidence::InstalledFilename);
            match self.select_suggestion(app.arch, candidates).await {
                Ok(Selection::NoMatch) => {}
                Err(UpdateError::Http(error))
                    if matches!(
                        error.status(),
                        Some(StatusCode::NOT_FOUND | StatusCode::GONE)
                    ) => {}
                result => return Ok(result?.suggestion()),
            }
        }
        self.search_suggestion(app).await
    }

    /// Resolve a repository explicitly selected in the source editor.
    pub async fn suggest_github_repository(
        &self,
        app: &AppRecord,
        repo: &GithubRepository,
    ) -> Result<GithubSuggestion, UpdateError> {
        if app.self_updating {
            return Err(UpdateError::SelfUpdating);
        }
        let candidates = self
            .repository_candidates(app, &repo.owner, &repo.name)
            .await?;
        self.select_suggestion(app.arch, candidates)
            .await?
            .suggestion()
            .ok_or_else(|| UpdateError::NoAsset(repo.to_string()))
    }

    async fn select_suggestion(
        &self,
        arch: Arch,
        mut candidates: Vec<Candidate>,
    ) -> Result<Selection, UpdateError> {
        while !candidates.is_empty() {
            let mut leaders = strongest(&mut candidates);
            if !self.filter_unmarked(&mut leaders, arch).await? {
                return Ok(Selection::Uncertain);
            }
            match leaders.len() {
                0 => continue,
                1 => return Ok(Selection::Found(Box::new(leaders.remove(0).suggestion))),
                _ => return Ok(Selection::Uncertain),
            }
        }
        Ok(Selection::NoMatch)
    }

    async fn filter_unmarked(
        &self,
        candidates: &mut Vec<Candidate>,
        arch: Arch,
    ) -> Result<bool, UpdateError> {
        let unmarked: Vec<_> = candidates
            .iter()
            .enumerate()
            .filter_map(|(index, candidate)| Some((index, candidate.unmarked_url.as_deref()?)))
            .collect();
        match unmarked.as_slice() {
            [] => {}
            [(index, url)] => {
                self.wait_for_suggestion_resume().await?;
                match self.probe_architecture(url).await? {
                    Some(actual) if actual == arch => {}
                    Some(_) => {
                        candidates.remove(*index);
                    }
                    None => return Ok(false),
                }
            }
            _ => return Ok(false),
        }
        Ok(true)
    }

    pub(super) async fn check_github_asset(
        &self,
        app: &AppRecord,
        (owner, repo): (&str, &str),
        template: &str,
    ) -> Result<CheckOutcome, UpdateError> {
        let release = self.release(owner, repo, &Tag::Latest).await?;
        let filename = source::asset_filename(template, &release.tag_name)
            .ok_or_else(|| UpdateError::NoAsset(template.into()))?;
        let selection = ReleaseSelection {
            pattern: &filename,
            with_zsync: false,
            release_version: source::release_version(&release.tag_name),
            source_label: format!("GitHub · {owner}/{repo}"),
        };
        let outcome = self.release_update(app, &release, selection).await?;
        let (CheckOutcome::Available(update) | CheckOutcome::NeedsVerification(update)) = &outcome
        else {
            return Ok(outcome);
        };
        if asset_arch(&filename).is_none() {
            let actual =
                self.probe_architecture(&update.url)
                    .await?
                    .ok_or(UpdateError::InvalidRange(
                        "could not read AppImage architecture",
                    ))?;
            if actual != app.arch {
                return Err(UpdateError::WrongArchitecture {
                    expected: app.arch,
                    actual,
                });
            }
        }
        Ok(outcome)
    }

    async fn search_suggestion(
        &self,
        app: &AppRecord,
    ) -> Result<Option<GithubSuggestion>, UpdateError> {
        let mut seen = HashSet::new();
        let searches = [
            (Some(app.name.as_str()), 10, Evidence::Name),
            (shorter_search_name(app), 5, Evidence::InstalledFilename),
        ];
        for (name, limit, minimum) in searches {
            let Some(name) = name else { break };
            let matches = self.search_repositories(name).await?;
            let mut candidates = Vec::new();
            let repos = matches.items.iter().filter_map(|repo| {
                let (owner, name) = repo.full_name.split_once('/')?;
                (source::valid_repo(owner, name)
                    && seen.insert(repo.full_name.to_ascii_lowercase()))
                .then_some((owner, name))
            });
            for (owner, name) in repos.take(limit) {
                candidates.extend(self.repository_candidates(app, owner, name).await?);
            }
            candidates.retain(|candidate| candidate.evidence >= minimum);
            match self.select_suggestion(app.arch, candidates).await? {
                Selection::NoMatch => continue,
                result => return Ok(result.suggestion()),
            }
        }
        Ok(None)
    }

    async fn search_repositories(&self, name: &str) -> Result<SearchResult, UpdateError> {
        let mut url = self.api_url(&["search", "repositories"])?;
        url.query_pairs_mut()
            .append_pair("q", &format!("{name} in:name"))
            .append_pair("per_page", "10");
        self.wait_for_suggestion_resume().await?;
        self.github_json(url).await
    }

    async fn repository_candidates(
        &self,
        app: &AppRecord,
        owner: &str,
        name: &str,
    ) -> Result<Vec<Candidate>, UpdateError> {
        self.wait_for_suggestion_resume().await?;
        let release = match self.release(owner, name, &Tag::Latest).await {
            Err(UpdateError::Http(error))
                if matches!(
                    error.status(),
                    Some(StatusCode::NOT_FOUND | StatusCode::GONE)
                ) =>
            {
                return Ok(Vec::new());
            }
            result => result?,
        };
        Ok(release
            .assets
            .iter()
            .filter_map(|asset| candidate(app, (owner, name), &release, asset))
            .collect())
    }

    async fn wait_for_suggestion_resume(&self) -> Result<(), UpdateError> {
        if let Some(mut paused) = self.suggestion_pause.clone() {
            paused
                .wait_for(|paused| !paused)
                .await
                .map_err(|_| UpdateError::Cancelled)?;
        }
        Ok(())
    }

    async fn probe_architecture(&self, url: &str) -> Result<Option<Arch>, UpdateError> {
        const HEADER_BYTES: usize = 64;
        let mut response = self
            .get(url)?
            .header(header::RANGE, "bytes=0-63")
            .timeout(Duration::from_secs(10))
            .send()
            .await?
            .error_for_status()?;
        let range = response
            .headers()
            .get(header::CONTENT_RANGE)
            .and_then(|value| value.to_str().ok());
        if response.status() != StatusCode::PARTIAL_CONTENT
            || !range.is_some_and(|value| value.starts_with("bytes 0-63/"))
        {
            return Ok(None);
        }
        let mut bytes = Vec::with_capacity(HEADER_BYTES);
        while bytes.len() < HEADER_BYTES {
            let Some(chunk) = response.chunk().await? else {
                break;
            };
            let take = chunk.len().min(HEADER_BYTES - bytes.len());
            bytes.extend_from_slice(&chunk[..take]);
        }
        Ok(appimage::arch_from_header(&bytes))
    }
}

fn repository_hint(urls: &[String]) -> Option<GithubRepository> {
    let mut repos = urls
        .iter()
        .filter_map(|url| GithubRepository::from_url(url));
    let first = repos.next()?;
    repos.all(|next| first.same_as(&next)).then_some(first)
}

fn shorter_search_name(app: &AppRecord) -> Option<&str> {
    let (word, _) = app.name.trim().split_once(char::is_whitespace)?;
    if word.len() < 3 || !word.bytes().all(|byte| byte.is_ascii_alphanumeric()) {
        return None;
    }
    let filename = app.path.file_name()?.to_str()?;
    let (stem, _) = appimage::name_and_version_from_filename(filename);
    let (prefix, rest) = stem.split_at_checked(word.len())?;
    (prefix.eq_ignore_ascii_case(word)
        && (rest.is_empty()
            || rest.starts_with([' ', '-', '_'])
            || rest.starts_with(|c: char| c.is_ascii_uppercase())))
    .then_some(word)
}

fn strongest(candidates: &mut Vec<Candidate>) -> Vec<Candidate> {
    let best = candidates.iter().map(|candidate| candidate.evidence).max();
    candidates
        .extract_if(.., |candidate| Some(candidate.evidence) == best)
        .collect()
}

fn candidate(
    app: &AppRecord,
    (owner, repo): (&str, &str),
    release: &Release,
    asset: &Asset,
) -> Option<Candidate> {
    let filename = &asset.name;
    let arch = asset_arch(filename);
    if arch.is_some_and(|arch| arch != app.arch) {
        return None;
    }
    let template = release_asset_template(filename, &release.tag_name)?;
    let evidence = evidence(app, asset, &template, repo)?;
    Some(Candidate {
        evidence,
        suggestion: GithubSuggestion {
            owner: owner.to_owned(),
            repo: repo.to_owned(),
            filename: filename.clone(),
            template,
            app_id: app.id.clone(),
            identity: SuggestionIdentity::from_record(app),
        },
        unmarked_url: (arch.is_none() && evidence != Evidence::Digest)
            .then(|| asset.browser_download_url.clone()),
    })
}

fn release_asset_template(filename: &str, tag: &str) -> Option<String> {
    if filename.contains('{') {
        return None;
    }
    if !source::asset_template_is_valid(filename) {
        return None;
    }
    let Some(version) = filename_template_version(filename) else {
        return Some(filename.to_owned());
    };
    if source::release_version(tag) != Some(version.as_str()) {
        return None;
    }
    let (prefix, suffix) = filename.split_once(&version)?;
    (!suffix.contains(&version)).then(|| format!("{prefix}{{version}}{suffix}"))
}

fn evidence(app: &AppRecord, asset: &Asset, template: &str, repo: &str) -> Option<Evidence> {
    if published_sha256(asset).as_deref() == Some(&app.sha256) {
        return Some(Evidence::Digest);
    }
    let product = product_key(&app.name);
    let (asset_key, can_match_by_name) = asset_product(template)?;
    if asset_key.split('-').all(platform_word) && product_key(repo) != product {
        return None;
    }
    let installed = app.path.file_name()?.to_str()?;
    if matches_installed_filename(installed, &asset.name) {
        return Some(Evidence::InstalledFilename);
    }
    if let Some(version) = filename_template_version(installed) {
        let expected = source::asset_filename(template, &version)?;
        return matches_installed_filename(installed, &expected)
            .then_some(Evidence::InstalledFilename);
    }
    if !can_match_by_name {
        return None;
    }
    let stem = appimage::without_download_counters(app.path.file_stem()?.to_str()?);
    (product_key(without_arch_suffix(stem)) == product && asset_key == product)
        .then_some(Evidence::Name)
}

fn matches_installed_filename(installed: &str, expected: &str) -> bool {
    if installed == expected {
        return true;
    }
    let (Some((stem, ext)), Some((name, suffix))) =
        (installed.rsplit_once('.'), expected.rsplit_once('.'))
    else {
        return false;
    };
    ext == suffix && appimage::without_download_counters(stem) == name
}

fn filename_template_version(filename: &str) -> Option<String> {
    let mut version = appimage::version_from_filename(filename)?;
    // A numeric release tag cannot predict a build identifier.
    if version.contains('+') {
        return None;
    }
    // Replace the numeric tag only. A channel suffix stays fixed in the template.
    if let Some(separator) = version.find('-') {
        version.truncate(separator);
    }
    Some(version)
}

fn asset_product(template: &str) -> Option<(String, bool)> {
    if let Some((prefix, suffix)) = template.split_once("{version}") {
        let prefix = prefix.trim_end_matches(['v', 'V']);
        return Some((filename_key(&format!("{prefix}{suffix}"))?, true));
    }
    let key = filename_key(template)?;
    // A digit in a literal name may be an unrecognized version.
    let can_match_by_name = !key.bytes().any(|byte| byte.is_ascii_digit());
    Some((key, can_match_by_name))
}

fn platform_word(word: &str) -> bool {
    matches!(
        word,
        "" | "appimage" | "linux" | "gnu" | "unix" | "desktop" | "32bit" | "64bit"
    )
}

fn filename_key(filename: &str) -> Option<String> {
    let stem = Path::new(filename).file_stem()?.to_str()?;
    Some(product_key(without_arch_suffix(stem)))
}

fn product_key(name: &str) -> String {
    name.split(['-', '_', ' '])
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("-")
        .to_lowercase()
}

fn without_arch_suffix(stem: &str) -> &str {
    ARCH_ALIASES
        .iter()
        .flat_map(|(_, aliases)| aliases.iter())
        .find_map(|alias| {
            let (prefix, suffix) = stem.split_at_checked(stem.len().checked_sub(alias.len())?)?;
            if !suffix.eq_ignore_ascii_case(alias) {
                return None;
            }
            if prefix.is_empty() {
                Some(prefix)
            } else {
                prefix.strip_suffix(['-', '_'])
            }
        })
        .unwrap_or(stem)
}
