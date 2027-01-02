//! Recovers an interrupted updater install using the record in `library.json`.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::reviewed::FileId;
use super::{AppRecord, KeptVersion, Leftover, Library, LibraryError, Result};
use crate::{appimage, fsutil, integration, launcher, paths::Paths};

#[derive(Serialize, Deserialize)]
pub(super) struct PendingUpdate {
    previous: AppRecord,
    next: AppRecord,
    source: PathBuf,
    had_metadata: bool,
    #[serde(default)]
    pruned: Vec<KeptVersion>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    previous_launcher: Option<PreviousLauncher>,
    /// Set before a local install commits a replacement so a crash in the
    /// `after-save` gap clears this superseded receipt.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    superseded_by: Option<AppRecord>,
}

#[derive(Serialize, Deserialize)]
pub(super) enum PreviousLauncher {
    Missing,
    Link(PathBuf),
}

impl PreviousLauncher {
    pub(super) fn read(path: &Path) -> io::Result<Self> {
        match path.read_link() {
            Ok(target) => Ok(Self::Link(target)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Self::Missing),
            Err(error) => Err(error),
        }
    }

    pub(super) fn restore(&self, path: &Path) -> io::Result<()> {
        match self {
            Self::Missing => fsutil::remove_file(path),
            Self::Link(target) => fsutil::symlink_atomic(target, path),
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct InstallCleanup<'a> {
    current: &'a AppRecord,
    pruned: &'a [KeptVersion],
    protected: Option<FileId>,
}

impl<'a> InstallCleanup<'a> {
    pub(super) fn new(
        current: &'a AppRecord,
        pruned: &'a [KeptVersion],
        protected: Option<FileId>,
    ) -> Self {
        Self {
            current,
            pruned,
            protected,
        }
    }
}

struct Recovery<'a> {
    metadata_backup: &'a Path,
    protected: Option<FileId>,
}

impl PendingUpdate {
    pub(super) fn begin(
        paths: &Paths,
        previous: &AppRecord,
        source: &Path,
        cleanup: InstallCleanup<'_>,
    ) -> Result<Self> {
        Self {
            previous: previous.clone(),
            next: cleanup.current.clone(),
            source: source.to_owned(),
            pruned: cleanup.pruned.to_vec(),
            previous_launcher: None,
            superseded_by: None,
            had_metadata: exists(&paths.app_meta_dir(&previous.id))
                .map_err(LibraryError::io("checking metadata before update"))?,
        }
        .write_receipt(paths)
    }

    pub(super) fn begin_reconnect(
        paths: &Paths,
        previous: &AppRecord,
        next: &AppRecord,
        previous_launcher: PreviousLauncher,
    ) -> Result<Self> {
        Self {
            previous: previous.clone(),
            next: next.clone(),
            // The file stays at its selected path throughout recovery.
            source: next.path.clone(),
            pruned: Vec::new(),
            previous_launcher: Some(previous_launcher),
            superseded_by: None,
            had_metadata: false,
        }
        .write_receipt(paths)
    }

    fn write_receipt(self, paths: &Paths) -> Result<Self> {
        self.save(&app_receipt(paths, &self.previous.id))
            .map_err(LibraryError::io("recording pending update"))?;
        Ok(self)
    }

    fn save(&self, path: &Path) -> io::Result<()> {
        fsutil::write_atomic(path, &serde_json::to_vec(self)?)
    }

    pub(super) fn metadata_backup(paths: &Paths, id: &str) -> PathBuf {
        app_directory(paths, id).join("previous-metadata")
    }

    pub(super) fn finish_after_error(&self, paths: &Paths) {
        // A failed metadata restore leaves its backup for the next recovery.
        if matches!(
            exists(&Self::metadata_backup(paths, &self.previous.id)),
            Ok(false)
        ) {
            self.finish(paths);
        }
    }

    pub(super) fn finish(&self, paths: &Paths) {
        if let Err(error) = clear_app(paths, &self.previous.id) {
            tracing::warn!(%error, app_id = %self.previous.id, "could not clear pending update");
        }
    }

    pub(super) fn mark_superseded(paths: &Paths, replacement: &AppRecord) -> Result<()> {
        for path in [app_receipt(paths, &replacement.id), legacy_receipt(paths)] {
            let Some(mut pending) = read_recoverable_receipt(&path, &replacement.id) else {
                continue;
            };
            pending.superseded_by = Some(replacement.clone());
            pending
                .save(&path)
                .map_err(LibraryError::io("updating pending update"))?;
        }
        Ok(())
    }

    pub(super) fn clear_for(paths: &Paths, id: &str) {
        if let Err(error) = clear_app(paths, id) {
            tracing::warn!(%error, app_id = %id, "could not clear pending update");
        }
        if let Ok(Some(legacy)) = read_receipt(&legacy_receipt(paths)) {
            if legacy.previous.id == id {
                if let Err(error) = clear_legacy(paths) {
                    tracing::warn!(%error, app_id = %id, "could not clear legacy pending update");
                }
            }
        }
    }

