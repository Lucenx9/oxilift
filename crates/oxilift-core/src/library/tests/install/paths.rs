use super::*;
use std::os::unix::fs::PermissionsExt;

#[test]
fn locating_a_moved_image_preserves_the_installation() {
    let env = env();
    let mut lib = Library::open(env.paths.clone()).unwrap();
    let old = fixture(&env, "Obsidian-1.7.4.AppImage", "1.7.4");
    lib.install(&old, &InstallOptions::default()).unwrap();
    let current = fixture(&env, "Obsidian-1.8.0.AppImage", "1.8.0");
    let id = &current.app_id;
    lib.install_update(id, &current, 2).unwrap();
    lib.update_settings(id, |settings| {
        settings.integration.add_to_path = true;
        settings.menu_name = Some("Notes".into());
        settings.launch.args.push("--safe-mode".into());
        settings.update_source = Some("zsync|https://example.com/notes.zsync".into());
    })
    .unwrap();
    lib.mark_launched(id).unwrap();
    let mut expected = lib.get(id).unwrap().clone();
    let desktop = std::fs::read(env.paths.desktop_file(id)).unwrap();
    let moved = env.downloads.join("Renamed Notes.AppImage");
    std::fs::rename(&expected.path, &moved).unwrap();
    std::fs::set_permissions(&moved, std::fs::Permissions::from_mode(0o644)).unwrap();

    lib.locate_appimage(&expected, &moved).unwrap();

    assert!(!expected.path.exists());
    expected.path = moved;
    assert_current_installation(&lib, &expected);
    assert_eq!(
        expected.path.metadata().unwrap().permissions().mode() & 0o777,
        0o744
    );
    assert_eq!(std::fs::read(env.paths.desktop_file(id)).unwrap(), desktop);
    assert_eq!(
        env.paths
            .bin_dir
            .join(expected.command_name())
            .read_link()
            .unwrap(),
        env.paths.launcher(id)
    );
}

#[test]
fn locating_a_missing_image_rejects_other_bytes_and_stale_requests() {
    let env = env();
    let mut lib = Library::open(env.paths.clone()).unwrap();
    let current = fixture(&env, "Obsidian-1.8.0.AppImage", "1.8.0");
    let installed = lib
        .install(&current, &InstallOptions::default())
        .unwrap()
        .clone();
    let wrong = fixture(&env, "Obsidian-1.7.4.AppImage", "1.7.4");
    let moved = env.downloads.join("Renamed.AppImage");
    std::fs::rename(&installed.path, &moved).unwrap();

    assert!(matches!(
        lib.locate_appimage(&installed, &wrong.path),
        Err(LibraryError::ImageMismatch)
    ));
    assert_eq!(lib.get(&installed.id), Some(&installed));
    let launcher = env.paths.launcher(&installed.id);
    assert_eq!(launcher.read_link().unwrap(), installed.path);

    std::fs::copy(&moved, &installed.path).unwrap();
    assert!(matches!(
        lib.locate_appimage(&installed, &moved),
        Err(LibraryError::ImagePresent)
    ));
    assert_current_installation(&lib, &installed);

    std::fs::remove_file(&installed.path).unwrap();
    lib.locate_appimage(&installed, &moved).unwrap();
    assert!(matches!(
        lib.locate_appimage(&installed, &wrong.path),
        Err(LibraryError::Changed(_))
    ));
    assert_current_installation(
        &lib,
        &AppRecord {
            path: moved,
            ..installed
        },
    );
}

#[test]
fn locating_an_image_with_a_circular_recorded_path() {
    let env = env();
    let mut lib = Library::open(env.paths.clone()).unwrap();
    let image = fixture(&env, "Notes.AppImage", "1.0");
    let mut installed = lib
        .install(&image, &InstallOptions::default())
        .unwrap()
        .clone();
    let broken = installed.path.clone();
    let moved = env.downloads.join("Moved.AppImage");
    std::fs::rename(&broken, &moved).unwrap();
    std::os::unix::fs::symlink(&broken, &broken).unwrap();

    lib.locate_appimage(&installed, &moved).unwrap();

    installed.path = moved;
    assert_current_installation(&lib, &installed);
    assert_eq!(broken.read_link().unwrap(), broken);
}

