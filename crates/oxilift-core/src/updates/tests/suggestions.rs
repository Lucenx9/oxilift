use serde_json::json;

use super::discovery::{available, release};
use super::*;

#[tokio::test]
async fn suggests_the_right_product_and_installed_architecture() {
    let server = Server::start().await;
    let mut app = Harness::new().app();
    app.name = "Demo Tool".into();
    app.arch = appimage::Arch::Aarch64;
    server.json(
        "/search/repositories?q=Demo+Tool+in%3Aname&per_page=10",
        json!({
            "items": [{"full_name": "a/empty"}, {"full_name":"a/foreign"}, {"full_name":"b/demo"}]
        }),
    );
    server.json(
        "/repos/a/foreign/releases/latest",
        release("v1", &[server.asset("Demo-Tool-x86_64.AppImage", None)]),
    );
    server.json(
        "/repos/b/demo/releases/latest",
        release("v1", &[server.asset("Demo-Tool-arm64.AppImage", None)]),
    );
    let response = server.block_path("/repos/a/foreign/releases/latest");
    let (paused, pause) = tokio::sync::watch::channel(false);
    let client = server.client().with_suggestion_pause(pause);
    let suggestion = tokio::spawn(async move { client.suggest_github(&app).await });
    server.wait_requests(3).await;
    paused.send_replace(true);
    response.add_permits(1);
    server.assert_no_more_requests(4).await;

    paused.send_replace(false);
    server.wait_requests(4).await;
    let candidates = suggestion.await.unwrap().unwrap().assets;
    assert_eq!(candidates.len(), 1);
    assert_eq!(
        candidates[0].source().to_string(),
        "github-asset|b|demo|Demo-Tool-arm64.AppImage"
    );
}

#[tokio::test]
async fn obsidian_suggestion_tracks_the_unmarked_asset_across_versions() {
    let server = Server::start().await;
    let h = Harness::new();
    let mut app = h.app();
    app.name = "Obsidian".into();
    app.arch = appimage::Arch::X86_64;
    app.github_repo_hint = Some("obsidianmd/obsidian-releases".into());
    let latest = "/repos/obsidianmd/obsidian-releases/releases/latest";
    server.json(
        latest,
        release(
            "v1.15.1",
            &[
                server.asset("Obsidian-1.15.1-arm64.AppImage", None),
                server.asset("Obsidian-1.15.1.AppImage", Some(&app.sha256)),
            ],
        ),
    );
    let client = server.client();
    let assets = client.suggest_github(&app).await.unwrap().assets;
    assert_eq!(server.requests(), [latest]);
    assert_eq!(assets.len(), 1);
    assert_eq!(assets[0].filename, "Obsidian-1.15.1.AppImage");
    let source = assets[0].source();
    assert_eq!(Source::parse(&source.to_string()).unwrap(), source);
    app.settings.update_source = Some(source.to_string());
    server.json(
        latest,
        release(
            "v1.16.0",
            &[
                server.asset("Obsidian-1.16.0-lite-x86_64.AppImage", None),
                server.asset("Obsidian-1.16.0-arm64.AppImage", None),
                server.asset("Obsidian-1.16.0.AppImage", None),
            ],
        ),
    );
    let update = available(client.check(&app).await.unwrap());
    assert_eq!(update.filename.as_deref(), Some("Obsidian-1.16.0.AppImage"));
}

#[tokio::test]
async fn fallback_offers_distinct_editions_and_excludes_unrelated_tools() {
    let server = Server::start().await;
    let h = Harness::new();
    let mut app = h.app();
    app.name = "Studio".into();
    app.arch = appimage::Arch::X86_64;
    app.github_repo_hint = Some("someone/source-only".into());
    server.json(
        "/search/repositories?q=Studio+in%3Aname&per_page=10",
        json!({"items":[{"full_name":"someone/source-only"},{"full_name":"someone/studio"}]}),
    );
    server.json(
        "/repos/someone/studio/releases/latest",
        release(
            "v2.0",
            &[
                server.asset("NotStudio-2.0-x86_64.AppImage", None),
                server.asset("Studio-2.0-basic.AppImage", None),
                server.asset("Studio-2.0-pro.AppImage", None),
            ],
        ),
    );
    let assets = server.client().suggest_github(&app).await.unwrap().assets;
    assert_eq!(
        assets
            .iter()
            .map(|a| a.template.as_str())
            .collect::<Vec<_>>(),
        [
            "Studio-{version}-basic.AppImage",
            "Studio-{version}-pro.AppImage"
        ]
    );
    assert_eq!(server.requests().len(), 3);
}

