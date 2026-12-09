use super::*;

fn package(env: &Env, package_id: &str, name: &str, version: &str) -> AppImageInfo {
    let path = env.downloads.join(format!("{name}-{version}.AppImage"));
    Fixture::app(package_id, name, version)
        .write_to(&path)
        .unwrap();
    appimage::inspect(&path).unwrap()
}

fn choice(lib: &Library, info: &AppImageInfo, keep_both: bool) -> Review {
    let (installed, ambiguous) = lib.import_match(info);
    assert!(ambiguous);
    Review {
        keep_both,
        installed: installed.map(|app| Seen::for_import(app, info, ambiguous)),
        menu_name: None,
        ..review_of(info, installed, InstallMode::Copy)
    }
}

fn install_first(env: &Env) -> (Library, AppRecord) {
    let mut lib = Library::open(env.paths.clone()).unwrap();
    let info = package(env, "app", "Notebook", "1.0");
    let app = lib
        .install(&info, &InstallOptions::default())
        .unwrap()
        .clone();
    (lib, app)
}

#[test]
fn finds_each_unmanaged_image_once_when_watched_folders_alias_one_another() {
    let env = env();
    let lib = Library::open(env.paths.clone()).unwrap();
    let info = fixture(&env, "Obsidian-1.0.AppImage", "1.0");
    let alias = env._dir.path().join("Downloads Alias");
    std::os::unix::fs::symlink(&env.downloads, &alias).unwrap();

    assert_eq!(
        lib.find_unmanaged(&[env.downloads.clone(), alias]),
        vec![info.path]
    );
}

#[test]
fn replacing_an_appimage_with_a_full_length_name_preserves_rollback() {
    let name = format!("{}.AppImage", "ë".repeat(123));
    assert_eq!(name.len(), 255);
    let opts = InstallOptions {
        keep_versions: 1,
        ..Default::default()
    };
    for reviewed in [false, true] {
        let env = env();
        let mut lib = Library::open(env.paths.clone()).unwrap();
        let old = fixture(&env, &name, "1.0");
        let original = lib.install(&old, &opts).unwrap().path.clone();
        let new = fixture(&env, &name, "2.0");
        let app = if reviewed {
            let review = review_of(&new, lib.get(&old.app_id), InstallMode::Move);
            install_reviewed(&mut lib, &env, &new.path, review).unwrap()
        } else {
            lib.install(&new, &opts).unwrap().clone()
        };

        assert_eq!(appimage::sha256_file(&app.path).unwrap(), new.sha256);
        assert_eq!(
            appimage::sha256_file(&app.versions[0].path).unwrap(),
            old.sha256
        );
        lib.rollback(&old.app_id, &old.sha256, 1).unwrap();
        let restored = lib.get(&old.app_id).unwrap();
        assert_eq!(restored.path, original);
        assert_eq!(appimage::sha256_file(&restored.path).unwrap(), old.sha256);
        assert_eq!(
            appimage::sha256_file(&restored.versions[0].path).unwrap(),
            new.sha256
        );
    }
}

#[test]
fn refuses_replacement_when_the_previous_version_cannot_be_archived() {
    let env = env();
    let mut library = Library::open(env.paths.clone()).unwrap();
    let opts = InstallOptions::default();
    let old = library
        .install(&fixture(&env, "Obsidian-1.0.AppImage", "1.0"), &opts)
        .unwrap()
        .clone();
    let archive = env.paths.versions_dir(&old.id);
    std::fs::create_dir_all(archive.parent().unwrap()).unwrap();
    std::fs::write(&archive, b"unrelated file").unwrap();
    let update = fixture(&env, "Obsidian-2.0.AppImage", "2.0");

    assert!(library.install(&update, &opts).is_err());

    assert_current_installation(&library, &old);
    assert_eq!(appimage::sha256_file(&update.path).unwrap(), update.sha256);
    assert_eq!(std::fs::read(&archive).unwrap(), b"unrelated file");
}

