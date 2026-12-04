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
    Zsync {
        url: String,
    },
}

impl Source {
    pub fn parse(s: &str) -> Result<Self, UpdateError> {
        let fields: Vec<_> = s.split('|').collect();
        match fields.as_slice() {
            ["github", owner, repo, pattern] if valid_repo(owner, repo) && !pattern.is_empty() => {
                Ok(Self::GithubReleases {
                    owner: (*owner).into(),
                    repo: (*repo).into(),
                    tag: Tag::Latest,
                    pattern: (*pattern).into(),
                    zsync: false,
                })
            }
            ["gh-releases-zsync", owner, repo, tag, pattern]
                if valid_repo(owner, repo) && !tag.is_empty() && !pattern.is_empty() =>
            {
                Ok(Self::GithubReleases {
                    owner: (*owner).into(),
                    repo: (*repo).into(),
                    tag: Tag::parse(tag),
                    pattern: (*pattern).into(),
                    zsync: true,
                })
            }
            ["gh-releases-direct", owner, repo, tag, pattern]
                if valid_repo(owner, repo) && !tag.is_empty() && !pattern.is_empty() =>
            {
                Ok(Self::GithubDirect {
                    owner: (*owner).into(),
                    repo: (*repo).into(),
                    tag: Tag::parse(tag),
                    pattern: (*pattern).into(),
                })
            }
            ["zsync", url] if Url::parse(url).is_ok_and(|url| secure_url(&url)) => {
                Ok(Self::Zsync { url: (*url).into() })
            }
            _ => Err(UpdateError::InvalidSource(s.into())),
        }
    }
}

fn valid_repo(owner: &str, repo: &str) -> bool {
    [owner, repo].into_iter().all(|part| {
        !matches!(part, "" | "." | "..")
            && part
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    })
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
