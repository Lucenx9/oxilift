use std::io::ErrorKind;
use std::os::unix::process::ExitStatusExt;
use std::process::Command;
use std::time::{Duration, Instant};

use super::*;

const WORKER_HOME: &str = "OXILIFT_TEST_INTERRUPT_UPDATE_HOME";
const WORKER_SOURCE: &str = "OXILIFT_TEST_INTERRUPT_UPDATE_SOURCE";
const WORKER_LOCATE: &str = "OXILIFT_TEST_INTERRUPT_LOCATE";
const WORKER_ROLLBACK: &str = "OXILIFT_TEST_INTERRUPT_ROLLBACK";
const WORKER_REINSTALL: &str = "OXILIFT_TEST_INTERRUPT_REINSTALL";
const CHECKPOINT: &str = "OXILIFT_TEST_INTERRUPT_UPDATE_CHECKPOINT";
const UPDATE: &str = "Obsidian-2.0.AppImage";
const ID: &str = "md.obsidian.Obsidian";

pub(in crate::library) fn interrupt_update(checkpoint: &str) {
    if std::env::var(CHECKPOINT).as_deref() == Ok(checkpoint) {
        use rustix::process::{getpid, kill_process, Signal};
        kill_process(getpid(), Signal::KILL).unwrap();
    }
}

#[test]
fn interrupted_rollback_respects_the_saved_version() {
    for checkpoint in ["before-save", "after-save"] {
        let env = env();
        let paths = &env.paths;
        let (_, new) = make_update(&env);
        let mut library = open_test_library(paths).unwrap();
        let old = library
            .install(&new, &InstallOptions::default())
            .unwrap()
            .clone();
        let selected = &old.versions[0];
        assert!(selected.path.starts_with(paths.versions_dir(ID)));
        drop(library);

        let status = worker(paths, checkpoint, &selected.path)
            .env(WORKER_ROLLBACK, "1")
            .status()
            .unwrap();
        assert_eq!(
            status.signal(),
            Some(rustix::process::Signal::KILL.as_raw())
        );

        let mut library = open_test_library(paths).unwrap();
        if checkpoint == "before-save" {
            assert_current_installation(&library, &old);
            assert_regular_copy(&selected.path, &selected.sha256);
            library.rollback(ID, &selected.sha256, 1).unwrap();
        }
        let restored = library.get(ID).unwrap();
        assert_current_installation(&library, restored);
        assert_eq!(restored.sha256, selected.sha256);
        assert_eq!(restored.versions[0].sha256, old.sha256);
        assert_regular_copy(&old.path, &old.sha256);
        assert!(!selected.path.exists());
        assert!(!old.versions[1].path.exists());
    }
}

#[test]
fn interrupted_update_restores_the_installed_version_and_can_retry() {
    let env = env();
    let paths = &env.paths;
    let (old, new) = make_update(&env);
    let desktop = std::fs::read(paths.desktop_file(ID)).unwrap();
    interrupt_child(paths, "before-save");
    assert_ne!(std::fs::read(paths.desktop_file(ID)).unwrap(), desktop);

    let mut library = open_test_library(paths).unwrap();
    assert_current_installation(&library, &old);
    assert_eq!(std::fs::read(paths.desktop_file(ID)).unwrap(), desktop);
    assert_eq!(
        paths.bin_dir.join("obsidian").read_link().unwrap(),
        paths.launcher(ID)
    );
    assert!(!paths.bin_dir.join("obsidian-editor").is_symlink());
    assert_eq!(appimage::sha256_file(&new.path).unwrap(), new.sha256);

    library.install_update(ID, &new, 2).unwrap();
    let current = library.get(ID).unwrap();
    assert_eq!(current.sha256, new.sha256);
    assert_eq!(current.path, paths.apps_dir.join(UPDATE));
    library.rollback(ID, &old.sha256, 2).unwrap();
    assert_eq!(library.get(ID).unwrap().sha256, old.sha256);
}

#[test]
fn recovery_keeps_the_update_if_the_source_was_already_in_place() {
    let env = env();
    let paths = &env.paths;
    let (old, update) = make_update(&env);
    let source = paths.apps_dir.join(UPDATE);
    std::fs::rename(&update.path, &source).unwrap();
    interrupt_child_from(paths, "before-save", &source);

    let library = open_test_library(paths).unwrap();

    assert_current_installation(&library, &old);
    assert_eq!(appimage::sha256_file(&source).unwrap(), update.sha256);
}

