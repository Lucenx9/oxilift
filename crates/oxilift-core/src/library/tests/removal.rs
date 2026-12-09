use super::*;
mod permanent;
mod trash;

fn install(env: &Env, lib: &mut Library, name: &str) -> AppRecord {
    lib.install(&fixture(env, name, "1"), &InstallOptions::default())
        .unwrap()
        .clone()
}

#[test]
fn removal_plan_lists_everything_and_keeps_user_data_by_default() {
    let env = env();
    let id = "md.obsidian.Obsidian";
    let mut lib = Library::open(env.paths.clone()).unwrap();
    lib.install(
        &fixture(&env, "Obsidian-1.7.3.AppImage", "1.7.3"),
        &InstallOptions::default(),
    )
    .unwrap();
    lib.install(
        &fixture(&env, "Obsidian-1.7.4.AppImage", "1.7.4"),
        &InstallOptions::default(),
    )
    .unwrap();
    let vault = env.paths.config_home.join("obsidian");
    std::fs::create_dir_all(&vault).unwrap();
    std::fs::write(vault.join("notes.md"), b"keep me").unwrap();

    let plan = lib.removal_plan(id, false).unwrap();
    let kinds = |k| plan.items.iter().filter(move |i| i.kind == k);
    assert_eq!(kinds(RemovalKind::AppImage).count(), 1);
    assert!(kinds(RemovalKind::OldVersion).count() >= 1);
    let old_bytes: u64 = kinds(RemovalKind::OldVersion).map(|i| i.size).sum();
    assert_eq!(
        old_bytes,
        crate::fsutil::disk_usage(&env.paths.versions_dir(id)),
        "kept versions are counted once, not again with their folder"
    );
    assert!(kinds(RemovalKind::Integration).any(|i| i.path == env.paths.desktop_file(id)));
    let data: Vec<_> = kinds(RemovalKind::UserData).collect();
    assert_eq!(data.len(), 1);
    assert!(!data[0].selected);
    let expected: u64 = plan
        .items
        .iter()
        .filter(|i| matches!(i.kind, RemovalKind::Integration | RemovalKind::OldVersion))
        .map(|i| i.size)
        .sum();
    assert_eq!(plan.total_selected(), expected);

    let freed = lib.remove(&plan).unwrap();
    assert_eq!(freed, expected);
    assert!(lib.get(id).is_none());
    assert!(vault.join("notes.md").exists(), "user data untouched");
    assert!(!env.paths.desktop_file(id).exists());
    assert!(!env.paths.versions_dir(id).exists());
    assert!(std::fs::read_dir(&env.paths.apps_dir)
        .unwrap()
        .next()
        .is_none());
}

#[test]
fn ticking_user_data_deletes_it() {
    let env = env();
    let id = "md.obsidian.Obsidian";
    let mut lib = Library::open(env.paths.clone()).unwrap();
    lib.install(
        &fixture(&env, "Obsidian-1.7.4.AppImage", "1.7.4"),
        &InstallOptions::default(),
    )
    .unwrap();
    let data = env.paths.data_home.join("Obsidian");
    std::fs::create_dir_all(&data).unwrap();
    let mut plan = lib.removal_plan(id, false).unwrap();
    plan.set_selected(&data.canonicalize().unwrap(), true);
    lib.remove(&plan).unwrap();
    assert!(!data.exists());
}

#[test]
fn a_removal_plan_is_stale_once_the_file_is_replaced_on_disk() {
    for replaced_before_review in [false, true] {
        let env = env();
        let image = fixture(&env, "Obsidian-1.0.AppImage", "1.0");
        let mut lib = Library::open(env.paths.clone()).unwrap();
        let record = lib
            .install(&image, &InstallOptions::default())
            .unwrap()
            .clone();
        let other = env.downloads.join("other.AppImage");
        std::fs::write(&other, b"unrelated file").unwrap();
        let replace = || std::fs::rename(&other, &record.path).unwrap();
        if replaced_before_review {
            replace();
        }
        let plan = lib.removal_plan(&record.id, false).unwrap();
        if !replaced_before_review {
            replace();
        }

        assert!(matches!(lib.remove(&plan), Err(LibraryError::Changed(_))));
        assert_eq!(std::fs::read(&record.path).unwrap(), b"unrelated file");
        assert_eq!(lib.get(&record.id), Some(&record));
        assert!(env.paths.desktop_file(&record.id).exists());
    }
}

