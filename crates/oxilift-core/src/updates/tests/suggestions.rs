use serde_json::json;

use super::discovery::{available, release};
use super::*;

const RELEASES: &str = "/repos/someone/demo/releases";

fn unknown_app(harness: &Harness) -> AppRecord {
    harness
        .library
        .lock()
        .unwrap()
        .update_settings(ID, |settings| {
            settings.update_source = Some("unknown".into())
        })
        .unwrap();
    harness.app()
}

#[tokio::test]
async fn suggestion_waits_between_release_requests_while_paused() {
    let server = Server::start().await;
    let host = match appimage::Arch::host() {
        appimage::Arch::X86_64 => "x86_64",
        appimage::Arch::Aarch64 => "aarch64",
        appimage::Arch::Armhf => "armhf",
        appimage::Arch::I686 => "i686",
        appimage::Arch::Other(_) => return,
    };
    let other = if host == "aarch64" {
        "x86_64"
    } else {
        "aarch64"
    };
    server.json(
        "/search/repositories?q=Demo+Tool+in%3Aname&per_page=10",
        json!({
            "items": [{"full_name": "a/empty"}, {"full_name":"a/foreign"}, {"full_name":"b/demo"}]
        }),
    );
    server.json(
        "/repos/a/foreign/releases/latest",
        release(
            "v1.0",
            &[server.asset(&format!("Demo-Tool-1.0-{other}.AppImage"), None)],
        ),
    );
    server.json(
        "/repos/b/demo/releases/latest",
        release(
            "v1.0",
            &[server.asset(&format!("Demo-Tool-1.0-{host}.AppImage"), None)],
        ),
    );
    let response = server.block_path("/repos/a/foreign/releases/latest");
    let (paused, pause) = tokio::sync::watch::channel(false);
    let client = server.client().with_suggestion_pause(pause);
    let harness = Harness::new();
    let mut app = unknown_app(&harness);
    app.name = "Demo Tool".into();
    app.arch = appimage::Arch::host();
    app.path
        .set_file_name(format!("Demo-Tool-1.0-{host}.AppImage"));
    let suggestion = tokio::spawn(async move { client.suggest_github(&app).await });
    server.wait_requests(3).await;
    paused.send_replace(true);
    response.add_permits(1);
    server.assert_no_more_requests(4).await;

    paused.send_replace(false);
    server.wait_requests(4).await;
    let suggestion = suggestion.await.unwrap().unwrap().unwrap();
    assert_eq!(
        suggestion.source().to_string(),
        format!("github-asset|b|demo|Demo-Tool-{{version}}-{host}.AppImage")
    );
}

#[tokio::test]
async fn suggests_obsidian_when_only_the_arm_filename_names_its_architecture() {
    let server = Server::start().await;
    server.json(
        "/search/repositories?q=Obsidian+in%3Aname&per_page=10",
        json!({"items": [{"full_name": "obsidianmd/obsidian-releases"}]}),
    );
    server.json(
        "/repos/obsidianmd/obsidian-releases/releases/latest",
        release(
            "v1.15.1",
            &[
                server.asset("Obsidian-1.15.1-arm64.AppImage", None),
                server.asset("Obsidian-1.15.1.AppImage", None),
            ],
        ),
    );
    server.body(
        "/assets/Obsidian-1.15.1.AppImage",
        fixture(ID, "1.15.1").bytes(),
    );
    let harness = Harness::new();
    let mut app = unknown_app(&harness);
    app.name = "Obsidian".into();
    app.arch = appimage::Arch::X86_64;
    app.path.set_file_name("Obsidian-1.0.AppImage");
    let suggestion = server.client().suggest_github(&app).await.unwrap().unwrap();
    assert_eq!(suggestion.filename, "Obsidian-1.15.1.AppImage");
    assert_eq!(
        suggestion.source().to_string(),
        "github-asset|obsidianmd|obsidian-releases|Obsidian-{version}.AppImage"
    );
    assert_eq!(server.ranges(), ["bytes=0-63"]);
    app.arch = appimage::Arch::I686;
    assert!(server
        .client()
        .suggest_github(&app)
        .await
        .unwrap()
        .is_none());
}

