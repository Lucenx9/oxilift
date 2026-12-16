use serde_json::json;
use sha2::{Digest, Sha256};

use super::*;

#[test]
fn configured_sources_round_trip_and_reject_invalid_inputs() {
    for input in [
        "codeberg|someone|demo|Demo-*.AppImage",
        "gitlab|group/subgroup/demo|Demo-*.AppImage",
        "https|https://example.test/download",
        "https|https://example.test/download|https://example.test/download.sha256",
    ] {
        let source = Source::parse(input).unwrap();
        assert_eq!(source.to_string(), input);
        assert_eq!(Source::parse(&source.to_string()).unwrap(), source);
    }

    for input in [
        "codeberg|a|b|",
        "gitlab|group/../demo|*.AppImage",
        "gitlab|group%2Fdemo|*.AppImage",
        "https|http://example.test/Demo.AppImage",
        "https|https://user:password@example.test/Demo.AppImage",
        "https|https://example.test/download|file:///tmp/download.sha256",
        "https://example.test/download",
    ] {
        assert!(
            matches!(Source::parse(input), Err(UpdateError::InvalidSource(_))),
            "{input}"
        );
    }
}

#[test]
fn github_links_require_an_explicit_direct_download_source() {
    let download = "https://example.test/Demo.AppImage?edition=main";
    assert_eq!(
        Source::parse(download).unwrap(),
        Source::parse(&format!("https|{download}")).unwrap(),
    );
    for link in [
        "https://github.com/owner/demo.AppImage",
        "https://github.com/owner/demo/releases/tag/v2.AppImage",
        "https://github.com/owner/demo/releases/download/v2/Demo.AppImage",
        "https://github.com/owner/demo/releases/latest/download/Demo.AppImage",
    ] {
        assert!(Source::parse(link).is_err());
        assert!(GithubRepository::from_url(link).is_some());
        assert!(matches!(
            Source::parse(&format!("https|{link}")),
            Ok(Source::Https { .. })
        ));
    }
}

#[tokio::test]
async fn codeberg_selects_the_installed_architecture_and_reads_its_checksum() {
    let h = Harness::new();
    let mut app = h.app();
    app.settings.update_source = Some("codeberg|someone|demo|Demo-*.AppImage".into());
    let server = Server::start().await;
    let mut client = Client::new(Some("test-github-token".into())).unwrap();
    client.forge_api_base = Some(server.base.clone());
    let path = "/repos/someone/demo/releases/latest";
    let bytes = fixture(ID, "2.0").bytes();
    let hash = hex::encode(Sha256::digest(&bytes));
    server.body("/assets/Demo-x86_64.AppImage.sha256", hash.clone());
    server.body("/attachments/demo", bytes);
    server.json(
        path,
        json!({
            "tag_name": "v2.0",
            "assets": [
                server.asset("Demo-aarch64.AppImage", None),
                {
                    "id": 123,
                    "name": "Demo-x86_64.AppImage",
                    "size": 0,
                    "type": "external",
                    "browser_download_url": format!("{}/attachments/demo", server.base),
                },
                server.asset("Demo-x86_64.AppImage.sha256", None),
            ],
        }),
    );

    let CheckOutcome::Available(update) = client.check(&app).await.unwrap() else {
        panic!("expected a Codeberg update");
    };
    assert_eq!(update.url, format!("{}/attachments/demo", server.base));
    assert_eq!(update.new_version.as_deref(), Some("2.0"));
    assert_eq!(update.checksum, Some(Checksum::Sha256(hash)));
    assert_eq!(update.source_label, "Codeberg · someone/demo");
    assert_eq!(update.asset_id, None);
    assert_eq!(
        client.compare_file(&app, &update, |_| {}).await.unwrap(),
        Comparison::DifferentFile,
    );
    assert_eq!(
        server.requests(),
        [
            path,
            "/assets/Demo-x86_64.AppImage.sha256",
            "/attachments/demo"
        ]
    );
    assert!(!server.sent_authorization());

    assert!(update.still_applies(&app));
    app.arch = appimage::Arch::Aarch64;
    assert!(!update.still_applies(&app));
}

