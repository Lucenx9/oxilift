use super::*;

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
