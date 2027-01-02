use std::fs;
use std::process::{Command, Output};

use oxilift_core::appimage::Arch;
use oxilift_core::config::{CheckInterval, Config};
use oxilift_core::library::Library;
use oxilift_core::paths::Paths;
use oxilift_core::testing::Fixture;
use oxilift_core::updates::InstalledIdentity;
use serde_json::json;
use tempfile::TempDir;

fn oxilift(home: &TempDir) -> Command {
    let paths = Paths::under(home.path());
    let mut command = Command::new(env!("CARGO_BIN_EXE_oxilift"));
    command
        .current_dir(home.path())
        .env("HOME", home.path())
        .env("XDG_DATA_HOME", paths.data_home)
        .env("XDG_CONFIG_HOME", paths.config_home)
        .env("XDG_CACHE_HOME", paths.cache_home)
        .env("XDG_RUNTIME_DIR", home.path().join("runtime"))
        .env("LC_ALL", "C")
        .env_remove("LANGUAGE")
        .env_remove("DISPLAY")
        .env_remove("WAYLAND_DISPLAY")
        .env_remove("DBUS_SESSION_BUS_ADDRESS");
    command
}

fn success(output: Output) -> Vec<u8> {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    output.stdout
}

#[test]
fn list_json_on_a_fresh_home_has_no_side_effects() {
    let home = tempfile::tempdir().unwrap();
    let output = success(oxilift(&home).args(["list", "--json"]).output().unwrap());
    assert_eq!(output, b"[]\n");
    assert_eq!(home.path().read_dir().unwrap().count(), 0);
}

fn native_machine() -> u16 {
    match Arch::host() {
        Arch::X86_64 => 62,
        Arch::Aarch64 => 183,
        Arch::Armhf => 40,
        Arch::I686 => 3,
        Arch::Other(machine) => machine,
    }
}

fn native_image(version: &str) -> Fixture {
    Fixture::app("cli-demo", "Demo", version).machine(native_machine())
}

#[test]
fn rollback_restores_the_previous_version_by_command_name() {
    let home = tempfile::tempdir().unwrap();
    let paths = Paths::under(home.path());
    for (name, version) in [("Demo-1.AppImage", "1"), ("Demo-2.AppImage", "2")] {
        native_image(version)
            .write_to(&home.path().join(name))
            .unwrap();
        success(oxilift(&home).args(["install", name]).output().unwrap());
    }
    let output = success(oxilift(&home).args(["rollback", "demo"]).output().unwrap());
    assert_eq!(output, b"cli-demo\n");
    assert_eq!(
        Library::read_apps(&paths).unwrap()[0].version.as_deref(),
        Some("1")
    );
}

#[test]
fn remove_forgets_the_app_and_keeps_its_user_data() {
    let home = tempfile::tempdir().unwrap();
    let paths = Paths::under(home.path());
    for (name, version) in [("Demo-1.AppImage", "1"), ("Demo-2.AppImage", "2")] {
        native_image(version)
            .write_to(&home.path().join(name))
            .unwrap();
        success(oxilift(&home).args(["install", name]).output().unwrap());
    }
    let app = Library::read_apps(&paths).unwrap().remove(0);
    let data = paths.config_home.join("cli-demo");
    fs::create_dir_all(&data).unwrap();
    let output = success(oxilift(&home).args(["remove", "Demo"]).output().unwrap());
    assert_eq!(output, b"cli-demo\n");
    assert!(Library::read_apps(&paths).unwrap().is_empty());
    let mut removed = app.versions.iter().map(|version| version.path.clone());
    let command = paths.bin_dir.join(app.command_name());
    assert!(removed.all(|path| !path.exists()) && !app.path.exists() && !command.exists());
    assert!(data.is_dir());
}

#[test]
fn remove_rejects_an_unknown_app() {
    let home = tempfile::tempdir().unwrap();
    let output = oxilift(&home).args(["remove", "missing"]).output().unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&output.stderr).contains("oxilift list"));
}

