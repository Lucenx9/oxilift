//! Paths affected by removal and the space freed by permanent cleanup.

use std::collections::BTreeMap;
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::{
    reviewed::{self, Leftover},
    trash::PendingTrash,
    AppRecord, LibraryError,
};
use crate::appimage;
use crate::fsutil::{self, FlatDir};
use crate::integration;
use crate::paths::Paths;

mod user_data;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemovalKind {
    AppImage,
    OldVersion,
    Integration,
    UserData,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemovalItem {
    pub kind: RemovalKind,
    pub path: PathBuf,
    pub size: u64,
    /// Ticked in the dialog.
    pub selected: bool,
    /// Always removed (cannot be unticked).
    pub required: bool,
    /// A folder. Ticked user data goes with everything in it; Oxilift's
    /// own folders lose only their files (they hold nothing else). Any
    /// other item is removed only as a file: a folder found at its path is
    /// left alone.
    pub folder: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemovalPlan {
    /// Oxilift's own folders for the app (versions, metadata). What lies
    /// inside one is touched only while it is a real folder, never
    /// through a link or anything else put in its place.
    owned: [PathBuf; 2],
    versions: BTreeMap<PathBuf, String>,
    user_data: BTreeMap<PathBuf, (u64, u64)>,
    command: PathBuf,
    launcher: PathBuf,
    pub id: String,
    /// SHA-256 of the app the plan was made for: an update since then
    /// makes the plan stale.
    pub sha256: String,
    /// The AppImage file as it was: replaced on disk since means stale.
    pub(super) file: Option<FileStamp>,
    target: Option<FileStamp>,
    pending_trash: Option<PendingTrash>,
    pending_delete: Option<FileStamp>,
    pub(super) image_path: PathBuf,
    pub items: Vec<RemovalItem>,
}

impl RemovalPlan {
    pub(super) fn build(
        paths: &Paths,
        app: &AppRecord,
        select_user_data: bool,
        apps: &[AppRecord],
    ) -> Self {
        let meta_dir = paths.app_meta_dir(&app.id);
        let versions_dir = paths.versions_dir(&app.id);
        let owned = [versions_dir, meta_dir];
        let versions_dir = &owned[0];
        let item = |kind, path: PathBuf, selected, required| RemovalItem {
            kind,
            size: item_size(kind, &path, &owned),
            folder: kind == RemovalKind::UserData || owned.contains(&path),
            path,
            selected,
            required,
        };
        let mut items = Vec::new();
        let pending = app.pending_trash.is_some() || app.pending_delete.is_some();
        if !pending && app.path.is_file() {
            items.push(item(RemovalKind::AppImage, app.path.clone(), true, true));
        }
        let versions: BTreeMap<_, _> = app
            .versions
            .iter()
            .map(|v| (v.path.clone(), v.sha256.clone()))
            .collect();
        items.extend(versions.iter().filter_map(|(path, sha256)| {
            matching_version_size(path, sha256, &owned).map(|size| RemovalItem {
                size,
                ..item(RemovalKind::OldVersion, path.clone(), true, false)
            })
        }));
        let has_kept_versions = items
            .iter()
            .any(|item| item.kind == RemovalKind::OldVersion);
        items.extend(versions_dir_item(versions_dir, has_kept_versions));
        items.extend(
            integration::artifacts(paths, app)
                .into_iter()
                .map(|p| item(RemovalKind::Integration, p, true, true)),
        );
        let protected = protected_library_paths(paths, apps, &app.id);
        let mut user_data = user_data_dirs(paths, app);
        user_data.retain(|dir, _| !protected.iter().any(|path| path.starts_with(dir)));
        items.extend(
            user_data
                .keys()
                .map(|p| item(RemovalKind::UserData, p.clone(), select_user_data, false)),
        );
        Self {
            owned,
            versions,
            user_data,
            command: paths.bin_dir.join(app.command_name()),
            launcher: paths.launcher(&app.id),
            id: app.id.clone(),
            sha256: app.sha256.clone(),
            file: FileStamp::of(&app.path),
            target: FileStamp::target(&app.path),
            pending_trash: app.pending_trash.clone(),
            pending_delete: app.pending_delete,
            image_path: app.path.clone(),
            items,
        }
    }

    pub(super) fn verify(
        &self,
        paths: &Paths,
        app: &AppRecord,
        apps: &[AppRecord],
    ) -> super::Result<()> {
        if self.pending_trash != app.pending_trash || self.pending_delete != app.pending_delete {
            return Err(LibraryError::Changed(app.name.clone()));
        }
        if !self.detached() && crate::launcher::is_running(&app.path) {
            return Err(LibraryError::Running(app.name.clone()));
        }
        let reviewed = (&self.sha256, &self.image_path, self.file, self.target);
        let current = (
            &app.sha256,
            &app.path,
            FileStamp::of(&app.path),
            FileStamp::target(&app.path),
        );
        if reviewed != current || self.overlaps_library_data(paths, apps) {
            return Err(LibraryError::Changed(app.name.clone()));
        }
        Ok(())
    }

    pub(super) fn detached(&self) -> bool {
        self.pending_trash.is_some() || self.pending_delete.is_some()
    }

    pub fn includes_image(&self) -> bool {
        self.items
            .iter()
            .any(|item| item.kind == RemovalKind::AppImage)
    }

    pub(super) fn reviewed_image(&self, app: &AppRecord) -> super::Result<Option<FileStamp>> {
        let owns_image = verify_current_image(app, Some(self))?;
        if owns_image != self.includes_image() {
            return Err(LibraryError::Changed(app.name.clone()));
        }
        Ok(self.file.filter(|_| owns_image))
    }

    pub(super) fn delete_image(&self, app: &AppRecord) -> super::Result<u64> {
        reviewed::remove_reviewed(&app.path, |aside| {
            if FileStamp::of(aside) != self.file
                || check_open_image(aside, app, Some(self))? != Some(true)
            {
                return Ok(None);
            }
            Ok(self.file.map(|stamp| stamp.size))
        })
        .map_err(LibraryError::io(format!("deleting {}", app.path.display())))?
        .ok_or_else(|| LibraryError::Changed(app.name.clone()))
    }

    pub(super) fn move_to_trash(&self, paths: &Paths, app: &AppRecord) -> super::Result<()> {
        if FileStamp::of(&app.path) != self.file {
            return Err(LibraryError::Changed(app.name.clone()));
        }
        if let Some(trash) = &app.pending_trash {
            trash.move_in(paths, &app.path)?;
        }
        Ok(())
    }

    fn overlaps_library_data(&self, paths: &Paths, apps: &[AppRecord]) -> bool {
        let protected = protected_library_paths(paths, apps, &self.id);
        self.items.iter().any(|item| {
            item.kind == RemovalKind::UserData
                && (item.selected || item.required)
                && protected.iter().any(|path| path.starts_with(&item.path))
        })
    }

    /// Permanently deletes the selected artifacts. The active image is handled separately.
    pub(super) fn remove_selected_artifacts(&self) -> Result<u64, LibraryError> {
        let keep: Vec<&Path> = self
            .items
            .iter()
            .filter(|i| !i.selected && !i.required)
            .map(|i| i.path.as_path())
            .chain(self.versions.keys().map(PathBuf::as_path))
            .collect();
        self.items
            .iter()
            .filter(|item| self.should_remove(item))
            .try_fold(0, |freed, item| {
                self.remove_item(item, &keep)
                    .map(|size| freed + size)
                    .map_err(LibraryError::io(format!(
                        "removing {}",
                        item.path.display()
                    )))
            })
    }

    fn should_remove(&self, item: &RemovalItem) -> bool {
        item.kind != RemovalKind::AppImage
            && (item.selected || item.required)
            && (item.path != self.command || integration::points_to(&item.path, &self.launcher))
    }

    fn remove_item(&self, item: &RemovalItem, keep: &[&Path]) -> io::Result<u64> {
        let path = &item.path;
        if let Some(sha256) = self.versions.get(path) {
            if let Some(dir) = containing_dir(path, &self.owned) {
                return with_flat_file(dir, path, |dir, name| {
                    Leftover::remove_kept(&dir.entry_path(name), sha256)
                });
            }
            return Leftover::remove_kept(path, sha256);
        }
        if path == &self.owned[0] {
            return remove_empty_versions_dir(path);
        }
        if path == &self.owned[1] {
            return remove_flat_dir(path, keep);
        }
        if let Some(dir) = containing_dir(path, &self.owned) {
            return with_flat_file(dir, path, FlatDir::remove_file);
        }
        if item.kind == RemovalKind::UserData {
            return self
                .user_data
                .get(path)
                .map_or(Ok(0), |&id| user_data::remove(path, id));
        }
        fsutil::remove_file_counted(path)
    }

    /// Bytes freed by the currently selected items.
    pub fn total_selected(&self) -> u64 {
        self.items
            .iter()
            .filter(|i| i.kind != RemovalKind::AppImage && (i.selected || i.required))
            .map(|i| i.size)
            .sum()
    }

    pub fn set_selected(&mut self, path: &Path, selected: bool) {
        for item in self
            .items
            .iter_mut()
            .filter(|i| i.path == path && !i.required)
        {
            item.selected = selected;
        }
    }
}

fn versions_dir_item(path: &Path, has_kept_versions: bool) -> Option<RemovalItem> {
    let exists = path.symlink_metadata().is_ok_and(|meta| meta.is_dir());
    exists.then(|| RemovalItem {
        kind: if has_kept_versions {
            RemovalKind::OldVersion
        } else {
            RemovalKind::Integration
        },
        path: path.to_path_buf(),
        size: 0,
        selected: true,
        required: !has_kept_versions,
        folder: true,
    })
}

/// A regular AppImage must still have the installed bytes, even if it was
/// replaced before the removal dialog opened. Missing files and other
/// objects can be left in place while their library entry is removed.
pub(super) fn verify_current_image(
    app: &AppRecord,
    removal: Option<&RemovalPlan>,
) -> super::Result<bool> {
    match check_open_image(&app.path, app, removal) {
        Ok(Some(true)) => Ok(true),
        Ok(Some(false)) => Err(LibraryError::Changed(app.name.clone())),
        Ok(None) => Ok(false),
        Err(error) if crate::fsutil::path_is_missing(&error) => Ok(false),
        Err(error) => Err(LibraryError::io(format!("checking {}", app.path.display()))(error)),
    }
}

fn check_open_image(
    path: &Path,
    app: &AppRecord,
    removal: Option<&RemovalPlan>,
) -> io::Result<Option<bool>> {
    use rustix::fs::{open, Mode, OFlags};

    let flags = OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC;
    let file = std::fs::File::from(open(path, flags, Mode::empty())?);
    if !file.metadata()?.is_file() {
        return Ok(None);
    }
    if let Some(plan) = removal {
        if plan.target != Some(FileStamp::from_stat(rustix::fs::fstat(&file)?)) {
            return Ok(Some(false));
        }
    }
    if appimage::sha256_at(&file)? == app.sha256 {
        return Ok(Some(true));
    }
    let self_updated = removal.is_some()
        && app.self_updating
        && appimage::inspect_file(&app.path, file, None)
            .is_ok_and(|info| matches_self_update(app, &info));
    Ok(Some(self_updated))
}

pub(super) fn matches_self_update(app: &AppRecord, info: &appimage::AppImageInfo) -> bool {
    app.self_updating
        && info.desktop_entry.is_some()
        && app.matches_package(info)
        && info.arch == app.arch
}

/// A shared package ID or name can identify the same XDG data directory
/// for two apps. Keep it while either app still owns it.
fn protected_library_paths(paths: &Paths, apps: &[AppRecord], removing: &str) -> Vec<PathBuf> {
    let mut protected = installed_paths(apps);
    for other in apps.iter().filter(|app| app.id != removing) {
        protected.extend(user_data_dirs(paths, other).into_keys());
    }
    protected
}

fn installed_paths(apps: &[AppRecord]) -> Vec<PathBuf> {
    apps.iter()
        .flat_map(|app| {
            std::iter::once(&app.path).chain(app.versions.iter().map(|version| &version.path))
        })
        .flat_map(|path| {
            [
                path.clone(),
                path.canonicalize().unwrap_or_else(|_| path.clone()),
            ]
            .into_iter()
            .chain(traversed_symlinks(path))
        })
        .collect()
}

pub(super) fn traversed_symlinks(path: &Path) -> Vec<PathBuf> {
    let mut unresolved = path.to_path_buf();
    let mut links = Vec::new();
    // Linux permits up to 40 symlink traversals during path resolution.
    for _ in 0..40 {
        let prefixes: Vec<_> = unresolved.ancestors().collect();
        let Some((link, target)) = prefixes.into_iter().rev().find_map(|prefix| {
            std::fs::read_link(prefix)
                .ok()
                .map(|target| (prefix, target))
        }) else {
            break;
        };
        let Some(parent) = link.parent() else { break };
        let Some(name) = link.file_name() else { break };
        let Ok(suffix) = unresolved.strip_prefix(link) else {
            break;
        };
        let parent = parent
            .canonicalize()
            .unwrap_or_else(|_| parent.to_path_buf());
        links.push(parent.join(name));
        let mut next = parent.join(target);
        if !suffix.as_os_str().is_empty() {
            next.push(suffix);
        }
        unresolved = next;
    }
    links
}

fn matching_version_size(path: &Path, sha256: &str, owned: &[PathBuf]) -> Option<u64> {
    let size = |path: &Path| {
        let file = fsutil::open_regular(path).ok()?;
        (appimage::sha256_at(&file).as_deref().ok() == Some(sha256))
            .then_some(file.metadata().ok()?.len())
    };
    if let Some(dir) = containing_dir(path, owned) {
        let parent = FlatDir::open(dir).ok()??;
        let name = path.file_name().filter(|_| path.parent() == Some(dir))?;
        return size(&parent.entry_path(name));
    }
    size(path)
}

fn item_size(kind: RemovalKind, path: &Path, owned: &[PathBuf]) -> u64 {
    if owned.iter().any(|dir| dir == path) {
        return flat_size(path).unwrap_or(0);
    }
    if let Some(dir) = containing_dir(path, owned) {
        return with_flat_file(dir, path, |dir, name| Ok(dir.size(name)?.unwrap_or(0)))
            .unwrap_or(0);
    }
    if kind == RemovalKind::UserData {
        return fsutil::disk_usage(path);
    }
    fsutil::file_size(path)
}

fn containing_dir<'a>(path: &Path, owned: &'a [PathBuf]) -> Option<&'a Path> {
    owned
        .iter()
        .map(PathBuf::as_path)
        .find(|dir| path != *dir && path.starts_with(dir))
}

