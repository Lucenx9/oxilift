use super::*;
use crate::appimage::AppImageInfo;
use crate::desktop_entry::DesktopFile;
use crate::testing::Fixture;

struct Env {
    _dir: tempfile::TempDir,
    paths: Paths,
    downloads: PathBuf,
}

fn env() -> Env {
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths::under(dir.path());
    let downloads = dir.path().join("Downloads");
    std::fs::create_dir_all(&downloads).unwrap();
    Env {
        _dir: dir,
        paths,
        downloads,
    }
}

fn fixture(env: &Env, file: &str, version: &str) -> AppImageInfo {
    let path = env.downloads.join(file);
    Fixture::app("md.obsidian.Obsidian", "Obsidian", version)
        .update_info("zsync|https://example.com/x.zsync")
        .file("pad", version.as_bytes())
        .write_to(&path)
        .unwrap();
    appimage::inspect(&path).unwrap()
}

#[test]
fn install_moves_integrates_and_persists() {
    let env = env();
    let info = fixture(&env, "Obsidian-1.7.4.AppImage", "1.7.4");
    let mut lib = Library::open(env.paths.clone()).unwrap();
    let rec = lib
        .install(&info, &InstallOptions::default())
        .unwrap()
        .clone();

    assert_eq!(rec.path, env.paths.apps_dir.join("Obsidian-1.7.4.AppImage"));
    assert!(!info.path.exists(), "moved, not copied");
    assert_eq!(
        std::fs::read_link(env.paths.launcher(&rec.id)).unwrap(),
        rec.path
    );

    let desktop = std::fs::read_to_string(env.paths.desktop_file(&rec.id)).unwrap();
    let d = DesktopFile::parse(&desktop);
    let launcher = env.paths.launcher(&rec.id);
    assert_eq!(
        d.main("Exec"),
        Some(format!("{} %U", launcher.display()).as_str())
    );
    assert_eq!(d.main("Icon"), Some("oxilift-md.obsidian.Obsidian"));
    assert_eq!(d.main("MimeType"), Some("x-scheme-handler/obsidian;"));
    assert_eq!(d.main("X-Oxilift-AppId"), Some("md.obsidian.Obsidian"));
    assert!(env
        .paths
        .hicolor_dir()
        .join("48x48/apps/oxilift-md.obsidian.Obsidian.png")
        .exists());

    let reopened = Library::open(env.paths.clone()).unwrap();
    assert_eq!(reopened.apps(), lib.apps());
}

#[test]
fn copy_mode_keeps_source() {
    let env = env();
    let info = fixture(&env, "Obsidian-1.7.4.AppImage", "1.7.4");
    let mut lib = Library::open(env.paths.clone()).unwrap();
    let opts = InstallOptions {
        mode: InstallMode::Copy,
        ..Default::default()
    };
    lib.install(&info, &opts).unwrap();
    assert!(info.path.exists());
}