#[tokio::test]
async fn numbered_downloads_match_the_same_github_edition() {
    let harness = Harness::new();
    let mut app = unknown_app(&harness);
    let server = Server::start().await;
    let repo = GithubRepository::from_url("https://github.com/someone/demo").unwrap();
    let client = server.client();
    let standard = "Demo-2.0-x86_64.AppImage";
    let pro = "Demo-Pro-2.0-x86_64.AppImage";
    server.json(
        &format!("{RELEASES}/latest"),
        release(
            "v2.0",
            &[server.asset(standard, None), server.asset(pro, None)],
        ),
    );
    app.name = "Demo".into();
    app.path.set_file_name("Demo-x86_64 (1).AppImage");
    let suggestion = client.suggest_github_repository(&app, &repo).await.unwrap();
    assert_eq!(suggestion.filename, standard);

    app.path
        .set_file_name("Demo-Pro-1.0-x86_64 (1) (2).AppImage");
    let suggestion = client.suggest_github_repository(&app, &repo).await.unwrap();
    assert_eq!(suggestion.filename, pro);

    app.path
        .set_file_name("Demo-Pro-1.0-x86_64 (Beta).AppImage");
    assert!(matches!(
        client.suggest_github_repository(&app, &repo).await,
        Err(UpdateError::NoAsset(_))
    ));
}

#[tokio::test]
async fn stable_filename_matches_without_installed_version_metadata() {
    let server = Server::start().await;
    let harness = Harness::new();
    let mut app = unknown_app(&harness);
    app.version = None;
    server.json(
        "/search/repositories?q=Demo+in%3Aname&per_page=10",
        json!({"items": [{"full_name": "someone/demo"}]}),
    );
    server.json(
        &format!("{RELEASES}/latest"),
        release("v2.0", &[server.asset("Demo-Pro-x86_64.AppImage", None)]),
    );
    for filename in ["Demo-Pro-x86_64.AppImage", "Demo-Pro-x86_64 (1).AppImage"] {
        app.path.set_file_name(filename);
        let suggestion = server.client().suggest_github(&app).await.unwrap().unwrap();
        assert_eq!(suggestion.filename, "Demo-Pro-x86_64.AppImage");
    }
}

#[tokio::test]
async fn an_unmarked_asset_is_probed_before_it_is_suggested_or_offered() {
    let server = Server::start().await;
    let harness = Harness::new();
    let mut app = unknown_app(&harness);
    let installed_path = app.path.clone();
    app.path.set_file_name("Demo.AppImage");
    server.json(
        "/search/repositories?q=Demo+in%3Aname&per_page=10",
        json!({"items": [{"full_name": "someone/demo"}]}),
    );
    server.json(
        &format!("{RELEASES}/latest"),
        release(
            "v2.0",
            &[
                server.asset("Demo-2.0.AppImage", Some(&"b".repeat(64))),
                server.asset("Demo-2.0-x86_64.AppImage", None),
            ],
        ),
    );
    let client = server.client();
    assert!(matches!(
        client.suggest_github(&app).await,
        Err(UpdateError::Http(error)) if error.status() == Some(reqwest::StatusCode::NOT_FOUND)
    ));

    let mut arm_image = fixture(ID, "2.0").bytes();
    arm_image[18..20].copy_from_slice(&183u16.to_le_bytes());
    server.body("/assets/Demo-2.0.AppImage", arm_image.clone());
    let suggestion = client.suggest_github(&app).await.unwrap().unwrap();
    assert_eq!(suggestion.filename, "Demo-2.0-x86_64.AppImage");
    server.body("/assets/Demo-2.0.AppImage", fixture(ID, "2.0").bytes());
    assert!(client.suggest_github(&app).await.unwrap().is_none());

    server.body("/assets/Demo-2.0.AppImage", arm_image.clone());
    server.body("/assets/Demo.AppImage", arm_image);
    // The exact filename ranks first, but its ELF rules it out.
    server.json(
        &format!("{RELEASES}/latest"),
        release(
            "v2.0",
            &[
                server.asset("Demo.AppImage", None),
                server.asset("Demo-2.0-x86_64.AppImage", None),
            ],
        ),
    );
    assert_eq!(
        client.suggest_github(&app).await.unwrap().unwrap().filename,
        "Demo-2.0-x86_64.AppImage"
    );

    server.json(
        &format!("{RELEASES}/latest"),
        release(
            "v2.0",
            &[server.asset("Demo-2.0.AppImage", Some(&"b".repeat(64)))],
        ),
    );
    app.path = installed_path;
    app.settings.update_source = Some("github-asset|someone|demo|Demo-{version}.AppImage".into());
    assert!(matches!(
        client.check(&app).await,
        Err(UpdateError::WrongArchitecture {
            expected: appimage::Arch::X86_64,
            actual: appimage::Arch::Aarch64,
        })
    ));
}