#[test]
fn help_lists_the_commands() {
    let home = tempfile::tempdir().unwrap();
    let output = success(oxilift(&home).arg("--help").output().unwrap());
    let help = String::from_utf8(output).unwrap();
    for syntax in ["oxilift list [--json]", "oxilift remove [--] APP"] {
        assert!(help.contains(syntax), "{help}");
    }
}

#[test]
fn doctor_reports_a_broken_library_without_writing_to_it() {
    let home = tempfile::tempdir().unwrap();
    let paths = Paths::under(home.path());
    fs::create_dir_all(paths.state_dir()).unwrap();
    fs::write(paths.library_file(), b"broken").unwrap();
    let output = oxilift(&home).arg("doctor").output().unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&output.stdout).contains("Library: unreadable"));
    let saved = fs::read(paths.library_file()).unwrap();
    assert_eq!(saved, b"broken");
    assert!(!paths.library_lock_file().exists());
}

#[test]
fn update_all_skips_apps_without_supported_update_sources() {
    let home = tempfile::tempdir().unwrap();
    native_image("1")
        .write_to(&home.path().join("Demo.AppImage"))
        .unwrap();
    success(
        oxilift(&home)
            .args(["install", "Demo.AppImage"])
            .output()
            .unwrap(),
    );
    let output = success(oxilift(&home).args(["update", "--all"]).output().unwrap());
    assert_eq!(output, b"cli-demo\tNo supported update source.\n");
}

#[test]
fn scheduled_check_keeps_a_release_to_compare_when_the_source_is_offline() {
    let url = "https://127.0.0.1:0/Demo.AppImage";
    let update_info = format!("zsync|{url}.zsync");
    for (cache, scheduled) in [("last-check.json", false), ("scheduled-check.json", true)] {
        let home = tempfile::tempdir().unwrap();
        let paths = Paths::under(home.path());
        let mut config = Config::default();
        config.updates.check = CheckInterval::Hourly;
        config.updates.skip_metered = false;
        config.save(&paths.config_file()).unwrap();
        native_image("1")
            .update_info(&update_info)
            .write_to(&home.path().join("Demo.AppImage"))
            .unwrap();
        success(
            oxilift(&home)
                .args(["install", "Demo.AppImage"])
                .output()
                .unwrap(),
        );
        let app = Library::read_apps(&paths).unwrap().remove(0);
        let release = json!({
            "app_id": app.id, "url": url, "source_label": "zsync · 127.0.0.1",
            "current_version": app.version, "installed": InstalledIdentity::from_record(&app),
        });
        let previous = if scheduled {
            json!({ "at": 1, "found": {
                "unverified": { &app.id: &release }, "available": {}, "failures": {},
                "checked": 1, "examined": {},
            } })
        } else {
            json!({ "at": 1, "unverified": { &app.id: &release }, "available": {} })
        };
        let state = paths.state_dir();
        fs::write(state.join(cache), previous.to_string()).unwrap();

        success(
            oxilift(&home)
                .env("NO_PROXY", "127.0.0.1")
                .args(["check", "--scheduled"])
                .output()
                .unwrap(),
        );

        let report: serde_json::Value =
            serde_json::from_slice(&fs::read(state.join("scheduled-check.json")).unwrap()).unwrap();
        assert_eq!(
            report["found"]["failures"][&app.id]["message"]["kind"],
            "http"
        );

        let found = &report["found"];
        assert_eq!(found["unverified"][&app.id]["url"], url, "from {cache}");
        assert_eq!(found["available"], json!({}));
        assert_eq!(report["notify_only"], json!([]));
    }
}