#[test]
fn failed_locate_save_restores_the_launcher_and_can_retry() {
    let env = env();
    let mut lib = Library::open(env.paths.clone()).unwrap();
    let current = fixture(&env, "Obsidian-1.8.0.AppImage", "1.8.0");
    let mut installed = lib
        .install(&current, &InstallOptions::default())
        .unwrap()
        .clone();
    let moved = env.downloads.join("Moved.AppImage");
    std::fs::rename(&installed.path, &moved).unwrap();
    let state = env.paths.library_file();
    let backup = state.with_extension("backup");
    std::fs::rename(&state, &backup).unwrap();
    std::fs::create_dir(&state).unwrap();

    assert!(matches!(
        lib.locate_appimage(&installed, &moved),
        Err(LibraryError::Io { .. })
    ));
    assert_eq!(lib.get(&installed.id), Some(&installed));
    assert_eq!(
        env.paths.launcher(&installed.id).read_link().unwrap(),
        installed.path
    );
    assert_eq!(appimage::sha256_file(&moved).unwrap(), installed.sha256);

    std::fs::remove_dir(&state).unwrap();
    std::fs::rename(&backup, &state).unwrap();
    lib.locate_appimage(&installed, &moved).unwrap();
    installed.path = moved;
    assert_current_installation(&lib, &installed);
}

#[test]
fn removing_a_reconnected_symlink_preserves_its_target() {
    let env = env();
    let mut lib = Library::open(env.paths.clone()).unwrap();
    let image = fixture(&env, "Obsidian-1.8.0.AppImage", "1.8.0");
    let installed = lib
        .install(&image, &InstallOptions::default())
        .unwrap()
        .clone();
    let moved = env.downloads.join("Moved.AppImage");
    std::fs::rename(&installed.path, &moved).unwrap();
    let link = env.paths.apps_dir.join("Notes.AppImage");
    let target = std::path::Path::new("../Downloads/Moved.AppImage");
    std::os::unix::fs::symlink(target, &link).unwrap();

    lib.locate_appimage(&installed, &link).unwrap();
    let id = &installed.id;
    assert_eq!(lib.get(id).unwrap().path, link);
    lib.remove(&lib.removal_plan(id, false).unwrap()).unwrap();

    let trashed = env.paths.data_home.join("Trash/files/Notes.AppImage");
    assert_eq!(trashed.read_link().unwrap(), target);
    assert_eq!(appimage::sha256_file(&moved).unwrap(), installed.sha256);
}

#[test]
fn locating_a_missing_image_keeps_the_launcher_from_pointing_back_to_itself() {
    let env = env();
    let mut lib = Library::open(env.paths.clone()).unwrap();
    let image = fixture(&env, "Notes.AppImage", "1.0");
    let installed = lib
        .install(&image, &InstallOptions::default())
        .unwrap()
        .clone();
    let moved = env.downloads.join("Moved.AppImage");
    std::fs::rename(&installed.path, &moved).unwrap();
    let launcher = env.paths.launcher(&installed.id);
    fsutil::symlink_atomic(&moved, &launcher).unwrap();
    let alias = env.downloads.join("Alias.AppImage");
    std::os::unix::fs::symlink(&launcher, &alias).unwrap();

    assert!(matches!(
        lib.locate_appimage(&installed, &alias),
        Err(LibraryError::Changed(_))
    ));
    assert_eq!(lib.get(&installed.id), Some(&installed));
    assert_eq!(launcher.read_link().unwrap(), moved);
    assert_eq!(appimage::sha256_file(&alias).unwrap(), installed.sha256);
}

#[test]
fn locating_a_missing_image_does_not_claim_a_kept_path() {
    let env = env();
    let mut lib = Library::open(env.paths.clone()).unwrap();
    let image = fixture(&env, "Notes.AppImage", "1.0");
    let first = lib
        .install(&image, &InstallOptions::default())
        .unwrap()
        .clone();
    let copy = env.downloads.join("Another copy.AppImage");
    std::fs::copy(&first.path, &copy).unwrap();
    let current = lib
        .install(
            &appimage::inspect(&copy).unwrap(),
            &InstallOptions::default(),
        )
        .unwrap()
        .clone();
    std::fs::remove_file(&current.path).unwrap();
    let kept = &current.versions[0];
    assert_eq!(kept.sha256, current.sha256);

    assert!(matches!(
        lib.locate_appimage(&current, &kept.path),
        Err(LibraryError::ImageManaged)
    ));
    assert_eq!(lib.get(&current.id), Some(&current));
    assert!(kept.path.is_file());
}

