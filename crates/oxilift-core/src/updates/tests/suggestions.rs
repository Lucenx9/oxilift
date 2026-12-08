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
async fn stable_filename_matches_without_installed_version_metadata() {
    let server = Server::start().await;
    let harness = Harness::new();
    let mut app = unknown_app(&harness);
    app.path.set_file_name("Demo-Pro-x86_64.AppImage");
    app.version = None;
    server.json(
        "/search/repositories?q=Demo+in%3Aname&per_page=10",
        json!({"items": [{"full_name": "someone/demo"}]}),
    );
    server.json(
        &format!("{RELEASES}/latest"),
        release("v2.0", &[server.asset("Demo-Pro-x86_64.AppImage", None)]),
    );
    let suggestion = server.client().suggest_github(&app).await.unwrap().unwrap();
    assert_eq!(suggestion.filename, "Demo-Pro-x86_64.AppImage");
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
    let filename = "Linux-x86_64.AppImage";
    app.path.set_file_name(filename);
    server.json(
        "/search/repositories?q=Demo+in%3Aname&per_page=10",
        json!({"items": [{"full_name": "someone/demo-launcher"}]}),
    );
    let latest = "/repos/someone/demo-launcher/releases/latest";
    server.json(
        latest,
        release("v2.0", &[server.asset(filename, Some(&"b".repeat(64)))]),
    );
    let client = server.client();
    assert!(client.suggest_github(&app).await.unwrap().is_none());

    server.json(
        latest,
        release("v2.0", &[server.asset(filename, Some(&app.sha256))]),
    );
    assert_eq!(
        client.suggest_github(&app).await.unwrap().unwrap().filename,
        filename
    );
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
