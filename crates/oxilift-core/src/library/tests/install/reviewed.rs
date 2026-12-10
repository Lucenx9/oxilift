use super::*;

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
fn staged_copy_keeps_its_retained_input_after_the_alias_changes() {
    let env = env();
    let mut lib = Library::open(env.paths.clone()).unwrap();
    let first = fixture(&env, "Obsidian-1.0.AppImage", "1.0");
    let second = fixture(&env, "Obsidian-2.0.AppImage", "2.0");
    let installed = lib
        .install(&first, &InstallOptions::default())
        .unwrap()
        .clone();
    let review = review_of(&second, Some(&installed), InstallMode::Copy);
    let current = install_reviewed(&mut lib, &env, &second.path, review).unwrap();
    let retained = &current.versions[0].path;
    let alias = env.downloads.join("Kept.AppImage");
    std::os::unix::fs::symlink(retained, &alias).unwrap();
    let input = appimage::inspect(&alias).unwrap();
    let review = review_of(&input, Some(&current), InstallMode::Copy);
    let staged = stage(&env.paths, &alias, review).unwrap();
    std::fs::remove_file(&alias).unwrap();
    std::os::unix::fs::symlink(&second.path, &alias).unwrap();

    let (installed, _) = lib.install_reviewed(staged, 1).unwrap();
    assert_eq!(installed.sha256, first.sha256);
    assert_eq!(appimage::sha256_file(retained).unwrap(), first.sha256);
    assert_eq!(installed.versions.len(), 1);
    assert_eq!(installed.versions[0].sha256, second.sha256);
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
