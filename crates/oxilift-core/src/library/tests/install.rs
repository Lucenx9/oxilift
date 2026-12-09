use super::*;

mod paths;
mod reviewed;

#[test]
fn installing_private_appimages_only_adds_owner_execute_permission() {
    use std::os::unix::fs::PermissionsExt;

    let modes = [InstallMode::InPlace, InstallMode::Copy, InstallMode::Move];
    let installed_modes = modes.map(|mode| {
        let env = env();
        let info = fixture(&env, "Private.AppImage", "1.0");
        std::fs::set_permissions(&info.path, std::fs::Permissions::from_mode(0o600)).unwrap();
        let mut library = Library::open(env.paths).unwrap();
        let installed = library
            .install(
                &info,
                &InstallOptions {
                    mode,
                    ..InstallOptions::default()
                },
            )
            .unwrap();
        installed.path.metadata().unwrap().permissions().mode() & 0o777
    });
    assert_eq!(
        installed_modes, [0o700; 3],
        "installed permissions for {modes:?}"
    );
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