#[test]
fn settings_change_reintegrates() {
    let env = env();
    let info = fixture(&env, "Obsidian-1.7.4.AppImage", "1.7.4");
    let mut lib = Library::open(env.paths.clone()).unwrap();
    lib.install(&info, &InstallOptions::default()).unwrap();
    let id = "md.obsidian.Obsidian";

    lib.update_settings(id, |s| {
        s.integration.mime_handlers = false;
        s.integration.add_to_path = true;
        s.launch.env = vec![("GDK_SCALE".into(), "2".into())];
        s.menu_name = Some("Notes".into());
    })
    .unwrap();
    let d = DesktopFile::parse(&std::fs::read_to_string(env.paths.desktop_file(id)).unwrap());
    assert_eq!(d.main("MimeType"), None);
    assert_eq!(d.main("Name"), Some("Notes"));
    assert!(d.main("Exec").unwrap().starts_with("env GDK_SCALE=2 "));
    let link = env.paths.bin_dir.join("obsidian");
    assert_eq!(std::fs::read_link(&link).unwrap(), env.paths.launcher(id));

    lib.update_settings(id, |s| s.integration = Integration::NONE)
        .unwrap();
    assert!(!env.paths.desktop_file(id).exists());
    assert!(link.symlink_metadata().is_err());
    assert!(integration::artifacts(&env.paths, lib.get(id).unwrap())
        .iter()
        .all(|p| !p.starts_with(env.paths.hicolor_dir())));
}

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

    lib.rollback(id, &app.versions[0].sha256, 1).unwrap();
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
fn metadata_write_failure_restores_current_file_record_and_launcher() {
    let env = env();
    let mut lib = Library::open(env.paths.clone()).unwrap();
    let opts = InstallOptions {
        keep_versions: 0,
        ..Default::default()
    };
    let old = lib
        .install(&fixture(&env, "Demo.AppImage", "1.0"), &opts)
        .unwrap()
        .clone();
    let metadata = env.paths.app_meta_dir(&old.id).join("template.desktop");
    std::fs::remove_file(&metadata).unwrap();
    std::fs::create_dir(&metadata).unwrap();
    let next = fixture(&env, "Demo.AppImage", "2.0");
    assert!(matches!(
        lib.install(&next, &opts),
        Err(LibraryError::Io { context, .. }) if context == "saving app metadata"
    ));
    assert_eq!(lib.apps(), std::slice::from_ref(&old));
    assert_eq!(Library::open(env.paths.clone()).unwrap().apps(), lib.apps());
    assert_eq!(appimage::sha256_file(&old.path).unwrap(), old.sha256);
    assert_eq!(
        std::fs::read_link(env.paths.launcher(&old.id)).unwrap(),
        old.path
    );
    assert_eq!(appimage::sha256_file(&next.path).unwrap(), next.sha256);
    assert!(metadata.is_dir());
}