#[test]
fn replaces_an_appimage_when_its_old_parent_becomes_a_file() {
    for reviewed in [false, true] {
        let env = env();
        let mut lib = Library::open(env.paths.clone()).unwrap();
        let old_dir = env._dir.path().join("External");
        let saved_dir = env._dir.path().join("Moved");
        std::fs::create_dir(&old_dir).unwrap();
        let old = fixture(&env, "Obsidian-1.0.AppImage", "1.0");
        let old_path = old_dir.join(old.path.file_name().unwrap());
        std::fs::rename(&old.path, &old_path).unwrap();
        let info = appimage::inspect(&old_path).unwrap();
        let installed = lib
            .install(
                &info,
                &InstallOptions {
                    mode: InstallMode::InPlace,
                    ..InstallOptions::default()
                },
            )
            .unwrap()
            .clone();
        std::fs::rename(&old_dir, &saved_dir).unwrap();
        std::fs::write(&old_dir, b"unrelated file").unwrap();

        let new = fixture(&env, "Obsidian-2.0.AppImage", "2.0");
        let app = if reviewed {
            let review = review_of(&new, Some(&installed), InstallMode::Copy);
            install_reviewed(&mut lib, &env, &new.path, review).unwrap()
        } else {
            lib.install(&new, &InstallOptions::default())
                .unwrap()
                .clone()
        };
        assert_eq!(app.id, installed.id);
        assert_eq!(appimage::sha256_file(&app.path).unwrap(), new.sha256);
        assert!(app.versions.is_empty());
        assert_eq!(std::fs::read(&old_dir).unwrap(), b"unrelated file");
        assert_eq!(
            appimage::sha256_file(&saved_dir.join(old_path.file_name().unwrap())).unwrap(),
            old.sha256
        );
    }
}

#[test]
fn a_reviewed_reinstall_does_not_keep_damaged_bytes_as_a_rollback_version() {
    let env = env();
    let mut lib = Library::open(env.paths.clone()).unwrap();
    let info = fixture(&env, "Obsidian.AppImage", "1.0");
    let original = lib
        .install(&info, &InstallOptions::default())
        .unwrap()
        .path
        .clone();
    let recovery = env.downloads.join("Recovery.AppImage");
    std::fs::copy(&original, &recovery).unwrap();
    let replacement = appimage::inspect(&recovery).unwrap();
    std::fs::write(&original, b"damaged bytes").unwrap();

    let review = review_of(&replacement, lib.get(&info.app_id), InstallMode::Move);
    let repaired = install_reviewed(&mut lib, &env, &recovery, review).unwrap();

    assert_eq!(appimage::sha256_file(&repaired.path).unwrap(), info.sha256);
    assert_eq!(std::fs::read(original).unwrap(), b"damaged bytes");
    assert!(repaired.versions.is_empty());
}

#[test]
fn a_reviewed_upgrade_keeps_the_last_usable_rollback_version() {
    let env = env();
    let mut lib = Library::open(env.paths.clone()).unwrap();
    let older = fixture(&env, "Obsidian-1.0.AppImage", "1.0");
    let current = fixture(&env, "Obsidian-2.0.AppImage", "2.0");
    let newest = fixture(&env, "Obsidian-3.0.AppImage", "3.0");
    let opts = InstallOptions {
        keep_versions: 1,
        ..InstallOptions::default()
    };
    lib.install(&older, &opts).unwrap();
    let installed = lib.install(&current, &opts).unwrap().clone();
    let review = review_of(&newest, Some(&installed), InstallMode::Copy);
    let staged = stage(&env.paths, &newest.path, review).unwrap();

    let mut changed = std::fs::read(&installed.path).unwrap();
    *changed.last_mut().unwrap() ^= 1;
    std::fs::write(&installed.path, &changed).unwrap();
    let (updated, _) = lib.install_reviewed(staged, 1).unwrap();

    assert_eq!(updated.sha256, newest.sha256);
    assert_eq!(std::fs::read(&installed.path).unwrap(), changed);
    assert_eq!(updated.versions.len(), 1);
    assert_eq!(updated.versions[0].sha256, older.sha256);
    lib.rollback(&updated.id, &older.sha256, 1).unwrap();
    assert_eq!(lib.get(&updated.id).unwrap().sha256, older.sha256);
}

