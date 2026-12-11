use super::*;
use std::os::unix::fs::PermissionsExt;

use gio_unix::{prelude::AppInfoExt, DesktopAppInfo};

#[test]
fn desktop_sessions_cannot_open_the_same_library_for_writing() {
    const WORKER: &str = "OXILIFT_TEST_LIBRARY_WRITER_LOCK";
    if std::env::var_os(WORKER).is_none() {
        // A parallel test can fork and briefly inherit this lock before exec.
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "library::tests::desktop::desktop_sessions_cannot_open_the_same_library_for_writing",
            ])
            .env(WORKER, "1")
            .status()
            .unwrap();
        assert!(status.success());
        return;
    }

    let env = env();
    let first = Library::open_exclusive(env.paths.clone()).unwrap();

    assert!(Library::open_exclusive(env.paths.clone()).is_err());

    drop(first);
    assert!(Library::open_exclusive(env.paths).is_ok());
}

#[test]
fn menu_visibility_uses_the_current_desktop() {
    const WORKER: &str = "OXILIFT_TEST_MENU_VISIBILITY";
    if std::env::var_os(WORKER).is_none() {
        // GIO reads the desktop once per process.
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "library::tests::desktop::menu_visibility_uses_the_current_desktop",
            ])
            .env(WORKER, "1")
            .env("XDG_CURRENT_DESKTOP", "KDE")
            .status()
            .unwrap();
        assert!(status.success());
        return;
    }

    let env = env();
    let id = "org.example.Demo";
    std::fs::create_dir_all(env.paths.applications_dir()).unwrap();
    let shown = [
        "OnlyShowIn=GNOME;",
        "OnlyShowIn=KDE;",
        "NotShowIn=KDE;",
        "NotShowIn=GNOME;",
    ]
    .map(|rule| {
        let desktop =
            format!("[Desktop Entry]\nType=Application\nName=Demo\nExec=/bin/true\n{rule}\n");
        std::fs::write(env.paths.desktop_file(id), desktop).unwrap();
        integration::menu_entry_allows_display(&env.paths, id)
    });

    assert_eq!(shown, [false, true, false, true]);
}

#[test]
fn desktop_names_survive_install_rename_and_reset() {
    let env = env();
    let image = env.downloads.join("Settings.AppImage");
    let template = b"[Desktop Entry]\nType=Application\nName=Settings\nName[it]=Impostazioni\nName[de]=Einstellungen\nExec=AppRun %f\nNoDisplay=true\nMimeType=text/plain;\n";
    Fixture::default()
        .file("org.example.Settings.desktop", template)
        .write_to(&image)
        .unwrap();
    let info = appimage::inspect(&image).unwrap();
    let mut lib = Library::open(env.paths.clone()).unwrap();
    lib.install(&info, &InstallOptions::default()).unwrap();

    let desktop = env.paths.desktop_file(&info.app_id);
    let read = || DesktopFile::parse(&std::fs::read_to_string(&desktop).unwrap());
    let original = read();
    assert_eq!(original.main("Name[it]"), Some("Impostazioni"));
    assert_eq!(original.main("Name[de]"), Some("Einstellungen"));
    assert_eq!(original.main("NoDisplay"), Some("true"));
    assert_eq!(original.main("MimeType"), Some("text/plain;"));

    lib.update_settings(&info.app_id, |s| s.menu_name = Some("Settings".into()))
        .unwrap();
    let renamed = read();
    assert_eq!(renamed.main("Name"), Some("Settings"));
    assert_eq!(renamed.main("Name[it]"), None);
    assert_eq!(renamed.main("Name[de]"), None);

    let custom = r"Settings\nTools";
    lib.update_settings(&info.app_id, |s| s.menu_name = Some(custom.into()))
        .unwrap();
    let renamed = DesktopAppInfo::from_filename(&desktop).unwrap();
    assert_eq!(renamed.name(), custom);

    lib.update_settings(&info.app_id, |s| s.menu_name = None)
        .unwrap();
    assert_eq!(read(), original);
}

#[test]
fn menu_names_fall_back_when_localized_names_are_blank() {
    let id = "org.example.Tool";
    for (filename, packaged_name, name) in [
        ("Tool-1.0.AppImage", Some("Tool"), "Tool"),
        (r"North\south-1.0.AppImage", Some(""), r"North\south"),
        (r"North\south-1.0.AppImage", None, r"North\south"),
        (" .AppImage", Some(""), " .AppImage"),
        ("\t.AppImage", Some(""), "\t.AppImage"),
        ("North\tSouth.AppImage", Some(""), "North\tSouth"),
        ("   ", Some(""), id),
    ] {
        let env = env();
        let path = env.downloads.join(filename);
        let packaged_name = packaged_name.map_or_else(String::new, |name| format!("Name={name}\n"));
        let desktop = format!(
            "[Desktop Entry]\nType=Application\n{packaged_name}Name[en]=Old\nName[en]=\\s\nName[it]=\\s\nName[it]=Strumento\nExec=AppRun\n"
        );
        Fixture::default()
            .file(&format!("{id}.desktop"), desktop.as_bytes())
            .write_to(&path)
            .unwrap();
        let info = appimage::inspect(&path).unwrap();
        let mut lib = Library::open(env.paths.clone()).unwrap();
        lib.install(&info, &InstallOptions::default()).unwrap();

        assert_eq!(info.name, name);
        let desktop = env.paths.desktop_file(id);
        let keyfile = glib::KeyFile::new();
        keyfile
            .load_from_file(&desktop, glib::KeyFileFlags::KEEP_TRANSLATIONS)
            .unwrap();
        assert_eq!(
            keyfile
                .locale_string("Desktop Entry", "Name", Some("en"))
                .unwrap(),
            name
        );
        assert_eq!(
            keyfile
                .locale_string("Desktop Entry", "Name", Some("it"))
                .unwrap(),
            "Strumento"
        );
        assert!(DesktopAppInfo::from_filename(desktop).is_some());
    }
}

