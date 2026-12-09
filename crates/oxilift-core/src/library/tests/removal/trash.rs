use std::fs;
use std::os::unix::fs::symlink;

use super::*;

#[test]
fn trash_keeps_the_image_and_its_original_restore_path_after_a_name_collision() {
    let env = env();
    let mut lib = Library::open(env.paths.clone()).unwrap();
    let name = "My 100% #1.AppImage";
    let trash = env.paths.data_home.join("Trash");
    for attempt in 0..2 {
        let app = install(&env, &mut lib, name);
        let plan = lib.removal_plan(&app.id, false).unwrap();
        assert_eq!(lib.remove(&plan).unwrap(), plan.total_selected());
        let entry = if attempt == 0 {
            name.into()
        } else {
            format!("{name}.1")
        };
        assert_eq!(
            appimage::sha256_file(&trash.join("files").join(&entry)).unwrap(),
            app.sha256
        );
        let metadata =
            fs::read_to_string(trash.join("info").join(format!("{entry}.trashinfo"))).unwrap();
        let uri = glib::filename_to_uri(&app.path, None).unwrap();
        assert!(metadata.starts_with(&format!(
            "[Trash Info]\nPath={}\nDeletionDate=",
            uri.strip_prefix("file://").unwrap()
        )));
        assert!(metadata.contains("My%20100%25%20%231.AppImage"));
        assert!(!app.path.exists());
        assert!(Library::open(env.paths.clone())
            .unwrap()
            .get(&app.id)
            .is_none());
    }
    assert_eq!(fs::read_dir(trash.join("files")).unwrap().count(), 2);
}

#[test]
fn a_linked_trash_directory_leaves_selected_files_and_the_record_intact_for_retry() {
    let env = env();
    let mut lib = Library::open(env.paths.clone()).unwrap();
    install(&env, &mut lib, "Old.AppImage");
    let app = lib
        .install(
            &fixture(&env, "Current.AppImage", "2"),
            &InstallOptions::default(),
        )
        .unwrap()
        .clone();
    let data = env.paths.config_home.join("Obsidian");
    fs::create_dir_all(&data).unwrap();
    fs::write(data.join("notes"), b"keep").unwrap();
    let trash = env.paths.data_home.join("Trash");
    symlink(&env.downloads, &trash).unwrap();
    let plan = lib.removal_plan(&app.id, true).unwrap();

    assert!(lib.remove(&plan).is_err());
    assert_eq!(
        Library::open(env.paths.clone()).unwrap().get(&app.id),
        Some(&app)
    );
    assert!(env.paths.desktop_file(&app.id).is_file());
    assert!(app.path.is_file() && app.versions[0].path.is_file() && data.join("notes").is_file());
    assert!(!env.downloads.join("files").exists());

    fs::remove_file(trash).unwrap();
    assert_eq!(lib.remove(&plan).unwrap(), plan.total_selected());
    assert!(!app.versions[0].path.exists() && !data.exists());
}

#[test]
fn a_missing_image_can_be_forgotten_even_when_trash_is_unavailable() {
    for (parent_is_file, looped) in [(false, false), (true, false), (false, true)] {
        let env = env();
        let mut lib = Library::open(env.paths.clone()).unwrap();
        let app = install(&env, &mut lib, "Gone.AppImage");
        fs::remove_file(&app.path).unwrap();
        if looped {
            symlink(&app.path, &app.path).unwrap();
        }
        if parent_is_file {
            fs::remove_dir(&env.paths.apps_dir).unwrap();
            fs::write(&env.paths.apps_dir, b"unrelated file").unwrap();
        }
        fs::write(env.paths.data_home.join("Trash"), b"unavailable").unwrap();
        let plan = lib.removal_plan(&app.id, false).unwrap();
        assert!(plan.items.iter().all(|i| i.kind != RemovalKind::AppImage));
        lib.remove(&plan).unwrap();
        if parent_is_file {
            assert_eq!(fs::read(&env.paths.apps_dir).unwrap(), b"unrelated file");
        }
        assert!(Library::open(env.paths).unwrap().get(&app.id).is_none());
    }
}

