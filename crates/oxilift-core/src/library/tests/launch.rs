use std::os::unix::fs::PermissionsExt;

use super::*;
use gio_unix::{prelude::AppInfoExt, DesktopAppInfo};

const ID: &str = "org.example.Launch";
const TEMPLATE: &str = "[Desktop Entry]\nType=Application\nName=Packaged\nExec=env PACKAGED=kept:%c:100%% OVERRIDE=old AppRun --profile \"two words\" %U %f %c %i %k 100%%\n";

fn install(env: &Env) -> Library {
    let source = env.downloads.join("Launch.AppImage");
    Fixture::default()
        .file("org.example.Launch.desktop", TEMPLATE.as_bytes())
        .write_to(&source)
        .unwrap();
    let mut lib = Library::open(env.paths.clone()).unwrap();
    lib.install(
        &appimage::inspect(&source).unwrap(),
        &InstallOptions::default(),
    )
    .unwrap();
    lib
}

/// The installed test image is a shell that reads the recorder script as its
/// first custom argument. A rename publishes the completed NUL-delimited result.
fn recorder(env: &Env, lib: &mut Library) -> PathBuf {
    let image = &lib.get(ID).unwrap().path;
    std::fs::copy("/bin/sh", image).unwrap();
    let capture = env.paths.home.join("capture");
    let script = env.paths.home.join("record arguments");
    std::fs::write(
        &script,
        r#"printf '%s\0' "$PACKAGED" "$OVERRIDE" "$@" > "$OUT.tmp"
mv "$OUT.tmp" "$OUT"
"#,
    )
    .unwrap();
    lib.update_settings(ID, |settings| {
        settings.menu_name = Some("Reader's 50% Edition".into());
        settings.launch.args = vec![
            script.display().to_string(),
            "".into(),
            "literal %U $HOME".into(),
        ];
        settings.launch.env = vec![
            ("OVERRIDE".into(), "user 100%".into()),
            ("OUT".into(), capture.display().to_string()),
        ];
    })
    .unwrap();
    capture
}