    fn restore_metadata(&self, paths: &Paths, backup: &Path) -> io::Result<()> {
        let metadata = paths.app_meta_dir(&self.previous.id);
        if exists(backup)? {
            fsutil::remove_path(&metadata)?;
            fs::rename(backup, metadata)?;
        } else if !self.had_metadata {
            fsutil::remove_path(&metadata)?;
        }
        Ok(())
    }

    fn restore_install(
        &self,
        paths: &Paths,
        app: &AppRecord,
        recovery: Recovery<'_>,
    ) -> io::Result<()> {
        if let Some(previous) = &self.previous_launcher {
            return previous.restore(&paths.launcher(&app.id));
        }
        self.restore_metadata(paths, recovery.metadata_backup)?;
        let integration = integration::apply(paths, app);
        integration::remove_obsolete_command(paths, Some(&self.next), app)?;
        self.discard_uncommitted_image(recovery.protected)?;
        integration
    }

    fn discard_uncommitted_image(&self, protected: Option<FileId>) -> io::Result<()> {
        let installed = &self.next.path;
        if *installed == self.source || *installed == self.previous.path {
            return Ok(());
        }
        if matches_digest(&self.source, &self.next.sha256) && !launcher::is_running(installed) {
            Leftover::remove_kept_except(installed, &self.next.sha256, protected)?;
        }
        Ok(())
    }
}

impl Library {
    pub(super) fn recover_updates(&mut self, protected: Option<FileId>) -> Result<()> {
        let mut first_error = self.recover_legacy_update(protected).err();
        if let Some(error) = &first_error {
            tracing::warn!(%error, "could not finish legacy pending update recovery");
        }
        let dirs = pending_app_dirs(&self.paths)?;
        for dir in dirs {
            if let Err(error) = self.recover_dir(&dir, protected) {
                tracing::warn!(%error, path = %dir.display(), "could not finish pending update recovery");
                first_error.get_or_insert(error);
            }
        }
        first_error.map_or(Ok(()), Err)
    }

    pub(super) fn recover_update_for(&mut self, id: &str) -> Result<()> {
        if let Some(legacy) = read_recoverable_receipt(&legacy_receipt(&self.paths), id) {
            self.recover_legacy_receipt(&legacy, None)?;
        }
        let dir = app_directory(&self.paths, id);
        self.recover_dir(&dir, None)
    }

    pub(super) fn recover_before_rollback(&mut self, id: &str) -> Result<()> {
        if let Err(error) = self.recover_update_for(id) {
            // Never overwrite the backup of an install that still needs restoring.
            let app = &self.apps[self.index(id)?];
            let pending = read_recoverable_receipt(&app_receipt(&self.paths, id), id);
            let legacy = read_recoverable_receipt(&legacy_receipt(&self.paths), id);
            if pending
                .iter()
                .chain(&legacy)
                .any(|p| !same_install(app, &p.next))
            {
                return Err(error);
            }
            tracing::warn!(%error, app_id = %id, "superseding stale update receipt for rollback");
            if legacy.is_some() {
                clear_legacy(&self.paths).map_err(LibraryError::io("clearing pending update"))?;
            }
        }
        // Even a missing receipt can leave a backup that a new rollback would inherit.
        clear_app(&self.paths, id).map_err(LibraryError::io("clearing pending update"))
    }

    fn recover_legacy_update(&mut self, protected: Option<FileId>) -> Result<()> {
        let Some(pending) = read_receipt(&legacy_receipt(&self.paths))? else {
            return Ok(());
        };
        self.recover_legacy_receipt(&pending, protected)
    }

    fn recover_legacy_receipt(
        &mut self,
        pending: &PendingUpdate,
        protected: Option<FileId>,
    ) -> Result<()> {
        let metadata_backup = legacy_metadata_backup(&self.paths);
        self.reconcile_update(
            pending,
            Recovery {
                metadata_backup: &metadata_backup,
                protected,
            },
        )?;
        clear_legacy(&self.paths).map_err(LibraryError::io("clearing pending update"))
    }

    fn recover_dir(&mut self, dir: &Path, protected: Option<FileId>) -> Result<()> {
        // A committed removal can leave a receipt behind even if it is unreadable.
        if dir
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|id| self.get(id).is_none())
        {
            return fsutil::remove_path(dir).map_err(LibraryError::io("clearing pending update"));
        }
        let Some(pending) = read_receipt(&dir.join("record.json"))? else {
            return Ok(());
        };
        self.reconcile_update(
            &pending,
            Recovery {
                metadata_backup: &dir.join("previous-metadata"),
                protected,
            },
        )?;
        fsutil::remove_path(dir).map_err(LibraryError::io("clearing pending update"))
    }

    fn reconcile_update(&mut self, pending: &PendingUpdate, recovery: Recovery<'_>) -> Result<()> {
        let Some(app) = self.get(&pending.previous.id) else {
            return Ok(());
        };
        if pending
            .superseded_by
            .as_ref()
            .is_some_and(|replacement| same_record(app, replacement))
        {
            return Ok(());
        }
        if same_install(app, &pending.next) {
            return self.clean_committed_install(
                Some(&pending.previous),
                InstallCleanup::new(&app.clone(), &pending.pruned, recovery.protected),
            );
        }
        if same_install(app, &pending.previous) {
            return pending
                .restore_install(&self.paths, app, recovery)
                .map_err(LibraryError::io("recovering pending update"));
        }
        Err(LibraryError::Changed(app.name.clone()))
    }

