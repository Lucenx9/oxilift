use super::*;

fn app_with_vcs(env: &Env, file: &str, version: &str, vcs_browser: Option<&str>) -> AppImageInfo {
    let path = env.downloads.join(file);
    let mut fx =
        Fixture::app("org.example.Notes", "Notes", version).file("pad", version.as_bytes());
    if let Some(url) = vcs_browser {
        let xml = format!(
            r#"<component type="desktop-application">
                <id>org.example.Notes</id>
                <launchable type="desktop-id">org.example.Notes.desktop</launchable>
                <url type="vcs-browser">{url}</url>
            </component>"#
        );
        fx = fx.file(
            "usr/share/metainfo/org.example.Notes.metainfo.xml",
            xml.as_bytes(),
        );
    }
    fx.write_to(&path).unwrap();
    appimage::inspect(&path).unwrap()
}

#[test]
fn a_repository_hint_follows_the_installed_image_through_rollback() {
    let env = env();
    let mut lib = Library::open(env.paths.clone()).unwrap();
    let old = app_with_vcs(
        &env,
        "Notes-1.0.AppImage",
        "1.0",
        Some("https://github.com/example/notes"),
    );
    let record = lib.install(&old, &InstallOptions::default()).unwrap();
    assert_eq!(record.github_repo_hint.as_deref(), Some("example/notes"));
    assert_eq!(record.update_source(), None);
    let new = app_with_vcs(&env, "Notes-2.0.AppImage", "2.0", None);
    let record = lib.install(&new, &InstallOptions::default()).unwrap();
    assert_eq!(record.github_repo_hint, None);
    lib.rollback(&old.app_id, &old.sha256, 1).unwrap();
    let reopened = Library::open(env.paths).unwrap();
    assert_eq!(
        reopened
            .get(&old.app_id)
            .unwrap()
            .github_repo_hint
            .as_deref(),
        Some("example/notes")
    );
}