#[test]
fn removal_never_deletes_a_folder_found_where_a_file_was() {
    let env = env();
    let mut lib = Library::open(env.paths.clone()).unwrap();
    let old = fixture(&env, "Obsidian-1.7.4.AppImage", "1.7.4");
    lib.install(&old, &InstallOptions::default()).unwrap();
    let new = fixture(&env, "Obsidian-1.8.0.AppImage", "1.8.0");
    // An update keeps the old version at its path in the apps folder.
    lib.install_update(&new.app_id, &new, 2).unwrap();
    let rec = lib.get(&new.app_id).unwrap().clone();
    assert!(!rec.versions[0]
        .path
        .starts_with(env.paths.versions_dir(&rec.id)));
    // Folders now sit where the app and its kept version were.
    let swapped = [rec.path.clone(), rec.versions[0].path.clone()];
    for path in &swapped {
        std::fs::remove_file(path).unwrap();
        std::fs::create_dir(path).unwrap();
        std::fs::write(path.join("keep"), b"x").unwrap();
    }
    let plan = lib.removal_plan(&rec.id, false).unwrap();
    let counted = |p: &std::path::PathBuf| {
        plan.items
            .iter()
            .find(|i| &i.path == p)
            .map_or(0, |i| i.size)
    };
    assert!(
        swapped.iter().all(|p| counted(p) == 0),
        "skipped folders free nothing"
    );
    lib.remove(&plan).unwrap();
    for path in &swapped {
        assert!(path.join("keep").exists(), "{} was kept", path.display());
    }
    let launcher = env.paths.launcher(&rec.id);
    assert!(
        launcher.symlink_metadata().is_err(),
        "the launcher link was removed"
    );
}

#[test]
fn removal_keeps_the_versions_folder_holding_a_folder_put_there() {
    let env = env();
    let mut lib = Library::open(env.paths.clone()).unwrap();
    let old = fixture(&env, "Obsidian-1.7.4.AppImage", "1.7.4");
    lib.install(&old, &InstallOptions::default()).unwrap();
    let new = fixture(&env, "Obsidian-1.8.0.AppImage", "1.8.0");
    let rec = lib
        .install(&new, &InstallOptions::default())
        .unwrap()
        .clone();
    let kept = rec.versions[0].path.clone();
    assert!(kept.starts_with(env.paths.versions_dir(&rec.id)));
    let mut plan = lib.removal_plan(&rec.id, false).unwrap();
    // Unticked on its own, then replaced after the dialog opened.
    plan.set_selected(&kept, false);
    std::fs::remove_file(&kept).unwrap();
    std::fs::create_dir(&kept).unwrap();
    std::fs::write(kept.join("keep"), b"x").unwrap();
    lib.remove(&plan).unwrap();
    assert!(kept.join("keep").exists(), "the folder was kept");
}

#[test]
fn removal_keeps_unticked_versions_and_never_follows_a_linked_folder() {
    let env = env();
    let mut lib = Library::open(env.paths.clone()).unwrap();
    let old = fixture(&env, "Obsidian-1.7.4.AppImage", "1.7.4");
    lib.install(&old, &InstallOptions::default()).unwrap();
    let new = fixture(&env, "Obsidian-1.8.0.AppImage", "1.8.0");
    let rec = lib
        .install(&new, &InstallOptions::default())
        .unwrap()
        .clone();
    let kept = rec.versions[0].path.clone();
    // The metadata folder is now a link to someone else's files.
    let elsewhere = env.downloads.join("elsewhere");
    std::fs::create_dir(&elsewhere).unwrap();
    std::fs::write(elsewhere.join("theirs"), b"x").unwrap();
    let meta = env.paths.app_meta_dir(&rec.id);
    std::fs::remove_dir_all(&meta).unwrap();
    std::os::unix::fs::symlink(&elsewhere, &meta).unwrap();
    let mut plan = lib.removal_plan(&rec.id, false).unwrap();
    plan.set_selected(&kept, false);
    lib.remove(&plan).unwrap();
    assert!(kept.exists(), "the unticked version was kept");
    assert!(
        elsewhere.join("theirs").exists(),
        "the link wasn't followed"
    );
    assert!(meta.symlink_metadata().is_err(), "the link itself went");
}