#[test]
fn recovery_keeps_the_placed_image_when_the_staged_source_is_missing() {
    let env = env();
    let paths = &env.paths;
    let (old, update) = make_update(&env);
    interrupt_child(paths, "before-save");
    std::fs::remove_file(&update.path).unwrap();

    let library = open_test_library(paths).unwrap();

    assert_current_installation(&library, &old);
    let placed = paths.apps_dir.join(UPDATE);
    assert_eq!(appimage::sha256_file(&placed).unwrap(), update.sha256);
}

#[test]
fn committed_update_survives_interruption_before_cleanup() {
    let env = env();
    let paths = &env.paths;
    let (old, new) = make_update(&env);
    let pruned = &old.versions[0].path;
    interrupt_child(paths, "after-save");
    assert!(paths.bin_dir.join("obsidian").is_symlink());
    assert!(pruned.is_file());

    let mut library = open_test_library(paths).unwrap();
    let current = library.get(ID).unwrap().clone();
    assert_eq!(current.sha256, new.sha256);
    assert_eq!(current.versions.len(), 1);
    assert!(
        !pruned.exists(),
        "pruned version would reappear as unmanaged"
    );
    assert_current_installation(&library, &current);
    assert!(!paths.bin_dir.join("obsidian").is_symlink());
    assert_eq!(
        paths.bin_dir.join("obsidian-editor").read_link().unwrap(),
        paths.launcher(ID)
    );
    library.rollback(ID, &old.sha256, 2).unwrap();
    assert_eq!(library.get(ID).unwrap().sha256, old.sha256);
}

#[test]
fn opening_for_local_install_preserves_the_selected_version_during_recovery() {
    let env = env();
    let paths = &env.paths;
    let (old, new) = make_update(&env);
    let selected = &old.versions[0];
    interrupt_child(paths, "after-save");

    let (library, _input) = Library::open_for_local_install(paths.clone(), &selected.path).unwrap();
    assert_eq!(library.get(ID).unwrap().sha256, new.sha256);
    assert_eq!(
        appimage::sha256_file(&selected.path).unwrap(),
        selected.sha256
    );
    assert!(!paths.state_dir().join("pending-updates").join(ID).exists());
}

#[test]
fn opening_a_launcher_alias_for_install_leaves_it_in_place() {
    let env = env();
    let paths = &env.paths;
    let (_, new) = make_update(&env);
    interrupt_child(paths, "after-save");
    let alias = env.downloads.join("Selected.AppImage");
    std::os::unix::fs::symlink(paths.bin_dir.join("obsidian"), &alias).unwrap();
    assert_eq!(appimage::sha256_file(&alias).unwrap(), new.sha256);

    assert!(matches!(
        Library::open_for_local_install(paths.clone(), &alias),
        Err(LibraryError::LauncherSource)
    ));
    assert_eq!(appimage::sha256_file(&alias).unwrap(), new.sha256);
    assert!(paths.state_dir().join("pending-updates").join(ID).is_dir());
}

#[test]
fn recovery_keeps_a_version_started_after_the_retention_limit_was_saved() {
    let env = env();
    let (old, _) = make_update(&env);
    let previous = &old.versions[0];
    interrupt_child(&env.paths, "after-save");

    let mut process = Command::new("/bin/sleep")
        .arg("10")
        .env("APPIMAGE", &previous.path)
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(3);
    while !launcher::is_running(&previous.path) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    let detected = launcher::is_running(&previous.path);
    let library = open_test_library(&env.paths);
    process.kill().unwrap();
    process.wait().unwrap();

    assert!(detected);
    assert!(library
        .unwrap()
        .get(ID)
        .unwrap()
        .versions
        .contains(previous));
    assert_eq!(
        appimage::sha256_file(&previous.path).unwrap(),
        previous.sha256
    );
}

#[test]
fn recovery_preserves_launch_history_when_the_installed_image_matches() {
    let env = env();
    let paths = &env.paths;
    let (old, _) = make_update(&env);
    interrupt_child(paths, "before-save");
    let mut launched = old;
    launched.last_used = Some(22);
    fsutil::write_atomic(
        &paths.library_file(),
        &serde_json::to_vec(&[&launched]).unwrap(),
    )
    .unwrap();

    let library = open_test_library(paths).unwrap();
    assert_current_installation(&library, &launched);
}