#[tokio::test]
async fn a_later_digest_match_outranks_a_named_fork() {
    let server = Server::start().await;
    let mut app = Harness::new().app();
    app.name = "Sketch".into();
    server.json(
        "/search/repositories?q=Sketch+in%3Aname&per_page=10",
        json!({"items":[{"full_name":"fork/sketch"},{"full_name":"publisher/sketch"}]}),
    );
    for (owner, digest) in [("fork", None), ("publisher", Some(app.sha256.as_str()))] {
        server.json(
            &format!("/repos/{owner}/sketch/releases/latest"),
            release("v1.0", &[server.asset("Sketch-1.0.AppImage", digest)]),
        );
    }
    let suggestions = server.client().suggest_github(&app).await.unwrap().assets;
    assert_eq!(suggestions.len(), 1);
    assert_eq!(suggestions[0].owner, "publisher");
}

#[tokio::test]
async fn incomplete_lookups_keep_all_matching_repositories_and_retry() {
    let server = Server::start().await;
    let mut app = Harness::new().app();
    app.name = "Sketch".into();
    app.arch = appimage::Arch::X86_64;
    app.github_repo_hint = Some("upstream/code".into());
    server.body(
        "/repos/upstream/code/releases/latest",
        b"unreadable".to_vec(),
    );
    let search = "/search/repositories?q=Sketch+in%3Aname&per_page=10";
    server.json(search, json!({"items":[{"full_name":"mirror/sketch"},{"full_name":"broken/sketch"},{"full_name":"official/sketch"}]}));
    server.body(
        "/repos/broken/sketch/releases/latest",
        b"unreadable".to_vec(),
    );
    for owner in ["mirror", "official"] {
        server.json(
            &format!("/repos/{owner}/sketch/releases/latest"),
            release(
                "v1.2",
                &[
                    server.asset("Sketch-1.2.0.AppImage", Some(&app.sha256)),
                    server.asset("Sketch-1.2-x86_64-1.2.AppImage", Some(&app.sha256)),
                    server.asset("Sketch-1.2.AppImage", Some(&app.sha256)),
                ],
            ),
        );
    }
    let result = server.client().suggest_github(&app).await.unwrap();
    assert!(result.incomplete);
    assert_eq!(
        result
            .assets
            .iter()
            .map(|a| (a.owner.as_str(), a.filename.as_str()))
            .collect::<Vec<_>>(),
        [
            ("mirror", "Sketch-1.2.AppImage"),
            ("official", "Sketch-1.2.AppImage")
        ]
    );
    for repo in ["upstream/code", "broken/sketch"] {
        server.json(
            &format!("/repos/{repo}/releases/latest"),
            release("v1.2", &[]),
        );
    }
    let retry = server.client().suggest_github(&app).await.unwrap();
    assert!(!retry.incomplete);
    assert_eq!(retry.assets, result.assets);
}

#[test]
fn accepting_a_suggestion_rechecks_the_file_on_disk() {
    let h = Harness::new();
    let app = h.app();
    let installed = InstalledIdentity::from_record(&app);
    let mut library = h.library.lock().unwrap();
    let source = "github-asset|someone|demo|Demo-{version}.AppImage";
    std::fs::write(&app.path, b"other").unwrap();
    assert!(library
        .accept_suggested_source(&app.id, &installed, source.into())
        .is_err());
    std::fs::remove_file(&app.path).unwrap();
    assert!(library
        .accept_suggested_source(&app.id, &installed, source.into())
        .is_err());
    assert_eq!(library.get(&app.id).unwrap().settings, app.settings);
}
