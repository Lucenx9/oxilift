use super::*;

#[test]
fn update_keeps_previous_version_and_rollback_swaps() {
    let env = env();
    let id = "md.obsidian.Obsidian";
    let mut lib = Library::open(env.paths.clone()).unwrap();
    let opts = InstallOptions {
        keep_versions: 1,
        ..Default::default()
    };
    lib.install(&fixture(&env, "Obsidian-1.7.3.AppImage", "1.7.3"), &opts)
        .unwrap();
    lib.update_settings(id, |s| s.integration.add_to_path = true)
        .unwrap();
    lib.install(&fixture(&env, "Obsidian-1.7.4.AppImage", "1.7.4"), &opts)
        .unwrap();

    let app = lib.get(id).unwrap().clone();
    assert_eq!(app.version.as_deref(), Some("1.7.4"));
    assert!(
        app.settings.integration.add_to_path,
        "settings survive updates"
    );
    assert_eq!(app.versions.len(), 1);
    assert_eq!(app.versions[0].version.as_deref(), Some("1.7.3"));
    assert!(app.versions[0].path.starts_with(env.paths.versions_dir(id)));
    assert!(!env.paths.apps_dir.join("Obsidian-1.7.3.AppImage").exists());

    // A third version prunes the oldest (keep 1).
    let pruned = app.versions[0].path.clone();
    lib.install(&fixture(&env, "Obsidian-1.7.5.AppImage", "1.7.5"), &opts)
        .unwrap();
    assert!(!pruned.exists());
    let app = lib.get(id).unwrap().clone();
    assert_eq!(app.versions[0].version.as_deref(), Some("1.7.4"));

    let previous = app.versions[0].sha256.clone();
    drop(lib);
    let mut lib = Library::open(env.paths.clone()).unwrap();
    lib.rollback(id, &previous, 1).unwrap();
    let app = lib.get(id).unwrap();
    assert_eq!(app.version.as_deref(), Some("1.7.4"));
    assert_eq!(app.path, env.paths.apps_dir.join("Obsidian-1.7.4.AppImage"));
    assert_eq!(app.versions[0].version.as_deref(), Some("1.7.5"));
    assert_eq!(
        std::fs::read_link(env.paths.launcher(id)).unwrap(),
        app.path
    );
}

#[test]
fn rollback_uses_an_intact_copy_when_a_newer_copy_is_unusable() {
    for replaced in [false, true] {
        assert_rollback_uses_intact_copy(replaced);
    }
}

fn assert_rollback_uses_intact_copy(replaced: bool) {
    let env = env();
    let mut lib = Library::open(env.paths.clone()).unwrap();
    let old = fixture(&env, "Obsidian-1.0.AppImage", "1.0");
    let id = old.app_id.as_str();
    let original = lib
        .install(&old, &InstallOptions::default())
        .unwrap()
        .path
        .clone();
    let update = fixture(&env, "Obsidian-2.0.AppImage", "2.0");
    lib.install_update(id, &update, 3).unwrap();
    std::fs::copy(&original, &old.path).unwrap();
    lib.install_update(id, &old, 3).unwrap();
    let latest = fixture(&env, "Obsidian-3.0.AppImage", "3.0");
    lib.install_update(id, &latest, 3).unwrap();

    let duplicate = &lib.get(id).unwrap().versions[0];
    assert_eq!(duplicate.sha256, old.sha256);
    assert_ne!(duplicate.path, original);
    let duplicate_path = duplicate.path.clone();
    let replacement = if replaced {
        let replacement = fixture(&env, "Replacement.AppImage", "4.0");
        std::fs::rename(&replacement.path, &duplicate_path).unwrap();
        Some(replacement.sha256)
    } else {
        std::fs::remove_file(&duplicate_path).unwrap();
        None
    };
    let mut lib = Library::open(env.paths.clone()).unwrap();

    lib.rollback(id, &old.sha256, 3).unwrap();

    assert_eq!(lib.get(id).unwrap().sha256, old.sha256);
    assert_eq!(
        appimage::sha256_file(&env.paths.launcher(id)).unwrap(),
        old.sha256
    );
    if let Some(sha256) = replacement {
        assert_eq!(appimage::sha256_file(&duplicate_path).unwrap(), sha256);
    }
}

#[test]
fn rollback_preserves_the_version_after_locating_a_renamed_image() {
    let env = env();
    let mut lib = Library::open(env.paths.clone()).unwrap();
    let old = fixture(&env, "Obsidian-1.7.4.AppImage", "");
    let installed = lib
        .install(&old, &InstallOptions::default())
        .unwrap()
        .clone();
    let renamed = env.downloads.join("Notes.AppImage");
    std::fs::rename(&installed.path, &renamed).unwrap();
    lib.locate_appimage(&installed, &renamed).unwrap();
    let current = fixture(&env, "Obsidian-1.8.0.AppImage", "1.8.0");
    lib.install_update(&old.app_id, &current, 1).unwrap();

    lib.rollback(&old.app_id, &old.sha256, 1).unwrap();

    let restored = lib.get(&old.app_id).unwrap();
    assert_eq!(restored.sha256, old.sha256);
    assert_eq!(restored.version.as_deref(), Some("1.7.4"));
}

