use super::*;
use crate::appimage::AppImageInfo;
use crate::desktop_entry::DesktopFile;
use crate::testing::Fixture;

mod desktop;
mod icons;
mod identity;
mod launch;
mod removal;

#[test]
fn desktop_sessions_cannot_open_the_same_library_for_writing() {
    let env = env();
    let first = Library::open_exclusive(env.paths.clone()).unwrap();

    assert!(Library::open_exclusive(env.paths.clone()).is_err());

    drop(first);
    assert!(Library::open_exclusive(env.paths).is_ok());
}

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
    let exec = format!("{} %U", launcher.display());
    for (key, value) in [
        ("Exec", exec.as_str()),
        ("Icon", "oxilift-md.obsidian.Obsidian"),
        ("MimeType", "x-scheme-handler/obsidian;"),
        ("X-Oxilift-AppId", "md.obsidian.Obsidian"),
    ] {
        assert_eq!(d.main(key), Some(value), "{key}");
    }
    assert!(env
        .paths
        .hicolor_dir()
        .join("48x48/apps/oxilift-md.obsidian.Obsidian.png")
        .exists());

    let reopened = Library::open(env.paths.clone()).unwrap();
    assert_eq!(reopened.apps(), lib.apps());
}

#[test]
fn menu_entry_launches_through_exec_not_dbus() {
    let env = env();
    let path = env.downloads.join("Foo.AppImage");
    Fixture::default()
        .file(
            "org.example.Foo.desktop",
            b"[Desktop Entry]\nType=Application\nName=Foo\nExec=AppRun\nDBusActivatable=true\n",
        )
        .file("AppRun", b"\x7fELF")
        .write_to(&path)
        .unwrap();
    let info = appimage::inspect(&path).unwrap();
    let mut lib = Library::open(env.paths.clone()).unwrap();
    let rec = lib.install(&info, &InstallOptions::default()).unwrap();

    let desktop = std::fs::read_to_string(env.paths.desktop_file(&rec.id)).unwrap();
    assert_eq!(DesktopFile::parse(&desktop).main("DBusActivatable"), None);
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
    assert_current_installation(&lib, &old);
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
    std::fs::remove_dir(&record_path).unwrap();
    std::fs::write(&record_path, saved_record).unwrap();
    assert_current_installation(&lib, &old);
    assert_eq!(std::fs::read(&metadata).unwrap(), original_template);
    assert!(next.path.is_file());
    assert!(!env.paths.apps_dir.join("Demo-2.AppImage").exists());
}

fn assert_current_installation(library: &Library, expected: &AppRecord) {
    let paths = library.paths();
    assert_eq!(library.apps(), std::slice::from_ref(expected));
    assert_eq!(Library::open(paths.clone()).unwrap().apps(), library.apps());
    let sha256 = appimage::sha256_file(&expected.path).unwrap();
    let launcher = paths.launcher(&expected.id).read_link().unwrap();
    assert_eq!(
        (sha256.as_str(), launcher.as_path()),
        (expected.sha256.as_str(), expected.path.as_path())
    );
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
        keep_both: false,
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
fn new_install_save_failure_removes_all_desktop_artifacts() {
    let env = env();
    let mut lib = Library::open(env.paths.clone()).unwrap();
    let info = fixture(&env, "Obsidian-1.7.4.AppImage", "1.7.4");
    let mut settings = AppSettings::default();
    settings.integration.add_to_path = true;
    let record = AppRecord::from_info(&info.app_id, &info, info.path.clone(), settings.clone());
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

    lib.install_update(&new.app_id, &new, 2).unwrap();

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
        .arg("library::tests::relative_in_place_install_stores_absolute_path_and_launcher")
        .arg("--exact")
        .current_dir(&env.downloads)
        .env(WORKER_HOME, &env.paths.home)
        .status()
        .unwrap();
    assert!(status.success());
}

#[test]
fn staging_rejects_fifo_without_blocking() {
    let env = env();
    let fifo = env.downloads.join("pipe.AppImage");
    rustix::fs::mknodat(
        rustix::fs::CWD,
        &fifo,
        rustix::fs::FileType::Fifo,
        rustix::fs::Mode::RUSR | rustix::fs::Mode::WUSR,
        0,
    )
    .unwrap();
    let review = Review {
        sha256: "0".repeat(64),
        installed: None,
        keep_both: false,
        integration: Integration::default(),
        menu_name: None,
        mode: InstallMode::Copy,
    };
    assert!(matches!(
        stage(&env.paths, &fifo, review),
        Err(LibraryError::Changed(_))
    ));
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
