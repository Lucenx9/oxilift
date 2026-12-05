use std::fs;
use std::os::unix::fs::symlink;

use super::*;

fn unavailable(env: &Env) {
    fs::write(env.paths.data_home.join("Trash"), b"unavailable").unwrap();
}

#[test]
fn only_separate_permanent_confirmation_deletes_the_reviewed_selection() {
    let env = env();
    let mut lib = Library::open(env.paths.clone()).unwrap();
    let app = install(&env, &mut lib, "Fallback.AppImage");
    let data = env.paths.config_home.join("Obsidian");
    fs::create_dir_all(&data).unwrap();
    fs::write(data.join("notes"), b"keep").unwrap();
    let plan = lib.removal_plan(&app.id, false).unwrap();
    unavailable(&env);

    assert!(
        matches!(lib.remove(&plan), Err(LibraryError::TrashUnavailable { path, .. }) if path == app.path)
    );
    drop(lib); // Cancel the second dialog and reopen the library.
    let mut lib = Library::open(env.paths.clone()).unwrap();
    assert_eq!(lib.get(&app.id), Some(&app));
    assert_eq!(appimage::sha256_file(&app.path).unwrap(), app.sha256);
    assert!(env.paths.desktop_file(&app.id).is_file());

    let freed = lib.remove_permanently(&plan).unwrap();
    assert_eq!(freed, app.size + plan.total_selected());
    assert!(!app.path.exists());
    let reopened = Library::open(env.paths).unwrap();
    assert!(reopened.get(&app.id).is_none());
    assert_eq!(fs::read(data.join("notes")).unwrap(), b"keep");
}

#[test]
fn permanent_confirmation_rechecks_the_reviewed_image_and_adopted_link_target() {
    let env = env();
    let source = fixture(&env, "Target.AppImage", "1");
    fs::create_dir_all(&env.paths.apps_dir).unwrap();
    let link = env.paths.apps_dir.join("Adopted.AppImage");
    symlink("../Downloads/Target.AppImage", &link).unwrap();
    let mut lib = Library::open(env.paths.clone()).unwrap();
    let app = lib
        .install(
            &appimage::inspect(&link).unwrap(),
            &InstallOptions {
                mode: InstallMode::InPlace,
                ..Default::default()
            },
        )
        .unwrap()
        .clone();
    unavailable(&env);
    let plan = lib.removal_plan(&app.id, true).unwrap();
    assert!(matches!(
        lib.remove(&plan),
        Err(LibraryError::TrashUnavailable { .. })
    ));

    let replacement = env.downloads.join("replacement");
    fs::copy(&source.path, &replacement).unwrap();
    fs::rename(replacement, &source.path).unwrap();
    assert!(matches!(
        lib.remove_permanently(&plan),
        Err(LibraryError::Changed(_))
    ));
    assert!(link.is_symlink() && env.paths.desktop_file(&app.id).exists());

    let fresh = lib.removal_plan(&app.id, true).unwrap();
    lib.remove_permanently(&fresh).unwrap();
    assert!(!link.is_symlink());
    assert_eq!(appimage::sha256_file(&source.path).unwrap(), source.sha256);
}

#[test]
fn a_racing_replacement_survives_the_permanent_rename_aside_check() {
    let env = env();
    let mut lib = Library::open(env.paths.clone()).unwrap();
    let app = install(&env, &mut lib, "Race.AppImage");
    let plan = lib.removal_plan(&app.id, true).unwrap();
    assert!(plan.reviewed_image(&app).unwrap().is_some());
    fs::rename(&app.path, env.downloads.join("reviewed")).unwrap();
    symlink("foreign-target", &app.path).unwrap();
    assert!(matches!(
        plan.delete_image(&app),
        Err(LibraryError::Changed(_))
    ));
    assert_eq!(
        fs::read_link(&app.path).unwrap(),
        std::path::Path::new("foreign-target")
    );
    assert!(env.paths.desktop_file(&app.id).exists());
}

