//! The library: installed AppImages, their files, and persistence.
//!
//! [`Library`] owns `library.json` and every file Oxilift places for an app.
//! All methods are blocking filesystem work; call them off the UI thread.
//! Each mutating method saves the library and re-applies desktop integration
//! before returning, so callers never have to sequence those steps.

mod record;
mod removal;

use std::path::{Path, PathBuf};

pub use record::{AppRecord, AppSettings, Integration, KeptVersion, LaunchOptions};
pub use removal::{RemovalItem, RemovalKind, RemovalPlan};

use crate::appimage::{self, AppImageInfo, InspectError};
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
        Ok(Self { paths, apps })
    }

    pub fn paths(&self) -> &Paths {
        &self.paths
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

    /// Installs `info`, or installs it as an update when its app id is
    /// already in the library (the old file is kept for rollback).
    pub fn install(&mut self, info: &AppImageInfo, opts: &InstallOptions) -> Result<&AppRecord> {
        let existing = self.apps.iter().position(|a| a.id == info.app_id);
        let settings = opts
            .settings
            .clone()
            .or_else(|| existing.map(|i| self.apps[i].settings.clone()))
            .unwrap_or_default();

        let mut versions = existing
            .map(|i| self.apps[i].versions.clone())
            .unwrap_or_default();
        // Rolling back: the file comes out of the kept versions.
        versions.retain(|v| v.path != info.path);
        let old = existing.map(|i| self.apps[i].clone());
        if let Some(old) = old
            .as_ref()
            .filter(|o| o.path != info.path && launcher::is_running(&o.path))
        {
            return Err(LibraryError::Running(old.name.clone()));
        }
        if let Some(old) = old.as_ref().filter(|o| o.path != info.path) {
            versions.insert(0, self.keep_version(old)?);
        }

        let dest = self.place(info, opts.mode).inspect_err(|_| {
            // Put the previous version back where it was.
            if let (Some(old), Some(kept)) = (&old, versions.first()) {
                if kept.path != old.path {
                    let _ = fsutil::move_file(&kept.path, &old.path);
                }
            }
        })?;
        prune_versions(&mut versions, opts.keep_versions);

        let mut record = AppRecord::from_info(info, dest, settings);
        record.versions = versions;
        if let Some(old) = &old {
            record.installed_at = fsutil::now();
            record.last_used = old.last_used;
        }
        integration::store_metadata(
            &self.paths,
            &record.id,
            info.desktop_entry.as_ref(),
            info.icon.as_ref(),
        )
        .map_err(LibraryError::io("saving app metadata"))?;
        let idx = match existing {
            Some(i) => {
                self.apps[i] = record;
                i
            }
            None => {
                self.apps.push(record);
                self.apps.len() - 1
            }
        };
        self.integrate_and_save(idx)?;
        Ok(&self.apps[idx])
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
        let info = appimage::inspect(&kept.path)?;
        let opts = InstallOptions {
            mode: InstallMode::Move,
            settings: None,
            keep_versions: keep_versions.max(1),
        };
        self.install(&info, &opts).map(|_| ())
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
        Ok(RemovalPlan::build(&self.paths, app, select_user_data))
    }

    /// Deletes the selected items of `plan` and forgets the app. Returns the
    /// bytes freed. Refuses while the app runs.
    pub fn remove(&mut self, plan: &RemovalPlan) -> Result<u64> {
        let idx = self.index(&plan.id)?;
        let app = &self.apps[idx];
        if launcher::is_running(&app.path) {
            return Err(LibraryError::Running(app.name.clone()));
        }
        let mut freed = 0;
        for item in plan.items.iter().filter(|i| i.selected || i.required) {
            fsutil::remove_path(&item.path).map_err(LibraryError::io(format!(
                "removing {}",
                item.path.display()
            )))?;
            freed += item.size;
        }
        self.apps.remove(idx);
        integration::refresh_caches(&self.paths);
        self.save()?;
        Ok(freed)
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

    /// Moves the current file of `old` into its versions folder.
    fn keep_version(&self, old: &AppRecord) -> Result<KeptVersion> {
        let name = old
            .path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let short = old.sha256.get(..12).unwrap_or(&old.sha256);
        let dest = self
            .paths
            .versions_dir(&old.id)
            .join(format!("{short}-{name}"));
        fsutil::move_file(&old.path, &dest)
            .map_err(LibraryError::io("keeping previous version"))?;
        Ok(KeptVersion {
            version: old.version.clone(),
            path: dest,
            sha256: old.sha256.clone(),
            size: old.size,
            installed_at: old.installed_at,
        })
    }

    /// File name to install under; strips the hash prefix kept versions get.
    fn original_name(&self, info: &AppImageInfo) -> String {
        let name = info
            .path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "app.AppImage".into());
        if info.path.starts_with(self.paths.versions_dir(&info.app_id)) {
            if let Some((_, rest)) = name.split_once('-') {
                return rest.to_owned();
            }
        }
        name
    }

    /// Puts the AppImage in its final place and makes it executable.
    fn place(&self, info: &AppImageInfo, mode: InstallMode) -> Result<PathBuf> {
        let dest = match mode {
            InstallMode::InPlace => info.path.clone(),
            InstallMode::Move | InstallMode::Copy => {
                let dest = free_name(&self.paths.apps_dir, &info.path, &self.original_name(info));
                let op = if mode == InstallMode::Move {
                    fsutil::move_file
                } else {
                    fsutil::copy_file
                };
                op(&info.path, &dest).map_err(LibraryError::io(format!(
                    "installing to {}",
                    dest.display()
                )))?;
                dest
            }
        };
        fsutil::set_executable(&dest)
            .map_err(LibraryError::io("making the AppImage executable"))?;
        Ok(dest)
    }
}

/// `dir/<file name of src>`, or `name (2).AppImage`… if taken by another file.
fn free_name(dir: &Path, src: &Path, name: &str) -> PathBuf {
    let candidate = dir.join(name);
    if !candidate.exists() || same_file(&candidate, src) {
        return candidate;
    }
    let (stem, ext) = match name.rsplit_once('.') {
        Some((s, e)) => (s.to_owned(), format!(".{e}")),
        None => (name.to_owned(), String::new()),
    };
    (2..)
        .map(|n| dir.join(format!("{stem} ({n}){ext}")))
        .find(|p| !p.exists())
        .unwrap_or(candidate)
}

fn same_file(a: &Path, b: &Path) -> bool {
    matches!((a.canonicalize(), b.canonicalize()), (Ok(x), Ok(y)) if x == y)
}

/// Keeps the newest `keep` versions; deletes the files of the rest.
fn prune_versions(versions: &mut Vec<KeptVersion>, keep: u32) {
    let keep = usize::try_from(keep).unwrap_or(usize::MAX);
    for old in versions.drain(keep.min(versions.len())..) {
        if let Err(e) = fsutil::remove_path(&old.path) {
            tracing::warn!("could not delete old version {}: {e}", old.path.display());
        }
    }
}

#[cfg(test)]
mod tests;
