//! Installing exactly what the user reviewed.
//!
//! The review screen shows a file's SHA-256; between that and the install
//! the file could be replaced (a download manager finishing, a symlink
//! retargeted). [`stage`] copies the bytes into a private folder, following
//! a symlink, and checks the copy against the reviewed digest without
//! holding the library lock. [`Library::install_reviewed`] then installs
//! that copy, after checking that the installed app is still the one the
//! review compared against. After a Move, the user's original is removed
//! by [`Leftover::remove`], outside the lock, and only if it still holds
//! the reviewed bytes.
//!
//! A file already in the apps folder is managed in place: it is
//! re-checked at staging, but a rewrite of that same file between staging
//! and install isn't caught (D29).

use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

use super::install::{InstallTarget, PreviousVersion};
use super::{AppRecord, InstallMode, InstallOptions, Integration, Library, LibraryError, Result};
use crate::appimage::{self, AppImageInfo};
use crate::config::IntegrationDefaults;
use crate::paths::Paths;

/// What the user approved on the review screen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Review {
    /// SHA-256 of the file as shown.
    pub sha256: String,
    /// The installed app with the same id as the review saw it, if any.
    pub installed: Option<Seen>,
    /// Install separately from the reviewed conflicting app.
    pub keep_both: bool,
    pub integration: Integration,
    /// Menu entry name, when it differs from the app's own.
    pub menu_name: Option<String>,
    /// Move, Copy, or InPlace for a file already in the apps folder.
    pub mode: InstallMode,
}

impl Review {
    fn replacement<'a>(
        &self,
        lib: &'a Library,
        info: &AppImageInfo,
    ) -> Result<Option<&'a AppRecord>> {
        let (current, ambiguous) = lib.import_match(info);
        let invalid_choice = self.keep_both && !ambiguous;
        let seen = current.map(|app| Seen::for_import(app, info, ambiguous));
        if invalid_choice || seen != self.installed {
            return Err(LibraryError::Changed(
                current.map_or_else(|| info.app_id.clone(), |r| r.name.clone()),
            ));
        }
        Ok(current.filter(|_| !self.keep_both))
    }
}

/// The installed app as the review screen showed it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Seen {
    pub id: String,
    name: String,
    path: PathBuf,
    multiple_matches: bool,
    pub sha256: String,
    pub integration: Integration,
    pub menu_name: Option<String>,
}

impl Seen {
    /// Snapshot the candidate and whether other records also match its package.
    pub fn for_import(record: &AppRecord, info: &AppImageInfo, ambiguous: bool) -> Self {
        Self {
            multiple_matches: ambiguous && record.matches_package(info),
            ..Self::of(record)
        }
    }

    pub fn of(record: &AppRecord) -> Self {
        Self {
            id: record.id.clone(),
            name: record.name.clone(),
            path: record.path.clone(),
            multiple_matches: false,
            sha256: record.sha256.clone(),
            integration: record.settings.integration,
            menu_name: record.settings.menu_name.clone(),
        }
    }
}

/// A reviewed file ready to install: a verified private copy, or the file
/// itself when it is managed in place. Carries the review it was checked
/// against.
#[derive(Debug)]
pub struct Staged {
    info: AppImageInfo,
    review: Review,
    source: Source,
    _dir: Option<tempfile::TempDir>,
}

/// The user's file and its identity when it was staged.
#[derive(Debug)]
struct Source {
    path: PathBuf,
    /// (device, inode) of the path itself (a symlink is not followed).
    id: Option<(u64, u64)>,
}

/// The user's original after a Move, to delete once the install is done.
#[derive(Debug)]
#[must_use = "call remove() after releasing the library lock"]
pub struct Leftover {
    source: Source,
    sha256: String,
}

fn changed(path: &Path) -> LibraryError {
    LibraryError::Changed(path.display().to_string())
}