#[test]
fn adopting_an_alias_keeps_the_file_it_points_to() {
    let env = env();
    let mut lib = Library::open(env.paths.clone()).unwrap();
    let old = fixture(&env, "Obsidian-1.7.4.AppImage", "1.7.4");
    lib.install(&old, &InstallOptions::default()).unwrap();
    let current = fixture(&env, "Obsidian-1.8.0.AppImage", "1.8.0");
    lib.install_update(&current.app_id, &current, 1).unwrap();
    let kept = &lib.get(&old.app_id).unwrap().versions[0].path;
    let alias = env.downloads.join("Kept.AppImage");
    std::os::unix::fs::symlink(kept, &alias).unwrap();
    let info = appimage::inspect(&alias).unwrap();

    let record = lib
        .install(
            &info,
            &InstallOptions {
                mode: InstallMode::InPlace,
                keep_versions: 0,
                ..Default::default()
            },
        )
        .unwrap();

    assert_eq!(
        crate::appimage::sha256_file(&record.path).unwrap(),
        old.sha256
    );
}

#[test]
fn reinstalling_current_image_via_alias_or_unnormalized_path_keeps_active_file() {
    let env = env();
    let mut lib = Library::open(env.paths.clone()).unwrap();
    let image = fixture(&env, "Obsidian-1.7.4.AppImage", "1.7.4");
    let installed = lib
        .install(&image, &InstallOptions::default())
        .unwrap()
        .clone();

    // Case 1: unnormalized path to the same installed file (InstallMode::Move and Copy)
    std::fs::create_dir_all(env.paths.apps_dir.join("sub")).unwrap();
    let unnormalized = env.paths.apps_dir.join("sub/../Obsidian-1.7.4.AppImage");
    assert_ne!(unnormalized, installed.path);
    let info = appimage::inspect(&unnormalized).unwrap();
    let rec = lib
        .install(&info, &InstallOptions::default())
        .unwrap()
        .clone();
    assert!(rec.versions.is_empty());
    assert_eq!(appimage::sha256_file(&rec.path).unwrap(), installed.sha256);

    let rec = lib
        .install(
            &info,
            &InstallOptions {
                mode: InstallMode::Copy,
                ..Default::default()
            },
        )
        .unwrap()
        .clone();
    assert!(rec.versions.is_empty());
    assert_eq!(appimage::sha256_file(&rec.path).unwrap(), installed.sha256);

    // Case 2: reviewed InPlace adopt of a symlink pointing to the current active file
    let alias = env.downloads.join("CurrentAlias.AppImage");
    std::os::unix::fs::symlink(&rec.path, &alias).unwrap();
    let alias_info = appimage::inspect(&alias).unwrap();
    let review = Review {
        installed: Some(Seen::of(&rec)),
        ..review_of(&alias_info, Some(&rec), InstallMode::InPlace)
    };
    let updated = install_reviewed(&mut lib, &env, &alias, review).unwrap();
    assert!(
        updated.versions.is_empty(),
        "current active image must not be recorded as a prunable old version of itself: {:?}",
        updated.versions
    );
    assert_eq!(
        appimage::sha256_file(&updated.path).unwrap(),
        installed.sha256
    );
}

#[test]
fn reinstalling_active_image_via_external_symlink_reuses_installed_path() {
    let env = env();
    let mut lib = Library::open(env.paths.clone()).unwrap();
    let image = fixture(&env, "Obsidian-1.7.4.AppImage", "1.7.4");
    let installed = lib
        .install(&image, &InstallOptions::default())
        .unwrap()
        .clone();

    let alias = env.downloads.join("ActiveAlias.AppImage");
    std::os::unix::fs::symlink(&installed.path, &alias).unwrap();
    let info = appimage::inspect(&alias).unwrap();
    let rec_after_copy = lib
        .install(
            &info,
            &InstallOptions {
                mode: InstallMode::Copy,
                ..Default::default()
            },
        )
        .unwrap()
        .clone();
    assert_eq!(rec_after_copy.path, installed.path);
    assert!(!env.paths.apps_dir.join("ActiveAlias.AppImage").exists());
    assert!(alias.symlink_metadata().is_ok());

    let rec_after_move = lib
        .install(&info, &InstallOptions::default())
        .unwrap()
        .clone();
    assert_eq!(rec_after_move.path, installed.path);
    assert!(alias.symlink_metadata().is_err());
    assert_regular_copy(&installed.path, &installed.sha256);
}