#[test]
fn a_reviewed_upgrade_leaves_an_unreadable_previous_image_in_place() {
    use std::os::unix::fs::PermissionsExt;

    if rustix::process::geteuid().is_root() {
        return;
    }
    let env = env();
    let mut lib = Library::open(env.paths.clone()).unwrap();
    let original = fixture(&env, "Obsidian-1.0.AppImage", "1.0");
    let replacement = fixture(&env, "Obsidian-2.0.AppImage", "2.0");
    let installed = lib
        .install(&original, &InstallOptions::default())
        .unwrap()
        .clone();
    let permissions = installed.path.metadata().unwrap().permissions();
    std::fs::set_permissions(&installed.path, std::fs::Permissions::from_mode(0o000)).unwrap();

    let review = review_of(&replacement, Some(&installed), InstallMode::Copy);
    let updated = install_reviewed(&mut lib, &env, &replacement.path, review).unwrap();
    assert_eq!(updated.sha256, replacement.sha256);
    assert!(updated.versions.is_empty());
    assert_eq!(
        installed.path.metadata().unwrap().permissions().mode() & 0o777,
        0
    );

    std::fs::set_permissions(&installed.path, permissions).unwrap();
    assert_eq!(
        appimage::sha256_file(&installed.path).unwrap(),
        original.sha256
    );
}

#[test]
fn legacy_conflict_can_be_kept_separate_across_reopen_rollback_and_removal() {
    let env = env();
    let (mut lib, notebook) = install_first(&env);
    lib.update_settings(&notebook.id, |s| {
        s.menu_name = Some("Player".into());
        s.update_source = Some("github|example|notes|*.AppImage".into());
        s.launch.args = vec!["--notebook".into()];
    })
    .unwrap();
    let mut legacy = serde_json::to_value(lib.apps()).unwrap();
    legacy[0].as_object_mut().unwrap().remove("package");
    std::fs::write(env.paths.library_file(), legacy.to_string()).unwrap();
    let mut lib = Library::open(env.paths.clone()).unwrap();
    let notebook = lib.get("app").unwrap().clone();
    let shared = env.paths.config_home.join("app");
    std::fs::create_dir_all(&shared).unwrap();
    let stale_removal = lib.removal_plan(&notebook.id, true).unwrap();

    let first = package(&env, "app", "Player", "1.0");
    assert!(matches!(
        lib.install(&first, &InstallOptions::default()),
        Err(LibraryError::Ambiguous(_))
    ));
    let review = choice(&lib, &first, true);
    let stale_replace = choice(&lib, &first, false);
    let player = install_reviewed(&mut lib, &env, &first.path, review.clone()).unwrap();
    for stale in [review, stale_replace] {
        assert!(matches!(
            install_reviewed(&mut lib, &env, &first.path, stale),
            Err(LibraryError::Changed(_))
        ));
    }
    assert!(matches!(
        lib.remove(&stale_removal),
        Err(LibraryError::Changed(_))
    ));
    assert_ne!(player.id, notebook.id);
    assert_eq!(player.settings, AppSettings::default());
    assert!(player.versions.is_empty());
    assert_eq!(lib.get(&notebook.id), Some(&notebook));

    let mut lib = Library::open(env.paths.clone()).unwrap();
    let newer = package(&env, "app", "Player", "2.0");
    assert_eq!(lib.import_match(&newer), (Some(&player), false));
    let current = lib.install(&newer, &InstallOptions::default()).unwrap();
    assert_eq!(current.id, player.id);
    assert_eq!(current.versions[0].sha256, player.sha256);

    lib.rollback(&player.id, &player.sha256, 2).unwrap();
    assert_eq!(lib.get(&player.id).unwrap().name, "Player");
    assert_eq!(lib.import_match(&first).0.unwrap().id, player.id);
    let plan = lib.removal_plan(&player.id, true).unwrap();
    assert!(plan.items.iter().all(|i| i.path != shared));
    lib.remove(&plan).unwrap();
    assert!(shared.is_dir());
    assert_eq!(lib.apps(), std::slice::from_ref(&notebook));
    assert_regular_copy(&notebook.path, &notebook.sha256);
    assert!(env.paths.launcher(&notebook.id).exists());
}

#[test]
fn explicit_replace_keeps_the_reviewed_history_and_tracks_the_new_package() {
    let env = env();
    let (mut lib, notebook) = install_first(&env);
    let first = package(&env, "app", "Player", "1.0");
    let review = choice(&lib, &first, false);
    let player = install_reviewed(&mut lib, &env, &first.path, review).unwrap();
    assert_eq!(player.id, notebook.id);
    assert_eq!(player.versions[0].sha256, notebook.sha256);
    assert_eq!(lib.import_match(&first), (Some(&player), false));
    lib.rollback(&player.id, &notebook.sha256, 2).unwrap();
    assert!(lib.import_match(&first).1);
    assert_eq!(lib.apps()[0].name, "Notebook");
}

