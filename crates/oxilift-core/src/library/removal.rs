//! Removal planning: every path that removing an app would delete, with
//! sizes, so the dialog can list them and show the total freed.

use std::collections::BTreeMap;
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use rustix::fs::{renameat_with, RenameFlags, CWD};

use super::{AppRecord, LibraryError};
use crate::fsutil::{self, FlatDir};
use crate::integration;
use crate::paths::Paths;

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
    user_data: BTreeMap<PathBuf, (u64, u64)>,
    pub id: String,
    /// SHA-256 of the app the plan was made for: an update since then
    /// makes the plan stale.
    pub sha256: String,
    /// The AppImage file as it was: replaced on disk since means stale.
    pub(super) file: Option<FileStamp>,
    pub items: Vec<RemovalItem>,
}

impl RemovalPlan {
    pub(super) fn build(paths: &Paths, app: &AppRecord, select_user_data: bool) -> Self {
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
        let mut items = vec![item(RemovalKind::AppImage, app.path.clone(), true, true)];
        items.extend(
            app.versions
                .iter()
                .map(|v| item(RemovalKind::OldVersion, v.path.clone(), true, false)),
        );
        // The folder also holds the versions listed above: count only the rest.
        if versions_dir.symlink_metadata().is_ok() {
            let listed: u64 = items
                .iter()
                .filter(|v| v.kind == RemovalKind::OldVersion)
                .filter(|v| v.path.parent() == Some(versions_dir))
                .map(|v| v.size)
                .sum();
            let mut dir = item(RemovalKind::OldVersion, versions_dir.clone(), true, false);
            dir.size = dir.size.saturating_sub(listed);
            items.push(dir);
        }
        items.extend(
            integration::artifacts(paths, app)
                .into_iter()
                .map(|p| item(RemovalKind::Integration, p, true, true)),
        );
        let user_data = user_data_dirs(paths, app);
        items.extend(
            user_data
                .keys()
                .map(|p| item(RemovalKind::UserData, p.clone(), select_user_data, false)),
        );
        Self {
            owned,
            user_data,
            id: app.id.clone(),
            sha256: app.sha256.clone(),
            file: FileStamp::of(&app.path),
            items,
        }
    }

    /// Cleans up selected paths before the library removes the active AppImage.
    pub(super) fn remove_selected_artifacts(&self) -> Result<u64, LibraryError> {
        let keep: Vec<&Path> = self
            .items
            .iter()
            .filter(|i| !i.selected && !i.required)
            .map(|i| i.path.as_path())
            .collect();
        self.items
            .iter()
            .filter(|i| i.kind != RemovalKind::AppImage && (i.selected || i.required))
            .try_fold(0, |freed, item| {
                self.remove_item(item, &keep)
                    .map(|size| freed + size)
                    .map_err(LibraryError::io(format!(
                        "removing {}",
                        item.path.display()
                    )))
            })
    }

    fn remove_item(&self, item: &RemovalItem, keep: &[&Path]) -> io::Result<u64> {
        let path = &item.path;
        if self.owned.contains(path) {
            return remove_flat_dir(path, keep);
        }
        if let Some(dir) = containing_dir(path, &self.owned) {
            return with_flat_file(dir, path, FlatDir::remove_file);
        }
        if item.kind == RemovalKind::UserData {
            return self
                .user_data
                .get(path)
                .map_or(Ok(0), |&id| remove_user_data(path, id));
        }
        fsutil::remove_file_counted(path)
    }

    /// Bytes freed by the currently selected items.
    pub fn total_selected(&self) -> u64 {
        self.items
            .iter()
            .filter(|i| i.selected || i.required)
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

/// Existing per-app folders in the usual XDG places, matched by app name
/// or id. Heuristic, so the dialog leaves them unticked by default.
fn user_data_dirs(paths: &Paths, app: &AppRecord) -> BTreeMap<PathBuf, (u64, u64)> {
    let last_id_segment = app.id.rsplit('.').next().unwrap_or(&app.id).to_owned();
    let mut keys = vec![
        app.name.clone(),
        app.name.to_lowercase(),
        app.id.clone(),
        last_id_segment,
    ];
    keys.retain(|k| !k.is_empty() && !k.contains('/') && k != "." && k != ".." && k != "oxilift");
    let bases = [&paths.config_home, &paths.data_home, &paths.cache_home];
    let protected = protected_data_paths(paths);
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
            let shared = protected.iter().any(|root| root.starts_with(&canonical));
            (!shared && directory_id(&canonical) == Some(id)).then_some((canonical, id))
        })
        .collect()
}

fn protected_data_paths(paths: &Paths) -> Vec<PathBuf> {
    let roots = [
        paths.home.clone(),
        paths.config_home.clone(),
        paths.data_home.clone(),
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

fn remove_user_data(path: &Path, id: (u64, u64)) -> io::Result<u64> {
    if directory_id(path) != Some(id) || path.canonicalize().as_deref().ok() != Some(path) {
        return Ok(0);
    }
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::other("no data directory parent"))?;
    use std::os::unix::fs::PermissionsExt;
    let staging = tempfile::Builder::new()
        .prefix(".oxilift-removing-")
        .permissions(std::fs::Permissions::from_mode(0o700))
        .tempdir_in(parent)?;
    let moved = staging.path().join("data");
    match std::fs::rename(path, &moved) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(0),
        Err(e) => return Err(e),
    }
    remove_staged_data(staging, path, id)
}

fn remove_staged_data(
    staging: tempfile::TempDir,
    original: &Path,
    id: (u64, u64),
) -> io::Result<u64> {
    let moved = staging.path().join("data");
    let outcome = if directory_id(&moved) == Some(id) {
        let size = fsutil::disk_usage(&moved);
        match std::fs::remove_dir_all(&moved) {
            Ok(()) => return Ok(size),
            Err(e) => Err(e),
        }
    } else {
        Ok(0)
    };
    // Keep an unexpected directory or anything left after a failed deletion,
    // even if another directory has taken its original name.
    if let Err(e) = renameat_with(CWD, &moved, CWD, original, RenameFlags::NOREPLACE) {
        let kept = staging.keep().join("data");
        return Err(io::Error::other(format!(
            "{e}. Data kept at {}",
            kept.display()
        )));
    }
    outcome
}

/// Identity of a file on disk: device, inode, size, modification time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct FileStamp(u64, u64, u64, i64, i64);

impl FileStamp {
    pub(super) fn of(path: &Path) -> Option<Self> {
        let m = std::fs::symlink_metadata(path).ok()?;
        Some(Self(m.dev(), m.ino(), m.len(), m.mtime(), m.mtime_nsec()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unexpected_staged_data_goes_back_to_its_old_path() {
        let root = tempfile::tempdir().unwrap();
        let original = root.path().join("app-config");
        let reviewed = root.path().join("reviewed");
        std::fs::create_dir(&reviewed).unwrap();
        let id = directory_id(&reviewed).unwrap();
        let staging = tempfile::tempdir_in(root.path()).unwrap();
        let moved = staging.path().join("data");
        std::fs::create_dir(&moved).unwrap();
        std::fs::write(moved.join("keep"), b"keep").unwrap();

        assert_eq!(remove_staged_data(staging, &original, id).unwrap(), 0);
        assert_eq!(std::fs::read(original.join("keep")).unwrap(), b"keep");
    }
}
