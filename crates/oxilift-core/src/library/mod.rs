//! The library: installed AppImages, their files, and persistence.
//!
//! [`Library`] owns `library.json` and every file Oxilift places for an app.
//! All methods are blocking filesystem work; call them off the UI thread.
//! Each mutating method saves the library and re-applies desktop integration
//! before returning, so callers never have to sequence those steps.

mod identity;
mod install;
mod record;
mod removal;
mod reviewed;
mod trash;

use std::path::PathBuf;

pub use record::{command_name, AppRecord, AppSettings, Integration, KeptVersion, LaunchOptions};
pub use removal::{user_data_sizes, RemovalItem, RemovalKind, RemovalPlan};
pub use reviewed::{stage, Leftover, Review, Seen, Staged};

use crate::appimage::{self, InspectError};
use crate::paths::Paths;
use crate::{fsutil, integration, launcher};

#[derive(Debug, thiserror::Error)]
pub enum LibraryError {
    #[error("{context}: {source}")]
    Io {
        context: String,
        source: std::io::Error,
    },
    #[error("corrupt library file {path}: {source}")]
    Corrupt {
        path: PathBuf,
        source: serde_json::Error,
    },
    #[error("no installed app with id {0}")]
    NotFound(String),
    #[error("{0} is running; quit it first")]
    Running(String),
    #[error("no kept version {version} of {id}")]
    NoSuchVersion { id: String, version: String },
    #[error("package identity conflicts with {0}; review the import to keep both or replace it")]
    Ambiguous(String),
    #[error("{0} changed since it was reviewed; review it again")]
    Changed(String),
    #[error(transparent)]
    Inspect(#[from] InspectError),
}

impl LibraryError {
    fn io(context: impl Into<String>) -> impl FnOnce(std::io::Error) -> Self {
        let context = context.into();
        move |source| Self::Io { context, source }
    }
}

type Result<T> = std::result::Result<T, LibraryError>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstallMode {
    /// Move the file into the apps folder.
    Move,
    /// Copy it, leaving the original.
    Copy,
    /// Manage it where it is (adopting an unmanaged AppImage).
    InPlace,
}

#[derive(Debug, Clone)]
pub struct InstallOptions {
    pub mode: InstallMode,
    /// `None` keeps an existing app's settings (updates) or uses defaults.
    pub settings: Option<AppSettings>,
    /// Previous versions to keep for rollback.
    pub keep_versions: u32,
}

impl Default for InstallOptions {
    fn default() -> Self {
        Self {
            mode: InstallMode::Move,
            settings: None,
            keep_versions: 2,
        }
    }
}

#[derive(Debug)]
pub struct Library {
    paths: Paths,
    apps: Vec<AppRecord>,
    _writer_lock: Option<std::fs::File>,
}

impl Library {
    /// Loads the library; a missing file is an empty library.
    pub fn open(paths: Paths) -> Result<Self> {
        let file = paths.library_file();
        let apps = match std::fs::read(&file) {
            Ok(bytes) => {
                serde_json::from_slice(&bytes).map_err(|source| LibraryError::Corrupt {
                    path: file.clone(),
                    source,
                })?
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(e) => return Err(LibraryError::io(format!("reading {}", file.display()))(e)),
        };
        let mut library = Self {
            paths,
            apps,
            _writer_lock: None,
        };
        library.recover_removals()?;
        Ok(library)
    }

    /// Opens the desktop application's library with a single writer across sessions.
    pub fn open_exclusive(paths: Paths) -> Result<Self> {
        let lock = (|| {
            let dir = paths.state_dir();
            std::fs::create_dir_all(&dir)?;
            let file = std::fs::OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(false)
                .open(dir.join("library.lock"))?;
            rustix::fs::flock(&file, rustix::fs::FlockOperation::NonBlockingLockExclusive)?;
            Ok(file)
        })()
        .map_err(LibraryError::io(
            "locking the Oxilift library for this session",
        ))?;
        let mut library = Self::open(paths)?;
        library._writer_lock = Some(lock);
        Ok(library)
    }

    pub fn paths(&self) -> &Paths {
        &self.paths
    }

    /// Where new apps go from now on. Installed apps stay where they are.
    pub fn set_apps_dir(&mut self, dir: PathBuf) {
        self.paths.apps_dir = dir;
    }

    pub fn apps(&self) -> &[AppRecord] {
        &self.apps
    }

    pub fn get(&self, id: &str) -> Option<&AppRecord> {
        self.apps.iter().find(|a| a.id == id)
    }

    /// AppImages in the apps folder and `watched` folders that the library
    /// does not manage. Not recursive.
    pub fn find_unmanaged(&self, watched: &[PathBuf]) -> Vec<PathBuf> {
        let managed: Vec<PathBuf> = self
            .apps
            .iter()
            .flat_map(|a| std::iter::once(&a.path).chain(a.versions.iter().map(|v| &v.path)))
            .filter_map(|p| p.canonicalize().ok())
            .collect();
        let mut dirs = vec![self.paths.apps_dir.clone()];
        dirs.extend(watched.iter().cloned());
        dirs.dedup();
        let mut found: Vec<PathBuf> = dirs
            .iter()
            .filter_map(|d| std::fs::read_dir(d).ok())
            .flat_map(|entries| entries.flatten().map(|e| e.path()))
            .filter(|p| p.is_file() && appimage::is_appimage(p))
            .filter(|p| p.canonicalize().is_ok_and(|c| !managed.contains(&c)))
            .collect();
        found.sort();
        found.dedup();
        found
    }

    /// Changes an app's settings, then re-integrates and saves.
    pub fn update_settings(
        &mut self,
        id: &str,
        change: impl FnOnce(&mut AppSettings),
    ) -> Result<()> {
        let idx = self.index(id)?;
        let before = self.apps[idx].settings.clone();
        change(&mut self.apps[idx].settings);
        let result = self.integrate_and_save(idx);
        if result.is_err() {
            self.apps[idx].settings = before;
            // Best effort: converge the desktop back to the saved settings.
            let _ = integration::apply(&self.paths, &self.apps[idx]);
        }
        result
    }

    /// Makes a kept version current again; the current one is kept instead.
    pub fn rollback(&mut self, id: &str, sha256: &str, keep_versions: u32) -> Result<()> {
        let app = self
            .get(id)
            .ok_or_else(|| LibraryError::NotFound(id.into()))?;
        let kept = app
            .versions
            .iter()
            .find(|v| v.sha256 == sha256)
            .ok_or_else(|| LibraryError::NoSuchVersion {
                id: id.into(),
                version: sha256.into(),
            })?;
        if launcher::is_running(&app.path) {
            return Err(LibraryError::Running(app.name.clone()));
        }
        let mut info = appimage::inspect(&kept.path)?;
        if info.sha256 != kept.sha256 {
            return Err(LibraryError::Changed(kept.path.display().to_string()));
        }
        // Same bytes, but an ID taken from the filename now includes the hash prefix.
        if info.app_id != app.package_id() && info.desktop_entry.is_none() {
            info.app_id = app.package_id().to_owned();
            info.name.clone_from(&app.name);
        }
        let opts = InstallOptions {
            mode: if kept.path.is_symlink() {
                InstallMode::InPlace
            } else {
                InstallMode::Move
            },
            settings: None,
            keep_versions: keep_versions.max(1),
        };
        self.install_as(
            &info,
            &opts,
            install::InstallTarget {
                id,
                keep_previous_path: false,
            },
        )
        .map(|_| ())
    }

    pub fn mark_launched(&mut self, id: &str) -> Result<()> {
        let idx = self.index(id)?;
        self.apps[idx].last_used = Some(fsutil::now());
        self.save()
    }

    /// What removing `id` would delete. User data is listed but only
    /// pre-selected when `select_user_data` is set.
    pub fn removal_plan(&self, id: &str, select_user_data: bool) -> Result<RemovalPlan> {
        let app = self
            .get(id)
            .ok_or_else(|| LibraryError::NotFound(id.into()))?;
        Ok(RemovalPlan::build(
            &self.paths,
            app,
            select_user_data,
            &self.apps,
        ))
    }

    /// Moves the active image to Trash, deletes the selected artifacts and forgets the app.
    /// Returns only the size of permanently removed items.
    pub fn remove(&mut self, plan: &RemovalPlan) -> Result<u64> {
        if self
            .get(&plan.id)
            .is_some_and(|app| app.pending_trash.is_some())
        {
            self.recover_removals()?;
        }
        let idx = self.index(&plan.id)?;
        plan.verify(&self.paths, &self.apps[idx], &self.apps)?;
        self.begin_removal(idx, plan)?;
        let outcome = self.finish_removal(idx, plan);
        if outcome.is_err() {
            if let Err(recovery) = self.recover_removals() {
                tracing::warn!(%recovery, app_id = %plan.id, "could not save removal recovery");
            }
        }
        outcome
    }

    fn begin_removal(&mut self, idx: usize, plan: &RemovalPlan) -> Result<()> {
        let app = &self.apps[idx];
        let pending = plan.reserve_trash(&self.paths, app)?;
        let app = &mut self.apps[idx];
        let original = app.clone();
        app.removing = true;
        app.removal_started_without_image = pending.is_none();
        app.pending_trash = pending;
        if let Err(error) = self.save() {
            let unsaved = std::mem::replace(&mut self.apps[idx], original);
            if let Some(trash) = unsaved.pending_trash {
                let _ = trash.discard_unused_info(&self.paths);
            }
            return Err(error);
        }
        let app = &self.apps[idx];
        if let Err(error) = plan.move_to_trash(&self.paths, app) {
            // No artifacts have been touched. Keep even custom desktop files intact.
            restore_image(&self.paths, app)?;
            self.apps[idx] = original;
            self.save()?;
            return Err(error);
        }
        Ok(())
    }

    fn finish_removal(&mut self, idx: usize, plan: &RemovalPlan) -> Result<u64> {
        let freed = plan.remove_selected_artifacts()?;
        let removed = self.apps.remove(idx);
        if let Err(error) = self.save() {
            self.apps.insert(idx, removed);
            return Err(error);
        }
        integration::refresh_caches(&self.paths);
        Ok(freed)
    }

    fn recover_removals(&mut self) -> Result<()> {
        if self.apps.iter().any(|app| app.removing) {
            self.apps
                .retain_mut(|app| recover_removal(&self.paths, app));
            self.save()?;
        }
        Ok(())
    }

    fn index(&self, id: &str) -> Result<usize> {
        self.apps
            .iter()
            .position(|a| a.id == id)
            .ok_or_else(|| LibraryError::NotFound(id.into()))
    }

    fn integrate_and_save(&mut self, idx: usize) -> Result<()> {
        let app = &self.apps[idx];
        integration::apply(&self.paths, app)
            .map_err(LibraryError::io(format!("integrating {}", app.name)))?;
        self.save()
    }

    fn save(&self) -> Result<()> {
        let file = self.paths.library_file();
        let json =
            serde_json::to_vec_pretty(&self.apps).map_err(|source| LibraryError::Corrupt {
                path: file.clone(),
                source,
            })?;
        fsutil::write_atomic(&file, &json)
            .map_err(LibraryError::io(format!("writing {}", file.display())))
    }
}

fn recover_removal(paths: &Paths, app: &mut AppRecord) -> bool {
    if !app.removing {
        return true;
    }
    if let Err(error) = restore_image(paths, app) {
        tracing::warn!(%error, app_id = %app.id, "could not restore AppImage after interrupted removal");
        return true;
    }
    let had_trash = app.pending_trash.take().is_some();
    let missing = app
        .path
        .symlink_metadata()
        .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound);
    if missing && had_trash {
        // Trash was emptied before interrupted cleanup finished. Keep the
        // stale record so removal can clean up its remaining artifacts.
        app.removal_started_without_image = true;
    }
    if missing && !app.removal_started_without_image {
        return false;
    }
    match recover_artifacts(paths, app) {
        Ok(()) => {
            app.removing = false;
            app.removal_started_without_image = false;
        }
        Err(error) => {
            tracing::warn!(%error, app_id = %app.id, "could not restore integration after interrupted removal")
        }
    }
    true
}

fn recover_artifacts(paths: &Paths, app: &mut AppRecord) -> Result<()> {
    app.versions.retain(|version| {
        !version
            .path
            .symlink_metadata()
            .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
    });
    if app.removal_started_without_image && !app.path.is_file() {
        Ok(())
    } else {
        restore_desktop(paths, app)
    }
}

fn restore_image(paths: &Paths, app: &AppRecord) -> Result<()> {
    if let Some(trash) = &app.pending_trash {
        trash
            .restore(paths, &app.path)
            .map_err(LibraryError::io(format!(
                "restoring {} from Trash",
                app.path.display()
            )))?;
    }
    Ok(())
}

fn restore_desktop(paths: &Paths, app: &AppRecord) -> Result<()> {
    let info = appimage::inspect(&app.path)?;
    // A collision during installation can change an ID derived from the filename.
    if info.sha256 != app.sha256 && !removal::matches_self_update(app, &info) {
        return Err(LibraryError::Changed(app.name.clone()));
    }
    integration::store_metadata(
        paths,
        &app.id,
        info.desktop_entry.as_ref(),
        info.icon.as_ref(),
    )
    .and_then(|()| integration::apply(paths, app))
    .map_err(LibraryError::io("restoring desktop integration"))
}

#[cfg(test)]
mod tests;
