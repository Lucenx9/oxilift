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

use std::ffi::OsStr;
use std::fs::{File, Metadata};
use std::io::{self, Seek};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

use super::install::{InstallTarget, PreviousVersion, VersionSource};
use super::removal::FileStamp;
use super::{AppRecord, InstallMode, InstallOptions, Integration, Library, LibraryError, Result};
use crate::appimage::{self, AppImageInfo, InspectError};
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
    copied_from: Option<FileId>,
    _dir: Option<tempfile::TempDir>,
}

/// The user's file and its identity when it was staged.
#[derive(Debug)]
struct Source {
    path: PathBuf,
    /// (device, inode) of the path itself (a symlink is not followed).
    id: Option<(u64, u64)>,
}

impl Source {
    fn new(path: &Path) -> Self {
        Self {
            path: path.to_owned(),
            id: path.symlink_metadata().ok().map(|m| (m.dev(), m.ino())),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct FileId(u64, u64);

impl FileId {
    fn of(meta: &Metadata) -> Self {
        Self(meta.dev(), meta.ino())
    }

    pub(super) fn matches(self, path: &Path) -> bool {
        path.metadata().is_ok_and(|meta| Self::of(&meta) == self)
    }
}

/// A local AppImage held open until its private copy is staged.
pub struct LocalAppImage {
    source: Source,
    file: File,
    identity: FileId,
}

impl LocalAppImage {
    fn open(path: &Path) -> Result<Option<Self>> {
        let source = Source::new(path);
        let io_error = |error| LibraryError::io(format!("reading {}", path.display()))(error);
        let Some(file) = crate::fsutil::open_regular_follow(path).map_err(io_error)? else {
            return Ok(None);
        };
        let identity = FileId::of(&file.metadata().map_err(io_error)?);
        Ok(Some(Self {
            source,
            file,
            identity,
        }))
    }

    fn is_retry(&self, library: &Library, app: &AppRecord, info: &AppImageInfo) -> Result<bool> {
        let retry = app.sha256 == info.sha256
            && !app.matches_package(info)
            && app.restored_from.is_some_and(|stamp| {
                rustix::fs::fstat(&self.file).is_ok_and(|stat| FileStamp::from_stat(stat) == stamp)
            })
            // A later install may now own the original.
            && !library.source_is_managed(None, |path| self.identity.matches(path));
        if !retry {
            return Ok(false);
        }
        if let Some(other) = library.apps().iter().find(|other| {
            let same_source =
                (other.restored_from, &other.sha256) == (app.restored_from, &app.sha256);
            other.id != app.id && (same_source || other.package_id() == info.app_id)
        }) {
            return Err(LibraryError::Ambiguous(other.package_id().to_owned()));
        }
        Ok(true)
    }

    fn inspect(&self, filename: Option<&str>) -> Result<AppImageInfo> {
        let path = &self.source.path;
        let file = self
            .file
            .try_clone()
            .map_err(LibraryError::io(format!("reading {}", path.display())))?;
        Ok(appimage::inspect_file(path, file, filename)?)
    }

    fn copy_into(
        &mut self,
        paths: &Paths,
        filename: Option<&str>,
    ) -> Result<(AppImageInfo, tempfile::TempDir)> {
        let parent = paths.state_dir().join("import");
        let prepare = |error| LibraryError::io("preparing the import")(error);
        std::fs::create_dir_all(&parent).map_err(prepare)?;
        let dir = tempfile::Builder::new()
            .permissions(std::fs::Permissions::from_mode(0o700))
            .tempdir_in(&parent)
            .map_err(prepare)?;
        let path = &self.source.path;
        let name = filename
            .map(OsStr::new)
            .or_else(|| path.file_name())
            .unwrap_or(OsStr::new("app.AppImage"));
        let copy = dir.path().join(name);
        let mut dst = File::create(&copy).map_err(prepare)?;
        let read = |error| LibraryError::io(format!("reading {}", path.display()))(error);
        self.file.rewind().map_err(read)?;
        io::copy(&mut self.file, &mut dst).map_err(read)?;
        let permissions = self.file.metadata().map_err(read)?.permissions();
        dst.set_permissions(permissions).map_err(prepare)?;
        Ok((appimage::inspect(&copy)?, dir))
    }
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
pub fn stage(paths: &Paths, path: &Path, review: Review) -> Result<Staged> {
    if review.mode == InstallMode::InPlace {
        let source = Source::new(path);
        let info = appimage::inspect(path)?;
        if info.sha256 != review.sha256 {
            return Err(changed(path));
        }
        return Ok(Staged {
            info,
            review,
            source,
            copied_from: None,
            _dir: None,
        });
    }
    let mut image = LocalAppImage::open(path)?.ok_or_else(|| changed(path))?;
    let (info, dir) = image.copy_into(paths, None)?;
    if info.sha256 != review.sha256 {
        return Err(changed(path));
    }
    Ok(Staged {
        info,
        review,
        source: image.source,
        copied_from: Some(image.identity),
        _dir: Some(dir),
    })
}

fn matches_retained(app: &AppRecord, info: &AppImageInfo, identity: FileId) -> Result<bool> {
    let Some(kept) = app
        .versions
        .iter()
        .find(|v| v.sha256 == info.sha256 && identity.matches(&v.path))
    else {
        return Ok(false);
    };
    // The placed filename can already match an explicit replacement.
    if let Some(name) = &kept.fallback_name {
        if name != &app.name {
            return Err(LibraryError::Ambiguous(app.package_id().to_owned()));
        }
        return Ok(true);
    }
    // Without a saved name a desktop basename cannot prove a placement rename.
    Ok(has_placement_counters(&info.name, &app.name)
        && info.app_id == appimage::sanitize_id(&info.name)
        && app
            .package
            .as_ref()
            .map_or(app.id != info.app_id, |package| {
                package.id == appimage::sanitize_id(&app.name)
            }))
}

// Only undo the " (2)" etc. suffixes added by free_name during placement.
fn has_placement_counters(placed: &str, original: &str) -> bool {
    // Inspection keeps extensions other than .AppImage in a fallback name.
    let (placed, original) = match (placed.rsplit_once('.'), original.rsplit_once('.')) {
        (Some((a, ext)), Some((b, suffix))) if ext == suffix => (a, b),
        _ => (placed, original),
    };
    placed
        .strip_prefix(original)
        .and_then(|tail| tail.strip_prefix(" ("))
        .and_then(|tail| tail.strip_suffix(')'))
        .is_some_and(|numbers| {
            numbers
                .split(") (")
                .all(|n| !n.starts_with(['+', '0']) && n.parse::<u32>().is_ok_and(|n| n >= 2))
        })
}

impl Library {
    /// Locks the library and opens the selected AppImage before recovery,
    /// which can otherwise prune the selected file as an old version.
    pub fn open_for_local_install(paths: Paths, path: &Path) -> Result<(Self, LocalAppImage)> {
        let lock = Self::writer_lock(&paths)?;
        let path =
            std::path::absolute(path).map_err(LibraryError::io("resolving the AppImage path"))?;
        if paths.launchers_dir().canonicalize().is_ok_and(|directory| {
            super::removal::traversed_symlinks(&path)
                .iter()
                .any(|link| link.parent() == Some(directory.as_path()))
        }) {
            return Err(LibraryError::LauncherSource);
        }
        let image = LocalAppImage::open(&path)?
            .ok_or_else(|| InspectError::NotAppImage("not a regular file".into()))?;
        let library = Self::load(paths, Some(lock), Some(image.identity))?;
        Ok((library, image))
    }

    /// Verifies and copies a local AppImage without interactive review.
    /// The caller must own the writer lock. Existing settings are preserved.
    pub fn install_local_copy(
        &mut self,
        mut image: LocalAppImage,
        defaults: &IntegrationDefaults,
        keep_versions: u32,
    ) -> Result<AppRecord> {
        let filename = self.retained_filename(image.identity);
        let mut info = image.inspect(filename.as_deref())?;
        let retry = self.restore_local_identity(&image, &mut info)?;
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
        if self.source_is_managed(current.map(|app| app.id.as_str()), |path| {
            image.identity.matches(path)
        }) {
            return Err(LibraryError::ImageManaged);
        }
        if let Some(app) = current.filter(|app| app.sha256 == info.sha256) {
            if appimage::sha256_file(&app.path).is_ok_and(|hash| hash == info.sha256) {
                return Ok(app.clone());
            }
        }
        // A retry inferred from a former source can only confirm a no-op.
        if let Some(path) = retry {
            return Err(changed(path));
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
        let (copy, dir) = image.copy_into(self.paths(), filename.as_deref())?;
        if copy.sha256 != review.sha256 {
            return Err(changed(&image.source.path));
        }
        let staged = Staged {
            info: AppImageInfo {
                app_id: info.app_id,
                name: info.name,
                ..copy
            },
            review,
            source: image.source,
            copied_from: Some(image.identity),
            _dir: Some(dir),
        };
        self.install_reviewed(staged, keep_versions)
            .map(|(app, _)| app)
    }

    fn retained_filename(&self, identity: FileId) -> Option<String> {
        self.apps().iter().find_map(|app| {
            app.versions
                .iter()
                .find(|version| identity.matches(&version.path))
                .map(|version| self.placement_filename(&app.id, &version.path))
        })
    }

    // Placement can add a counter and a user can select the file through an alias.
    // Only the recorded file with the recorded bytes can supply a fallback identity.
    fn restore_local_identity(
        &self,
        image: &LocalAppImage,
        info: &mut AppImageInfo,
    ) -> Result<Option<&Path>> {
        if info.desktop_entry.is_some() || info.declared_id.is_some() {
            return Ok(None);
        }
        for app in self.apps() {
            let current = app.sha256 == info.sha256 && image.identity.matches(&app.path);
            let managed = current || matches_retained(app, info, image.identity)?;
            if managed || image.is_retry(self, app, info)? {
                info.app_id = app.package_id().to_owned();
                info.name.clone_from(&app.name);
                return Ok((!managed).then_some(&app.path));
            }
        }
        Ok(None)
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
            copied_from,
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
                    source: copied_from
                        .map_or(VersionSource::Path(&source.path), VersionSource::File),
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
        Self::remove_kept_except(path, sha256, None)
    }

    pub(super) fn remove_kept_except(
        path: &Path,
        sha256: &str,
        protected: Option<FileId>,
    ) -> io::Result<u64> {
        let meta = match path.symlink_metadata() {
            Ok(meta) => meta,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(0),
            Err(error) => return Err(error),
        };
        if !meta.is_file() || protected == Some(FileId::of(&meta)) {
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
