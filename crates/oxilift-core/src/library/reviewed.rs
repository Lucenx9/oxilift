//! Installing exactly what the user reviewed.
//!
//! The review screen shows a file's SHA-256; between that and the install
//! the file could be replaced (a download manager finishing, a symlink
//! retargeted). [`stage`] copies the bytes into a private folder, following
//! a symlink, and checks the copy against the reviewed digest without
//! holding the library lock. [`Library::install_reviewed`] then installs
//! that copy, after checking that the installed app is still the one the
//! review compared against.

use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

use super::{AppRecord, InstallMode, InstallOptions, Integration, Library, LibraryError, Result};
use crate::appimage::{self, AppImageInfo};
use crate::paths::Paths;

/// What the user approved on the review screen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Review {
    /// SHA-256 of the file as shown.
    pub sha256: String,
    /// SHA-256 of the installed app with the same id, when there was one.
    pub installed_sha256: Option<String>,
    pub integration: Integration,
    /// Menu entry name, when it differs from the app's own.
    pub menu_name: Option<String>,
    /// Move, Copy, or InPlace for a file already in the apps folder.
    pub mode: InstallMode,
}

/// A reviewed file ready to install: a verified private copy, or the file
/// itself when it is managed in place.
#[derive(Debug)]
pub struct Staged {
    info: AppImageInfo,
    source: PathBuf,
    /// (device, inode) of the source path itself, to delete it after a Move
    /// only if it is still the same file.
    source_id: Option<(u64, u64)>,
    _dir: Option<tempfile::TempDir>,
}

fn changed(path: &Path) -> LibraryError {
    LibraryError::Changed(path.display().to_string())
}

/// Copies (or, for InPlace, re-reads) `source` and checks it against the
/// review. Doesn't touch the library, so call it without holding its lock.
pub fn stage(paths: &Paths, source: &Path, review: &Review) -> Result<Staged> {
    let source_id = std::fs::symlink_metadata(source)
        .ok()
        .map(|m| (m.dev(), m.ino()));
    if review.mode == InstallMode::InPlace {
        let info = appimage::inspect(source)?;
        if info.sha256 != review.sha256 {
            return Err(changed(source));
        }
        return Ok(Staged {
            info,
            source: source.to_path_buf(),
            source_id,
            _dir: None,
        });
    }
    let parent = paths.state_dir().join("import");
    std::fs::create_dir_all(&parent).map_err(LibraryError::io("preparing the import"))?;
    let dir = tempfile::Builder::new()
        .permissions(std::fs::Permissions::from_mode(0o700))
        .tempdir_in(&parent)
        .map_err(LibraryError::io("preparing the import"))?;
    let name = source
        .file_name()
        .unwrap_or(std::ffi::OsStr::new("app.AppImage"));
    let copy = dir.path().join(name);
    // `copy` follows a symlink: the target's bytes are what gets installed.
    std::fs::copy(source, &copy)
        .map_err(LibraryError::io(format!("reading {}", source.display())))?;
    let info = appimage::inspect(&copy)?;
    if info.sha256 != review.sha256 {
        return Err(changed(source));
    }
    Ok(Staged {
        info,
        source: source.to_path_buf(),
        source_id,
        _dir: Some(dir),
    })
}

impl Library {
    /// Installs a [`stage`]d file with the reviewed choices. Refuses if the
    /// installed app changed since the review. Settings the review doesn't
    /// show (launch options, update source) are kept from the current
    /// record. Replacing an app keeps the previous version (at least one),
    /// as the review promised.
    pub fn install_reviewed(
        &mut self,
        staged: Staged,
        review: &Review,
        keep_versions: u32,
    ) -> Result<AppRecord> {
        let current = self.get(&staged.info.app_id).cloned();
        if current.as_ref().map(|r| &r.sha256) != review.installed_sha256.as_ref() {
            return Err(LibraryError::Changed(
                current.map_or_else(|| staged.info.app_id.clone(), |r| r.name),
            ));
        }
        let mut settings = current
            .as_ref()
            .map(|r| r.settings.clone())
            .unwrap_or_default();
        settings.integration = review.integration;
        settings.menu_name.clone_from(&review.menu_name);
        let opts = InstallOptions {
            // The private copy is ours to move; the user's file is handled below.
            mode: if review.mode == InstallMode::InPlace {
                InstallMode::InPlace
            } else {
                InstallMode::Move
            },
            settings: Some(settings),
            keep_versions: if current.is_some() {
                keep_versions.max(1)
            } else {
                keep_versions
            },
        };
        let record = self
            .install_with_retention(&staged.info, &opts, current.is_some())?
            .clone();
        if review.mode == InstallMode::Move {
            remove_if_unchanged(&staged.source, staged.source_id);
        }
        Ok(record)
    }
}

/// Deletes the user's original after a Move, unless it was replaced since.
fn remove_if_unchanged(path: &Path, id: Option<(u64, u64)>) {
    let now = std::fs::symlink_metadata(path)
        .ok()
        .map(|m| (m.dev(), m.ino()));
    if now.is_some() && now == id {
        if let Err(e) = std::fs::remove_file(path) {
            tracing::warn!("couldn't remove {} after moving it: {e}", path.display());
        }
    }
}