#[test]
fn library_save_failure_restores_current_file_record_and_launcher() {
    let env = env();
    let mut lib = Library::open(env.paths.clone()).unwrap();
    let old = lib
        .install(
            &fixture(&env, "Demo-1.AppImage", "1.0"),
            &InstallOptions::default(),
        )
        .unwrap()
        .clone();
    let metadata = env.paths.app_meta_dir(&old.id).join("template.desktop");
    let original_template = std::fs::read(&metadata).unwrap();
    let record_path = env.paths.library_file();
    let saved_record = std::fs::read(&record_path).unwrap();
    std::fs::remove_file(&record_path).unwrap();
    std::fs::create_dir(&record_path).unwrap();
    let next = fixture(&env, "Demo-2.AppImage", "2.0");
    assert!(lib.install(&next, &InstallOptions::default()).is_err());
    assert_eq!(lib.apps(), std::slice::from_ref(&old));
    std::fs::remove_dir(&record_path).unwrap();
    std::fs::write(&record_path, saved_record).unwrap();
    assert_eq!(Library::open(env.paths.clone()).unwrap().apps(), lib.apps());
    assert_eq!(appimage::sha256_file(&old.path).unwrap(), old.sha256);
    assert_eq!(
        std::fs::read_link(env.paths.launcher(&old.id)).unwrap(),
        old.path
    );
    assert_eq!(std::fs::read(&metadata).unwrap(), original_template);
    assert!(next.path.is_file());
    assert!(!env.paths.apps_dir.join("Demo-2.AppImage").exists());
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
        .filter(|i| i.kind != RemovalKind::UserData)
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
fn finds_unmanaged_and_adopts_in_place() {
    let env = env();
    let mut lib = Library::open(env.paths.clone()).unwrap();
    std::fs::create_dir_all(&env.paths.apps_dir).unwrap();
    let loose = env.paths.apps_dir.join("Loose.AppImage");
    Fixture::app("org.example.Loose", "Loose", "1.0")
        .write_to(&loose)
        .unwrap();
    std::fs::write(env.downloads.join("notes.txt"), b"x").unwrap();
    let info = fixture(&env, "Obsidian-1.7.4.AppImage", "1.7.4");

    let found = lib.find_unmanaged(std::slice::from_ref(&env.downloads));
    assert_eq!(found, vec![loose.clone(), info.path.clone()]);

    let loose_info = appimage::inspect(&loose).unwrap();
    let opts = InstallOptions {
        mode: InstallMode::InPlace,
        ..Default::default()
    };
    lib.install(&loose_info, &opts).unwrap();
    assert_eq!(lib.get("org.example.Loose").unwrap().path, loose);
    assert_eq!(
        lib.find_unmanaged(std::slice::from_ref(&env.downloads)),
        vec![info.path]
    );
}

#[test]
fn name_collisions_get_a_suffix() {
    let env = env();
    std::fs::create_dir_all(&env.paths.apps_dir).unwrap();
    std::fs::write(
        env.paths.apps_dir.join("Obsidian-1.7.4.AppImage"),
        b"someone else's",
    )
    .unwrap();
    let mut lib = Library::open(env.paths.clone()).unwrap();
    let rec = lib
        .install(
            &fixture(&env, "Obsidian-1.7.4.AppImage", "1.7.4"),
            &InstallOptions::default(),
        )
        .unwrap();
    assert_eq!(
        rec.path,
        env.paths.apps_dir.join("Obsidian-1.7.4 (2).AppImage")
    );
}

#[test]
fn path_link_never_clobbers_foreign_files() {
    let env = env();
    let mut lib = Library::open(env.paths.clone()).unwrap();
    lib.install(
        &fixture(&env, "Obsidian-1.7.4.AppImage", "1.7.4"),
        &InstallOptions::default(),
    )
    .unwrap();
    std::fs::create_dir_all(&env.paths.bin_dir).unwrap();
    std::fs::write(env.paths.bin_dir.join("obsidian"), b"#!/bin/sh\n").unwrap();
    let err = lib.update_settings("md.obsidian.Obsidian", |s| s.integration.add_to_path = true);
    assert!(matches!(err, Err(LibraryError::Io { .. })));
    assert!(
        !lib.get("md.obsidian.Obsidian")
            .unwrap()
            .settings
            .integration
            .add_to_path
    );
    assert_eq!(
        std::fs::read(env.paths.bin_dir.join("obsidian")).unwrap(),
        b"#!/bin/sh\n"
    );
}

#[test]
fn corrupt_library_is_reported() {
    let env = env();
    crate::fsutil::write_atomic(&env.paths.library_file(), b"{nope").unwrap();
    assert!(matches!(
        Library::open(env.paths.clone()),
        Err(LibraryError::Corrupt { .. })
    ));
}

fn review_of(info: &AppImageInfo, installed: Option<&AppRecord>, mode: InstallMode) -> Review {
    Review {
        sha256: info.sha256.clone(),
        installed: installed.map(Seen::of),
        integration: Integration::default(),
        menu_name: Some("Notes".into()),
        mode,
    }
}

/// Stages and installs `path` under `review`; removes a Move's original.
fn install_reviewed(
    lib: &mut Library,
    env: &Env,
    path: &std::path::Path,
    review: Review,
) -> Result<AppRecord> {
    let staged = stage(&env.paths, path, review)?;
    let (record, leftover) = lib.install_reviewed(staged, 2)?;
    if let Some(l) = leftover {
        l.remove();
    }
    Ok(record)
}

#[test]
fn reviewed_install_refuses_bytes_that_changed_after_review() {
    let env = env();
    let info = fixture(&env, "Obsidian-1.7.4.AppImage", "1.7.4");
    let review = review_of(&info, None, InstallMode::Move);
    // Replaced by a different build between review and install.
    let other = env.downloads.join("other.AppImage");
    Fixture::app("md.obsidian.Obsidian", "Obsidian", "6.6.6")
        .write_to(&other)
        .unwrap();
    std::fs::rename(&other, &info.path).unwrap();
    let err = stage(&env.paths, &info.path, review).unwrap_err();
    assert!(matches!(err, LibraryError::Changed(_)), "{err}");
}

#[test]
fn reviewed_move_of_a_symlink_installs_the_target_bytes() {
    let env = env();
    let info = fixture(&env, "Obsidian-1.7.4.AppImage", "1.7.4");
    let link = env.downloads.join("Alias.AppImage");
    std::os::unix::fs::symlink("Obsidian-1.7.4.AppImage", &link).unwrap();
    let mut lib = Library::open(env.paths.clone()).unwrap();
    let review = review_of(&info, None, InstallMode::Move);
    let rec = install_reviewed(&mut lib, &env, &link, review).unwrap();
    assert_regular_copy(&rec.path, &info.sha256);
    assert!(
        std::fs::symlink_metadata(&link).is_err(),
        "the link was moved"
    );
    assert!(info.path.exists(), "its target was not");
    assert_eq!(rec.settings.menu_name.as_deref(), Some("Notes"));
}

#[test]
fn a_move_keeps_an_original_rewritten_after_the_review() {
    let env = env();
    let info = fixture(&env, "Obsidian-1.7.4.AppImage", "1.7.4");
    let review = review_of(&info, None, InstallMode::Move);
    let staged = stage(&env.paths, &info.path, review).unwrap();
    // A downloader rewrites the same file (same inode) after staging.
    std::fs::OpenOptions::new()
        .append(true)
        .open(&info.path)
        .and_then(|mut f| std::io::Write::write_all(&mut f, b"more"))
        .unwrap();
    let mut lib = Library::open(env.paths.clone()).unwrap();
    let (rec, leftover) = lib.install_reviewed(staged, 2).unwrap();
    leftover.unwrap().remove();
    assert_regular_copy(&rec.path, &info.sha256);
    assert!(info.path.exists(), "the newer bytes are kept");
}

/// `path` is a real file (not a link) holding the bytes with `sha256`.
fn assert_regular_copy(path: &std::path::Path, sha256: &str) {
    let meta = std::fs::symlink_metadata(path).unwrap();
    assert!(meta.file_type().is_file(), "a real file, not a link");
    assert_eq!(appimage::inspect(path).unwrap().sha256, sha256);
}

#[test]
fn reviewed_update_keeps_unreviewed_settings_and_checks_the_installed_app() {
    let env = env();
    let old = fixture(&env, "Obsidian-1.7.4.AppImage", "1.7.4");
    let mut lib = Library::open(env.paths.clone()).unwrap();
    let installed = lib
        .install(&old, &InstallOptions::default())
        .unwrap()
        .clone();
    lib.update_settings(&installed.id, |s| s.launch.args = vec!["--x".into()])
        .unwrap();

    let new = fixture(&env, "Obsidian-1.8.0.AppImage", "1.8.0");
    let review = review_of(&new, Some(&installed), InstallMode::Copy);
    let staged = stage(&env.paths, &new.path, review).unwrap();
    // keep_versions 0: the review still promised to keep the old version.
    let (rec, leftover) = lib.install_reviewed(staged, 0).unwrap();
    assert!(
        leftover.is_none() && new.path.exists(),
        "Copy keeps the original"
    );
    assert_eq!(rec.settings.launch.args, ["--x"], "edited after the review");
    assert_eq!(rec.versions.len(), 1);

    // A second, stale review of the same file: the installed app moved on.
    let stale = review_of(&new, Some(&installed), InstallMode::Copy);
    let err = install_reviewed(&mut lib, &env, &new.path, stale).unwrap_err();
    assert!(matches!(err, LibraryError::Changed(_)), "{err}");
}

#[test]
fn a_review_is_stale_once_details_changed_the_integration() {
    let env = env();
    let old = fixture(&env, "Obsidian-1.7.4.AppImage", "1.7.4");
    let mut lib = Library::open(env.paths.clone()).unwrap();
    let installed = lib
        .install(&old, &InstallOptions::default())
        .unwrap()
        .clone();
    let new = fixture(&env, "Obsidian-1.8.0.AppImage", "1.8.0");
    let review = review_of(&new, Some(&installed), InstallMode::Copy);
    // Details turns off the menu entry while the review is open.
    lib.update_settings(&installed.id, |s| s.integration.menu_entry = false)
        .unwrap();
    let err = install_reviewed(&mut lib, &env, &new.path, review).unwrap_err();
    assert!(matches!(err, LibraryError::Changed(_)), "{err}");
}

#[test]
fn a_removal_plan_is_stale_once_the_file_is_replaced_on_disk() {
    let env = env();
    let old = fixture(&env, "Obsidian-1.7.4.AppImage", "1.7.4");
    let mut lib = Library::open(env.paths.clone()).unwrap();
    let rec = lib
        .install(&old, &InstallOptions::default())
        .unwrap()
        .clone();
    let plan = lib.removal_plan(&rec.id, false).unwrap();
    // Something else now sits at the managed path.
    let other = env.downloads.join("other.AppImage");
    std::fs::write(&other, b"not the app").unwrap();
    std::fs::rename(&other, &rec.path).unwrap();
    let err = lib.remove(&plan).unwrap_err();
    assert!(matches!(err, LibraryError::Changed(_)), "{err}");
    assert!(rec.path.exists(), "the replacement was kept");
}

#[test]
fn removal_never_deletes_a_folder_found_where_a_file_was() {
    let env = env();
    let mut lib = Library::open(env.paths.clone()).unwrap();
    let old = fixture(&env, "Obsidian-1.7.4.AppImage", "1.7.4");
    lib.install(&old, &InstallOptions::default()).unwrap();
    let new = fixture(&env, "Obsidian-1.8.0.AppImage", "1.8.0");
    // An update keeps the old version at its path in the apps folder.
    lib.install_update(&new, 2).unwrap();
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
fn new_install_save_failure_removes_all_desktop_artifacts() {
    let env = env();
    let mut lib = Library::open(env.paths.clone()).unwrap();
    let info = fixture(&env, "Obsidian-1.7.4.AppImage", "1.7.4");
    let mut settings = AppSettings::default();
    settings.integration.add_to_path = true;
    let record = AppRecord::from_info(&info, info.path.clone(), settings.clone());
    std::fs::create_dir_all(env.paths.library_file()).unwrap();
    let opts = InstallOptions {
        settings: Some(settings),
        ..Default::default()
    };

    lib.install(&info, &opts).unwrap_err();

    assert!(info.path.is_file());
    assert!(crate::integration::artifacts(&env.paths, &record).is_empty());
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
        let record = lib
            .install(&info, &InstallOptions::default())
            .unwrap()
            .clone();
        lib.apps[0].removing = true;
        lib.save().unwrap();
        let desktop = env.paths.desktop_file(&record.id);
        std::fs::remove_file(&desktop).unwrap();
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
fn update_renames_the_path_command_after_installing() {
    let env = env();
    let mut lib = Library::open(env.paths.clone()).unwrap();
    let old = fixture(&env, "Obsidian-1.7.4.AppImage", "1.7.4");
    let mut settings = AppSettings::default();
    settings.integration.add_to_path = true;
    let opts = InstallOptions {
        settings: Some(settings),
        ..Default::default()
    };
    lib.install(&old, &opts).unwrap();
    let command = env.paths.bin_dir.join("obsidian");
    let mut new = fixture(&env, "Obsidian-1.8.0.AppImage", "1.8.0");
    new.name = "Obsidian Editor".into();

    lib.install_update(&new, 2).unwrap();

    assert!(command.symlink_metadata().is_err());
    let renamed = env.paths.bin_dir.join("obsidian-editor");
    assert_eq!(
        renamed.read_link().unwrap(),
        env.paths.launcher(&old.app_id)
    );
    let plan = lib.removal_plan(&old.app_id, false).unwrap();
    lib.remove(&plan).unwrap();
    assert!(renamed.symlink_metadata().is_err());
}

#[test]
fn pruning_keeps_unrelated_objects_at_old_version_paths() {
    for directory in [false, true] {
        let env = env();
        let mut lib = Library::open(env.paths.clone()).unwrap();
        let old = fixture(&env, "Obsidian-1.7.4.AppImage", "1.7.4");
        lib.install(&old, &InstallOptions::default()).unwrap();
        let current = fixture(&env, "Obsidian-1.8.0.AppImage", "1.8.0");
        lib.install_update(&current, 1).unwrap();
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
        lib.install_update(&newest, 1).unwrap();

        assert_eq!(std::fs::read(unrelated).unwrap(), b"keep");
        assert_eq!(lib.get(&old.app_id).unwrap().versions.len(), 1);
    }
}

#[test]
fn adopting_an_alias_keeps_the_file_it_points_to() {
    let env = env();
    let mut lib = Library::open(env.paths.clone()).unwrap();
    let old = fixture(&env, "Obsidian-1.7.4.AppImage", "1.7.4");
    lib.install(&old, &InstallOptions::default()).unwrap();
    let current = fixture(&env, "Obsidian-1.8.0.AppImage", "1.8.0");
    lib.install_update(&current, 1).unwrap();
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
fn failed_first_install_restores_overwritten_desktop_artifacts() {
    let env = env();
    let mut lib = Library::open(env.paths.clone()).unwrap();
    let info = fixture(&env, "Obsidian-1.7.4.AppImage", "1.7.4");
    let desktop = env.paths.desktop_file(&info.app_id);
    let launcher = env.paths.launcher(&info.app_id);
    let icon_dir = env.paths.hicolor_dir().join("16x16/apps");
    let icon = icon_dir.join(format!("oxilift-{}.png", info.app_id));
    std::fs::create_dir_all(&icon_dir).unwrap();
    std::fs::write(&icon, b"old icon").unwrap();
    crate::fsutil::write_atomic(&desktop, b"old desktop entry").unwrap();
    let original_target = PathBuf::from("Old.AppImage");
    crate::fsutil::symlink_atomic(&original_target, &launcher).unwrap();
    std::fs::create_dir_all(env.paths.library_file()).unwrap();

    lib.install(&info, &InstallOptions::default()).unwrap_err();

    assert_eq!(std::fs::read(&desktop).unwrap(), b"old desktop entry");
    assert_eq!(std::fs::read(&icon).unwrap(), b"old icon");
    assert_eq!(launcher.read_link().unwrap(), original_target);
}

#[test]
fn failed_first_install_preserves_an_existing_icon_for_an_iconless_image() {
    use std::os::unix::fs::MetadataExt;

    let env = env();
    let mut lib = Library::open(env.paths.clone()).unwrap();
    let mut info = fixture(&env, "Obsidian-1.7.4.AppImage", "1.7.4");
    info.icon = None;
    let icons = env.paths.hicolor_dir().join("48x48/apps");
    std::fs::create_dir_all(&icons).unwrap();
    let original = icons.join(format!("oxilift-{}.png", info.app_id));
    std::fs::write(&original, b"existing icon").unwrap();
    let linked = env.downloads.join("linked-icon.png");
    std::fs::hard_link(&original, &linked).unwrap();
    std::fs::create_dir_all(env.paths.library_file()).unwrap();

    lib.install(&info, &InstallOptions::default()).unwrap_err();

    assert_eq!(std::fs::read(&original).unwrap(), b"existing icon");
    assert_eq!(
        original.metadata().unwrap().ino(),
        linked.metadata().unwrap().ino()
    );
}

#[test]
fn rollback_rejects_replaced_kept_bytes() {
    let env = env();
    let mut lib = Library::open(env.paths.clone()).unwrap();
    let old = fixture(&env, "Obsidian-1.7.4.AppImage", "1.7.4");
    lib.install(&old, &InstallOptions::default()).unwrap();
    let current = fixture(&env, "Obsidian-1.8.0.AppImage", "1.8.0");
    lib.install_update(&current, 1).unwrap();
    let kept = &lib.get(&old.app_id).unwrap().versions[0];
    let replacement = fixture(&env, "replacement.AppImage", "1.0.0");
    std::fs::rename(replacement.path, &kept.path).unwrap();

    let error = lib.rollback(&old.app_id, &old.sha256, 1).unwrap_err();

    assert!(matches!(error, LibraryError::Changed(_)));
    assert_eq!(lib.get(&old.app_id).unwrap().sha256, current.sha256);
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
fn new_apps_go_to_the_new_apps_folder_and_old_ones_stay() {
    let env = env();
    let old = fixture(&env, "Obsidian-1.7.4.AppImage", "1.7.4");
    let mut lib = Library::open(env.paths.clone()).unwrap();
    lib.install(&old, &InstallOptions::default()).unwrap();
    let elsewhere = env.paths.apps_dir.with_file_name("Apps2");
    lib.set_apps_dir(elsewhere.clone());
    let new = fixture(&env, "Obsidian-1.8.0.AppImage", "1.8.0");
    let rec = lib.install(&new, &InstallOptions::default()).unwrap();
    assert_eq!(rec.path.parent(), Some(elsewhere.as_path()));
    assert!(
        rec.versions[0].path.exists(),
        "the old version is still kept"
    );
}