#[test]
fn installing_a_retained_version_preserves_the_source() {
    let home = tempfile::tempdir().unwrap();
    let paths = Paths::under(home.path());
    let mut config = Config::default();
    config.storage.keep_versions = 1;
    config.save(&paths.config_file()).unwrap();
    let install = |source: &std::path::Path| {
        success(oxilift(&home).arg("install").arg(source).output().unwrap())
    };
    for (name, version) in [("Demo-1.AppImage", "1"), ("Demo-2.AppImage", "2")] {
        let source = home.path().join(name);
        native_image(version).write_to(&source).unwrap();
        assert_eq!(install(&source), b"cli-demo\n");
    }

    let retained = paths.apps_dir.join("Demo-1.AppImage");
    let bytes = fs::read(&retained).unwrap();
    let alias = home.path().join("Kept.AppImage");
    std::os::unix::fs::symlink(&retained, &alias).unwrap();
    assert_eq!(install(&alias), b"cli-demo\n");
    assert_eq!(fs::read(&alias).unwrap(), bytes);

    let records = Library::read_apps(&paths).unwrap();
    assert_eq!(records[0].version.as_deref(), Some("1"));
    assert_eq!(records[0].versions.len(), 1);
    assert_eq!(records[0].versions[0].version.as_deref(), Some("2"));
}

#[test]
fn install_recognizes_current_and_kept_images_renamed_during_placement() {
    let bare = Fixture::default().machine(native_machine());
    for (original, placed, id, image) in [
        ("Demo.AppImage", "Demo (2).AppImage", "Demo", bare.clone()),
        ("Demo.bin", "Demo (2).bin", "Demo.bin", bare.clone()),
        (
            "Demo.AppImage",
            "Demo (2).AppImage",
            "Editor",
            bare.symlink("Editor.desktop", "missing"),
        ),
    ] {
        let home = tempfile::tempdir().unwrap();
        let paths = Paths::under(home.path());
        let source = home.path().join(original);
        let install = |path: &std::path::Path| {
            let output = oxilift(&home).arg("install").arg(path).output().unwrap();
            assert_eq!(success(output), format!("{id}\n").as_bytes());
        };
        fs::create_dir_all(&paths.apps_dir).unwrap();
        fs::write(paths.apps_dir.join(original), b"occupied").unwrap();
        image.write_to(&source).unwrap();
        install(&source);

        let first = Library::read_apps(&paths).unwrap().remove(0);
        assert_eq!(first.path, paths.apps_dir.join(placed));
        install(&first.path);
        assert_eq!(
            Library::read_apps(&paths).unwrap(),
            std::slice::from_ref(&first)
        );

        image.file("pad", b"second").write_to(&source).unwrap();
        install(&source);
        install(&first.path);
        let restored = Library::read_apps(&paths).unwrap().remove(0);
        assert_eq!(restored.sha256, first.sha256);
        assert_eq!(restored.name, first.name);
        assert_eq!(
            fs::read(&first.path).unwrap(),
            fs::read(&restored.path).unwrap()
        );

        // The original file is now outside the retention list.
        install(&first.path);
        assert_eq!(
            Library::read_apps(&paths).unwrap(),
            std::slice::from_ref(&restored)
        );
    }
}

