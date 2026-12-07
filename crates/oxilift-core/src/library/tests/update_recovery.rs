use std::os::unix::process::ExitStatusExt;
use std::process::Command;

use super::*;

const WORKER_HOME: &str = "OXILIFT_TEST_INTERRUPT_UPDATE_HOME";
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
fn interrupted_update_restores_the_installed_version_and_can_retry() {
    let env = env();
    let paths = &env.paths;
    let (old, new) = make_update(&env);
    let desktop = std::fs::read(paths.desktop_file(ID)).unwrap();
    interrupt_child(paths, "before-save");
    assert_ne!(std::fs::read(paths.desktop_file(ID)).unwrap(), desktop);

    let mut library = Library::open_exclusive(paths.clone()).unwrap();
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
fn committed_update_survives_interruption_before_cleanup() {
    let env = env();
    let paths = &env.paths;
    let (old, new) = make_update(&env);
    interrupt_child(paths, "after-save");
    assert!(paths.bin_dir.join("obsidian").is_symlink());

    let mut library = Library::open_exclusive(paths.clone()).unwrap();
    let current = library.get(ID).unwrap().clone();
    assert_eq!(current.sha256, new.sha256);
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
fn updater_process() {
    let Some(home) = std::env::var_os(WORKER_HOME) else {
        return;
    };
    let paths = Paths::under(&PathBuf::from(home));
    let image = appimage::inspect(&paths.staging_dir().join(UPDATE)).unwrap();
    let mut library = Library::open_exclusive(paths).unwrap();
    library.install_update(ID, &image, 2).unwrap();
    panic!("expected the updater process to be interrupted");
}

fn make_update(env: &Env) -> (AppRecord, AppImageInfo) {
    let paths = &env.paths;
    let mut library = Library::open_exclusive(paths.clone()).unwrap();
    let mut settings = AppSettings::default();
    settings.integration.add_to_path = true;
    let old = library
        .install(
            &fixture(env, "Obsidian-1.0.AppImage", "1.0"),
            &InstallOptions {
                settings: Some(settings),
                ..Default::default()
            },
        )
        .unwrap()
        .clone();
    std::fs::create_dir_all(paths.staging_dir()).unwrap();
    let source = paths.staging_dir().join(UPDATE);
    Fixture::app(ID, "Obsidian Editor", "2.0")
        .write_to(&source)
        .unwrap();
    (old, appimage::inspect(&source).unwrap())
}

fn interrupt_child(paths: &Paths, checkpoint: &str) {
    let status = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "library::tests::update_recovery::updater_process",
        ])
        .env(WORKER_HOME, &paths.home)
        .env(CHECKPOINT, checkpoint)
        .status()
        .unwrap();
    assert_eq!(
        status.signal(),
        Some(rustix::process::Signal::KILL.as_raw())
    );
    assert_eq!(
        paths.launcher(ID).read_link().unwrap(),
        paths.apps_dir.join(UPDATE)
    );
}