fn with_flat_file(
    dir: &Path,
    path: &Path,
    action: impl FnOnce(&FlatDir, &std::ffi::OsStr) -> io::Result<u64>,
) -> io::Result<u64> {
    // Recorded versions in these directories are always immediate children.
    let Some(name) = path.file_name().filter(|_| path.parent() == Some(dir)) else {
        return Ok(0);
    };
    match FlatDir::open(dir)? {
        Some(dir) => action(&dir, name),
        None => Ok(0),
    }
}

fn flat_size(path: &Path) -> io::Result<u64> {
    let Some(dir) = FlatDir::open(path)? else {
        return Ok(fsutil::file_size(path));
    };
    dir.file_names()?
        .iter()
        .try_fold(0, |size, name| Ok(size + dir.size(name)?.unwrap_or(0)))
}

fn remove_empty_versions_dir(path: &Path) -> io::Result<u64> {
    match std::fs::remove_dir(path) {
        Ok(()) => Ok(0),
        Err(e)
            if matches!(
                e.kind(),
                io::ErrorKind::DirectoryNotEmpty
                    | io::ErrorKind::NotFound
                    | io::ErrorKind::NotADirectory
            ) =>
        {
            Ok(0)
        }
        Err(e) => Err(e),
    }
}

fn remove_flat_dir(path: &Path, keep: &[&Path]) -> io::Result<u64> {
    let Some(dir) = FlatDir::open(path)? else {
        return fsutil::remove_file_counted(path);
    };
    let freed = dir
        .file_names()?
        .iter()
        .filter(|name| !keep.contains(&path.join(name).as_path()))
        .try_fold(0, |freed, name| {
            dir.remove_file(name).map(|size| freed + size)
        })?;
    if let Err(e) = std::fs::remove_dir(path) {
        tracing::debug!("kept {}: {e}", path.display());
    }
    Ok(freed)
}