#[test]
fn removal_handles_a_replaced_versions_directory() {
    for link in [false, true] {
        let env = env();
        let mut lib = Library::open(env.paths.clone()).unwrap();
        let old = fixture(&env, "Obsidian-1.7.4.AppImage", "1.7.4");
        lib.install(&old, &InstallOptions::default()).unwrap();
        let new = fixture(&env, "Obsidian-1.8.0.AppImage", "1.8.0");
        let rec = lib
            .install(&new, &InstallOptions::default())
            .unwrap()
            .clone();
        let versions = env.paths.versions_dir(&rec.id);
        let elsewhere = env.downloads.join("elsewhere");
        std::fs::rename(&versions, &elsewhere).unwrap();
        let old_name = rec.versions[0].path.file_name().unwrap();
        if link {
            std::os::unix::fs::symlink(&elsewhere, &versions).unwrap();
        } else {
            std::fs::write(&versions, b"replacement").unwrap();
        }

        let plan = lib.removal_plan(&rec.id, false).unwrap();
        let old_item = |path| {
            plan.items
                .iter()
                .find(|i| &i.path == path)
                .map_or(0, |i| i.size)
        };
        assert_eq!(
            [old_item(&rec.versions[0].path), old_item(&versions)],
            [0, 0]
        );
        assert_eq!(lib.remove(&plan).unwrap(), plan.total_selected());
        assert!(
            versions.symlink_metadata().is_ok() && elsewhere.join(old_name).exists(),
            "both the replacement entry and the displaced version survive"
        );
    }
}

#[test]
fn failed_removal_keeps_the_appimage_and_its_library_record() {
    let env = env();
    let mut lib = Library::open(env.paths.clone()).unwrap();
    let app = fixture(&env, "Obsidian-1.7.4.AppImage", "1.7.4");
    let rec = lib
        .install(&app, &InstallOptions::default())
        .unwrap()
        .clone();
    let plan = lib.removal_plan(&rec.id, false).unwrap();
    let applications = env.paths.applications_dir();
    std::fs::rename(&applications, env.downloads.join("applications")).unwrap();
    std::fs::write(&applications, b"replacement").unwrap();

    assert!(matches!(lib.remove(&plan), Err(LibraryError::Io { .. })));
    assert!(rec.path.is_file());
    assert!(lib.get(&rec.id).is_some());
    let reopened = Library::open(env.paths.clone()).unwrap();
    assert!(reopened.get(&rec.id).is_some());
}

#[test]
fn removal_preserves_bytes_at_a_replaced_version_path() {
    for replaced_before_review in [true, false] {
        let env = env();
        let mut lib = Library::open(env.paths.clone()).unwrap();
        let old = fixture(&env, "Obsidian-1.7.4.AppImage", "1.7.4");
        lib.install(&old, &InstallOptions::default()).unwrap();
        let new = fixture(&env, "Obsidian-1.8.0.AppImage", "1.8.0");
        let app = lib.install(&new, &InstallOptions::default()).unwrap();
        let kept = app.versions[0].path.clone();
        let replace = || std::fs::write(&kept, b"unrelated file").unwrap();
        if replaced_before_review {
            replace();
        }
        let plan = lib.removal_plan(&new.app_id, false).unwrap();
        assert_eq!(
            plan.items.iter().any(|item| item.path == kept),
            !replaced_before_review
        );
        if !replaced_before_review {
            replace();
        }
        lib.remove(&plan).unwrap();
        assert_eq!(std::fs::read(&kept).unwrap(), b"unrelated file");
    }
}

#[test]
fn uninstall_keeps_replacements_left_behind_by_pruning() {
    let env = env();
    let mut lib = Library::open(env.paths.clone()).unwrap();
    let opts = InstallOptions {
        keep_versions: 1,
        ..Default::default()
    };
    let old = fixture(&env, "Obsidian-1.0.AppImage", "1.0");
    lib.install(&old, &opts).unwrap();
    let next = fixture(&env, "Obsidian-2.0.AppImage", "2.0");
    let kept = lib.install(&next, &opts).unwrap().versions[0].path.clone();
    std::fs::write(&kept, b"unrelated file").unwrap();
    let current = fixture(&env, "Obsidian-3.0.AppImage", "3.0");
    let record = lib.install(&current, &opts).unwrap();
    assert_eq!(record.versions.len(), 1);
    assert_ne!(record.versions[0].path, kept);

    let plan = lib.removal_plan(&current.app_id, false).unwrap();
    lib.remove(&plan).unwrap();

    assert_eq!(std::fs::read(&kept).unwrap(), b"unrelated file");
}

