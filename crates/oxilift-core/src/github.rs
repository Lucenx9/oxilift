//! GitHub repository names shared by package inspection and update sources.

pub(crate) fn valid_repo(owner: &str, repo: &str) -> bool {
    [owner, repo].into_iter().all(|part| {
        !matches!(part, "" | "." | "..")
            && part
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    })
}

/// Extract an owner/repo pair from a repository root URL. The update client
/// sends only the validated pair to its GitHub API endpoint.
pub(crate) fn repository_url(url: &str) -> Option<&str> {
    const ROOT: &str = "https://github.com/";
    let (root, path) = url.trim().split_at_checked(ROOT.len())?;
    if !root.eq_ignore_ascii_case(ROOT) {
        return None;
    }
    let path = path.strip_suffix('/').unwrap_or(path);
    let (owner, repo) = path.split_once('/')?;
    valid_repo(owner, repo).then_some(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_a_github_repository_root_is_a_hint() {
        assert_eq!(
            repository_url("HTTPS://GITHUB.COM/Acme/tool/"),
            Some("Acme/tool")
        );
        for url in [
            "http://github.com/a/b",
            "https://github.com.example/a/b",
            "https://user@github.com/a/b",
            "https://github.com/a/b/issues",
            "https://github.com/a/../b",
            "https://github.com/a/b?token=abc",
        ] {
            assert_eq!(repository_url(url), None, "{url}");
        }
    }
}