#[test]
fn recovery_waits_for_both_the_saved_path_and_digest_to_match() {
    for different_path in [false, true] {
        let env = env();
        let paths = &env.paths;
        let (old, update) = make_update(&env);
        let original_desktop = std::fs::read(paths.desktop_file(ID)).unwrap();
        interrupt_child(paths, "before-save");
        let interrupted_desktop = std::fs::read(paths.desktop_file(ID)).unwrap();
        let original_image = std::fs::read(&old.path).unwrap();
        let mut changed = old.clone();
        if different_path {
            changed.path = paths.apps_dir.join("Relocated.AppImage");
            std::fs::copy(&old.path, &changed.path).unwrap();
        } else {
            std::fs::copy(&update.path, &old.path).unwrap();
            changed.sha256 = update.sha256;
        }
        let record = paths.library_file();
        fsutil::write_atomic(&record, &serde_json::to_vec(&[&changed]).unwrap()).unwrap();

        let library = open_test_library(paths).unwrap();
        assert_eq!(library.get(ID).unwrap(), &changed);
        assert_eq!(
            std::fs::read(paths.desktop_file(ID)).unwrap(),
            interrupted_desktop
        );
        drop(library);

        // The metadata backup must still allow recovery when the original install returns.
        std::fs::write(&old.path, original_image).unwrap();
        fsutil::write_atomic(&record, &serde_json::to_vec(&[&old]).unwrap()).unwrap();
        let library = open_test_library(paths).unwrap();
        assert_current_installation(&library, &old);
        assert_eq!(
            std::fs::read(paths.desktop_file(ID)).unwrap(),
            original_desktop
        );
    }
}

#[test]
fn recovery_leaves_a_path_collision_retryable_without_blocking_startup() {
    let env = env();
    let paths = &env.paths;
    let (old, _) = make_update(&env);
    let desktop = std::fs::read(paths.desktop_file(ID)).unwrap();
    interrupt_child(paths, "before-save");
    let command = paths.bin_dir.join("obsidian");
    std::fs::remove_file(&command).unwrap();
    std::fs::write(&command, b"other program").unwrap();

    let mut library = open_test_library(paths).unwrap();
    assert_eq!(library.get(ID).unwrap(), &old);
    assert_eq!(paths.launcher(ID).read_link().unwrap(), old.path);
    assert_eq!(std::fs::read(&command).unwrap(), b"other program");
    // Saving other settings while the command is occupied keeps recovery possible.
    library.mark_launched(ID).unwrap();
    // A failed rollback must not replace the recovery record that will restore the command.
    assert!(library.rollback(ID, &old.versions[0].sha256, 1).is_err());
    drop(library);
    std::fs::remove_file(&command).unwrap();

    let library = open_test_library(paths).unwrap();
    assert_eq!(command.read_link().unwrap(), paths.launcher(ID));
    assert_eq!(std::fs::read(paths.desktop_file(ID)).unwrap(), desktop);
    assert!(!paths.bin_dir.join("obsidian-editor").is_symlink());
    assert!(library.get(ID).unwrap().last_used.is_some());
}

#[test]
fn interrupted_locate_recovers_the_recorded_path_and_keeps_the_selected_file() {
    for (checkpoint, committed) in [("before-save", false), ("after-save", true)] {
        let env = env();
        let paths = &env.paths;
        let (mut original, _) = make_update(&env);
        let moved = env.downloads.join("Moved.AppImage");
        std::fs::rename(&original.path, &moved).unwrap();
        let status = worker(paths, checkpoint, &moved)
            .env(WORKER_LOCATE, "1")
            .status()
            .unwrap();
        assert_eq!(
            status.signal(),
            Some(rustix::process::Signal::KILL.as_raw())
        );
        let command = paths.bin_dir.join(original.command_name());
        std::fs::remove_file(&command).unwrap();
        std::fs::write(&command, b"command installed independently").unwrap();

        let mut library = open_test_library(paths).unwrap();
        if !committed {
            assert_eq!(library.get(ID), Some(&original));
            assert_eq!(paths.launcher(ID).read_link().unwrap(), original.path);
            assert_eq!(appimage::sha256_file(&moved).unwrap(), original.sha256);
            library.locate_appimage(&original, &moved).unwrap();
        }
        original.path = moved;
        assert_current_installation(&library, &original);
        assert_eq!(
            std::fs::read(&command).unwrap(),
            b"command installed independently"
        );
    }
}

