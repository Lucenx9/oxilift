use std::fmt;

use reqwest::Url;

use super::UpdateError;
use crate::library::AppRecord;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Tag {
    Latest,
    LatestPre,
    Named(String),
}

impl Tag {
    fn parse(value: &str) -> Self {
        match value {
            "latest" => Self::Latest,
            "latest-pre" => Self::LatestPre,
            value => Self::Named(value.into()),
        }
    }
}

impl fmt::Display for Tag {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Latest => "latest",
            Self::LatestPre => "latest-pre",
            Self::Named(tag) => tag,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    GithubReleases {
        owner: String,
        repo: String,
        tag: Tag,
        pattern: String,
        zsync: bool,
    },
    GithubDirect {
        owner: String,
        repo: String,
        tag: Tag,
        pattern: String,
    },
    GithubAsset {
        owner: String,
        repo: String,
        template: String,
    },
    Zsync {
        url: String,
    },
}

impl Source {
    pub fn parse(s: &str) -> Result<Self, UpdateError> {
        let fields: Vec<_> = s.split('|').collect();
        let source = match fields.as_slice() {
            ["zsync", url] => Url::parse(url)
                .ok()
                .filter(secure_url)
                .map(|_| Self::Zsync { url: (*url).into() }),
            ["github-asset", owner, repo, template]
                if valid_repo(owner, repo) && asset_template_is_valid(template) =>
            {
                Some(Self::GithubAsset {
                    owner: (*owner).into(),
                    repo: (*repo).into(),
                    template: (*template).into(),
                })
            }
            github => Self::parse_github(github),
        };
        source.ok_or_else(|| UpdateError::InvalidSource(s.into()))
    }

    fn parse_github(fields: &[&str]) -> Option<Self> {
        let (kind, owner, repo, tag, pattern) = match *fields {
            [kind @ "github", owner, repo, pattern] => (kind, owner, repo, "latest", pattern),
            [kind @ ("gh-releases-zsync" | "gh-releases-direct"), owner, repo, tag, pattern] => {
                (kind, owner, repo, tag, pattern)
            }
            _ => return None,
        };
        if !valid_repo(owner, repo) || [tag, pattern].contains(&"") {
            return None;
        }
        let (owner, repo, tag, pattern) =
            (owner.into(), repo.into(), Tag::parse(tag), pattern.into());
        Some(match kind {
            "gh-releases-direct" => Self::GithubDirect {
                owner,
                repo,
                tag,
                pattern,
            },
            _ => Self::GithubReleases {
                owner,
                repo,
                tag,
                pattern,
                zsync: kind == "gh-releases-zsync",
            },
        })
    }
}

pub(super) fn valid_repo(owner: &str, repo: &str) -> bool {
    [owner, repo].into_iter().all(|part| {
        !matches!(part, "" | "." | "..")
            && part
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    })
}

#[derive(Debug, Clone)]
pub struct GithubRepository {
    pub(super) owner: String,
    pub(super) name: String,
}

impl GithubRepository {
    /// Gets the repository from a GitHub link. Lookups always use the latest release.
    pub fn from_url(input: &str) -> Option<Self> {
        let url = Url::parse(input).ok()?;
        if (url.scheme(), url.host_str(), url.port()) != ("https", Some("github.com"), None) {
            return None;
        }
        if !secure_url(&url) {
            return None;
        }
        let mut path = url.path().trim_matches('/').split('/');
        let owner = path.next()?;
        let name = path.next()?;
        let name = match path.next() {
            None => name.strip_suffix(".git").unwrap_or(name),
            Some("releases" | "issues" | "tree") => name,
            _ => return None,
        };
        if !valid_repo(owner, name) {
            return None;
        }
        Some(Self {
            owner: owner.to_owned(),
            name: name.to_owned(),
        })
    }

    pub(super) fn same_as(&self, other: &Self) -> bool {
        self.owner.eq_ignore_ascii_case(&other.owner) && self.name.eq_ignore_ascii_case(&other.name)
    }
}

impl fmt::Display for GithubRepository {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.owner, self.name)
    }
}

pub(super) fn release_version(tag: &str) -> Option<&str> {
    let tag = tag.rsplit_once('/').map_or(tag, |(_, tail)| tail);
    let tail = match tag.rsplit_once('-') {
        Some((prefix, tail))
            if prefix.split('-').all(|word| {
                !word.is_empty() && word.bytes().all(|byte| byte.is_ascii_alphabetic())
            }) =>
        {
            tail
        }
        _ => tag,
    };
    let version = tail.strip_prefix(['v', 'V']).unwrap_or(tail);
    (version.contains('.')
        && version
            .split('.')
            .all(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit())))
    .then_some(version)
}

pub(super) fn asset_template_is_valid(template: &str) -> bool {
    let literal = template.replacen("{version}", "", 1);
    super::valid_image_filename(std::path::Path::new(template))
        && !literal.contains(['{', '}', '*', '?', '|', '/', '\\'])
        && !literal.chars().any(char::is_control)
}

pub(super) fn asset_filename(template: &str, tag: &str) -> Option<String> {
    if template.contains("{version}") {
        Some(template.replace("{version}", release_version(tag)?))
    } else {
        Some(template.to_owned())
    }
}

pub(super) fn secure_url(url: &Url) -> bool {
    if !url.username().is_empty() || url.password().is_some() {
        return false;
    }
    #[cfg(test)]
    if url.scheme() == "http" {
        return url.host_str().is_some_and(|host| {
            host.trim_matches(['[', ']'])
                .parse::<std::net::IpAddr>()
                .is_ok_and(|ip| ip.is_loopback())
        });
    }
    url.scheme() == "https"
}

impl fmt::Display for Source {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::GithubReleases {
                owner,
                repo,
                tag,
                pattern,
                zsync: true,
            } => {
                write!(f, "gh-releases-zsync|{owner}|{repo}|{tag}|{pattern}")
            }
            Self::GithubReleases {
                owner,
                repo,
                pattern,
                zsync: false,
                ..
            } => {
                write!(f, "github|{owner}|{repo}|{pattern}")
            }
            Self::GithubDirect {
                owner,
                repo,
                tag,
                pattern,
            } => {
                write!(f, "gh-releases-direct|{owner}|{repo}|{tag}|{pattern}")
            }
            Self::GithubAsset {
                owner,
                repo,
                template,
            } => {
                write!(f, "github-asset|{owner}|{repo}|{template}")
            }
            Self::Zsync { url } => write!(f, "zsync|{url}"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Support {
    Supported(Source),
    Unavailable,
    Unknown,
}

pub fn classify(app: &AppRecord) -> Support {
    if app.self_updating {
        return Support::Unavailable;
    }
    app.update_source()
        .and_then(|s| Source::parse(s).ok())
        .map_or(Support::Unknown, Support::Supported)
}

/// Match an entire asset name. Only the most recent star needs backtracking.
pub(super) fn glob(pattern: &str, name: &str) -> bool {
    let mut pattern = pattern.chars().peekable();
    let mut name = name.chars().peekable();
    let mut star = None;
    while let Some(&c) = name.peek() {
        match pattern.peek() {
            Some('*') => {
                pattern.next();
                star = Some((pattern.clone(), name.clone()));
            }
            Some(&want) if want == '?' || want == c => {
                pattern.next();
                name.next();
            }
            _ => {
                let Some((rest, retry)) = &mut star else {
                    return false;
                };
                if retry.next().is_none() {
                    return false;
                }
                pattern = rest.clone();
                name = retry.clone();
            }
        }
    }
    pattern.all(|c| c == '*')
}