#[test]
fn trash_moves_only_an_adopted_symlink_and_preserves_its_target() {
    let env = env();
    let info = fixture(&env, "Target.AppImage", "1");
    fs::create_dir_all(&env.paths.apps_dir).unwrap();
    let link = env.paths.apps_dir.join("Adopted.AppImage");
    let target = std::path::Path::new("../Downloads/Target.AppImage");
    symlink(target, &link).unwrap();
    let mut lib = Library::open(env.paths.clone()).unwrap();
    let opts = InstallOptions {
        mode: InstallMode::InPlace,
        ..Default::default()
    };
    let app = lib
        .install(&appimage::inspect(&link).unwrap(), &opts)
        .unwrap()
        .clone();
    assert_eq!(app.path, link);

    lib.remove(&lib.removal_plan(&app.id, false).unwrap())
        .unwrap();
    assert_eq!(
        fs::read_link(env.paths.data_home.join("Trash/files/Adopted.AppImage")).unwrap(),
        target
    );
    assert_eq!(appimage::sha256_file(&info.path).unwrap(), info.sha256);
}

#[test]
fn interrupted_cleanup_restores_the_image_without_overwriting_a_replacement() {
    let env = env();
    let mut lib = Library::open(env.paths.clone()).unwrap();
    let app = install(&env, &mut lib, "Interrupted.AppImage");
    let plan = lib.removal_plan(&app.id, false).unwrap();
    lib.begin_removal(0, &plan, ImageRemoval::Trash).unwrap();
    fs::write(&app.path, b"foreign").unwrap();
    drop(lib);

    let blocked = Library::open(env.paths.clone()).unwrap();
    assert!(blocked.get(&app.id).unwrap().removing);
    assert_eq!(fs::read(&app.path).unwrap(), b"foreign");
    fs::remove_file(&app.path).unwrap();
    let mut recovered = Library::open(env.paths.clone()).unwrap();
    assert_eq!(recovered.get(&app.id), Some(&app));
    assert_eq!(appimage::sha256_file(&app.path).unwrap(), app.sha256);
    let trash = env.paths.data_home.join("Trash");
    assert_eq!(fs::read_dir(trash.join("info")).unwrap().count(), 0);
    recovered.remove(&plan).unwrap();
    assert_eq!(fs::read_dir(trash.join("files")).unwrap().count(), 1);
}

#[test]
fn an_app_named_trash_cannot_select_the_desktop_trash_as_its_data() {
    let env = env();
    let mut lib = Library::open(env.paths.clone()).unwrap();
    let mut info = fixture(&env, "Trash.AppImage", "1");
    info.name = "Trash".into();
    let app = lib
        .install(&info, &InstallOptions::default())
        .unwrap()
        .clone();
    let trash = env.paths.data_home.join("Trash");
    fs::create_dir_all(&trash).unwrap();
    let plan = lib.removal_plan(&app.id, true).unwrap();
    assert!(plan.items.iter().all(|i| i.path != trash));
}

#[test]
fn emptying_trash_during_interrupted_cleanup_leaves_a_removable_stale_record() {
    let env = env();
    let mut lib = Library::open(env.paths.clone()).unwrap();
    let app = install(&env, &mut lib, "Gone.AppImage");
    let plan = lib.removal_plan(&app.id, false).unwrap();
    lib.begin_removal(0, &plan, ImageRemoval::Trash).unwrap();
    drop(lib);
    let trash = env.paths.data_home.join("Trash");
    fs::remove_file(trash.join("files/Gone.AppImage")).unwrap();
    fs::remove_file(trash.join("info/Gone.AppImage.trashinfo")).unwrap();

    let mut reopened = Library::open(env.paths.clone()).unwrap();
    let stale = reopened.removal_plan(&app.id, false).unwrap();
    reopened.remove(&stale).unwrap();
    assert!(!env.paths.desktop_file(&app.id).exists());
    assert!(Library::open(env.paths).unwrap().get(&app.id).is_none());
}