#[test]
fn unresolved_pending_update_does_not_block_other_apps_and_clears_on_removal() {
    let env = env();
    let paths = &env.paths;
    let (old_a, _) = make_update(&env);
    let id_b = "org.kde.krita";
    {
        let mut library = open_test_library(paths).unwrap();
        let b1 = env.downloads.join("Krita-1.0.AppImage");
        Fixture::app(id_b, "Krita", "1.0").write_to(&b1).unwrap();
        library
            .install(&appimage::inspect(&b1).unwrap(), &InstallOptions::default())
            .unwrap();
    }
    interrupt_child(paths, "before-save");
    let command = paths.bin_dir.join("obsidian");
    std::fs::remove_file(&command).unwrap();
    std::fs::write(&command, b"other program").unwrap();

    let mut library = open_test_library(paths).unwrap();
    assert_eq!(library.get(ID), Some(&old_a));

    // App B can still update even while App A's pending update waits on a PATH collision.
    let b2 = env.downloads.join("Krita-2.0.AppImage");
    Fixture::app(id_b, "Krita", "2.0").write_to(&b2).unwrap();
    let b2_info = appimage::inspect(&b2).unwrap();
    library.install_update(id_b, &b2_info, 1).unwrap();
    assert_eq!(library.get(id_b).unwrap().version.as_deref(), Some("2.0"));

    // Removing App A clears its stale pending receipt immediately instead of wedging future installs.
    let plan = library.removal_plan(ID, false).unwrap();
    library.remove(&plan).unwrap();
    assert!(library.get(ID).is_none());
    assert!(
        !paths.state_dir().join("pending-updates").join(ID).exists(),
        "removal should clear the stale pending receipt right away"
    );
    std::fs::remove_file(&command).unwrap();

    // A malformed legacy receipt cannot block per-app updates.
    let legacy = paths.state_dir().join("pending-update/record.json");
    std::fs::create_dir_all(legacy.parent().unwrap()).unwrap();
    std::fs::write(&legacy, b"{not valid json").unwrap();

    let a_new = fixture(&env, "Obsidian-3.0.AppImage", "3.0");
    library.install(&a_new, &InstallOptions::default()).unwrap();
    let a_next = fixture(&env, "Obsidian-3.1.AppImage", "3.1");
    library.install_update(ID, &a_next, 1).unwrap();
    assert_eq!(library.get(ID).unwrap().version.as_deref(), Some("3.1"));
    assert!(
        legacy.is_file(),
        "unreadable legacy receipt stays for diagnosis"
    );
}

#[test]
fn rollback_reinstall_and_removal_clear_an_unreadable_per_app_update_receipt() {
    let env = env();
    let paths = &env.paths;
    let (old, _) = make_update(&env);
    let pending = paths.state_dir().join("pending-updates").join(ID);
    let write_broken_receipt = || {
        std::fs::create_dir_all(&pending).unwrap();
        std::fs::write(pending.join("record.json"), b"{not valid json").unwrap();
    };
    write_broken_receipt();

    let mut library = open_test_library(paths).unwrap();
    library.rollback(ID, &old.versions[0].sha256, 1).unwrap();
    assert_eq!(library.get(ID).unwrap().sha256, old.versions[0].sha256);
    assert!(!pending.exists());

    write_broken_receipt();
    let replacement = fixture(&env, "Obsidian-3.0.AppImage", "3.0");
    library
        .install(&replacement, &InstallOptions::default())
        .unwrap();
    assert!(!pending.exists());

    write_broken_receipt();
    let plan = library.removal_plan(ID, false).unwrap();
    library.remove(&plan).unwrap();
    assert!(library.get(ID).is_none());
    assert!(!pending.exists());

    // Simulate the receipt still being present after the removal was saved.
    write_broken_receipt();
    drop(library);
    assert!(open_test_library(paths).unwrap().get(ID).is_none());
    assert!(!pending.exists());
}