    pub(super) fn finish_install(
        &mut self,
        previous: Option<&AppRecord>,
        cleanup: InstallCleanup<'_>,
        pending: Option<PendingUpdate>,
    ) {
        if let Err(error) = self.clean_committed_install(previous, cleanup) {
            tracing::warn!(%error, "could not finish install cleanup");
        } else if let Some(pending) = pending {
            pending.finish(&self.paths);
        }
    }

    fn clean_committed_install(
        &mut self,
        previous: Option<&AppRecord>,
        cleanup: InstallCleanup<'_>,
    ) -> Result<()> {
        let command = integration::remove_obsolete_command(&self.paths, previous, cleanup.current)
            .map_err(LibraryError::io("removing previous PATH command"));
        self.prune_versions(&cleanup.current.id, cleanup.pruned, cleanup.protected)
            .and(command)
    }

    fn prune_versions(
        &mut self,
        id: &str,
        pruned: &[KeptVersion],
        protected: Option<FileId>,
    ) -> Result<()> {
        let candidates = pruned
            .iter()
            .filter(|version| self.check_source(&version.path, None).is_ok());
        let mut running = Vec::new();
        let mut cleanup = Ok(());
        for version in candidates {
            if launcher::is_running(&version.path) {
                running.extend(
                    matches_digest(&version.path, &version.sha256).then(|| version.clone()),
                );
            } else {
                let result =
                    Leftover::remove_kept_except(&version.path, &version.sha256, protected)
                        .map(|_| ())
                        .map_err(LibraryError::io("pruning a previous version"));
                cleanup = cleanup.and(result);
            }
        }
        self.keep_running_versions(id, running).and(cleanup)
    }

    fn keep_running_versions(&mut self, id: &str, running: Vec<KeptVersion>) -> Result<()> {
        if running.is_empty() {
            return Ok(());
        }
        let idx = self.index(id)?;
        let kept = self.apps[idx].versions.len();
        self.apps[idx].versions.extend(running);
        self.save()
            .inspect_err(|_| self.apps[idx].versions.truncate(kept))
    }
}

fn same_install(app: &AppRecord, saved: &AppRecord) -> bool {
    app.path == saved.path && app.sha256 == saved.sha256
}

fn same_record(app: &AppRecord, saved: &AppRecord) -> bool {
    same_install(app, saved) && app.settings == saved.settings
}

fn read_recoverable_receipt(path: &Path, id: &str) -> Option<PendingUpdate> {
    read_receipt(path)
        .inspect_err(|error| {
            tracing::warn!(%error, app_id = %id, path = %path.display(), "ignoring unreadable pending update");
        })
        .ok()
        .flatten()
        .filter(|pending| pending.previous.id == id)
}

fn matches_digest(path: &Path, sha256: &str) -> bool {
    fsutil::open_regular(path)
        .and_then(|file| appimage::sha256_at(&file))
        .is_ok_and(|hash| hash == sha256)
}

fn pending_app_dirs(paths: &Paths) -> Result<Vec<PathBuf>> {
    let entries = match fs::read_dir(directory(paths)) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(LibraryError::io("reading pending updates")(error)),
    };
    Ok(entries
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .map(|entry| entry.path())
        .collect())
}

fn read_receipt(path: &Path) -> Result<Option<PendingUpdate>> {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(LibraryError::io("reading pending update")(error)),
    };
    let pending: PendingUpdate = serde_json::from_slice(&bytes)
        .map_err(io::Error::other)
        .map_err(LibraryError::io("reading pending update"))?;
    Ok(Some(pending))
}

fn clear_app(paths: &Paths, id: &str) -> io::Result<()> {
    fsutil::remove_path(&app_directory(paths, id))
}

fn clear_legacy(paths: &Paths) -> io::Result<()> {
    fsutil::remove_path(&legacy_metadata_backup(paths))?;
    fsutil::remove_file(&legacy_receipt(paths))
}

fn directory(paths: &Paths) -> PathBuf {
    paths.state_dir().join("pending-updates")
}

fn app_directory(paths: &Paths, id: &str) -> PathBuf {
    directory(paths).join(id)
}

fn app_receipt(paths: &Paths, id: &str) -> PathBuf {
    app_directory(paths, id).join("record.json")
}

fn legacy_directory(paths: &Paths) -> PathBuf {
    paths.state_dir().join("pending-update")
}

fn legacy_receipt(paths: &Paths) -> PathBuf {
    legacy_directory(paths).join("record.json")
}

fn legacy_metadata_backup(paths: &Paths) -> PathBuf {
    legacy_directory(paths).join("previous-metadata")
}

fn exists(path: &Path) -> io::Result<bool> {
    match path.symlink_metadata() {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}
