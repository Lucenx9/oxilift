use super::*;
use crate::appimage::AppImageInfo;
use crate::desktop_entry::DesktopFile;
use crate::testing::Fixture;

mod desktop;
mod icons;
mod identity;
mod install;
mod launch;
mod removal;
mod update_recovery;
mod version_sequences;
mod versions;
pub(super) use update_recovery::interrupt_update;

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

/// `path` is a real file (not a link) holding the bytes with `sha256`.
fn assert_regular_copy(path: &std::path::Path, sha256: &str) {
    let meta = std::fs::symlink_metadata(path).unwrap();
    assert!(meta.file_type().is_file(), "a real file, not a link");
    assert_eq!(appimage::inspect(path).unwrap().sha256, sha256);
}