#[test]
fn failed_removal_of_a_kept_version_keeps_the_library_record() {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};

    let env = env();
    let mut lib = Library::open(env.paths.clone()).unwrap();
    let old = fixture(&env, "Obsidian-1.0.AppImage", "1.0");
    lib.install(&old, &InstallOptions::default()).unwrap();
    let next = fixture(&env, "Obsidian-2.0.AppImage", "2.0");
    let record = lib
        .install(&next, &InstallOptions::default())
        .unwrap()
        .clone();
    let plan = lib.removal_plan(&record.id, false).unwrap();
    let versions = env.paths.versions_dir(&record.id);
    let metadata = versions.metadata().unwrap();
    if metadata.uid() == 0 {
        return;
    }
    let permissions = metadata.permissions();
    std::fs::set_permissions(&versions, std::fs::Permissions::from_mode(0o500)).unwrap();
    let outcome = lib.remove(&plan);
    std::fs::set_permissions(versions, permissions).unwrap();

    assert!(matches!(outcome, Err(LibraryError::Io { .. })));
    assert!(
        record.path.is_file() && record.versions[0].path.is_file(),
        "both the installed and retained AppImages survive"
    );
    assert_eq!(
        Library::open(env.paths).unwrap().get(&record.id),
        Some(&record)
    );
}

#[test]
fn reopening_reconciles_an_interrupted_removal() {
    for image_deleted in [false, true] {
        let env = env();
        let mut lib = Library::open(env.paths.clone()).unwrap();
        let info = fixture(&env, "Obsidian-1.0.AppImage", "1.0");
        lib.install(&info, &InstallOptions::default()).unwrap();
        lib.install_update(
            "md.obsidian.Obsidian",
            &fixture(&env, "Obsidian-2.0.AppImage", "2.0"),
            2,
        )
        .unwrap();
        lib.install_update(
            "md.obsidian.Obsidian",
            &fixture(&env, "Obsidian-3.0.AppImage", "3.0"),
            2,
        )
        .unwrap();
        let mut record = lib.get(&info.app_id).unwrap().clone();
        lib.apps[0].removing = true;
        lib.save().unwrap();
        let desktop = env.paths.desktop_file(&record.id);
        std::fs::remove_file(&desktop).unwrap();
        std::fs::remove_file(record.versions.remove(0).path).unwrap();
        if image_deleted {
            std::fs::remove_file(&record.path).unwrap();
        }
        drop(lib);

        let reopened = Library::open(env.paths.clone()).unwrap();

        assert_eq!(
            reopened.get(&record.id),
            (!image_deleted).then_some(&record)
        );
        assert_eq!(desktop.exists(), !image_deleted);
        assert!(!std::fs::read_to_string(env.paths.library_file())
            .unwrap()
            .contains("\"removing\""));
    }
}

#[test]
fn reopening_restores_integration_for_a_renamed_image_without_metadata() {
    let env = env();
    let mut lib = Library::open(env.paths.clone()).unwrap();
    let source = env.downloads.join("Demo.AppImage");
    Fixture::default().write_to(&source).unwrap();
    std::fs::create_dir_all(&env.paths.apps_dir).unwrap();
    std::fs::write(env.paths.apps_dir.join("Demo.AppImage"), b"already here").unwrap();
    let info = appimage::inspect(&source).unwrap();
    let record = lib
        .install(&info, &InstallOptions::default())
        .unwrap()
        .clone();
    assert_ne!(appimage::inspect(&record.path).unwrap().app_id, record.id);
    let desktop = env.paths.desktop_file(&record.id);
    let launcher = env.paths.launcher(&record.id);
    lib.apps[0].removing = true;
    lib.save().unwrap();
    std::fs::remove_file(&desktop).unwrap();
    std::fs::remove_file(&launcher).unwrap();
    drop(lib);

    let reopened = Library::open(env.paths).unwrap();

    assert_eq!(reopened.get(&record.id), Some(&record));
    assert!(desktop.is_file());
    assert_eq!(launcher.read_link().unwrap(), record.path);
}