/// Sizes of the app's detected user data folders, for the Details page.
pub fn user_data_sizes(paths: &Paths, app: &AppRecord) -> Vec<(PathBuf, u64)> {
    user_data_dirs(paths, app)
        .into_keys()
        .map(|path| {
            let size = fsutil::disk_usage(&path);
            (path, size)
        })
        .collect()
}

/// Existing per-app folders in the usual XDG places, matched by app name
/// or id. Heuristic, so the dialog leaves them unticked by default.
fn user_data_dirs(paths: &Paths, app: &AppRecord) -> BTreeMap<PathBuf, (u64, u64)> {
    let package_id = app.package_id();
    let last_id_segment = package_id
        .rsplit('.')
        .next()
        .unwrap_or(package_id)
        .to_owned();
    let mut keys = vec![
        app.name.clone(),
        app.name.to_lowercase(),
        package_id.to_owned(),
        last_id_segment,
    ];
    keys.retain(|k| !k.is_empty() && !k.contains('/') && k != "." && k != ".." && k != "oxilift");
    let bases = [&paths.config_home, &paths.data_home, &paths.cache_home];
    let protected = protected_data_paths(paths);
    let home_trash = paths.data_home.join("Trash");
    let home_trash = home_trash.canonicalize().unwrap_or(home_trash);
    let private_trash = format!(".Trash-{}", rustix::process::geteuid().as_raw());
    bases
        .iter()
        .flat_map(|base| keys.iter().map(move |k| base.join(k)))
        .chain(
            keys.iter()
                .map(|k| paths.home.join(format!(".{}", k.to_lowercase()))),
        )
        .filter_map(|path| {
            let id = directory_id(&path)?;
            let canonical = path.canonicalize().ok()?;
            if is_trash_path(&canonical, &home_trash, &private_trash) {
                return None;
            }
            let shared = protected.iter().any(|root| root.starts_with(&canonical));
            (!shared && directory_id(&canonical) == Some(id)).then_some((canonical, id))
        })
        .collect()
}