#[test]
fn failed_cleanup_after_permanent_deletion_retains_a_fresh_cleanup_only_retry() {
    let env = env();
    let mut lib = Library::open(env.paths.clone()).unwrap();
    let app = install(&env, &mut lib, "Permanent.AppImage");
    unavailable(&env);
    let plan = lib.removal_plan(&app.id, false).unwrap();
    assert!(matches!(
        lib.remove(&plan),
        Err(LibraryError::TrashUnavailable { .. })
    ));
    let applications = env.paths.applications_dir();
    let saved = env.downloads.join("desktop-entries");
    fs::rename(&applications, &saved).unwrap();
    fs::write(&applications, b"blocked").unwrap();
    assert!(matches!(
        lib.remove_permanently(&plan),
        Err(LibraryError::Io { .. })
    ));
    assert!(!app.path.exists());
    fs::write(&app.path, b"replacement").unwrap();
    fs::remove_file(&applications).unwrap();
    fs::rename(saved, &applications).unwrap();
    let mut reopened = Library::open(env.paths.clone()).unwrap();
    assert!(matches!(
        reopened.remove_permanently(&plan),
        Err(LibraryError::Changed(_))
    ));
    let fresh = reopened.removal_plan(&app.id, false).unwrap();
    assert!(!fresh.includes_image());
    reopened.remove(&fresh).unwrap();
    assert_eq!(fs::read(&app.path).unwrap(), b"replacement");
    assert!(!env.paths.desktop_file(&app.id).exists());
}

#[test]
fn group_writable_home_trash_requires_explicit_permanent_confirmation() {
    use std::os::unix::fs::PermissionsExt;
    let env = env();
    let mut lib = Library::open(env.paths.clone()).unwrap();
    let app = install(&env, &mut lib, "Mode.AppImage");
    let trash = env.paths.data_home.join("Trash");
    fs::create_dir(&trash).unwrap();
    fs::set_permissions(&trash, fs::Permissions::from_mode(0o775)).unwrap();
    let plan = lib.removal_plan(&app.id, true).unwrap();
    assert!(
        matches!(lib.remove(&plan), Err(LibraryError::TrashUnavailable { path, .. }) if path == app.path)
    );
    assert_eq!(fs::read_dir(&trash).unwrap().count(), 0);
    assert_eq!(appimage::sha256_file(&app.path).unwrap(), app.sha256);

    lib.remove_permanently(&plan).unwrap();
    assert!(lib.get(&app.id).is_none());
    assert!(!app.path.exists());
}

#[test]
fn permanent_confirmation_rechecks_self_updates_and_the_packaged_identity() {
    let env = env();
    let mut lib = Library::open(env.paths.clone()).unwrap();
    let path = env.downloads.join("Self.AppImage");
    let write = |path: &std::path::Path, id, version| {
        Fixture::app(id, "Self", version)
            .file("resources/app-update.yml", b"provider: generic\n")
            .write_to(path)
            .unwrap();
    };
    write(&path, "org.example.Self", "1");
    let app = lib
        .install(
            &appimage::inspect(&path).unwrap(),
            &InstallOptions::default(),
        )
        .unwrap()
        .clone();
    unavailable(&env);
    let initial = lib.removal_plan(&app.id, false).unwrap();
    assert!(matches!(
        lib.remove(&initial),
        Err(LibraryError::TrashUnavailable { .. })
    ));

    write(&app.path, "org.example.Self", "2.0");
    assert!(matches!(
        lib.remove_permanently(&initial),
        Err(LibraryError::Changed(_))
    ));
    write(&app.path, "org.example.Foreign", "3.0");
    let foreign = lib.removal_plan(&app.id, false).unwrap();
    assert!(matches!(
        lib.remove_permanently(&foreign),
        Err(LibraryError::Changed(_))
    ));
    assert!(app.path.is_file());

    write(&app.path, "org.example.Self", "4.0");
    let updated = lib.removal_plan(&app.id, false).unwrap();
    assert!(matches!(
        lib.remove(&updated),
        Err(LibraryError::TrashUnavailable { .. })
    ));
    lib.remove_permanently(&updated).unwrap();
    assert!(!app.path.exists());
}