#[test]
fn uninstall_restores_integration_if_it_cannot_delete_the_active_image() {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};

    let env = env();
    let mut lib = Library::open(env.paths.clone()).unwrap();
    let info = fixture(&env, "Obsidian-1.0.AppImage", "1.0");
    let record = lib
        .install(&info, &InstallOptions::default())
        .unwrap()
        .clone();
    let plan = lib.removal_plan(&record.id, false).unwrap();
    let dir = record.path.parent().unwrap();
    let metadata = dir.metadata().unwrap();
    if metadata.uid() == 0 {
        return;
    }
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o500)).unwrap();
    let error = lib.remove(&plan).unwrap_err();
    std::fs::set_permissions(dir, metadata.permissions()).unwrap();

    assert!(matches!(error, LibraryError::Io { context, source }
        if context.contains(&record.path.display().to_string())
            && source.kind() == std::io::ErrorKind::PermissionDenied));
    assert!(
        record.path.is_file() && env.paths.desktop_file(&record.id).is_file(),
        "the image and menu entry survive a failed removal"
    );
    assert_eq!(
        env.paths.launcher(&record.id).read_link().unwrap(),
        record.path
    );
}

#[test]
fn failed_startup_recovery_leaves_the_removal_pending_for_retry() {
    let env = env();
    let mut lib = Library::open(env.paths.clone()).unwrap();
    let info = fixture(&env, "Obsidian-1.0.AppImage", "1.0");
    let record = lib
        .install(&info, &InstallOptions::default())
        .unwrap()
        .clone();
    lib.apps[0].removing = true;
    lib.save().unwrap();
    let applications = env.paths.applications_dir();
    let desktop = env.paths.desktop_file(&record.id);
    std::fs::remove_file(&desktop).unwrap();
    std::fs::rename(&applications, env.downloads.join("blocked-applications")).unwrap();
    std::fs::write(&applications, b"cannot create desktop entry here").unwrap();

    let blocked = Library::open(env.paths.clone()).unwrap();
    assert!(blocked.get(&record.id).unwrap().removing);
    drop(blocked);
    std::fs::remove_file(applications).unwrap();

    let recovered = Library::open(env.paths.clone()).unwrap();
    assert_eq!(recovered.get(&record.id), Some(&record));
    assert!(desktop.is_file());
}

#[test]
fn an_empty_versions_folder_is_included_in_required_cleanup() {
    let env = env();
    let mut lib = Library::open(env.paths.clone()).unwrap();
    let image = fixture(&env, "Obsidian-1.0.AppImage", "1.0");
    let record = lib
        .install(&image, &InstallOptions::default())
        .unwrap()
        .clone();
    let versions = env.paths.versions_dir(&record.id);
    std::fs::create_dir_all(&versions).unwrap();
    let plan = lib.removal_plan(&record.id, false).unwrap();

    assert!(!plan.items.iter().any(|i| i.kind == RemovalKind::OldVersion));
    assert!(plan
        .items
        .iter()
        .any(|i| { i.path == versions && i.kind == RemovalKind::Integration && i.required }));
    lib.remove(&plan).unwrap();
    assert!(!versions.exists());
}

#[test]
fn failed_removal_write_preserves_the_installation_and_its_record() {
    let env = env();
    let mut lib = Library::open(env.paths.clone()).unwrap();
    let app = fixture(&env, "Obsidian-1.7.4.AppImage", "1.7.4");
    let record = lib
        .install(&app, &InstallOptions::default())
        .unwrap()
        .clone();
    let plan = lib.removal_plan(&record.id, false).unwrap();
    let saved = env.downloads.join("saved-library.json");
    let library_path = env.paths.library_file();
    std::fs::rename(&library_path, &saved).unwrap();
    std::fs::create_dir(&library_path).unwrap();

    lib.remove(&plan).unwrap_err();

    assert_eq!(lib.get(&record.id), Some(&record));
    assert!(record.path.is_file());
    assert!(env.paths.desktop_file(&record.id).is_file());
    std::fs::remove_dir(&library_path).unwrap();
    std::fs::rename(&saved, &library_path).unwrap();
    assert_eq!(
        Library::open(env.paths).unwrap().get(&record.id),
        Some(&record)
    );
}

