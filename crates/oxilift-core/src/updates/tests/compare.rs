use serde_json::json;

use super::discovery::release;
use super::*;

const RELEASES: &str = "/repos/someone/demo/releases";

fn needs_verification(outcome: CheckOutcome) -> Available {
    match outcome {
        CheckOutcome::NeedsVerification(update) => *update,
        other => panic!("expected a release needing verification, got {other:?}"),
    }
}

#[tokio::test]
async fn incomparable_versions_without_checksum_need_verification() {
    let h = Harness::new();
    let server = Server::start().await;
    let mut app = h.app();
    let latest = format!("{RELEASES}/latest");
    server.json(
        &latest,
        release("v1.1.0", &[server.asset("Demo-1.1.0-x64.AppImage", None)]),
    );
    let client = server.client();
    for version in [Some("e99485e"), Some("7a9f12c"), Some("2026-04-01"), None] {
        app.version = version.map(str::to_owned);
        let candidate = needs_verification(client.check(&app).await.unwrap());
        assert_eq!(candidate.new_version.as_deref(), Some("1.1.0"));
        assert_eq!(candidate.checksum, None);
        assert_eq!(candidate.source_label, "GitHub · someone/demo");
    }

    app.version = Some("e99485e".into());
    app.settings.update_source = Some("github-asset|someone|demo|Demo-{version}.AppImage".into());
    server.json(
        &latest,
        release("v1.1.0", &[server.asset("Demo-1.1.0.AppImage", None)]),
    );
    server.body("/assets/Demo-1.1.0.AppImage", fixture(ID, "1.1.0").bytes());
    let candidate = needs_verification(client.check(&app).await.unwrap());
    assert_eq!(candidate.filename.as_deref(), Some("Demo-1.1.0.AppImage"));
    assert_eq!(candidate.source_label, "GitHub · someone/demo");
    assert_eq!(server.ranges(), ["bytes=0-63"]);
}

#[tokio::test]
async fn comparing_a_release_detects_identical_and_changed_bytes_without_weakening_checksum_policy()
{
    let h = Harness::empty();
    let installed_bytes = fixture(ID, "e99485e").bytes();
    h.install_bytes(ID, "e99485e", &installed_bytes);
    let app = h.app();
    let server = Server::start().await;
    let latest = format!("{RELEASES}/latest");
    let asset = |size: usize| {
        json!({
            "name": "Demo-1.1.0-x64.AppImage",
            "browser_download_url": format!("{}/assets/Demo-1.1.0-x64.AppImage", server.base),
            "size": size,
        })
    };
    server.json(&latest, release("v1.1.0", &[asset(installed_bytes.len())]));
    server.body("/assets/Demo-1.1.0-x64.AppImage", installed_bytes.clone());
    let client = server.client();

    let candidate = needs_verification(client.check(&app).await.unwrap());
    let mut last_progress = None;
    let result = client
        .compare_file(&app, &candidate, |progress| last_progress = Some(progress))
        .await
        .unwrap();
    assert_eq!(result, Comparison::SameFile);
    assert_eq!(
        last_progress.map(|p| p.downloaded),
        Some(installed_bytes.len() as u64)
    );

    let newer_bytes = fixture(ID, "1.1.0").bytes();
    server.json(&latest, release("v1.1.0", &[asset(newer_bytes.len())]));
    server.body("/assets/Demo-1.1.0-x64.AppImage", newer_bytes);
    let candidate = needs_verification(client.check(&app).await.unwrap());
    assert_eq!(
        client.compare_file(&app, &candidate, |_| {}).await.unwrap(),
        Comparison::DifferentFile
    );
    assert_eq!(candidate.checksum, None);

    let (updater, mut events) = h.updater();
    updater.enqueue(candidate);
    assert_eq!(
        terminal(&mut events).await,
        JobState::Failed(UpdateFailure {
            reason: FailureReason::NoChecksum,
            detail: "no published SHA-256 checksum".into()
        })
    );
    h.assert_no_temps();
}