#[test]
fn rollback_can_recover_a_prerelease_missing_from_an_older_record() {
    let env = env();
    let mut lib = Library::open(env.paths.clone()).unwrap();
    let mut old = fixture(&env, "Obsidian-1.7.4-rc.3+git.7.AppImage", "");
    // Older versions saved only the numeric prefix for this filename.
    old.version = Some("1.7.4".into());
    lib.install(&old, &InstallOptions::default()).unwrap();
    let current = fixture(&env, "Obsidian-1.8.0.AppImage", "1.8.0");
    lib.install_update(&old.app_id, &current, 1).unwrap();

    lib.rollback(&old.app_id, &old.sha256, 1).unwrap();

    let restored = lib.get(&old.app_id).unwrap();
    assert_eq!(restored.version.as_deref(), Some("1.7.4-rc.3+git.7"));
}

#[test]
fn rollback_uses_the_original_filename_for_a_blank_desktop_name() {
    let env = env();
    let mut lib = Library::open(env.paths.clone()).unwrap();
    let id = "org.example.Tool";
    let occupied = env.paths.apps_dir.join("Tool.AppImage");
    std::fs::create_dir_all(&env.paths.apps_dir).unwrap();
    std::fs::write(&occupied, b"unrelated file").unwrap();
    let original = env.downloads.join("Tool.AppImage");
    Fixture::app(id, "", "1.0").write_to(&original).unwrap();
    let old = appimage::inspect(&original).unwrap();
    let installed = lib.install(&old, &InstallOptions::default()).unwrap();
    assert_eq!(installed.path, env.paths.apps_dir.join("Tool (2).AppImage"));
    let newer = env.downloads.join("Tool-2.0.AppImage");
    Fixture::app(id, "Tool", "2.0").write_to(&newer).unwrap();
    lib.install(
        &appimage::inspect(&newer).unwrap(),
        &InstallOptions::default(),
    )
    .unwrap();
    assert!(lib.get(id).unwrap().versions[0]
        .path
        .starts_with(env.paths.versions_dir(id)));

    let mut lib = Library::open(env.paths.clone()).unwrap();
    lib.rollback(id, &old.sha256, 2).unwrap();

    let restored = lib.get(id).unwrap();
    assert_eq!(restored.name, "Tool");
    assert_eq!(restored.path, env.paths.apps_dir.join("Tool (2).AppImage"));
    assert_eq!(restored.sha256, old.sha256);
    assert_eq!(std::fs::read(occupied).unwrap(), b"unrelated file");
}

#[test]
fn pruning_keeps_unrelated_objects_at_old_version_paths() {
    for directory in [false, true] {
        let env = env();
        let mut lib = Library::open(env.paths.clone()).unwrap();
        let old = fixture(&env, "Obsidian-1.7.4.AppImage", "1.7.4");
        lib.install(&old, &InstallOptions::default()).unwrap();
        let current = fixture(&env, "Obsidian-1.8.0.AppImage", "1.8.0");
        lib.install_update(&current.app_id, &current, 1).unwrap();
        let old_path = &lib.get(&old.app_id).unwrap().versions[0].path;
        std::fs::remove_file(old_path).unwrap();
        let unrelated = if directory {
            std::fs::create_dir(old_path).unwrap();
            old_path.join("keep")
        } else {
            old_path.clone()
        };
        std::fs::write(&unrelated, b"keep").unwrap();

        let newest = fixture(&env, "Obsidian-1.9.0.AppImage", "1.9.0");
        lib.install_update(&newest.app_id, &newest, 1).unwrap();

        assert_eq!(std::fs::read(unrelated).unwrap(), b"keep");
        assert_eq!(lib.get(&old.app_id).unwrap().versions.len(), 1);
    }
}

#[test]
fn rollback_rejects_replaced_kept_bytes() {
    let env = env();
    let mut lib = Library::open(env.paths.clone()).unwrap();
    let old = fixture(&env, "Obsidian.AppImage", "1.7.4");
    lib.install(&old, &InstallOptions::default()).unwrap();
    let current = fixture(&env, "Obsidian.AppImage", "1.8.0");
    lib.install_update(&current.app_id, &current, 1).unwrap();
    drop(lib);
    let mut lib = Library::open(env.paths.clone()).unwrap();
    let kept = &lib.get(&old.app_id).unwrap().versions[0];
    let replacement = fixture(&env, "replacement.AppImage", "1.0.0");
    std::fs::rename(replacement.path, &kept.path).unwrap();

    let error = lib.rollback(&old.app_id, &old.sha256, 1).unwrap_err();

    assert!(matches!(error, LibraryError::Changed(_)));
    assert_eq!(lib.get(&old.app_id).unwrap().sha256, current.sha256);
    assert_eq!(
        appimage::sha256_file(&env.paths.launcher(&old.app_id)).unwrap(),
        current.sha256
    );
}