#[test]
fn removal_excludes_shared_roots_and_symlinked_user_data() {
    let env = env();
    let mut lib = Library::open(env.paths.clone()).unwrap();
    let mut info = fixture(&env, "Config-1.AppImage", "1");
    info.name = "Config".into();
    let notes = env.paths.config_home.join("notes");
    std::fs::create_dir_all(&notes).unwrap();
    std::fs::write(notes.join("keep"), b"keep").unwrap();
    std::os::unix::fs::symlink(&notes, env.paths.config_home.join("config")).unwrap();
    lib.install(&info, &InstallOptions::default()).unwrap();

    let plan = lib.removal_plan(&info.app_id, true).unwrap();
    assert!(plan.items.iter().all(|i| i.kind != RemovalKind::UserData));
    lib.remove(&plan).unwrap();
    assert_eq!(std::fs::read(notes.join("keep")).unwrap(), b"keep");
}

#[test]
fn a_removal_plan_is_stale_after_an_update() {
    let env = env();
    let old = fixture(&env, "Obsidian-1.7.4.AppImage", "1.7.4");
    let mut lib = Library::open(env.paths.clone()).unwrap();
    let id = lib
        .install(&old, &InstallOptions::default())
        .unwrap()
        .id
        .clone();
    let plan = lib.removal_plan(&id, false).unwrap();
    let new = fixture(&env, "Obsidian-1.8.0.AppImage", "1.8.0");
    lib.install(&new, &InstallOptions::default()).unwrap();
    let err = lib.remove(&plan).unwrap_err();
    assert!(matches!(err, LibraryError::Changed(_)), "{err}");
    assert!(lib.get(&id).is_some(), "nothing was removed");
}

#[test]
fn removal_preserves_a_path_command_replaced_after_review() {
    let env = env();
    let mut lib = Library::open(env.paths.clone()).unwrap();
    let image = fixture(&env, "Obsidian-1.0.AppImage", "1.0");
    lib.install(&image, &InstallOptions::default()).unwrap();
    lib.update_settings(&image.app_id, |settings| {
        settings.integration.add_to_path = true
    })
    .unwrap();
    let command = env.paths.bin_dir.join("obsidian");
    let plan = lib.removal_plan(&image.app_id, false).unwrap();
    assert!(plan.items.iter().any(|item| item.path == command));
    std::fs::remove_file(&command).unwrap();
    std::fs::write(&command, b"replacement command").unwrap();

    lib.remove(&plan).unwrap();

    assert_eq!(std::fs::read(&command).unwrap(), b"replacement command");
    assert!(lib.get(&image.app_id).is_none());
}

#[test]
fn recovery_reconciles_kept_versions_even_if_the_path_command_is_occupied() {
    let env = env();
    let mut lib = Library::open(env.paths.clone()).unwrap();
    let image = fixture(&env, "Obsidian-1.0.AppImage", "1.0");
    lib.install(&image, &InstallOptions::default()).unwrap();
    lib.update_settings(&image.app_id, |settings| {
        settings.integration.add_to_path = true
    })
    .unwrap();
    lib.install_update(
        "md.obsidian.Obsidian",
        &fixture(&env, "Obsidian-2.0.AppImage", "2.0"),
        1,
    )
    .unwrap();
    lib.apps[0].removing = true;
    lib.save().unwrap();
    std::fs::remove_file(&lib.apps[0].versions[0].path).unwrap();
    let command = env.paths.bin_dir.join("obsidian");
    std::fs::remove_file(&command).unwrap();
    std::fs::write(&command, b"replacement command").unwrap();

    let lib = Library::open(env.paths).unwrap();

    let record = lib.get(&image.app_id).unwrap();
    assert!(record.versions.is_empty());
    assert!(record.removing, "desktop recovery can be retried later");
    assert_eq!(std::fs::read(&command).unwrap(), b"replacement command");
}