#[tokio::test]
async fn digest_match_beats_name_and_tracks_only_that_edition() {
    let harness = Harness::new();
    let app = unknown_app(&harness);
    let server = Server::start().await;
    server.json(
        "/search/repositories?q=Demo+in%3Aname&per_page=10",
        json!({"items": [{"full_name": "other/demo"}, {"full_name":"someone/demo"}]}),
    );
    server.json(
        "/repos/other/demo/releases/latest",
        release("v2.0", &[server.asset("Demo-2.0-x86_64.AppImage", None)]),
    );
    let latest = format!("{RELEASES}/latest");
    server.json(
        &latest,
        release(
            "v2.0",
            &[
                server.asset("Demo-2.0-x86_64.AppImage", None),
                server.asset("Demo-2.0-edition-x86_64.AppImage", Some(&app.sha256)),
            ],
        ),
    );
    let client = server.client();
    let suggestion = client.suggest_github(&app).await.unwrap().unwrap();
    assert_eq!(suggestion.filename, "Demo-2.0-edition-x86_64.AppImage");
    let mut replacement = app.clone();
    replacement.sha256 = "new".into();
    assert!(!suggestion.applies_to(&replacement));
    let mut renamed = app.clone();
    renamed.path.set_file_name("Another-edition.AppImage");
    assert!(!suggestion.applies_to(&renamed));
    let bytes = std::fs::read(&app.path).unwrap();
    std::fs::write(&app.path, b"changed").unwrap();
    assert!(matches!(
        suggestion.accept(&mut harness.library.lock().unwrap()),
        Err(UpdateError::AppChanged(_))
    ));
    assert_eq!(harness.app().update_source(), Some("unknown"));
    std::fs::write(&app.path, bytes).unwrap();
    suggestion
        .accept(&mut harness.library.lock().unwrap())
        .unwrap();

    let app = harness.app();
    assert_eq!(
        app.update_source(),
        Some("github-asset|someone|demo|Demo-{version}-edition-x86_64.AppImage"),
    );
    server.json(
        &latest,
        release(
            "v3.0",
            &[
                server.asset("Demo-3.0-x86_64.AppImage", None),
                server.asset("Demo-3.0-edition-x86_64.AppImage", Some(&"b".repeat(64))),
            ],
        ),
    );
    let found = available(client.check(&app).await.unwrap());
    assert_eq!(
        found.filename.as_deref(),
        Some("Demo-3.0-edition-x86_64.AppImage")
    );
}

#[tokio::test]
async fn generic_filenames_need_product_evidence_or_an_identical_digest() {
    let server = Server::start().await;
    let harness = Harness::new();
    let mut app = unknown_app(&harness);
    server.json(
        "/search/repositories?q=Demo+in%3Aname&per_page=10",
        json!({"items": [{"full_name": "someone/demo-launcher"}]}),
    );
    let latest = "/repos/someone/demo-launcher/releases/latest";
    let client = server.client();
    for (installed, filename) in [
        ("Linux-x86_64.AppImage", "Linux-x86_64.AppImage"),
        ("Linux-v1.0-x86_64.AppImage", "Linux-v2.0-x86_64.AppImage"),
    ] {
        app.path.set_file_name(installed);
        server.json(
            latest,
            release("v2.0", &[server.asset(filename, Some(&"b".repeat(64)))]),
        );
        assert!(
            client.suggest_github(&app).await.unwrap().is_none(),
            "{filename}"
        );

        server.json(
            latest,
            release("v2.0", &[server.asset(filename, Some(&app.sha256))]),
        );
        assert_eq!(
            client.suggest_github(&app).await.unwrap().unwrap().filename,
            filename
        );
    }
}

