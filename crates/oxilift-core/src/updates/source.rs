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
    Codeberg {
        owner: String,
        repo: String,
        pattern: String,
    },
    GitLab {
        project: String,
        pattern: String,
    },
    Https {
        url: Url,
        checksum_url: Option<Url>,
    },
    Zsync {
        url: String,
    },
}

impl Source {
    pub fn parse(s: &str) -> Result<Self, UpdateError> {
        let fields: Vec<_> = s.split('|').collect();
        Self::parse_github(&fields)
            .or_else(|| Self::parse_forge(&fields))
            .or_else(|| Self::parse_url(&fields))
            .ok_or_else(|| UpdateError::InvalidSource(s.into()))
    }

    fn parse_forge(fields: &[&str]) -> Option<Self> {
        match *fields {
            ["codeberg", owner, repo, pattern]
                if valid_repo(owner, repo) && !pattern.trim().is_empty() =>
            {
                Some(Self::Codeberg {
                    owner: owner.into(),
                    repo: repo.into(),
                    pattern: pattern.into(),
                })
            }
            ["gitlab", project, pattern]
                if valid_project(project) && !pattern.trim().is_empty() =>
            {
                Some(Self::GitLab {
                    project: project.into(),
                    pattern: pattern.into(),
                })
            }
            _ => None,
        }
    }

    fn parse_url(fields: &[&str]) -> Option<Self> {
        match *fields {
            ["zsync", url] => parse_secure_url(url).map(|_| Self::Zsync { url: url.into() }),
            ["https", url, ref checksum @ ..] => {
                let checksum_url = match checksum {
                    [] => None,
                    [url] => Some(parse_secure_url(url)?),
                    _ => return None,
                };
                Some(Self::Https {
                    url: parse_secure_url(url)?,
                    checksum_url,
                })
            }
            [url] => Self::parse_bare_https(url),
            _ => None,
        }
    }

    fn parse_bare_https(url: &str) -> Option<Self> {
        let url = parse_secure_url(url).filter(|url| url.scheme() == "https")?;
        let mut path = url.path_segments()?;
        let name = path.next_back()?;
        if !super::valid_image_filename(std::path::Path::new(name)) {
            return None;
        }
        if GithubRepository::from_parsed_url(&url).is_some() {
            match (path.nth(2), path.next(), path.next()) {
                (Some("releases"), Some("download"), Some(_))
                | (Some("releases"), Some("latest"), Some("download")) => {}
                _ => return None,
            }
        }
        Some(Self::Https {
            url,
            checksum_url: None,
        })
    }

    fn parse_github(fields: &[&str]) -> Option<Self> {
        let (kind, owner, repo, tag, pattern) = match *fields {
            ["github-asset", owner, repo, template]
                if valid_repo(owner, repo) && asset_template_is_valid(template) =>
            {
                return Some(Self::GithubAsset {
                    owner: owner.into(),
                    repo: repo.into(),
                    template: template.into(),
                });
            }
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
    valid_repo_part(owner) && valid_repo_part(repo)
}

fn valid_project(project: &str) -> bool {
    project.contains('/') && project.split('/').all(valid_repo_part)
}

fn valid_repo_part(part: &str) -> bool {
    !matches!(part, "" | "." | "..")
        && part
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

#[derive(Debug, Clone)]
pub struct GithubRepository {
    pub(super) owner: String,
    pub(super) name: String,
}

impl GithubRepository {
    /// Gets the repository from a GitHub link. Lookups always use the latest release.
    pub fn from_url(input: &str) -> Option<Self> {
        Self::from_parsed_url(&Url::parse(input).ok()?)
    }

    fn from_parsed_url(url: &Url) -> Option<Self> {
        if (url.scheme(), url.host_str(), url.port()) != ("https", Some("github.com"), None) {
            return None;
        }
        if !secure_url(url) {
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

fn parse_secure_url(url: &str) -> Option<Url> {
    Url::parse(url).ok().filter(secure_url)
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
            Self::Codeberg {
                owner,
                repo,
                pattern,
            } => {
                write!(f, "codeberg|{owner}|{repo}|{pattern}")
            }
            Self::GitLab { project, pattern } => write!(f, "gitlab|{project}|{pattern}"),
            Self::Https { url, checksum_url } => {
                write!(f, "https|{url}")?;
                if let Some(checksum_url) = checksum_url {
                    write!(f, "|{checksum_url}")?;
                }
                Ok(())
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