#[test]
fn removal_does_not_offer_data_containing_another_managed_image() {
    let env = env();
    let mut lib = Library::open(env.paths.clone()).unwrap();
    let app = fixture(&env, "Obsidian-1.0.AppImage", "1.0");
    lib.install(&app, &InstallOptions::default()).unwrap();
    let data = env.paths.config_home.join("obsidian");
    lib.set_apps_dir(data.join("AppImages"));
    let other = env.downloads.join("Other.AppImage");
    Fixture::app("org.example.Other", "Other", "1.0")
        .write_to(&other)
        .unwrap();
    lib.install(
        &appimage::inspect(&other).unwrap(),
        &InstallOptions::default(),
    )
    .unwrap();
    lib.set_apps_dir(env.paths.apps_dir.clone());

    let plan = lib.removal_plan(&app.app_id, true).unwrap();

    assert!(!plan.items.iter().any(|item| item.path == data));
}

#[test]
fn removal_protects_data_containing_an_intermediate_appimage_symlink() {
    let env = env();
    let mut lib = Library::open(env.paths.clone()).unwrap();
    let app = fixture(&env, "Obsidian-1.0.AppImage", "1.0");
    lib.install(&app, &InstallOptions::default()).unwrap();
    let data = env.paths.config_home.join("obsidian");
    std::fs::create_dir_all(&data).unwrap();
    let other = env.downloads.join("Other.AppImage");
    Fixture::app("org.example.Other", "Other", "1.0")
        .write_to(&other)
        .unwrap();
    let bridge = data.join("downloads");
    std::os::unix::fs::symlink(&env.downloads, &bridge).unwrap();
    let alias = env.downloads.join("alias.AppImage");
    std::os::unix::fs::symlink(bridge.join("Other.AppImage"), &alias).unwrap();
    let launcher = env.paths.apps_dir.join("Other.AppImage");
    std::os::unix::fs::symlink(alias, &launcher).unwrap();
    lib.install(
        &appimage::inspect(&launcher).unwrap(),
        &InstallOptions {
            mode: InstallMode::InPlace,
            ..InstallOptions::default()
        },
    )
    .unwrap();

    let plan = lib.removal_plan(&app.app_id, true).unwrap();

    assert!(!plan.items.iter().any(|item| item.path == data));
}

#[test]
fn removal_allows_an_installed_app_to_update_itself() {
    let env = env();
    let mut lib = Library::open(env.paths.clone()).unwrap();
    let id = "md.obsidian.Obsidian";
    let write_image = |path: &std::path::Path, version| {
        Fixture::app(id, "Obsidian", version)
            .file("resources/app-update.yml", b"provider: generic\n")
            .write_to(path)
            .unwrap();
    };
    let source = env.downloads.join("Obsidian.AppImage");
    write_image(&source, "1.0");
    let record = lib
        .install(
            &appimage::inspect(&source).unwrap(),
            &InstallOptions::default(),
        )
        .unwrap()
        .clone();
    assert!(record.self_updating);
    Fixture::app("org.example.Other", "Other", "1.0")
        .write_to(&record.path)
        .unwrap();
    let unrelated = lib.removal_plan(id, false).unwrap();
    assert!(matches!(
        lib.remove(&unrelated),
        Err(LibraryError::Changed(_))
    ));
    write_image(&record.path, "2.0");
    let plan = lib.removal_plan(id, false).unwrap();

    lib.remove(&plan).unwrap();

    assert!(lib.get(id).is_none());
    assert!(!record.path.exists());
}

#[test]
fn interrupted_removal_of_an_already_missing_image_can_be_retried() {
    let env = env();
    let mut lib = Library::open(env.paths.clone()).unwrap();
    let image = fixture(&env, "Obsidian-1.0.AppImage", "1.0");
    let record = lib
        .install(&image, &InstallOptions::default())
        .unwrap()
        .clone();
    std::fs::remove_file(&record.path).unwrap();
    lib.apps[0].removing = true;
    lib.apps[0].removal_started_without_image = true;
    lib.save().unwrap();

    let mut reopened = Library::open(env.paths.clone()).unwrap();
    assert!(reopened.get(&record.id).is_some());
    let plan = reopened.removal_plan(&record.id, false).unwrap();
    reopened.remove(&plan).unwrap();

    assert!(reopened.get(&record.id).is_none());
    assert!(!env.paths.desktop_file(&record.id).exists());
}
