use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::ExitStatusExt;
use std::process::Command;

use sha1::Digest;

use super::*;

#[tokio::test]
async fn stages_running_app_until_forced_check_after_it_exits() {
    staged_update(true).await;
}

#[tokio::test]
async fn polls_staged_app_after_it_exits() {
    staged_update(false).await;
}

#[tokio::test]
async fn update_all_resumes_staged_updates_without_network_on_metered_connections() {
    let (h, server, old, bytes, config) = make_staged_batch().await;
    let other = "org.test.Other";
    h.install(other, "1.0");
    let missing = "org.test.Missing";
    h.install(missing, "1.0");
    let missing_image = h.library.lock().unwrap().get(missing).unwrap().path.clone();
    std::fs::remove_file(missing_image).unwrap();
    let resumed = run_batch(&h, &server, config, true).await;
    assert_eq!(resumed.get(ID), Some(&BatchStatus::Installed));
    assert_eq!(resumed.get(other), Some(&BatchStatus::Metered));
    assert_eq!(resumed.get(missing), Some(&BatchStatus::MissingImage));
    assert_eq!(
        server.requests(),
        [
            "/repos/someone/demo/releases/latest",
            "/assets/Demo-2.AppImage"
        ]
    );
    assert_installed(&Library::read_apps(&h.paths).unwrap()[0], &old, &bytes);
}

#[tokio::test]
async fn update_all_checks_an_app_again_after_recovering_a_stale_download() {
    let (h, server, _, bytes, config) = make_staged_batch().await;
    let old = {
        let mut library = Library::open_exclusive(h.paths.clone()).unwrap();
        library
            .update_settings(ID, |settings| {
                settings.update_source = Some("github|someone|demo|Demo-2.AppImage".into());
            })
            .unwrap();
        library.get(ID).unwrap().clone()
    };
    let result = run_batch(&h, &server, config, false).await;
    assert_eq!(result.get(ID), Some(&BatchStatus::Installed));
    assert_eq!(
        server.requests(),
        [
            "/repos/someone/demo/releases/latest",
            "/assets/Demo-2.AppImage"
        ]
        .repeat(2)
    );
    assert_installed(&Library::read_apps(&h.paths).unwrap()[0], &old, &bytes);
}

#[tokio::test]
async fn update_all_skips_a_newly_self_updating_app_with_a_stale_download() {
    let (h, server, _, _, config) = make_staged_batch().await;
    let bytes = fixture(ID, "1.1")
        .file("resources/app-update.yml", b"provider: generic\n")
        .bytes();
    h.install_bytes(ID, "1.1", &bytes);

    let result = run_batch(&h, &server, config, false).await;

    assert_eq!(result.get(ID), Some(&BatchStatus::SelfUpdating));
    assert_eq!(
        server.requests(),
        [
            "/repos/someone/demo/releases/latest",
            "/assets/Demo-2.AppImage"
        ]
    );
    let installed = &Library::read_apps(&h.paths).unwrap()[0];
    assert!(installed.self_updating);
    assert_eq!(std::fs::read(&installed.path).unwrap(), bytes);
    assert_eq!(h.paths.staging_dir().read_dir().unwrap().count(), 0);
}

async fn make_staged_batch() -> (Harness, Server, AppRecord, Vec<u8>, UpdaterConfig) {
    use sha2::Digest as _;

    let h = Harness::new();
    let server = Server::start().await;
    let old = h.app();
    let bytes = fixture(ID, "2.0").bytes();
    let digest = hex::encode(sha2::Sha256::digest(&bytes));
    let mut asset = server.asset("Demo-2.AppImage", Some(&digest));
    asset["size"] = serde_json::json!(bytes.len());
    server.json(
        "/repos/someone/demo/releases/latest",
        serde_json::json!({"tag_name": "v2.0", "assets": [asset]}),
    );
    server.body("/assets/Demo-2.AppImage", bytes.clone());
    let config = UpdaterConfig {
        policy: crate::config::UpdatePolicy::DownloadAndAsk,
        ..CFG
    };
    let mut process = running_app(&old).await;
    let first = tokio::time::timeout(
        TIMEOUT,
        update_all(
            Library::open_exclusive(h.paths.clone()).unwrap(),
            server.client(),
            config,
            false,
        ),
    )
    .await;
    process.kill().unwrap();
    process.wait().unwrap();
    assert_eq!(first.unwrap().get(ID), Some(&BatchStatus::Staged));
    assert_eq!(Library::read_apps(&h.paths).unwrap()[0], old);
    (h, server, old, bytes, config)
}