#[test]
fn crash_after_reinstall_clears_superseded_pending_update() {
    let env = env();
    let paths = &env.paths;
    make_update(&env);
    interrupt_child(paths, "before-save");
    let command = paths.bin_dir.join("obsidian");
    std::fs::remove_file(&command).unwrap();
    std::fs::write(&command, b"other program").unwrap();

    // Reinstalling over an unresolved pending update and crashing right after
    // saving library.json must not wedge the app on reopen.
    let replacement = env.downloads.join("Obsidian-3.0.AppImage");
    Fixture::app(ID, "Obsidian", "3.0")
        .write_to(&replacement)
        .unwrap();
    let status = worker(paths, "after-save", &replacement)
        .env(WORKER_REINSTALL, "1")
        .status()
        .unwrap();
    assert_eq!(
        status.signal(),
        Some(rustix::process::Signal::KILL.as_raw())
    );

    let mut library = open_test_library(paths).unwrap();
    assert_eq!(library.get(ID).unwrap().version.as_deref(), Some("3.0"));
    assert!(!paths.state_dir().join("pending-updates").join(ID).exists());

    let next = fixture(&env, "Obsidian-3.1.AppImage", "3.1");
    library.install_update(ID, &next, 1).unwrap();
    assert_eq!(library.get(ID).unwrap().version.as_deref(), Some("3.1"));
}

#[test]
fn updater_process() {
    let Some(home) = std::env::var_os(WORKER_HOME) else {
        return;
    };
    let paths = Paths::under(&PathBuf::from(home));
    let source = std::env::var_os(WORKER_SOURCE)
        .map_or_else(|| paths.staging_dir().join(UPDATE), PathBuf::from);
    let mut library = open_test_library(&paths).unwrap();
    if std::env::var_os(WORKER_ROLLBACK).is_some() {
        let digest = library.get(ID).unwrap().versions[0].sha256.clone();
        library.rollback(ID, &digest, 1).unwrap();
    } else if std::env::var_os(WORKER_LOCATE).is_some() {
        let installed = library.get(ID).unwrap().clone();
        library.locate_appimage(&installed, &source).unwrap();
    } else if std::env::var_os(WORKER_REINSTALL).is_some() {
        let image = appimage::inspect(&source).unwrap();
        let mut settings = AppSettings::default();
        settings.integration.add_to_path = false;
        library
            .install(
                &image,
                &InstallOptions {
                    settings: Some(settings),
                    ..Default::default()
                },
            )
            .unwrap();
    } else {
        let image = appimage::inspect(&source).unwrap();
        library.install_update(ID, &image, 1).unwrap();
    }
    panic!("expected the updater process to be interrupted");
}

fn make_update(env: &Env) -> (AppRecord, AppImageInfo) {
    let paths = &env.paths;
    let mut library = open_test_library(paths).unwrap();
    let mut settings = AppSettings::default();
    settings.integration.add_to_path = true;
    library
        .install(
            &fixture(env, "Obsidian-0.9.AppImage", "0.9"),
            &InstallOptions {
                settings: Some(settings),
                ..Default::default()
            },
        )
        .unwrap();
    library
        .install_update(ID, &fixture(env, "Obsidian-1.0.AppImage", "1.0"), 1)
        .unwrap();
    let old = library.get(ID).unwrap().clone();
    std::fs::create_dir_all(paths.staging_dir()).unwrap();
    let source = paths.staging_dir().join(UPDATE);
    Fixture::app(ID, "Obsidian Editor", "2.0")
        .write_to(&source)
        .unwrap();
    (old, appimage::inspect(&source).unwrap())
}

pub(super) fn open_test_library(paths: &Paths) -> Result<Library> {
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        match Library::open_exclusive(paths.clone()) {
            // Parallel test subprocesses can briefly retain the lock while starting up.
            Err(LibraryError::Io { source, .. })
                if source.kind() == ErrorKind::WouldBlock && Instant::now() < deadline =>
            {
                std::thread::sleep(Duration::from_millis(10));
            }
            result => return result,
        }
    }
}

fn interrupt_child(paths: &Paths, checkpoint: &str) {
    interrupt_child_from(paths, checkpoint, &paths.staging_dir().join(UPDATE));
}

fn interrupt_child_from(paths: &Paths, checkpoint: &str, source: &std::path::Path) {
    let status = worker(paths, checkpoint, source).status().unwrap();
    assert_eq!(
        status.signal(),
        Some(rustix::process::Signal::KILL.as_raw())
    );
    assert_eq!(
        paths.launcher(ID).read_link().unwrap(),
        paths.apps_dir.join(UPDATE)
    );
}

fn worker(paths: &Paths, checkpoint: &str, source: &std::path::Path) -> Command {
    let mut command = Command::new(std::env::current_exe().unwrap());
    command
        .args([
            "--exact",
            "library::tests::update_recovery::updater_process",
        ])
        .env(WORKER_HOME, &paths.home)
        .env(WORKER_SOURCE, source)
        .env(CHECKPOINT, checkpoint);
    command
}