fn assert_recoverable(root: &std::path::Path, app: &AppRecord) {
    let name = app.path.file_name().unwrap();
    let payload = root.join("files").join(name);
    let info = root
        .join("info")
        .join(format!("{}.trashinfo", name.to_str().unwrap()));
    assert_eq!(appimage::sha256_file(&payload).unwrap(), app.sha256);
    assert!(info.is_file());
}

#[test]
fn occupied_original_after_interruption_can_be_left_in_place_on_fresh_review() {
    let env = env();
    let mut lib = Library::open(env.paths.clone()).unwrap();
    let app = install(&env, &mut lib, "Interrupted.AppImage");
    let old = lib.removal_plan(&app.id, false).unwrap();
    lib.begin_removal(0, &old, ImageRemoval::Trash).unwrap();
    fs::write(&app.path, b"foreign").unwrap();
    let mut reopened = Library::open(env.paths.clone()).unwrap();
    assert!(matches!(
        reopened.remove(&old),
        Err(LibraryError::Changed(_))
    ));
    let fresh = reopened.removal_plan(&app.id, false).unwrap();
    assert!(!fresh.includes_image());
    reopened.remove(&fresh).unwrap();
    assert_eq!(fs::read(&app.path).unwrap(), b"foreign");
    assert_recoverable(&env.paths.data_home.join("Trash"), &app);
    assert!(!env.paths.desktop_file(&app.id).exists());
    assert!(Library::open(env.paths).unwrap().get(&app.id).is_none());
}

#[test]
fn fresh_cleanup_after_the_trash_root_disappears_or_is_recreated() {
    for recreate in [false, true] {
        let env = env();
        let mut lib = Library::open(env.paths.clone()).unwrap();
        let app = install(&env, &mut lib, "Root.AppImage");
        let old = lib.removal_plan(&app.id, false).unwrap();
        lib.begin_removal(0, &old, ImageRemoval::Trash).unwrap();
        let trash = env.paths.data_home.join("Trash");
        let saved = env.downloads.join("saved-trash");
        fs::rename(&trash, &saved).unwrap();
        if recreate {
            fs::create_dir_all(trash.join("files")).unwrap();
            fs::create_dir_all(trash.join("info")).unwrap();
            fs::write(trash.join("files/Root.AppImage"), b"foreign").unwrap();
        }
        let mut reopened = Library::open(env.paths.clone()).unwrap();
        assert!(matches!(
            reopened.remove(&old),
            Err(LibraryError::Changed(_))
        ));
        let fresh = reopened.removal_plan(&app.id, false).unwrap();
        assert!(!fresh.includes_image());
        reopened.remove(&fresh).unwrap();
        assert!(!env.paths.desktop_file(&app.id).exists());
        assert_recoverable(&saved, &app);
        if recreate {
            assert_eq!(
                fs::read(trash.join("files/Root.AppImage")).unwrap(),
                b"foreign"
            );
        } else {
            assert!(!trash.exists());
        }
    }
}

#[test]
fn recreated_source_parent_is_left_alone_after_interruption() {
    let env = env();
    let mut lib = Library::open(env.paths.clone()).unwrap();
    let app = install(&env, &mut lib, "Parent.AppImage");
    let old = lib.removal_plan(&app.id, false).unwrap();
    lib.begin_removal(0, &old, ImageRemoval::Trash).unwrap();
    fs::rename(&env.paths.apps_dir, env.downloads.join("original-parent")).unwrap();
    fs::create_dir(&env.paths.apps_dir).unwrap();
    let mut reopened = Library::open(env.paths.clone()).unwrap();
    let detached = reopened.removal_plan(&app.id, false).unwrap();
    symlink("foreign", &app.path).unwrap();
    assert!(matches!(
        reopened.remove(&detached),
        Err(LibraryError::Changed(_))
    ));
    let fresh = reopened.removal_plan(&app.id, false).unwrap();
    assert!(!fresh.includes_image());
    reopened.remove(&fresh).unwrap();
    assert_eq!(
        fs::read_link(&app.path).unwrap(),
        std::path::Path::new("foreign")
    );
    assert_recoverable(&env.paths.data_home.join("Trash"), &app);
}