async fn run_batch(
    h: &Harness,
    server: &Server,
    config: UpdaterConfig,
    metered: bool,
) -> std::collections::BTreeMap<String, BatchStatus> {
    tokio::time::timeout(
        TIMEOUT,
        update_all(
            Library::open_exclusive(h.paths.clone()).unwrap(),
            server.client(),
            config,
            metered,
        ),
    )
    .await
    .unwrap()
}

#[test]
fn updater_can_be_constructed_outside_its_runtime() {
    let h = Harness::new();
    let runtime = tokio::runtime::Builder::new_multi_thread().build().unwrap();
    let (updater, _) = h.updater_with_runtime(runtime.handle().clone());
    assert!(updater.history().is_empty());
}

#[tokio::test]
async fn restart_recovers_staged_update_and_cleans_abandoned_transfers() {
    restart_staged(false, crate::config::UpdatePolicy::Automatic).await;
}

#[tokio::test]
async fn restart_resumes_an_interrupted_immediate_update_without_downloading_again() {
    const WORKER_HOME: &str = "OXILIFT_TEST_IMMEDIATE_UPDATE_HOME";
    let runtime = tokio::runtime::Handle::current();
    if let Some(home) = std::env::var_os(WORKER_HOME) {
        let paths = Paths::under(std::path::Path::new(&home));
        let library = Library::open_exclusive(paths).unwrap();
        let old = library.get(ID).unwrap().clone();
        let (updater, mut events) = Updater::new(
            Client::new(None).unwrap(),
            Arc::new(Mutex::new(library)),
            CFG,
            runtime,
        );
        let server = Server::start().await;
        updater.enqueue(server.update(&old, &fixture(ID, "2.0").bytes()));
        panic!(
            "expected interruption, got {:?}",
            terminal(&mut events).await
        );
    }

    for checkpoint in ["before-save", "after-save"] {
        resume_interrupted_update(WORKER_HOME, checkpoint).await;
    }
}

async fn resume_interrupted_update(worker_home: &str, checkpoint: &str) {
    let h = Harness::new();
    let status = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "updates::tests::staged::restart_resumes_an_interrupted_immediate_update_without_downloading_again"])
        .env(worker_home, &h.paths.home)
        .env("OXILIFT_TEST_INTERRUPT_UPDATE_CHECKPOINT", checkpoint)
        .status()
        .unwrap();
    assert_eq!(
        status.signal(),
        Some(rustix::process::Signal::KILL.as_raw())
    );

    let library = Arc::new(Mutex::new(
        Library::open_exclusive(h.paths.clone()).unwrap(),
    ));
    let (_updater, mut events) = Updater::new(
        Client::new(None).unwrap(),
        library.clone(),
        CFG,
        tokio::runtime::Handle::current(),
    );
    assert_eq!(terminal(&mut events).await, JobState::Installed);
    assert_eq!(
        library.lock().unwrap().get(ID).unwrap().version.as_deref(),
        Some("2.0")
    );
    assert_eq!(h.paths.staging_dir().read_dir().unwrap().count(), 0);
    h.assert_no_temps();
}

#[tokio::test]
async fn startup_keeps_unrelated_folders_in_the_apps_directory() {
    let h = Harness::new();
    let folder = h.paths.apps_dir.join(".oxilift-update-abc123");
    std::fs::create_dir_all(&folder).unwrap();
    let user_file = folder.join("notes.txt");
    std::fs::write(&user_file, b"keep these notes").unwrap();

    let _updater = h.updater_with_config(tokio::runtime::Handle::current(), CFG);

    assert_eq!(std::fs::read(&user_file).unwrap(), b"keep these notes");
}

#[tokio::test]
async fn restart_rejects_tampered_staged_update() {
    restart_staged(true, crate::config::UpdatePolicy::Automatic).await;
}

#[tokio::test]
async fn restart_remembers_approval_while_waiting_for_the_app_to_exit() {
    restart_staged(false, crate::config::UpdatePolicy::DownloadAndAsk).await;
}