#[test]
fn retained_file_does_not_inherit_the_replacement_package_name() {
    use oxilift_core::library::{stage, InstallMode, Review, Seen};

    let bare = Fixture::default().machine(native_machine());
    let broken = bare.clone().symlink("Editor.desktop", "missing");
    for (filename, id, replacement_name, image) in [
        ("Demo.AppImage", "Demo", "Different", bare.clone()),
        ("Demo (2).AppImage", "Demo--2", "Demo", bare),
        ("Demo (2).AppImage", "Editor", "Demo", broken.clone()),
        ("Demo.AppImage", "Editor", "Demo (2)", broken),
    ] {
        let home = tempfile::tempdir().unwrap();
        let paths = Paths::under(home.path());
        let source = home.path().join(filename);
        fs::create_dir_all(&paths.apps_dir).unwrap();
        fs::write(paths.apps_dir.join("Demo.AppImage"), b"occupied").unwrap();
        image.write_to(&source).unwrap();
        success(oxilift(&home).arg("install").arg(&source).output().unwrap());

        // A user can explicitly replace Demo with another app that shares its ID.
        let mut library = Library::open_exclusive(paths.clone()).unwrap();
        let first = library.get(id).unwrap();
        let old = first.path.clone();
        Fixture::app(id, replacement_name, "1.0")
            .machine(native_machine())
            .write_to(&source)
            .unwrap();
        let info = oxilift_core::appimage::inspect(&source).unwrap();
        let review = Review {
            installed: Some(Seen::for_import(first, &info, true)),
            keep_both: false,
            integration: first.settings.integration,
            menu_name: None,
            sha256: info.sha256,
            mode: InstallMode::Copy,
        };
        let staged = stage(&paths, &source, review).unwrap();
        let (replacement, _) = library.install_reviewed(staged, 2).unwrap();
        drop(library);

        let result = oxilift(&home).arg("install").arg(old).output().unwrap();
        assert!(!result.status.success(), "{filename} ({id})");
        assert_eq!(Library::read_apps(&paths).unwrap(), [replacement]);
    }
}

#[test]
fn install_uses_the_original_filename_for_an_archived_version() {
    let home = tempfile::tempdir().unwrap();
    let paths = Paths::under(home.path());
    let archived = {
        let mut library = Library::open_exclusive(paths.clone()).unwrap();
        for version in ["1.0", "2.0"] {
            let source = home.path().join(format!("Demo-{version}.AppImage"));
            Fixture::default()
                .machine(native_machine())
                .file("AppRun", b"\x7fELF fake")
                .file("pad", version.as_bytes())
                .write_to(&source)
                .unwrap();
            let image = oxilift_core::appimage::inspect(&source).unwrap();
            library.install(&image, &Default::default()).unwrap();
        }
        library.apps()[0].versions[0].path.clone()
    };
    assert!(archived.starts_with(paths.versions_dir("Demo")));
    let bytes = fs::read(&archived).unwrap();
    let alias = home.path().join("Archived.AppImage");
    std::os::unix::fs::symlink(&archived, &alias).unwrap();

    let output = success(oxilift(&home).arg("install").arg(alias).output().unwrap());

    assert_eq!(output, b"Demo\n");
    assert_eq!(fs::read(archived).unwrap(), bytes);
    let installed = Library::read_apps(&paths).unwrap();
    let [app] = installed.as_slice() else {
        panic!("expected one installed app");
    };
    assert_eq!(app.path, paths.apps_dir.join("Demo-1.0.AppImage"));
    assert_eq!(app.version.as_deref(), Some("1.0"));
    assert_eq!(fs::read(&app.path).unwrap(), bytes);
}

#[test]
fn install_reports_recovery_warnings_on_stderr() {
    let home = tempfile::tempdir().unwrap();
    let paths = Paths::under(home.path());
    let pending = paths.state_dir().join("pending-update");
    fs::create_dir_all(&pending).unwrap();
    fs::write(pending.join("record.json"), b"broken").unwrap();
    native_image("1.0")
        .write_to(&home.path().join("Demo.AppImage"))
        .unwrap();

    let output = oxilift(&home)
        .env_remove("OXILIFT_LOG")
        .args(["install", "Demo.AppImage"])
        .output()
        .unwrap();

    assert!(String::from_utf8_lossy(&output.stderr)
        .contains("could not finish legacy pending update recovery"));
    assert_eq!(success(output), b"cli-demo\n");
}