#[test]
fn rollback_restores_an_app_when_its_current_file_is_missing() {
    let env = env();
    let mut lib = Library::open(env.paths.clone()).unwrap();
    let old = fixture(&env, "Obsidian-1.7.4.AppImage", "1.7.4");
    lib.install(&old, &InstallOptions::default()).unwrap();
    let current = fixture(&env, "Obsidian-1.8.0.AppImage", "1.8.0");
    lib.install_update(&current.app_id, &current, 1).unwrap();
    std::fs::remove_file(&lib.get(&old.app_id).unwrap().path).unwrap();

    lib.rollback(&old.app_id, &old.sha256, 1).unwrap();

    let lib = Library::open(env.paths.clone()).unwrap();
    let restored = lib.get(&old.app_id).unwrap();
    assert_eq!(appimage::sha256_file(&restored.path).unwrap(), old.sha256);
    assert!(restored.versions.is_empty());
    assert_eq!(
        env.paths.launcher(&old.app_id).read_link().unwrap(),
        restored.path
    );
}

#[test]
fn rollback_leaves_an_unrelated_replacement_at_its_path() {
    let env = env();
    let mut lib = Library::open(env.paths.clone()).unwrap();
    let old = fixture(&env, "Obsidian-1.0.AppImage", "1.0");
    lib.install(&old, &InstallOptions::default()).unwrap();
    let current = fixture(&env, "Obsidian-2.0.AppImage", "2.0");
    lib.install_update(&current.app_id, &current, 1).unwrap();
    let unrelated = lib.get(&old.app_id).unwrap().path.clone();
    std::fs::write(&unrelated, b"unrelated file").unwrap();

    lib.rollback(&old.app_id, &old.sha256, 1).unwrap();

    assert_eq!(std::fs::read(unrelated).unwrap(), b"unrelated file");
    let app = lib.get(&old.app_id).unwrap();
    assert_eq!(app.sha256, old.sha256);
    assert!(app.versions.is_empty());
}

#[test]
fn rollback_preserves_a_retained_relative_symlink() {
    let env = env();
    let mut lib = Library::open(env.paths.clone()).unwrap();
    let old = fixture(&env, "Obsidian-1.0.AppImage", "1.0");
    lib.install(&old, &InstallOptions::default()).unwrap();
    let current = fixture(&env, "Obsidian-2.0.AppImage", "2.0");
    let alias = env.paths.apps_dir.join("Obsidian-link.AppImage");
    std::os::unix::fs::symlink("../Downloads/Obsidian-2.0.AppImage", &alias).unwrap();
    let info = appimage::inspect(&alias).unwrap();
    lib.install_reviewed(
        stage(
            &env.paths,
            &alias,
            Review {
                sha256: info.sha256,
                installed: lib.get(&old.app_id).map(Seen::of),
                keep_both: false,
                integration: Integration::default(),
                menu_name: None,
                mode: InstallMode::InPlace,
            },
        )
        .unwrap(),
        1,
    )
    .unwrap();

    lib.rollback(&old.app_id, &old.sha256, 1).unwrap();

    let kept = &lib.get(&old.app_id).unwrap().versions[0];
    assert_eq!(appimage::sha256_file(&kept.path).unwrap(), current.sha256);
    lib.rollback(&old.app_id, &current.sha256, 1).unwrap();
    assert_eq!(lib.get(&old.app_id).unwrap().path, alias);
}

#[test]
fn rollback_works_when_the_id_comes_from_the_filename() {
    let env = env();
    let mut lib = Library::open(env.paths.clone()).unwrap();
    let bare = |file: &str, version: &str| {
        let path = env.downloads.join(file);
        Fixture::default()
            .file("AppRun", b"\x7fELF fake")
            .file("pad", version.as_bytes())
            .write_to(&path)
            .unwrap();
        appimage::inspect(&path).unwrap()
    };
    // Same filename for both: the kept copy gets a hash prefix.
    let old = bare("Demo.AppImage", "1.0");
    lib.install(&old, &InstallOptions::default()).unwrap();
    let current = bare("Demo.AppImage", "2.0");
    assert_eq!(current.app_id, old.app_id);
    lib.install(&current, &InstallOptions::default()).unwrap();

    lib.rollback(&old.app_id, &old.sha256, 1).unwrap();

    let app = lib.get(&old.app_id).unwrap();
    assert_eq!(app.sha256, old.sha256);
    assert_eq!(app.name, "Demo");
    assert_eq!(lib.apps().len(), 1);
}