#[tokio::test]
async fn digit_product_names_require_an_exact_filename_or_digest() {
    let server = Server::start().await;
    let harness = Harness::new();
    let mut app = unknown_app(&harness);
    app.name = "86Box".into();
    app.arch = appimage::Arch::X86_64;
    app.path.set_file_name("86Box.AppImage");
    let repo = GithubRepository::from_url("https://github.com/86Box/86Box").unwrap();
    let latest = "/repos/86Box/86Box/releases/latest";
    let filename = "86Box-x86_64.AppImage";
    let client = server.client();
    server.json(
        latest,
        release("v5.0", &[server.asset(filename, Some(&"b".repeat(64)))]),
    );
    assert!(matches!(
        client.suggest_github_repository(&app, &repo).await,
        Err(UpdateError::NoAsset(_))
    ));

    app.path.set_file_name(filename);
    let suggestion = client.suggest_github_repository(&app, &repo).await.unwrap();
    assert_eq!(
        suggestion.source().to_string(),
        "github-asset|86Box|86Box|86Box-x86_64.AppImage"
    );

    app.path.set_file_name("Copy.AppImage");
    server.json(
        latest,
        release("v5.0", &[server.asset(filename, Some(&app.sha256))]),
    );
    let suggestion = client.suggest_github_repository(&app, &repo).await.unwrap();
    assert_eq!(suggestion.filename, filename);
}

#[tokio::test]
async fn equally_plausible_editions_leave_source_selection_to_the_user() {
    let server = Server::start().await;
    let harness = Harness::new();
    let mut app = unknown_app(&harness);
    app.path.set_file_name("Demo.AppImage");
    server.json(
        "/search/repositories?q=Demo+in%3Aname&per_page=10",
        json!({"items": [{"full_name": "someone/demo"}]}),
    );
    server.json(
        &format!("{RELEASES}/latest"),
        release(
            "v2.0",
            &[
                server.asset("Demo-2.0-edition-a-x86_64.AppImage", None),
                server.asset("Demo-2.0-edition-b-x86_64.AppImage", None),
            ],
        ),
    );
    assert!(server
        .client()
        .suggest_github(&app)
        .await
        .unwrap()
        .is_none());
    app.path.set_file_name("Demo-edition-b.AppImage");
    server.json(
        &format!("{RELEASES}/latest"),
        release(
            "v2.0",
            &[server.asset("Demo-2.0-edition-a-x86_64.AppImage", None)],
        ),
    );
    assert!(server
        .client()
        .suggest_github(&app)
        .await
        .unwrap()
        .is_none());
    app.path.set_file_name("Demo+.AppImage");
    server.json(
        &format!("{RELEASES}/latest"),
        release("v2.0", &[server.asset("Demo-2.0-x86_64.AppImage", None)]),
    );
    assert!(server
        .client()
        .suggest_github(&app)
        .await
        .unwrap()
        .is_none());
}

#[tokio::test]
async fn portable_app_name_and_prefixed_release_tags_can_find_audacity() {
    let harness = Harness::new();
    let mut app = unknown_app(&harness);
    app.name = "Audacity 4 Portable".into();
    let installed_path = app.path.clone();
    app.path
        .set_file_name("audacity-linux-4.0.1-x86_64.AppImage");
    std::fs::rename(installed_path, &app.path).unwrap();
    let server = Server::start().await;
    server.json(
        "/search/repositories?q=Audacity+4+Portable+in%3Aname&per_page=10",
        json!({"items": []}),
    );
    server.json(
        "/search/repositories?q=Audacity+in%3Aname&per_page=10",
        json!({"items": [{"full_name": "audacity/audacity"}]}),
    );
    let latest = "/repos/audacity/audacity/releases/latest";
    server.json(
        latest,
        release(
            "Audacity-4.0.2",
            &[server.asset(
                "audacity-linux-4.0.2-x86_64.AppImage",
                Some(&"b".repeat(64)),
            )],
        ),
    );
    let client = server.client();
    let suggestion = client.suggest_github(&app).await.unwrap().unwrap();
    assert_eq!(
        suggestion.source().to_string(),
        "github-asset|audacity|audacity|audacity-linux-{version}-x86_64.AppImage"
    );
    app.settings.update_source = Some(suggestion.source().to_string());
    let update = available(client.check(&app).await.unwrap());
    assert_eq!(
        update.filename.as_deref(),
        Some("audacity-linux-4.0.2-x86_64.AppImage")
    );
    assert_eq!(update.new_version.as_deref(), Some("4.0.2"));
    server.json(
        latest,
        release(
            "Audacity-4.0.2",
            &[server.asset("audacity-linux-4.0.2-x86_64.AppImage", None)],
        ),
    );
    for version in ["4.0.2", "Audacity-4.0.2"] {
        app.version = Some(version.into());
        assert!(
            matches!(client.check(&app).await, Ok(CheckOutcome::UpToDate)),
            "{version}"
        );
    }
}