fn is_trash_path(path: &Path, home_trash: &Path, private_trash: &str) -> bool {
    path.starts_with(home_trash)
        || path.components().any(|part| {
            let name = part.as_os_str();
            name == ".Trash" || name == std::ffi::OsStr::new(private_trash)
        })
}

fn protected_data_paths(paths: &Paths) -> Vec<PathBuf> {
    let roots = [
        paths.home.clone(),
        paths.config_home.clone(),
        paths.data_home.clone(),
        paths.data_home.join("Trash"),
        paths.cache_home.clone(),
        paths.bin_dir.clone(),
        paths.apps_dir.clone(),
        paths.state_dir(),
        paths.config_file(),
        paths.applications_dir(),
        paths.hicolor_dir(),
    ];
    roots
        .into_iter()
        .flat_map(|path| [path.canonicalize().unwrap_or_else(|_| path.clone()), path])
        .collect()
}

fn directory_id(path: &Path) -> Option<(u64, u64)> {
    let metadata = path.symlink_metadata().ok()?;
    metadata.is_dir().then(|| (metadata.dev(), metadata.ino()))
}

/// Identity of a file on disk: device, inode, size, modification time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct FileStamp {
    device: u64,
    inode: u64,
    size: u64,
    mtime: (i64, u32),
    symlink: bool,
}

impl FileStamp {
    pub(super) fn of(path: &Path) -> Option<Self> {
        use rustix::fs::{statat, AtFlags, CWD};
        statat(CWD, path, AtFlags::SYMLINK_NOFOLLOW)
            .ok()
            .map(Self::from_stat)
    }

    pub(super) fn from_stat(stat: rustix::fs::Stat) -> Self {
        Self {
            device: stat.st_dev,
            inode: stat.st_ino,
            size: stat.st_size as u64,
            mtime: (stat.st_mtime, stat.st_mtime_nsec as u32),
            symlink: rustix::fs::FileType::from_raw_mode(stat.st_mode)
                == rustix::fs::FileType::Symlink,
        }
    }

    pub(super) fn target(path: &Path) -> Option<Self> {
        use rustix::fs::{statat, AtFlags, CWD};
        statat(CWD, path, AtFlags::empty())
            .ok()
            .map(Self::from_stat)
    }
}