fn recorded(capture: &std::path::Path) -> Vec<String> {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while !capture.exists() {
        assert!(
            std::time::Instant::now() < deadline,
            "recorder did not finish"
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let bytes = std::fs::read(capture).unwrap();
    std::fs::remove_file(capture).unwrap();
    bytes
        .strip_suffix(&[0])
        .unwrap()
        .split(|b| *b == 0)
        .map(|arg| String::from_utf8(arg.to_owned()).unwrap())
        .collect()
}

#[test]
fn managed_launch_matches_gio_with_or_without_a_menu_entry() {
    let mut env = env();
    env.paths = Paths::under(&env.paths.home.join("Home 50%"));
    let mut lib = install(&env);
    let capture = recorder(&env, &mut lib);
    let menu = env.paths.desktop_file(ID);
    let gio = DesktopAppInfo::from_filename(&menu).unwrap();
    gio.launch(&[], None::<&gio::AppLaunchContext>).unwrap();
    let expected = recorded(&capture);
    assert_eq!(
        expected,
        [
            "kept:Reader's 50% Edition:100%",
            "user 100%",
            "",
            "literal %U $HOME",
            "--profile",
            "two words",
            "Reader's 50% Edition",
            "--icon",
            "application-x-executable",
            menu.to_str().unwrap(),
            "100%"
        ]
    );

    launcher::launch_managed(&env.paths, lib.get(ID).unwrap()).unwrap();
    assert_eq!(recorded(&capture), expected);

    lib.update_settings(ID, |s| s.integration.menu_entry = false)
        .unwrap();
    launcher::launch_managed(&env.paths, lib.get(ID).unwrap()).unwrap();
    let mut disabled = expected;
    disabled[9] = env
        .paths
        .app_meta_dir(ID)
        .join("launch.desktop")
        .display()
        .to_string();
    assert_eq!(recorded(&capture), disabled);
    assert!(!menu.exists());
    assert!(DesktopAppInfo::from_filename(&disabled[9]).is_some());
}

#[test]
fn missing_template_uses_image_and_custom_options_without_a_menu_entry() {
    let env = env();
    let mut lib = install(&env);
    let capture = recorder(&env, &mut lib);
    lib.update_settings(ID, |s| s.integration.menu_entry = false)
        .unwrap();
    std::fs::remove_file(env.paths.app_meta_dir(ID).join("template.desktop")).unwrap();
    launcher::launch_managed(&env.paths, lib.get(ID).unwrap()).unwrap();
    assert_eq!(
        recorded(&capture),
        ["", "user 100%", "", "literal %U $HOME"]
    );
}

#[test]
fn running_image_is_visible_to_staging_when_launch_returns() {
    use rustix::fs::{flock, FlockOperation};

    const WAIT_FILE: &str = "OXILIFT_TEST_LAUNCH_WAIT_FILE";
    if let Some(path) = std::env::var_os(WAIT_FILE) {
        let lock = std::fs::File::open(path).unwrap();
        flock(&lock, FlockOperation::LockShared).unwrap();
        return;
    }

    let env = env();
    let mut lib = install(&env);
    let image = lib.get(ID).unwrap().path.clone();
    let wait = env.paths.home.join("wait-for-process-scan");
    let lock = std::fs::File::create(&wait).unwrap();
    flock(&lock, FlockOperation::LockExclusive).unwrap();

    // Keep an executable alive until the process scan, even on multicall systems.
    std::fs::remove_file(&image).unwrap();
    std::os::unix::fs::symlink(std::env::current_exe().unwrap(), &image).unwrap();
    std::fs::remove_file(env.paths.app_meta_dir(ID).join("template.desktop")).unwrap();
    lib.update_settings(ID, |s| {
        s.launch.args = vec![
            "--exact".into(),
            "library::tests::launch::running_image_is_visible_to_staging_when_launch_returns"
                .into(),
        ];
        s.launch.env = vec![(WAIT_FILE.into(), wait.to_str().unwrap().into())];
    })
    .unwrap();
    let launch = launcher::launch_managed(&env.paths, lib.get(ID).unwrap()).unwrap();
    assert!(launcher::running_pids(&[image]).contains(&launch.pid()));
    drop(lock);
    launch.check_startup().unwrap();
}

#[test]
fn managed_terminal_dispatch_works_without_a_menu_entry() {
    // Use a child test process so the fake terminal is never on another test's PATH.
    const WORKER_HOME: &str = "OXILIFT_TEST_TERMINAL_HOME";
    if let Some(home) = std::env::var_os(WORKER_HOME) {
        let paths = Paths::under(std::path::Path::new(&home));
        let lib = Library::open(paths.clone()).unwrap();
        launcher::launch_managed(&paths, lib.get(ID).unwrap()).unwrap();
        return;
    }
    let env = env();
    let mut lib = install(&env);
    let output = recorder(&env, &mut lib);
    std::fs::write(
        env.paths.app_meta_dir(ID).join("template.desktop"),
        format!("{TEMPLATE}Terminal=true\n"),
    )
    .unwrap();
    lib.update_settings(ID, |s| s.integration.menu_entry = false)
        .unwrap();
    drop(lib);

    for (terminal, prefix) in [
        ("xdg-terminal-exec", ""),
        ("ptyxis", r#"[ "$1" = -- ] || exit 1; shift"#),
    ] {
        let emulator = env.downloads.join(terminal);
        let marker = env.paths.home.join(terminal);
        let script = format!("#!/bin/sh\n{prefix}\nexport PATH=/usr/bin:/bin OVERRIDE=terminal\n: > \"$EMULATOR_MARKER\"\nexec \"$@\"\n");
        std::fs::write(&emulator, script).unwrap();
        std::fs::set_permissions(&emulator, std::fs::Permissions::from_mode(0o755)).unwrap();
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .arg("library::tests::launch::managed_terminal_dispatch_works_without_a_menu_entry")
            .arg("--exact")
            .env(WORKER_HOME, &env.paths.home)
            .env("PATH", &env.downloads)
            .env("EMULATOR_MARKER", &marker)
            .status()
            .unwrap();
        assert!(status.success());
        let args = recorded(&output);
        assert!(marker.is_file());
        assert_eq!(args[1], "user 100%");
        assert!(args.contains(&"two words".to_owned()));
        std::fs::remove_file(emulator).unwrap();
    }
    assert!(!env.paths.desktop_file(ID).exists());
}

#[test]
fn managed_launch_survives_malformed_lines_in_packaged_desktop_entry() {
    let env = env();
    let source = env.downloads.join("Quirky.AppImage");
    let quirky = b"OrphanKey=ignored\n[Desktop Action extra]\nName=Extra\nExec=AppRun --extra\n[Desktop Entry]\nName=Quirky\nName[it]=Stravagante\nName[sr@latin]=Srpski\nName[de DE]=Invalid locale\nCategories=Utility;\nstray line without equals\nExec=AppRun --kept %k\n";
    Fixture::default()
        .file("org.example.Launch.desktop", quirky)
        .write_to(&source)
        .unwrap();
    let mut lib = Library::open(env.paths.clone()).unwrap();
    lib.install(
        &appimage::inspect(&source).unwrap(),
        &InstallOptions::default(),
    )
    .unwrap();
    let menu = env.paths.desktop_file(ID);
    assert!(DesktopAppInfo::from_filename(&menu).is_some());
    let menu_text = std::fs::read_to_string(&menu).unwrap();
    assert!(menu_text.contains("Name[it]=Stravagante"));
    assert!(menu_text.contains("Name[sr@latin]=Srpski"));
    assert!(menu_text.contains("Categories=Utility;"));
    assert!(!menu_text.contains("Name[de DE]"));
    let capture = recorder(&env, &mut lib);

    // Corrupt, Type-less, or unmatched-quote menu files must fall back to the valid private file for %k.
    let private = env.paths.app_meta_dir(ID).join("launch.desktop");
    for invalid_menu in [
        b"corrupt menu line\n".as_slice(),
        b"[Desktop Entry]\nName=Quirky\nExec=AppRun\n".as_slice(),
        b"[Desktop Entry]\nType=Application\nName=Quirky\nExec=\"unterminated\n".as_slice(),
    ] {
        std::fs::write(&menu, invalid_menu).unwrap();
        launcher::launch_managed(&env.paths, lib.get(ID).unwrap()).unwrap();
        assert_eq!(
            recorded(&capture),
            [
                "",
                "user 100%",
                "",
                "literal %U $HOME",
                "--kept",
                private.to_str().unwrap()
            ]
        );
        assert!(DesktopAppInfo::from_filename(&private).is_some());
    }

    // A FIFO at the menu path must not block %k expansion.
    std::fs::remove_file(&menu).unwrap();
    rustix::fs::mknodat(
        rustix::fs::CWD,
        &menu,
        rustix::fs::FileType::Fifo,
        rustix::fs::Mode::RUSR | rustix::fs::Mode::WUSR,
        0,
    )
    .unwrap();
    launcher::launch_managed(&env.paths, lib.get(ID).unwrap()).unwrap();
    assert_eq!(recorded(&capture)[5], private.to_str().unwrap());
}
