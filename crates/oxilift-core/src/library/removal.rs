//! Removal planning: every path that removing an app would delete, with
//! sizes, so the dialog can list them and show the total freed.

use std::path::PathBuf;

use super::AppRecord;
use crate::paths::Paths;
use crate::{fsutil, integration};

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
    /// A folder Oxilift removes with its contents. Anything else is
    /// removed only as a file: a folder found at its path is left alone.
    pub folder: bool,
}

impl RemovalItem {
    /// Deletes the item; returns the bytes freed. A folder found where a
    /// file was isn't ours: it is left alone (and if one appears after
    /// this look, removing the file just fails).
    pub(super) fn remove(&self) -> std::io::Result<u64> {
        if self.folder {
            fsutil::remove_path(&self.path)?;
        } else if is_folder(&self.path) {
            tracing::warn!("left {} alone: it is a folder", self.path.display());
            return Ok(0);
        } else {
            fsutil::remove_file(&self.path)?;
        }
        Ok(self.size)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemovalPlan {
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
        let item = |kind, path: PathBuf, selected, required| {
            let folder = kind == RemovalKind::UserData || path == meta_dir || path == versions_dir;
            RemovalItem {
                kind,
                // A folder where a file should be is skipped: it frees nothing.
                size: if folder || !is_folder(&path) {
                    fsutil::disk_usage(&path)
                } else {
                    0
                },
                folder,
                path,
                selected,
                required,
            }
        };
        let mut items = vec![item(RemovalKind::AppImage, app.path.clone(), true, true)];
        items.extend(
            app.versions
                .iter()
                .map(|v| item(RemovalKind::OldVersion, v.path.clone(), true, false)),
        );
        items.extend(
            integration::artifacts(paths, app)
                .into_iter()
                .map(|p| item(RemovalKind::Integration, p, true, true)),
        );
        // The folder also holds the versions listed above: count only the rest.
        if versions_dir.exists() {
            let listed: u64 = app
                .versions
                .iter()
                .filter(|v| v.path.starts_with(&versions_dir))
                .map(|v| fsutil::disk_usage(&v.path))
                .sum();
            let mut dir = item(RemovalKind::OldVersion, versions_dir.clone(), true, false);
            dir.size = dir.size.saturating_sub(listed);
            items.push(dir);
        }
        items.extend(
            user_data_dirs(paths, app)
                .into_iter()
                .map(|p| item(RemovalKind::UserData, p, select_user_data, false)),
        );
        protect_folders(&mut items);
        Self {
            id: app.id.clone(),
            sha256: app.sha256.clone(),
            file: FileStamp::of(&app.path),
            items,
        }
    }

    /// The selected items, as they stand now (see [`protect_folders`]).
    pub(super) fn to_remove(&self) -> Vec<RemovalItem> {
        let mut items: Vec<RemovalItem> = self
            .items
            .iter()
            .filter(|i| i.selected || i.required)
            .cloned()
            .collect();
        protect_folders(&mut items);
        items
    }

    /// Bytes freed by the currently selected items.
    pub fn total_selected(&self) -> u64 {
        self.items
            .iter()
            .filter(|i| i.selected || i.required)
            .map(|i| i.size)
            .sum()
    }

    pub fn set_selected(&mut self, path: &std::path::Path, selected: bool) {
        for item in self
            .items
            .iter_mut()
            .filter(|i| i.path == path && !i.required)
        {
            item.selected = selected;
        }
    }
}

/// Existing per-app folders in the usual XDG places, matched by app name
/// or id. Heuristic, so the dialog leaves them unticked by default.
fn user_data_dirs(paths: &Paths, app: &AppRecord) -> Vec<PathBuf> {
    let last_id_segment = app.id.rsplit('.').next().unwrap_or(&app.id).to_owned();
    let mut keys = vec![
        app.name.clone(),
        app.name.to_lowercase(),
        app.id.clone(),
        last_id_segment,
    ];
    keys.retain(|k| !k.is_empty() && !k.contains('/') && k != "." && k != ".." && k != "oxilift");
    keys.sort();
    keys.dedup();
    let bases = [&paths.config_home, &paths.data_home, &paths.cache_home];
    let mut dirs: Vec<PathBuf> = bases
        .iter()
        .flat_map(|base| keys.iter().map(move |k| base.join(k)))
        .chain(
            keys.iter()
                .map(|k| paths.home.join(format!(".{}", k.to_lowercase()))),
        )
        .filter(|p| p.is_dir())
        .filter_map(|p| p.canonicalize().ok())
        .collect();
    dirs.sort();
    dirs.dedup();
    dirs
}

/// A folder that holds a folder found where a file should be (e.g. a kept
/// version replaced by a folder) isn't removed either: it is treated as a
/// file, which removal skips, and frees nothing.
fn protect_folders(items: &mut [RemovalItem]) {
    let skipped: Vec<PathBuf> = items
        .iter()
        .filter(|i| !i.folder && is_folder(&i.path))
        .map(|i| i.path.clone())
        .collect();
    for item in items
        .iter_mut()
        .filter(|i| i.folder && skipped.iter().any(|s| s.starts_with(&i.path)))
    {
        item.folder = false;
        item.size = 0;
    }
}

/// A real folder (not a link to one: links are removed as files).
fn is_folder(path: &std::path::Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|m| m.is_dir())
}

/// Identity of a file on disk: device, inode, size, modification time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct FileStamp(u64, u64, u64, i64, i64);

impl FileStamp {
    pub(super) fn of(path: &std::path::Path) -> Option<Self> {
        use std::os::unix::fs::MetadataExt;
        let m = std::fs::symlink_metadata(path).ok()?;
        Some(Self(m.dev(), m.ino(), m.len(), m.mtime(), m.mtime_nsec()))
    }
}