async fn restart_staged(tamper: bool, policy: crate::config::UpdatePolicy) {
    let h = Harness::new();
    let server = Server::start().await;
    let old = h.app();
    let mut process = running_app(&old).await;
    let bytes = fixture(ID, "2.0").bytes();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .worker_threads(1)
        .build()
        .unwrap();
    let cfg = UpdaterConfig { policy, ..CFG };
    let (updater, mut events) = h.updater_with_config(runtime.handle().clone(), cfg);
    updater.enqueue(server.update(&old, &bytes));
    if policy == crate::config::UpdatePolicy::DownloadAndAsk {
        states_until(&mut events, JobState::AwaitingApproval).await;
        assert!(updater.approve(ID));
    }
    states_until(&mut events, JobState::Staged).await;
    drop(updater);
    tokio::task::spawn_blocking(move || drop(runtime))
        .await
        .unwrap();
    let staged = only_entry(&h.paths.staging_dir(), "update-");
    if tamper {
        std::fs::write(staged.join(format!("{ID}.AppImage")), b"changed").unwrap();
    }
    let partial = super::download::transfers_dir(&h.paths).join(".oxilift-update-0-dead");
    std::fs::create_dir_all(&partial).unwrap();
    std::fs::write(partial.join("partial"), b"unfinished").unwrap();
    let (updater, mut events) = h.updater_with_config(tokio::runtime::Handle::current(), cfg);
    process.kill().unwrap();
    process.wait().unwrap();
    updater.apply_staged();
    let outcome = terminal(&mut events).await;
    if tamper {
        assert!(
            matches!(outcome, JobState::Failed(message) if message.detail.starts_with("checksum mismatch:"))
        );
        assert_eq!(h.app(), old);
    } else {
        assert_eq!(outcome, JobState::Installed);
        assert_eq!(std::fs::read(&h.app().path).unwrap(), bytes);
    }
    assert_eq!(server.requests().len(), 1);
    assert!(!partial.exists());
    assert!(!staged.exists());
}

#[tokio::test]
async fn refuses_changed_staged_bytes_and_uses_private_directories() {
    let h = Harness::new();
    let server = Server::start().await;
    let old = h.app();
    let mut process = running_app(&old).await;
    let update = server.update(&h.app(), &fixture(ID, "2.0").bytes());
    let gate = server.block(ID);
    let (updater, mut events) = h.updater();
    updater.enqueue(update);
    server.wait_requests(1).await;
    let temp = only_entry(
        &super::download::transfers_dir(&h.paths),
        ".oxilift-update-",
    );
    let temp_mode = temp.metadata().unwrap().permissions().mode() & 0o777;
    gate.add_permits(1);
    states_until(&mut events, JobState::Staged).await;
    let staged = only_entry(&h.paths.staging_dir(), "update-");
    let staged_mode = staged.metadata().unwrap().permissions().mode() & 0o777;
    std::fs::write(
        staged.join(format!("{ID}.AppImage")),
        fixture(ID, "3.0").bytes(),
    )
    .unwrap();
    process.kill().unwrap();
    process.wait().unwrap();
    updater.apply_staged();
    assert!(
        matches!(terminal(&mut events).await, JobState::Failed(message) if message.detail.starts_with("checksum mismatch:"))
    );
    assert_eq!(temp_mode, 0o700);
    assert_eq!(staged_mode, 0o700);
    assert_eq!(h.app(), old);
}

#[tokio::test]
async fn rejects_discovery_after_source_or_installed_bytes_change() {
    for changed in ["source", "record", "file", "self updater"] {
        let h = Harness::new();
        let server = Server::start().await;
        let old = h.app();
        let update = server.update(&h.app(), &fixture(ID, "2.0").bytes());
        match changed {
            "source" => h
                .library
                .lock()
                .unwrap()
                .update_settings(ID, |settings| {
                    settings.update_source = Some("github|other|demo|*.AppImage".into());
                })
                .unwrap(),
            "record" => h.install(ID, "3.0"),
            "file" => std::fs::write(&old.path, fixture(ID, "3.0").bytes()).unwrap(),
            "self updater" => h.install_bytes(
                ID,
                "3.0",
                &fixture(ID, "3.0")
                    .file("resources/app-update.yml", b"")
                    .bytes(),
            ),
            _ => unreachable!(),
        }
        let current = h.app();
        let (updater, mut events) = h.updater();
        updater.enqueue(update);
        assert!(
            matches!(
                terminal(&mut events).await,
                JobState::Failed(message) if message.detail.contains("changed while the update was pending")
                    || message.detail == "this app updates itself"
            ),
            "{changed}"
        );
        assert_eq!(h.app(), current);
    }
}

#[tokio::test]
async fn refuses_staged_update_after_effective_source_changes() {
    let h = Harness::new();
    let old = h.app();
    let server = Server::start().await;
    let mut process = running_app(&old).await;
    let (updater, mut events) = h.updater();
    updater.enqueue(server.update(&old, &fixture(ID, "2.0").bytes()));
    states_until(&mut events, JobState::Staged).await;
    h.library
        .lock()
        .unwrap()
        .update_settings(ID, |settings| {
            settings.update_source = Some("github|other|demo|*.AppImage".into());
        })
        .unwrap();
    process.kill().unwrap();
    process.wait().unwrap();
    updater.apply_staged();
    assert!(
        matches!(terminal(&mut events).await, JobState::Failed(message) if message.detail.starts_with("effective update source"))
    );
    assert_eq!(h.app().sha256, old.sha256);
}