#[tokio::test]
async fn the_filename_can_supply_a_shorter_search_for_trilium_notes() {
    let harness = Harness::new();
    let mut app = unknown_app(&harness);
    app.name = "Trilium Notes".into();
    app.path
        .set_file_name("TriliumNotes-v0.107.0-linux-x64.AppImage");
    let server = Server::start().await;
    server.json(
        "/search/repositories?q=Trilium+Notes+in%3Aname&per_page=10",
        json!({"items": [{"full_name": "a/trilium-notes-theme"}]}),
    );
    server.json(
        "/search/repositories?q=Trilium+in%3Aname&per_page=10",
        json!({"items": [
            {"full_name": "a/trilium-notes-theme"},
            {"full_name": "TriliumNext/Trilium"}
        ]}),
    );
    server.json(
        "/repos/TriliumNext/Trilium/releases/latest",
        release(
            "v0.108.0",
            &[
                server.asset("TriliumNotes-v0.108.0-linux-arm64.AppImage", None),
                server.asset("TriliumNotes-v0.108.0-linux-x64.AppImage", None),
            ],
        ),
    );
    let suggestion = server.client().suggest_github(&app).await.unwrap().unwrap();
    assert_eq!(
        suggestion.source().to_string(),
        "github-asset|TriliumNext|Trilium|TriliumNotes-v{version}-linux-x64.AppImage"
    );
}

#[tokio::test]
async fn a_proven_architecture_mismatch_allows_the_shorter_search() {
    let harness = Harness::new();
    let mut app = unknown_app(&harness);
    app.name = "Demo Tool".into();
    app.arch = appimage::Arch::X86_64;
    app.path.set_file_name("Demo-Tool-1.0.AppImage");
    let server = Server::start().await;
    for (query, repo, version) in [
        ("Demo+Tool", "other/demo-tool", "2.0"),
        ("Demo", "someone/demo", "3.0"),
    ] {
        server.json(
            &format!("/search/repositories?q={query}+in%3Aname&per_page=10"),
            json!({"items": [{"full_name": repo}]}),
        );
        server.json(
            &format!("/repos/{repo}/releases/latest"),
            release(
                &format!("v{version}"),
                &[server.asset(&format!("Demo-Tool-{version}.AppImage"), None)],
            ),
        );
    }
    let mut arm_image = fixture(ID, "2.0").bytes();
    arm_image[18..20].copy_from_slice(&183u16.to_le_bytes());
    server.body("/assets/Demo-Tool-2.0.AppImage", arm_image);
    server.body("/assets/Demo-Tool-3.0.AppImage", fixture(ID, "3.0").bytes());
    let suggestion = server.client().suggest_github(&app).await.unwrap().unwrap();
    assert_eq!(suggestion.filename, "Demo-Tool-3.0.AppImage");
}

fn repository_metainfo(desktop_id: &str) -> Vec<u8> {
    Fixture::app(ID, "Demo", "1.0")
            .file(
                "usr/share/metainfo/org.example.Addon.metainfo.xml",
                br#"<component type="addon">
                    <id>org.example.Addon</id><url type="vcs-browser">https://github.com/wrong/demo</url>
                </component>"#,
            )
            .file(
                "usr/share/metainfo/org.example.Demo.metainfo.xml",
                format!(
                    r#"<component type="desktop-application">
                    <id>org.example.Demo</id>
                    <launchable type="desktop-id">{desktop_id}</launchable>
                    <url type="vcs-browser">https://github.com/someone/demo</url>
                    <url type="bugtracker">https://github.com/Someone/Demo/issues</url>
                    </component>"#
                )
                .as_bytes(),
            )
        .bytes()
}