#[tokio::test]
async fn comparing_a_release_enforces_size_timeout_and_installed_file_checks() {
    let h = Harness::new();
    let app = h.app();
    let server = Server::start().await;
    let mut candidate = server.update(&app, &fixture(ID, "2.0").bytes());
    candidate.checksum = None;

    let mut huge = candidate.clone();
    huge.size = Some(16 * 1024 * 1024 * 1024 + 1);
    assert!(matches!(
        server.client().compare_file(&app, &huge, |_| {}).await,
        Err(UpdateError::ImageTooLarge { .. })
    ));
    assert!(server.requests().is_empty());

    let mut wrong_size = candidate.clone();
    wrong_size.size = Some(1);
    assert!(matches!(
        server
            .client()
            .compare_file(&app, &wrong_size, |_| {})
            .await,
        Err(UpdateError::SizeMismatch { .. })
    ));

    let _gate = server.block(ID);
    let fast_timeout = Client::with_read_timeout(None, Duration::from_millis(100))
        .unwrap()
        .with_api_base(&server.base);
    assert!(matches!(
        fast_timeout.compare_file(&app, &candidate, |_| {}).await,
        Err(UpdateError::DownloadReadTimeout)
    ));

    let requests_before = server.requests().len();
    std::fs::write(&app.path, fixture(ID, "3.0").bytes()).unwrap();
    assert!(matches!(
        server.client().compare_file(&app, &candidate, |_| {}).await,
        Err(UpdateError::AppChanged(_))
    ));
    std::fs::remove_file(&app.path).unwrap();
    assert!(matches!(
        server.client().compare_file(&app, &candidate, |_| {}).await,
        Err(UpdateError::MissingImage { .. })
    ));
    assert_eq!(server.requests().len(), requests_before);
}

#[tokio::test]
async fn comparing_rejects_partial_responses_and_mid_transfer_file_changes() {
    let h = Harness::new();
    let app = h.app();
    let server = Server::start().await;
    let mut candidate = server.update(&app, &fixture(ID, "2.0").bytes());
    candidate.checksum = None;
    candidate.size = None;
    server.reply(
        &format!("/{ID}.AppImage"),
        super::server::Reply::partial(b"partial"),
    );
    assert!(matches!(
        server.client().compare_file(&app, &candidate, |_| {}).await,
        Err(UpdateError::InvalidRange(_))
    ));

    let same_bytes = std::fs::read(&app.path).unwrap();
    let mut candidate = server.update(&app, &same_bytes);
    candidate.checksum = None;
    let gate = server.block(ID);
    let client = server.client();
    let app_for_task = app.clone();
    let compare =
        tokio::spawn(async move { client.compare_file(&app_for_task, &candidate, |_| {}).await });
    server.wait_requests(2).await;
    std::fs::write(&app.path, fixture(ID, "3.0").bytes()).unwrap();
    gate.add_permits(1);
    assert!(matches!(
        compare.await.unwrap(),
        Err(UpdateError::AppChanged(_))
    ));
}

#[tokio::test]
async fn github_asset_id_distinguishes_a_replaced_asset_of_the_same_size() {
    let h = Harness::new();
    let mut app = h.app();
    app.version = Some("e99485e".into());
    let server = Server::start().await;
    let latest = format!("{RELEASES}/latest");
    let bytes = std::fs::read(&app.path).unwrap();
    let mut replacement = bytes.clone();
    *replacement.last_mut().unwrap() ^= 1;
    let asset = |id: u64| {
        json!({
            "id": id,
            "name": "Demo-1.1.0-x64.AppImage",
            "browser_download_url": format!("{}/assets/Demo-1.1.0-x64.AppImage", server.base),
            "size": bytes.len(),
        })
    };
    server.json(&latest, release("v1.1.0", &[asset(101)]));
    let first = needs_verification(server.client().check(&app).await.unwrap());
    server.json(&latest, release("v1.1.0", &[asset(102)]));
    server.body(&format!("{RELEASES}/assets/101"), bytes.clone());
    server.body(&format!("{RELEASES}/assets/102"), replacement.clone());
    server.body("/assets/Demo-1.1.0-x64.AppImage", replacement);
    let second = needs_verification(server.client().check(&app).await.unwrap());
    assert!(first.asset_id.is_some() && first.needs_verification());
    assert_ne!(first, second);
    assert_eq!(
        server
            .client()
            .compare_file(&app, &first, |_| {})
            .await
            .unwrap(),
        Comparison::SameFile
    );
    assert_eq!(
        server
            .client()
            .compare_file(&app, &second, |_| {})
            .await
            .unwrap(),
        Comparison::DifferentFile
    );
}