/// Copies (or, for InPlace, re-reads) `source` and checks it against the
/// review. Doesn't touch the library, so call it without holding its lock.
pub fn stage(paths: &Paths, source: &Path, review: Review) -> Result<Staged> {
    let id = std::fs::symlink_metadata(source)
        .ok()
        .map(|m| (m.dev(), m.ino()));
    let source = Source {
        path: source.to_path_buf(),
        id,
    };
    if review.mode == InstallMode::InPlace {
        let info = appimage::inspect(&source.path)?;
        if info.sha256 != review.sha256 {
            return Err(changed(&source.path));
        }
        return Ok(Staged {
            info,
            review,
            source,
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
        .path
        .file_name()
        .unwrap_or(std::ffi::OsStr::new("app.AppImage"));
    let copy = dir.path().join(name);
    // Follow a symlink without blocking on FIFOs: the target's bytes are what get installed.
    let mut src = crate::fsutil::open_regular_follow(&source.path)
        .map_err(LibraryError::io(format!(
            "reading {}",
            source.path.display()
        )))?
        .ok_or_else(|| changed(&source.path))?;
    let mut dst = std::fs::File::create(&copy).map_err(LibraryError::io("preparing the import"))?;
    io::copy(&mut src, &mut dst).map_err(LibraryError::io(format!(
        "reading {}",
        source.path.display()
    )))?;
    let perms = src
        .metadata()
        .map_err(LibraryError::io(format!(
            "reading {}",
            source.path.display()
        )))?
        .permissions();
    dst.set_permissions(perms)
        .map_err(LibraryError::io("preparing the import"))?;
    let info = appimage::inspect(&copy)?;
    if info.sha256 != review.sha256 {
        return Err(changed(&source.path));
    }
    Ok(Staged {
        info,
        review,
        source,
        _dir: Some(dir),
    })
}

impl Library {
    /// Verifies and copies a local AppImage without interactive review.
    /// The caller must own the writer lock. Existing settings are preserved.
    pub fn install_local_copy(
        &mut self,
        path: &Path,
        defaults: &IntegrationDefaults,
        keep_versions: u32,
    ) -> Result<AppRecord> {
        let info = appimage::inspect(path)?;
        let host = appimage::Arch::host();
        if info.arch != host {
            return Err(LibraryError::WrongArchitecture {
                image: info.arch,
                host,
            });
        }
        let (current, ambiguous) = self.import_match(&info);
        if ambiguous {
            return Err(LibraryError::Ambiguous(info.app_id));
        }
        self.check_source(path, current.map(|app| app.id.as_str()))?;
        if let Some(app) = current.filter(|app| app.sha256 == info.sha256) {
            if appimage::sha256_file(&app.path).is_ok_and(|hash| hash == info.sha256) {
                return Ok(app.clone());
            }
        }
        let review = Review {
            installed: current.map(Seen::of),
            keep_both: false,
            integration: current.map_or(
                Integration {
                    menu_entry: defaults.menu_entry,
                    icon: defaults.icon,
                    mime_handlers: defaults.mime_handlers,
                    add_to_path: defaults.add_to_path,
                },
                |app| app.settings.integration,
            ),
            menu_name: current.and_then(|app| app.settings.menu_name.clone()),
            sha256: info.sha256,
            mode: InstallMode::Copy,
        };
        let staged = stage(self.paths(), path, review)?;
        self.install_reviewed(staged, keep_versions)
            .map(|(app, _)| app)
    }

    /// Installs a [`stage`]d file with the reviewed choices. Refuses if the
    /// installed app (its file or its integration) changed since the
    /// review. Settings the review doesn't show (launch options, update
    /// source) are kept from the current record. A previous version still
    /// matching its recorded digest is kept at its original path.
    ///
    /// After a Move, also returns the user's original to remove.
    pub fn install_reviewed(
        &mut self,
        staged: Staged,
        keep_versions: u32,
    ) -> Result<(AppRecord, Option<Leftover>)> {
        let Staged {
            info,
            review,
            source,
            _dir,
        } = staged;
        let current = review.replacement(self, &info)?;
        let id = current.map_or_else(|| self.free_id(&info.app_id), |app| app.id.clone());
        if review.mode == InstallMode::Move {
            self.check_source(&source.path, None)?;
        }
        let mut settings = current.map(|r| r.settings.clone()).unwrap_or_default();
        settings.integration = review.integration;
        settings.menu_name.clone_from(&review.menu_name);
        let opts = InstallOptions {
            // The private copy is ours to move; the user's file is handled
            // by the Leftover.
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
            .install_as(
                &info,
                &opts,
                InstallTarget {
                    id: &id,
                    previous: PreviousVersion::VerifyAndKeep,
                    source: &source.path,
                },
            )?
            .clone();
        let leftover = (review.mode == InstallMode::Move).then_some(Leftover {
            source,
            sha256: review.sha256,
        });
        Ok((record, leftover))
    }
}

impl Leftover {
    pub(super) fn remove_kept(path: &Path, sha256: &str) -> io::Result<u64> {
        let meta = match path.symlink_metadata() {
            Ok(meta) => meta,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(0),
            Err(error) => return Err(error),
        };
        if !meta.is_file() {
            return Ok(0);
        }
        Self {
            source: Source {
                path: path.to_owned(),
                id: Some((meta.dev(), meta.ino())),
            },
            sha256: sha256.to_owned(),
        }
        .remove_counted(meta.len())
    }

    /// Deletes the user's original, unless it was replaced or rewritten
    /// since the review (then it is kept). Reads the whole file.
    ///
    /// The file is first renamed aside, so what is checked is what gets
    /// deleted: a file that replaces it meanwhile lands at the original
    /// name and is left alone. One still being written through an open
    /// handle after the check isn't caught.
    pub fn remove(self) {
        let path = self.source.path.clone();
        if let Err(error) = self.remove_counted(0) {
            tracing::warn!(%error, path = %path.display(), "could not remove the reviewed original");
        }
    }

    fn remove_counted(self, size: u64) -> io::Result<u64> {
        remove_reviewed(&self.source.path, |aside| {
            self.is_reviewed(aside)
                .map(|verified| verified.then_some(size))
        })
        .map(Option::unwrap_or_default)
    }

    /// Whether `file` is the reviewed original: the same directory entry
    /// and, unless it is a symlink (whose target was copied), the same bytes.
    fn is_reviewed(&self, file: &Path) -> io::Result<bool> {
        let meta = std::fs::symlink_metadata(file)?;
        if Some((meta.dev(), meta.ino())) != self.source.id {
            return Ok(false);
        }
        if meta.file_type().is_symlink() {
            return Ok(true);
        }
        let file = crate::fsutil::open_regular(file)?;
        Ok(appimage::sha256_at(&file)? == self.sha256)
    }
}

/// Verify the entry after moving it to a private name in the same directory.
/// A mismatch restores the entry without replacing a new occupant.
pub(super) fn remove_reviewed(
    path: &Path,
    verify: impl FnOnce(&Path) -> io::Result<Option<u64>>,
) -> io::Result<Option<u64>> {
    let path = std::path::absolute(path)?;
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::other("missing parent"))?;
    let dir = rustix::fs::open(
        parent,
        rustix::fs::OFlags::PATH | rustix::fs::OFlags::DIRECTORY | rustix::fs::OFlags::CLOEXEC,
        rustix::fs::Mode::empty(),
    )?;
    let parent = PathBuf::from(format!("/proc/self/fd/{}", dir.as_raw_fd()));
    let path = parent.join(
        path.file_name()
            .ok_or_else(|| io::Error::other("missing filename"))?,
    );
    let mut aside = tempfile::Builder::new()
        .prefix(".oxilift-removing-")
        .tempfile_in(parent)?
        .into_temp_path();
    match std::fs::rename(&path, &aside) {
        Ok(()) => {}
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::IsADirectory
            ) =>
        {
            return Ok(None)
        }
        Err(error) => return Err(error),
    }
    let deletion = verify(&aside).and_then(|reviewed| {
        if let Some(size) = reviewed {
            std::fs::remove_file(&aside).map(|()| Some(size))
        } else {
            Ok(None)
        }
    });
    if let Ok(Some(freed)) = deletion {
        aside.disable_cleanup(true);
        return Ok(Some(freed));
    }
    restore_aside(aside, &path)?;
    deletion
}

fn restore_aside(aside: tempfile::TempPath, path: &Path) -> io::Result<()> {
    aside.persist_noclobber(path).map_err(|mut failure| {
        failure.path.disable_cleanup(true);
        let dir = failure
            .path
            .parent()
            .and_then(|anchor| anchor.read_link().ok());
        let saved = dir
            .zip(failure.path.file_name())
            .map(|(dir, name)| dir.join(name))
            .unwrap_or_else(|| failure.path.to_path_buf());
        io::Error::new(
            failure.error.kind(),
            format!("{}; file kept at {}", failure.error, saved.display()),
        )
    })
}
