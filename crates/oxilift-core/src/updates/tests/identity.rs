use super::*;
use crate::library::{stage, InstallMode, Review, Seen};

fn install_player(h: &Harness) -> AppRecord {
    let path = h.paths.home.join("Player.AppImage");
    Fixture::app("app", "Player", "1.0")
        .write_to(&path)
        .unwrap();
    let info = appimage::inspect(&path).unwrap();
    let mut lib = h.library.lock().unwrap();
    let (existing, ambiguous) = lib.import_match(&info);
    assert!(ambiguous);
    let review = Review {
        installed: existing.map(|app| Seen::for_import(app, &info, ambiguous)),
        sha256: info.sha256,
        keep_both: true,
        integration: Integration::NONE,
        menu_name: None,
        mode: InstallMode::Copy,
    };
    let staged = stage(&h.paths, &path, review).unwrap();
    lib.install_reviewed(staged, 2).unwrap().0
}

#[tokio::test]
async fn recovered_approval_updates_only_the_selected_generic_desktop_app() {
    let h = Harness::empty();
    h.install_bytes(
        "app",
        "1.0",
        &Fixture::app("app", "Notebook", "1.0").bytes(),
    );
    let notebook = h.app_by_id("app");
    let player = install_player(&h);
    let server = Server::start().await;
    let bytes = Fixture::app("app", "Player", "2.0").bytes();
    let cfg = UpdaterConfig {
        policy: crate::config::UpdatePolicy::DownloadAndAsk,
        ..CFG
    };
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .worker_threads(1)
        .build()
        .unwrap();
    let (updater, mut events) = h.updater_with_config(runtime.handle().clone(), cfg);
    assert!(updater.enqueue(server.update(&player, &bytes)));
    states_until(&mut events, JobState::AwaitingApproval).await;
    drop(updater);
    tokio::task::spawn_blocking(move || drop(runtime))
        .await
        .unwrap();

    let (updater, mut events) = h.updater_with_config(tokio::runtime::Handle::current(), cfg);
    states_until(&mut events, JobState::AwaitingApproval).await;
    assert!(!updater.approve(&notebook.id));
    assert!(updater.approve(&player.id));
    assert_eq!(terminal(&mut events).await, JobState::Installed);
    assert_installed(&h.app_by_id(&player.id), &player, &bytes);
    assert_eq!(h.app_by_id(&notebook.id), notebook);
    assert_eq!(updater.history()[0].app_id, player.id);

    assert!(updater.enqueue(server.update(&notebook, &bytes)));
    assert!(matches!(terminal(&mut events).await, JobState::Failed(_)));
    assert_eq!(h.app_by_id(&notebook.id), notebook);
}