#[test]
fn an_allocated_library_key_does_not_match_an_unrelated_package_id() {
    let env = env();
    let (mut lib, notebook) = install_first(&env);
    let second = package(&env, "app", "Player", "1.0");
    let review = choice(&lib, &second, true);
    let player = install_reviewed(&mut lib, &env, &second.path, review).unwrap();
    let third = package(&env, &player.id, "Recorder", "1.0");
    assert_eq!(lib.import_match(&third), (None, false));
    let recorder = lib
        .install(&third, &InstallOptions::default())
        .unwrap()
        .clone();
    assert_ne!(recorder.id, player.id);
    lib.remove(&lib.removal_plan(&notebook.id, false).unwrap())
        .unwrap();
    assert_eq!(lib.import_match(&third), (Some(&recorder), false));
    assert_eq!(lib.import_match(&second), (Some(&player), false));
}

#[test]
fn blank_desktop_names_keep_their_package_identity_across_updates() {
    let env = env();
    let build = |filename: &str, version: &str| {
        let path = env.downloads.join(filename);
        Fixture::app("tool", "", version).write_to(&path).unwrap();
        appimage::inspect(&path).unwrap()
    };
    let mut lib = Library::open(env.paths.clone()).unwrap();
    lib.install(
        &build("Tool-1.0.AppImage", "1.0"),
        &InstallOptions::default(),
    )
    .unwrap();
    // The old record stored the raw blank name in the display name field.
    let mut old = serde_json::to_value(lib.apps()).unwrap();
    old[0]["name"] = "".into();
    old[0]["package"] = serde_json::json!({"id": "tool", "declared_id": null});
    std::fs::write(env.paths.library_file(), old.to_string()).unwrap();

    for (filename, version, name) in [
        ("Renamed-2.0.AppImage", "2.0", "Renamed"),
        ("Latest-3.0.AppImage", "3.0", "Latest"),
    ] {
        let mut lib = Library::open(env.paths.clone()).unwrap();
        lib.install_update("tool", &build(filename, version), 2)
            .unwrap();
        assert_eq!(lib.get("tool").unwrap().name, name);
        assert!(lib.import_match(&package(&env, "tool", name, "9.0")).1);
    }
}

#[test]
fn legacy_desktop_id_matches_an_update_with_a_different_appstream_id() {
    let env = env();
    let mut lib = Library::open(env.paths.clone()).unwrap();
    let build = |version| {
        let path = env.downloads.join(format!("Editor-{version}.AppImage"));
        Fixture::app("org.example.Editor", "Editor", version)
            .file(
                "usr/share/metainfo/editor.metainfo.xml",
                b"<component><id>org.example.EditorApp</id></component>",
            )
            .write_to(&path)
            .unwrap();
        appimage::inspect(&path).unwrap()
    };
    let original = lib
        .install(&build("1"), &InstallOptions::default())
        .unwrap()
        .clone();
    let mut legacy = serde_json::to_value(lib.apps()).unwrap();
    legacy[0].as_object_mut().unwrap().remove("package");
    std::fs::write(env.paths.library_file(), legacy.to_string()).unwrap();
    let mut lib = Library::open(env.paths.clone()).unwrap();
    lib.install_update(&original.id, &build("2"), 2).unwrap();
    assert_eq!(lib.get(&original.id).unwrap().version.as_deref(), Some("2"));
}

#[test]
fn replacement_without_a_desktop_entry_clears_the_previous_template() {
    let env = env();
    let (mut lib, notebook) = install_first(&env);
    let path = env.downloads.join("app.AppImage");
    Fixture::default().type1().write_to(&path).unwrap();
    let info = appimage::inspect(&path).unwrap();
    let review = choice(&lib, &info, false);
    install_reviewed(&mut lib, &env, &path, review).unwrap();
    let template = env
        .paths
        .app_meta_dir(&notebook.id)
        .join("template.desktop");
    assert!(!template.exists());
    lib.rollback(&notebook.id, &notebook.sha256, 2).unwrap();
    assert!(std::fs::read_to_string(template)
        .unwrap()
        .contains("Name=Notebook"));
}