#[test]
fn install_keeps_the_input_and_retries_without_changes() {
    let home = tempfile::tempdir().unwrap();
    let paths = Paths::under(home.path());
    let downloads = home.path().join("Downloads");
    fs::create_dir(&downloads).unwrap();
    let input = downloads.join("-Demo.AppImage");
    let bytes = native_image("1.0").bytes();
    fs::write(&input, &bytes).unwrap();
    let mut config = Config::default();
    let apps_dir = home.path().join("Custom Apps");
    config.storage.apps_dir = Some("Custom Apps".into());
    config.storage.move_on_import = true;
    config.integration.menu_entry = false;
    config.save(&paths.config_file()).unwrap();

    let install = || {
        success(
            oxilift(&home)
                .current_dir(&downloads)
                .args(["install", "--", "-Demo.AppImage"])
                .output()
                .unwrap(),
        )
    };
    assert_eq!(install(), b"cli-demo\n");
    let saved = fs::read(paths.library_file()).unwrap();
    assert_eq!(install(), b"cli-demo\n");
    assert_eq!(fs::read(paths.library_file()).unwrap(), saved);
    assert_eq!(fs::read(&input).unwrap(), bytes);

    let output = success(oxilift(&home).args(["list", "--json"]).output().unwrap());
    let apps: serde_json::Value = serde_json::from_slice(&output).unwrap();
    let path = apps_dir.join("-Demo.AppImage");
    assert_eq!(
        apps,
        json!([{ "id": "cli-demo", "name": "Demo", "version": "1.0", "path": path }])
    );
    assert_eq!(fs::read(&path).unwrap(), bytes);
    assert_eq!(paths.launcher("cli-demo").read_link().unwrap(), path);
    assert!(!paths.desktop_file("cli-demo").exists());
}

#[test]
fn a_writer_allows_lists_and_blocks_installs_until_it_closes() {
    let home = tempfile::tempdir().unwrap();
    let paths = Paths::under(home.path());
    let writer = Library::open_exclusive(paths.clone()).unwrap();
    native_image("1.0")
        .write_to(&home.path().join("Demo.AppImage"))
        .unwrap();
    let install = || {
        oxilift(&home)
            .args(["install", "Demo.AppImage"])
            .output()
            .unwrap()
    };
    let busy = install();
    assert_eq!(busy.status.code(), Some(1));
    assert!(busy.stdout.is_empty());
    assert!(String::from_utf8_lossy(&busy.stderr).contains("The library is busy"));
    let output = success(oxilift(&home).args(["list", "--json"]).output().unwrap());
    assert_eq!(output, b"[]\n");
    assert!(!paths.library_file().exists());

    drop(writer);
    assert_eq!(success(install()), b"cli-demo\n");
}

#[test]
fn install_rejects_a_launcher_given_as_a_basename() {
    let home = tempfile::tempdir().unwrap();
    let paths = Paths::under(home.path());
    native_image("1.0")
        .write_to(&home.path().join("Demo.AppImage"))
        .unwrap();
    success(
        oxilift(&home)
            .args(["install", "Demo.AppImage"])
            .output()
            .unwrap(),
    );

    let launcher = paths.launcher("cli-demo");
    let target = launcher.read_link().unwrap();
    let output = oxilift(&home)
        .current_dir(launcher.parent().unwrap())
        .args(["install", "cli-demo"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty());
    assert!(String::from_utf8_lossy(&output.stderr).contains("Choose the AppImage file to install"));
    assert_eq!(launcher.read_link().unwrap(), target);
}

#[test]
fn install_rejects_an_appimage_for_another_architecture() {
    let home = tempfile::tempdir().unwrap();
    let other_machine = if Arch::host() == Arch::X86_64 {
        183
    } else {
        62
    };
    native_image("1.0")
        .machine(other_machine)
        .write_to(&home.path().join("Demo.AppImage"))
        .unwrap();
    let output = oxilift(&home)
        .args(["install", "Demo.AppImage"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty());
    assert!(String::from_utf8_lossy(&output.stderr).contains("Choose the"));
    assert!(!Paths::under(home.path()).library_file().exists());
}