#[test]
fn same_name_apps_keep_separate_launchers_and_leave_external_integration_alone() {
    let env = env();
    let mut lib = Library::open(env.paths.clone()).unwrap();
    let copy = InstallOptions {
        mode: InstallMode::Copy,
        ..Default::default()
    };
    let external_image = env.downloads.join("org.a.Demo/Demo.AppImage");
    let external_icon = env.downloads.join("demo.png");
    let external_desktop = env.paths.applications_dir().join("demo.desktop");
    let entry = format!(
        "[Desktop Entry]\nType=Application\nName=Demo\nExec=\"{0}\" %U\nTryExec={0}\nIcon={1}\n",
        external_image.display(),
        external_icon.display()
    );
    std::fs::create_dir_all(env.paths.applications_dir()).unwrap();
    std::fs::write(&external_desktop, &entry).unwrap();
    std::fs::write(&external_icon, crate::testing::PNG_1X1).unwrap();
    for (id, filename) in [
        ("org.a.Demo", "Demo.AppImage"),
        ("org.b.Demo", "Demo (2).AppImage"),
    ] {
        let dir = env.downloads.join(id);
        std::fs::create_dir(&dir).unwrap();
        let image = dir.join("Demo.AppImage");
        Fixture::app(id, "Demo", "1.0").write_to(&image).unwrap();
        std::fs::set_permissions(&image, std::fs::Permissions::from_mode(0o755)).unwrap();
        let info = appimage::inspect(&image).unwrap();
        lib.install(&info, &copy).unwrap();
        assert_eq!(lib.get(id).unwrap().path, env.paths.apps_dir.join(filename));
        assert_eq!(
            appimage::sha256_file(&env.paths.launcher(id)).unwrap(),
            info.sha256
        );
        let entry = std::fs::read_to_string(env.paths.desktop_file(id)).unwrap();
        let entry = DesktopFile::parse(&entry);
        assert_eq!(entry.main("TryExec"), None);
        assert_eq!(
            entry.main("Exec"),
            Some(format!("{} %U", env.paths.launcher(id).display()).as_str())
        );
    }
    let digest = lib.get("org.a.Demo").unwrap().sha256.clone();
    let plan = lib.removal_plan("org.a.Demo", false).unwrap();
    lib.remove(&plan).unwrap();
    assert!(!env.paths.desktop_file("org.a.Demo").exists());
    assert_eq!(appimage::sha256_file(&external_image).unwrap(), digest);
    assert_eq!(std::fs::read_to_string(external_desktop).unwrap(), entry);
    assert_eq!(
        std::fs::read(external_icon).unwrap(),
        crate::testing::PNG_1X1
    );
    assert!(env.paths.launcher("org.b.Demo").is_file());
    assert!(env.paths.desktop_file("org.b.Demo").is_file());
}

#[test]
fn updated_desktop_actions_use_the_same_launcher_after_a_rename() {
    let env = env();
    let paths = Paths::under(&env.paths.home.join("User Home"));
    let mut lib = Library::open(paths.clone()).unwrap();
    let id = "org.example.Demo";
    let gallery =
        "Actions=gallery;\n\n[Desktop Action gallery]\nName=Gallery\nExec=AppRun --gallery %F\n";
    for (filename, name, action) in [
        ("v1.AppImage", "Demo", ""),
        ("v2.AppImage", "New Demo", gallery),
    ] {
        let image = env.downloads.join(filename);
        let desktop =
            format!("[Desktop Entry]\nType=Application\nName={name}\nExec=AppRun %U\n{action}");
        Fixture::default()
            .file("org.example.Demo.desktop", desktop.as_bytes())
            .write_to(&image)
            .unwrap();
        lib.install(
            &appimage::inspect(&image).unwrap(),
            &InstallOptions::default(),
        )
        .unwrap();
    }
    assert_eq!(lib.apps().len(), 1);
    assert_eq!(
        std::fs::read_link(paths.launcher(id)).unwrap(),
        paths.apps_dir.join("v2.AppImage")
    );
    let desktop = DesktopFile::parse(&std::fs::read_to_string(paths.desktop_file(id)).unwrap());
    assert_eq!(desktop.main("Name"), Some("New Demo"));
    let launcher = format!(r#""{}""#, paths.launcher(id).display());
    assert_eq!(
        desktop.main("Exec"),
        Some(format!("{launcher} %U").as_str())
    );
    assert_eq!(
        desktop.get("Desktop Action gallery", "Exec"),
        Some(format!("{launcher} --gallery %F").as_str())
    );
}

#[test]
fn template_without_main_group_still_produces_valid_desktop_entry() {
    let env = env();
    let image = env.downloads.join("BrokenTemplate.AppImage");
    Fixture::default()
        .file("org.example.Broken.desktop", b"# no desktop entry group\n")
        .write_to(&image)
        .unwrap();
    let info = appimage::inspect(&image).unwrap();
    let mut lib = Library::open(env.paths.clone()).unwrap();
    let rec = lib
        .install(&info, &InstallOptions::default())
        .unwrap()
        .clone();

    let written = std::fs::read_to_string(env.paths.desktop_file(&rec.id)).unwrap();
    let parsed = DesktopFile::parse(&written);
    assert_eq!(parsed.main("Name"), Some(rec.name.as_str()));
    assert_eq!(
        parsed.main("Exec"),
        Some(env.paths.launcher(&rec.id).display().to_string().as_str())
    );
    assert_eq!(parsed.main("X-Oxilift-AppId"), Some(rec.id.as_str()));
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