#[tokio::test]
async fn gitlab_encodes_nested_projects_and_reads_release_asset_links() {
    let h = Harness::new();
    let mut app = h.app();
    app.settings.update_source = Some("gitlab|group/nested/demo|Demo-*.AppImage".into());
    let server = Server::start().await;
    let mut client = Client::new(Some("test-github-token".into()))
        .unwrap()
        .with_api_base(&server.base);
    client.forge_api_base = Some(server.base.clone());
    let path = "/projects/group%2Fnested%2Fdemo/releases/permalink/latest";
    server.json(
        path,
        json!({
            "tag_name": "v2.0",
            "assets": {
                "sources": [{"url": format!("{}/source/Demo-src.AppImage", server.base)}],
                "links": [
                    {"name": "Demo-legacy-x86_64.AppImage", "url": "http://example.test/legacy"},
                    {"name": "Demo-aarch64.AppImage", "url": format!("{}/arm/App.AppImage", server.base)},
                    {
                        "name": "Linux.AppImage",
                        "url": format!("{}/build/App.AppImage", server.base),
                        "direct_asset_url": format!("{}/downloads/Demo-x86_64.AppImage", server.base),
                    },
                    {
                        "name": "Label-x86_64.AppImage",
                        "url": format!("{}/label/App.AppImage", server.base),
                    },
                ],
            },
        }),
    );

    let CheckOutcome::Available(update) = client.check(&app).await.unwrap() else {
        panic!("expected a GitLab update");
    };
    assert_eq!(update.url, format!("{}/build/App.AppImage", server.base));
    assert_eq!(update.source_label, "GitLab · group/nested/demo");
    assert_eq!(update.checksum, None);
    app.settings.update_source = Some("gitlab|group/nested/demo|Label-*.AppImage".into());
    let CheckOutcome::Available(update) = client.check(&app).await.unwrap() else {
        panic!("expected the asset named in the GitLab release link");
    };
    assert_eq!(update.url, format!("{}/label/App.AppImage", server.base));
    assert_eq!(server.requests(), [path, path]);
    assert!(!server.sent_authorization());

    assert!(update.still_applies(&app));
    app.arch = appimage::Arch::Aarch64;
    assert!(!update.still_applies(&app));

    let github_path = "/repos/someone/demo/releases/tags/v2.0";
    server.json(github_path, json!({"tag_name": "v2.0", "assets": []}));
    client
        .release_notes("someone", "demo", "v2.0".into())
        .await
        .unwrap();
    assert!(server.sent_authorization());
}

#[tokio::test]
async fn direct_https_compares_mutable_urls_and_installs_with_a_published_checksum() {
    let h = Harness::new();
    let server = Server::start().await;
    let client = Client::new(Some("test-github-token".into())).unwrap();
    let url = format!("{}/download", server.base);
    let bytes = fixture(ID, "2.0").bytes();
    server.body("/download", bytes.clone());
    let old = h.app();
    let mut app = old.clone();
    app.settings.update_source = Some(format!("https|{url}"));
    let CheckOutcome::NeedsVerification(candidate) = client.check(&app).await.unwrap() else {
        panic!("expected an on-demand comparison");
    };
    assert!(server.requests().is_empty());
    assert_eq!(
        client.compare_file(&app, &candidate, |_| {}).await.unwrap(),
        Comparison::DifferentFile,
    );

    h.library
        .lock()
        .unwrap()
        .update_settings(ID, |settings| {
            settings.update_source = Some(format!("https|{url}|{}/sha256", server.base));
        })
        .unwrap();
    let old = h.app();
    server.body("/sha256", old.sha256.clone());
    assert_eq!(client.check(&old).await.unwrap(), CheckOutcome::UpToDate);
    server.body("/sha256", "invalid digest");
    assert!(matches!(
        client.check(&old).await,
        Err(UpdateError::InvalidChecksumFile)
    ));
    let hash = hex::encode(Sha256::digest(&bytes));
    server.body(
        "/sha256",
        format!(
            "SHA256 (other/download) = {}\nSHA256 (./download) = {hash}\n",
            old.sha256
        ),
    );
    let CheckOutcome::Available(update) = client.check(&old).await.unwrap() else {
        panic!("expected a direct download with a published checksum");
    };
    assert_eq!(update.new_version, None);
    let (updater, mut events) = h.updater();
    updater.enqueue(*update);
    assert_eq!(terminal(&mut events).await, JobState::Installed);
    assert_installed(&h.app(), &old, &bytes);
    assert!(!server.sent_authorization());
}

#[tokio::test]
async fn opaque_https_download_keeps_the_publisher_filename_for_package_identity() {
    let h = Harness::empty();
    h.install_named("Demo-1.0.AppImage", &Fixture::default().bytes());
    let server = Server::start().await;
    let bytes = Fixture::default().file("AppRun", b"new version").bytes();
    server.reply(
        "/download",
        server::Reply::with_disposition(
            bytes.clone(),
            "attachment; filename=\"Other.AppImage\"; filename*=UTF-8''Demo%2D2.0.AppImage",
        ),
    );
    server.body("/sha256", hex::encode(Sha256::digest(&bytes)));
    let id = h.library.lock().unwrap().apps()[0].id.clone();
    h.library
        .lock()
        .unwrap()
        .update_settings(&id, |settings| {
            settings.update_source = Some(format!(
                "https|{}/download|{}/sha256",
                server.base, server.base
            ));
        })
        .unwrap();
    let old = h.app_by_id(&id);
    let CheckOutcome::Available(update) = server.client().check(&old).await.unwrap() else {
        panic!("expected an update from the opaque HTTPS URL");
    };

    let (updater, mut events) = h.updater();
    updater.enqueue(*update);
    assert_eq!(terminal(&mut events).await, JobState::Installed);
    assert_installed(&h.app_by_id(&id), &old, &bytes);
}