#[test]
fn copy_install_does_not_reuse_a_symlink_in_apps_dir_pointing_to_source() {
    let env = env();
    std::fs::create_dir_all(&env.paths.apps_dir).unwrap();
    let source = fixture(&env, "Obsidian-1.7.4.AppImage", "1.7.4");
    let link = env.paths.apps_dir.join("Obsidian-1.7.4.AppImage");
    std::os::unix::fs::symlink(&source.path, &link).unwrap();

    let mut lib = Library::open(env.paths.clone()).unwrap();
    let rec = lib
        .install(
            &source,
            &InstallOptions {
                mode: InstallMode::Copy,
                ..Default::default()
            },
        )
        .unwrap()
        .clone();
    std::fs::remove_file(&source.path).unwrap();
    assert_ne!(rec.path, link);
    assert_regular_copy(&rec.path, &source.sha256);
}

#[test]
fn direct_move_of_relative_symlink_installs_target_bytes_and_preserves_link_on_rollback() {
    let env = env();
    let target = fixture(&env, "Target.AppImage", "1.0");
    let link = env.downloads.join("Relative.AppImage");
    std::os::unix::fs::symlink("Target.AppImage", &link).unwrap();
    let info = appimage::inspect(&link).unwrap();

    // Failed install preserves the original symlink untouched.
    let mut lib = Library::open(env.paths.clone()).unwrap();
    std::fs::create_dir_all(env.paths.library_file()).unwrap();
    assert!(lib.install(&info, &InstallOptions::default()).is_err());
    assert_eq!(
        link.read_link().unwrap(),
        std::path::Path::new("Target.AppImage")
    );
    std::fs::remove_dir(env.paths.library_file()).unwrap();

    // Moving a symlink out of a non-writable directory must fail without installing.
    let readonly = env.downloads.join("readonly");
    std::fs::create_dir(&readonly).unwrap();
    let locked_link = readonly.join("Locked.AppImage");
    std::os::unix::fs::symlink(&target.path, &locked_link).unwrap();
    let locked_info = appimage::inspect(&locked_link).unwrap();
    let ro = std::os::unix::fs::PermissionsExt::from_mode(0o555);
    let rw = std::os::unix::fs::PermissionsExt::from_mode(0o755);
    std::fs::set_permissions(&readonly, ro).unwrap();
    let write_blocked = std::fs::File::create(readonly.join(".probe")).is_err();
    if write_blocked {
        let move_err = lib.install(&locked_info, &InstallOptions::default());
        assert!(move_err.is_err());
        assert!(locked_link.symlink_metadata().is_ok());
        assert!(lib.apps().is_empty());
    }
    std::fs::set_permissions(&readonly, rw).unwrap();

    // Successful Move copies target bytes into apps_dir and removes the symlink.
    let rec = lib
        .install(&info, &InstallOptions::default())
        .unwrap()
        .clone();
    assert_regular_copy(&rec.path, &target.sha256);
    assert!(link.symlink_metadata().is_err());
    assert!(target.path.is_file());
}

#[test]
fn relative_in_place_install_stores_absolute_path_and_launcher() {
    const WORKER_HOME: &str = "OXILIFT_TEST_RELATIVE_INPLACE";
    if let Some(home) = std::env::var_os(WORKER_HOME) {
        let paths = Paths::under(std::path::Path::new(&home));
        let mut lib = Library::open(paths.clone()).unwrap();
        let info = appimage::inspect(std::path::Path::new("Local.AppImage")).unwrap();
        let rec = lib
            .install(
                &info,
                &InstallOptions {
                    mode: InstallMode::InPlace,
                    ..Default::default()
                },
            )
            .unwrap()
            .clone();
        assert!(rec.path.is_absolute());
        assert_eq!(paths.launcher(&rec.id).read_link().unwrap(), rec.path);
        assert!(paths.launcher(&rec.id).is_file());
        return;
    }
    let env = env();
    Fixture::app("org.example.Local", "Local", "1.0")
        .write_to(&env.downloads.join("Local.AppImage"))
        .unwrap();
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .arg("library::tests::install::paths::relative_in_place_install_stores_absolute_path_and_launcher")
        .arg("--exact")
        .current_dir(&env.downloads)
        .env(WORKER_HOME, &env.paths.home)
        .status()
        .unwrap();
    assert!(status.success());
    let library = Library::open(env.paths).unwrap();
    assert!(library.get("org.example.Local").is_some());
}