#[test]
fn appstream_allows_a_rename_even_with_a_short_component_id() {
    let env = env();
    let mut lib = Library::open(env.paths.clone()).unwrap();
    let build = |name| {
        let path = env.downloads.join(format!("{name}.AppImage"));
        Fixture::app("app", name, "1.0")
            .file(
                "usr/share/metainfo/tool.metainfo.xml",
                b"<component><id>tool</id></component>",
            )
            .write_to(&path)
            .unwrap();
        appimage::inspect(&path).unwrap()
    };
    let old = lib
        .install(&build("Notebook"), &InstallOptions::default())
        .unwrap()
        .clone();
    assert_eq!(lib.import_match(&build("Notes")), (Some(&old), false));
}

#[test]
fn a_dotted_filename_without_package_metadata_cannot_authorize_a_rename() {
    let env = env();
    let mut lib = Library::open(env.paths.clone()).unwrap();
    let path = env.downloads.join("org.example.Tool.AppImage");
    Fixture::default().type1().write_to(&path).unwrap();
    let info = appimage::inspect(&path).unwrap();
    let old = lib
        .install(&info, &InstallOptions::default())
        .unwrap()
        .clone();
    let incoming = package(&env, "org.example.Tool", "Renamed", "1.0");
    assert_eq!(lib.import_match(&incoming), (Some(&old), true));
}

#[test]
fn removal_checks_the_packaged_identity_of_a_self_updating_sibling() {
    let env = env();
    let (mut lib, notebook) = install_first(&env);
    let path = env.downloads.join("Player.AppImage");
    let player_build = |name, version| {
        Fixture::app("app", name, version).file("resources/app-update.yml", b"provider: github")
    };
    player_build("Player", "1.0").write_to(&path).unwrap();
    let info = appimage::inspect(&path).unwrap();
    let review = choice(&lib, &info, true);
    let player = install_reviewed(&mut lib, &env, &path, review).unwrap();
    player_build("Notebook", "2.0")
        .write_to(&player.path)
        .unwrap();
    let plan = lib.removal_plan(&player.id, false).unwrap();
    assert!(matches!(lib.remove(&plan), Err(LibraryError::Changed(_))));
    player_build("Player", "2.0")
        .write_to(&player.path)
        .unwrap();
    let plan = lib.removal_plan(&player.id, false).unwrap();
    lib.remove(&plan).unwrap();
    assert_regular_copy(&notebook.path, &notebook.sha256);
}

#[test]
fn staged_replacement_cannot_gain_another_matching_candidate() {
    let env = env();
    let mut lib = Library::open(env.paths.clone()).unwrap();
    let build = |component: Option<&str>, file: &str| {
        let path = env.downloads.join(file);
        let mut package = Fixture::app("tool.bundle", "Reader", "1.0");
        if let Some(id) = component {
            package = package.file(
                "usr/share/metainfo/tool.metainfo.xml",
                format!("<component><id>{id}</id></component>").as_bytes(),
            );
        }
        package.write_to(&path).unwrap();
        appimage::inspect(&path).unwrap()
    };
    let first = build(Some("org.one.Reader"), "first.AppImage");
    let original = lib
        .install(&first, &InstallOptions::default())
        .unwrap()
        .clone();
    let weak = build(None, "incoming.AppImage");
    let (reviewed, ambiguous) = lib.import_match(&weak);
    assert!(!ambiguous);
    let review = review_of(&weak, reviewed, InstallMode::Copy);
    let staged = stage(&env.paths, &weak.path, review).unwrap();

    let second = build(Some("org.two.Reader"), "second.AppImage");
    let keep = choice(&lib, &second, true);
    install_reviewed(&mut lib, &env, &second.path, keep).unwrap();
    assert_eq!(lib.import_match(&weak), (Some(&original), true));
    assert!(matches!(
        lib.install_reviewed(staged, 2),
        Err(LibraryError::Changed(_))
    ));
    assert!(matches!(
        lib.install_update(&original.id, &weak, 2),
        Err(LibraryError::Changed(_))
    ));
    let keep = choice(&lib, &weak, true);
    let saved = install_reviewed(&mut lib, &env, &weak.path, keep).unwrap();
    assert_eq!(lib.import_match(&weak), (Some(&saved), false));
}