#[tokio::test]
async fn managed_replacement_retains_previous_file_at_zero_keep_limit() {
    let h = Harness::new();
    let server = Server::start().await;
    let old = h.app();
    let (updater, mut events) = h.updater();
    updater.set_config(UpdaterConfig {
        keep_versions: 0,
        ..CFG
    });
    updater.enqueue(server.update(&h.app(), &fixture(ID, "2.0").bytes()));
    assert_eq!(terminal(&mut events).await, JobState::Installed);
    assert_eq!(h.app().versions[0].path, old.path);
    assert_eq!(appimage::sha256_file(&old.path).unwrap(), old.sha256);
}

#[tokio::test]
async fn rejects_a_download_with_the_wrong_elf_architecture() {
    let h = Harness::new();
    let old = h.app();
    let server = Server::start().await;
    let bytes = fixture(ID, "2.0")
        .machine(goblin::elf::header::EM_AARCH64)
        .bytes();
    let (updater, mut events) = h.updater();
    updater.enqueue(server.update(&h.app(), &bytes));
    assert!(
        matches!(terminal(&mut events).await, JobState::Failed(message) if message.detail.contains("architecture"))
    );
    assert_eq!(h.app(), old);
}

#[tokio::test]
async fn live_sha256_policy_rejects_staged_sha1_only() {
    let h = Harness::new();
    let server = Server::start().await;
    let old = h.app();
    let mut process = running_app(&old).await;
    let bytes = fixture(ID, "2.0").bytes();
    let mut update = server.update(&h.app(), &bytes);
    update.checksum = Some(Checksum::Sha1(hex::encode(sha1::Sha1::digest(&bytes))));
    let (updater, mut events) = h.updater();
    updater.set_config(UpdaterConfig {
        require_checksum: false,
        ..CFG
    });
    updater.enqueue(update.clone());
    states_until(&mut events, JobState::Staged).await;
    updater.set_config(CFG);
    process.kill().unwrap();
    process.wait().unwrap();
    updater.apply_staged();
    assert_eq!(
        terminal(&mut events).await,
        JobState::Failed(UpdateFailure {
            reason: FailureReason::NoChecksum,
            detail: "no published SHA-256 checksum".into()
        })
    );
    updater.enqueue(update);
    assert_eq!(
        terminal(&mut events).await,
        JobState::Failed(UpdateFailure {
            reason: FailureReason::NoChecksum,
            detail: "no published SHA-256 checksum".into()
        })
    );
    assert_eq!(h.app(), old);
}

fn only_entry(dir: &std::path::Path, prefix: &str) -> std::path::PathBuf {
    let mut entries = dir
        .read_dir()
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| {
            path.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with(prefix)
        });
    let path = entries.next().unwrap();
    assert!(entries.next().is_none());
    path
}

async fn running_app(app: &AppRecord) -> std::process::Child {
    let mut process = Command::new("/bin/sleep")
        .arg("30")
        .env("APPIMAGE", &app.path)
        .spawn()
        .unwrap();
    let visible = tokio::time::timeout(TIMEOUT, async {
        while !crate::launcher::is_running(&app.path) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    if visible.is_err() {
        let _ = process.kill();
        let _ = process.wait();
        panic!("AppImage process did not appear in /proc");
    }
    process
}

async fn staged_update(force_check: bool) {
    let h = Harness::new();
    let server = Server::start().await;
    let old = h.app();
    let installed_bytes = std::fs::read(&old.path).unwrap();
    let mut process = running_app(&old).await;
    let bytes = fixture(ID, "2.0").bytes();
    let (updater, mut events) = h.updater();
    updater.enqueue(server.update(&h.app(), &bytes));
    states_until(&mut events, JobState::Staged).await;
    assert_eq!(h.app(), old);
    assert_eq!(std::fs::read(&old.path).unwrap(), installed_bytes);
    assert_eq!(h.paths.staging_dir().read_dir().unwrap().count(), 1);
    assert!(updater.history().is_empty());
    process.kill().unwrap();
    process.wait().unwrap();
    if force_check {
        updater.apply_staged();
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(2), terminal(&mut events))
                .await
                .unwrap(),
            JobState::Installed
        );
    } else {
        assert_eq!(terminal(&mut events).await, JobState::Installed);
    }
    assert_installed(&h.app(), &old, &bytes);
    assert_eq!(h.paths.staging_dir().read_dir().unwrap().count(), 0);
    h.assert_no_temps();
}
