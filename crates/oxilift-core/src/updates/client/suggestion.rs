use super::{
    asset_arch, source, strip_v, AppRecord, Asset, Client, Release, Source, Tag, UpdateError,
};
use crate::appimage;
use reqwest::StatusCode;
use serde::Deserialize;

#[derive(Deserialize)]
struct SearchResult {
    items: Vec<Repository>,
}

#[derive(Deserialize)]
struct Repository {
    full_name: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GithubSuggestion {
    pub owner: String,
    pub repo: String,
    pub filename: String,
    pub template: String,
}

impl GithubSuggestion {
    pub fn source(&self) -> Source {
        Source::GithubAsset {
            owner: self.owner.clone(),
            repo: self.repo.clone(),
            template: self.template.clone(),
        }
    }
}

#[derive(Debug, Default)]
pub struct GithubSuggestions {
    pub assets: Vec<GithubSuggestion>,
    /// A failed repository lookup may have hidden a stronger match.
    pub incomplete: bool,
}

impl Client {
    /// Prefer the package’s repository hint, then rank matches from the name search.
    pub async fn suggest_github(&self, app: &AppRecord) -> Result<GithubSuggestions, UpdateError> {
        let hint = app.github_repo_hint.as_deref();
        let mut incomplete = false;
        if let Some(repository) = hint {
            let found = self
                .repository_suggestions(app, repository, &mut incomplete)
                .await?;
            if !found.is_empty() {
                return Ok(GithubSuggestions {
                    assets: strongest(found),
                    incomplete,
                });
            }
        }
        self.search_suggestions(app, hint, incomplete).await
    }

    async fn search_suggestions(
        &self,
        app: &AppRecord,
        hint: Option<&str>,
        mut incomplete: bool,
    ) -> Result<GithubSuggestions, UpdateError> {
        let mut candidates = Vec::new();
        if !app.name.trim().is_empty() {
            for repo in self.search_repositories(&app.name).await? {
                if hint.is_some_and(|hint| hint.eq_ignore_ascii_case(&repo.full_name)) {
                    continue;
                }
                candidates.extend(
                    self.repository_suggestions(app, &repo.full_name, &mut incomplete)
                        .await?,
                );
            }
        }
        Ok(GithubSuggestions {
            assets: strongest(candidates),
            incomplete,
        })
    }

    async fn search_repositories(
        &self,
        name: &str,
    ) -> Result<impl Iterator<Item = Repository>, UpdateError> {
        let mut url = self.api_url(&["search", "repositories"])?;
        url.query_pairs_mut()
            .append_pair("q", &format!("{name} in:name"))
            .append_pair("per_page", "10");
        self.wait_for_suggestion_resume().await?;
        let results: SearchResult = self.github_json(url).await?;
        Ok(results.items.into_iter().take(10))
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

    async fn repository_suggestions(
        &self,
        app: &AppRecord,
        repository: &str,
        incomplete: &mut bool,
    ) -> Result<Vec<(Evidence, GithubSuggestion)>, UpdateError> {
        let Some((owner, repo)) = repository
            .split_once('/')
            .filter(|(o, r)| crate::github::valid_repo(o, r))
        else {
            return Ok(Vec::new());
        };
        self.wait_for_suggestion_resume().await?;
        match self.release(owner, repo, &Tag::Latest).await {
            Ok(release) => Ok(suggestions(app, owner, repo, &release)),
            Err(UpdateError::Http(error)) if error.status() == Some(StatusCode::NOT_FOUND) => {
                Ok(Vec::new())
            }
            Err(error) => {
                tracing::debug!(repository, %error, "could not check repository for AppImages");
                *incomplete = true;
                Ok(Vec::new())
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Evidence {
    ProductName,
    InstalledFilename,
    Digest,
}

fn suggestions(
    app: &AppRecord,
    owner: &str,
    repo: &str,
    release: &Release,
) -> Vec<(Evidence, GithubSuggestion)> {
    let mut ranked = Vec::new();
    for asset in &release.assets {
        let Some(template) = asset_template(asset, &release.tag_name, app.arch) else {
            continue;
        };
        if let Some(evidence) = evidence(app, asset, &template) {
            ranked.push((
                evidence,
                GithubSuggestion {
                    owner: owner.to_owned(),
                    repo: repo.to_owned(),
                    filename: asset.name.clone(),
                    template,
                },
            ));
        }
    }
    ranked
}

fn strongest(ranked: Vec<(Evidence, GithubSuggestion)>) -> Vec<GithubSuggestion> {
    let strongest = ranked.iter().map(|(rank, _)| *rank).max();
    ranked
        .into_iter()
        .filter(|(rank, _)| Some(*rank) == strongest)
        .map(|(_, asset)| asset)
        .collect()
}

fn evidence(app: &AppRecord, asset: &Asset, template: &str) -> Option<Evidence> {
    if asset
        .digest
        .as_deref()
        .and_then(|d| d.strip_prefix("sha256:"))
        .is_some_and(|hash| hash.len() == 64 && hash.eq_ignore_ascii_case(&app.sha256))
    {
        return Some(Evidence::Digest);
    }
    let installed = app.path.file_name().and_then(|name| name.to_str());
    let installed_version = strip_v(app.version.as_deref().unwrap_or_default());
    if installed.is_some_and(|name| {
        template
            .replace("{version}", installed_version)
            .eq_ignore_ascii_case(name)
    }) {
        return Some(Evidence::InstalledFilename);
    }
    product_prefix(&asset.name, &app.name).then_some(Evidence::ProductName)
}

fn product_prefix(filename: &str, name: &str) -> bool {
    let words = |c: char| !c.is_alphanumeric();
    let product: String = name.split(words).collect::<String>().to_lowercase();
    let mut prefix = String::new();
    for word in filename.split(words).filter(|word| !word.is_empty()) {
        prefix.push_str(&word.to_lowercase());
        if prefix == product {
            return true;
        }
        if !product.starts_with(&prefix) {
            break;
        }
    }
    false
}

fn asset_template(asset: &Asset, tag: &str, arch: appimage::Arch) -> Option<String> {
    let name = &asset.name;
    if !source::valid_asset_template(name) || name.contains('{') {
        return None;
    }
    if asset_arch(name).is_some_and(|named| named != arch) {
        return None;
    }
    let version = strip_v(tag);
    if version.starts_with(|c: char| c.is_ascii_digit()) {
        let mut spans = name
            .match_indices(version)
            .map(|(start, _)| (&name[..start], &name[start + version.len()..]))
            .filter(|(before, after)| complete_version(before, after));
        if let Some((before, after)) = spans.next() {
            return spans
                .next()
                .is_none()
                .then(|| format!("{before}{{version}}{after}"));
        }
    }
    // A literal name can track a stable download, but a pinned version cannot.
    let versioned = name
        .as_bytes()
        .windows(3)
        .any(|s| s[0].is_ascii_digit() && s[1] == b'.' && s[2].is_ascii_digit());
    (!versioned).then(|| name.clone())
}

fn complete_version(before: &str, after: &str) -> bool {
    let prefix = before.strip_suffix(['v', 'V']).unwrap_or(before);
    let touches_number = after
        .strip_prefix('.')
        .is_some_and(|s| s.starts_with(|c: char| c.is_ascii_digit()))
        || prefix
            .strip_suffix('.')
            .is_some_and(|s| s.ends_with(|c: char| c.is_ascii_digit()));
    !touches_number
        && !prefix.ends_with(char::is_alphanumeric)
        && !after.starts_with(char::is_alphanumeric)
}