#[tokio::test]
async fn finds_a_repository_linked_to_the_installed_desktop_entry() {
    let harness = Harness::empty();
    harness.install_named(
        "Demo-1.0-x86_64.AppImage",
        &repository_metainfo(&format!("{ID}.desktop")),
    );
    let server = Server::start().await;
    server.json(
        &format!("{RELEASES}/latest"),
        release("v2.0", &[server.asset("Demo-2.0-x86_64.AppImage", None)]),
    );
    let app = harness.app();
    let suggestion = server.client().suggest_github(&app).await.unwrap().unwrap();
    assert_eq!(suggestion.repo, "demo");
    server.wait_requests(1).await;
    server.assert_no_more_requests(2).await;

    server.json(
        "/search/repositories?q=Demo+in%3Aname&per_page=10",
        json!({"items": []}),
    );
    let another = Harness::empty();
    another.install_named(
        "Demo-1.0-x86_64.AppImage",
        &repository_metainfo("org.example.Other.desktop"),
    );
    // Neither the unrelated desktop's link nor the addon is followed.
    assert!(server
        .client()
        .suggest_github(&another.app())
        .await
        .unwrap()
        .is_none());
    // A different installation cannot lend its linked source to the stored digest.
    std::fs::write(&another.app().path, std::fs::read(&app.path).unwrap()).unwrap();
    assert!(server
        .client()
        .suggest_github(&another.app())
        .await
        .unwrap()
        .is_none());
    server.assert_no_more_requests(4).await;
}

#[tokio::test]
async fn searches_by_name_when_the_metainfo_repository_is_gone() {
    let harness = Harness::empty();
    harness.install_named(
        "Demo-1.0-x86_64.AppImage",
        &repository_metainfo(&format!("{ID}.desktop")),
    );
    let server = Server::start().await;
    server.reply(&format!("{RELEASES}/latest"), super::server::Reply::gone());
    server.json(
        "/search/repositories?q=Demo+in%3Aname&per_page=10",
        json!({"items": [{"full_name": "other/demo"}]}),
    );
    server.json(
        "/repos/other/demo/releases/latest",
        release("v2.0", &[server.asset("Demo-2.0-x86_64.AppImage", None)]),
    );
    let suggestion = server
        .client()
        .suggest_github(&harness.app())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(suggestion.owner, "other");
}

#[tokio::test]
async fn uses_an_explicit_github_link_without_searching_other_repositories() {
    let harness = Harness::empty();
    harness.install_named("Demo-1.0-x86_64.AppImage", &fixture(ID, "1.0").bytes());
    let app = harness.app();
    let server = Server::start().await;
    let repo =
        GithubRepository::from_url("https://github.com/someone/demo/releases/tag/v1.0").unwrap();
    let clone_link = GithubRepository::from_url("https://github.com/someone/demo.git").unwrap();
    assert!(clone_link.same_as(&repo));
    server.json(
        &format!("{RELEASES}/latest"),
        release(
            "releases/linux/v2.0",
            &[server.asset("Demo-2.0-x86_64.AppImage", None)],
        ),
    );
    let client = server.client();
    let suggestion = client.suggest_github_repository(&app, &repo).await.unwrap();
    suggestion
        .accept(&mut harness.library.lock().unwrap())
        .unwrap();
    assert_eq!(
        harness.app().update_source(),
        Some("github-asset|someone|demo|Demo-{version}-x86_64.AppImage")
    );
    server.assert_no_more_requests(2).await;
    let update = available(client.check(&harness.app()).await.unwrap());
    assert_eq!(update.filename.as_deref(), Some("Demo-2.0-x86_64.AppImage"));
    assert_eq!(update.new_version.as_deref(), Some("2.0"));

    for bad_link in [
        "http://github.com/someone/demo",
        "https://github.com.example/someone/demo",
        "https://github.com@elsewhere.example/someone/demo",
        "https://someone@github.com/someone/demo",
        "https://github.com:1234/someone/demo",
        "https://github.com/someone/demo%2fother",
    ] {
        assert!(GithubRepository::from_url(bad_link).is_none(), "{bad_link}");
    }
}
