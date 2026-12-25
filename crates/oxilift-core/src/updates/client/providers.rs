use super::{
    asset_arch, check_content, download, release_json, secure_request_url, AppRecord, Asset,
    Available, CheckOutcome, Checksum, Client, InstalledIdentity, Release, ReleaseSelection,
    UpdateError,
};
use reqwest::{header, Url};
use serde::Deserialize;

const CODEBERG_API: &str = "https://codeberg.org/api/v1";
const GITLAB_API: &str = "https://gitlab.com/api/v4";

#[derive(Deserialize)]
struct GitLabRelease {
    tag_name: String,
    assets: GitLabAssets,
}

#[derive(Deserialize)]
struct GitLabAssets {
    links: Vec<GitLabLink>,
}

#[derive(Deserialize)]
struct GitLabLink {
    name: String,
    url: String,
    direct_asset_url: Option<String>,
}

impl From<GitLabLink> for Asset {
    fn from(link: GitLabLink) -> Self {
        let name = [link.direct_asset_url.as_deref(), Some(link.url.as_str())]
            .into_iter()
            .flatten()
            .filter_map(download::download_name_from_url)
            .chain(std::iter::once(link.name.clone()))
            .filter(|name| asset_or_checksum_name(name))
            .min_by_key(|name| {
                let image = match name.rsplit_once('.') {
                    Some((image, "zsync" | "sha256" | "sha256sum")) => image,
                    _ => name,
                };
                asset_arch(image).is_none()
            })
            .unwrap_or(link.name);
        Self {
            id: None,
            name,
            browser_download_url: link.url,
            size: None,
            digest: None,
        }
    }
}

fn asset_or_checksum_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.ends_with(".appimage")
        || lower.ends_with(".appimage.zsync")
        || lower.ends_with(".sha256")
        || lower.ends_with(".sha256sum")
        || name.starts_with("SHA256SUMS")
}

impl Client {
    pub(in crate::updates) async fn check_codeberg(
        &self,
        app: &AppRecord,
        (owner, repo): (&str, &str),
        pattern: &str,
    ) -> Result<CheckOutcome, UpdateError> {
        let url = self.forge_url(CODEBERG_API, &["repos", owner, repo, "releases", "latest"])?;
        let mut release: Release = release_json(self.public_json(url)).await?;
        // Available uses asset IDs to fetch GitHub assets by their API URL.
        for asset in &mut release.assets {
            asset.id = None;
            // Forgejo reports zero when an external attachment has no known size.
            asset.size = asset.size.filter(|size| *size > 0);
        }
        let selection = public_release(pattern, format!("Codeberg · {owner}/{repo}"));
        self.release_update(app, &release, selection).await
    }

    pub(in crate::updates) async fn check_gitlab(
        &self,
        app: &AppRecord,
        project: &str,
        pattern: &str,
    ) -> Result<CheckOutcome, UpdateError> {
        let url = self.forge_url(
            GITLAB_API,
            &["projects", project, "releases", "permalink", "latest"],
        )?;
        let release: GitLabRelease = release_json(self.public_json(url)).await?;
        let release = Release {
            tag_name: release.tag_name,
            draft: false,
            prerelease: false,
            body: None,
            assets: release
                .assets
                .links
                .into_iter()
                .filter(|link| secure_request_url(&link.url).is_ok())
                .map(Asset::from)
                .collect(),
        };
        let selection = public_release(pattern, format!("GitLab · {project}"));
        self.release_update(app, &release, selection).await
    }

    fn forge_url(&self, base: &str, segments: &[&str]) -> Result<Url, UpdateError> {
        #[cfg(test)]
        let base = self.forge_api_base.as_deref().unwrap_or(base);
        let mut url = secure_request_url(base)?;
        url.path_segments_mut()
            .map_err(|_| UpdateError::InvalidSource("invalid release API base".into()))?
            .pop_if_empty()
            .extend(segments);
        Ok(url)
    }

    fn public_json(&self, url: Url) -> reqwest::RequestBuilder {
        self.http
            .get(url)
            .header(header::ACCEPT, "application/json")
    }

    pub(in crate::updates) async fn check_https(
        &self,
        app: &AppRecord,
        url: Url,
        checksum_url: Option<&Url>,
    ) -> Result<CheckOutcome, UpdateError> {
        let checksum = if let Some(checksum_url) = checksum_url {
            let filename = download::download_name_from_url(url.as_str());
            let hash = self
                .read_checksum(
                    checksum_url.as_str(),
                    filename.as_deref().unwrap_or_default(),
                    true,
                )
                .await?
                .ok_or(UpdateError::InvalidChecksumFile)?;
            Some(Checksum::Sha256(hash))
        } else {
            None
        };
        let source_label = format!("HTTPS · {}", url.host_str().unwrap_or_default());
        let update = Available {
            app_id: app.id.clone(),
            current_version: app.version.clone(),
            // The same URL can point to different versions over time.
            new_version: None,
            url: url.into(),
            filename: None,
            asset_id: None,
            size: None,
            checksum,
            zsync_url: None,
            source_label,
            installed: Box::new(InstalledIdentity::from_record(app)),
        };
        check_content(app, update).await
    }
}

fn public_release(pattern: &str, source_label: String) -> ReleaseSelection<'_> {
    ReleaseSelection {
        pattern,
        with_zsync: false,
        release_version: None,
        source_label,
    }
}
