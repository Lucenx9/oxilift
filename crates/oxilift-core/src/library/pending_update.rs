//! Recovers an interrupted updater install using the record in `library.json`.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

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
    /// Set right before a non-updater install or rollback commits a replacement
    /// record so a crash in the `after-save` gap clears this superseded receipt.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    superseded_by: Option<AppRecord>,
    /// Set right before removal commits deleting this app from `library.json`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    removing: bool,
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
    pub current: &'a AppRecord,
    pub pruned: &'a [KeptVersion],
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
            removing: false,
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
            removing: false,
            had_metadata: false,
        }
        .write_receipt(paths)
    }

    fn write_receipt(self, paths: &Paths) -> Result<Self> {
        let bytes = serde_json::to_vec(&self).map_err(io::Error::other);
        bytes
            .and_then(|bytes| fsutil::write_atomic(&app_receipt(paths, &self.previous.id), &bytes))
            .map_err(LibraryError::io("recording pending update"))?;
        Ok(self)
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
        update_existing_for(paths, &replacement.id, |pending| {
            pending.superseded_by = Some(replacement.clone());
        })
    }

    pub(super) fn mark_removing(paths: &Paths, id: &str) -> Result<()> {
        update_existing_for(paths, id, |pending| {
            pending.removing = true;
        })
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

    fn restore_install(&self, paths: &Paths, app: &AppRecord, backup: &Path) -> io::Result<()> {
        if let Some(previous) = &self.previous_launcher {
            return previous.restore(&paths.launcher(&app.id));
        }
        self.restore_metadata(paths, backup)?;
        let integration = integration::apply(paths, app);
        integration::remove_obsolete_command(paths, Some(&self.next), app)?;
        self.discard_uncommitted_image()?;
        integration
    }

    fn discard_uncommitted_image(&self) -> io::Result<()> {
        let installed = &self.next.path;
        if *installed == self.source || *installed == self.previous.path {
            return Ok(());
        }
        if matches_digest(&self.source, &self.next.sha256) && !launcher::is_running(installed) {
            Leftover::remove_kept(installed, &self.next.sha256)?;
        }
        Ok(())
    }
}

impl Library {
    pub(super) fn recover_updates(&mut self) -> Result<()> {
        let mut first_error = self.recover_legacy_update().err();
        if let Some(error) = &first_error {
            tracing::warn!(%error, "could not finish legacy pending update recovery");
        }
        let dirs = pending_app_dirs(&self.paths)?;
        for dir in dirs {
            if let Err(error) = self.recover_dir(&dir) {
                tracing::warn!(%error, path = %dir.display(), "could not finish pending update recovery");
                first_error.get_or_insert(error);
            }
        }
        first_error.map_or(Ok(()), Err)
    }

    pub(super) fn recover_update_for(&mut self, id: &str) -> Result<()> {
        match read_receipt(&legacy_receipt(&self.paths)) {
            Ok(Some(legacy)) if legacy.previous.id == id => {
                self.reconcile_update(&legacy, &legacy_metadata_backup(&self.paths))?;
                clear_legacy(&self.paths).map_err(LibraryError::io("clearing pending update"))?;
            }
            Ok(_) => {}
            Err(error) => {
                tracing::warn!(
                    %error,
                    app_id = %id,
                    "ignoring unreadable legacy pending update while updating another app"
                );
            }
        }
        let dir = app_directory(&self.paths, id);
        self.recover_dir(&dir)
    }

    fn recover_legacy_update(&mut self) -> Result<()> {
        let Some(pending) = read_receipt(&legacy_receipt(&self.paths))? else {
            return Ok(());
        };
        self.reconcile_update(&pending, &legacy_metadata_backup(&self.paths))?;
        clear_legacy(&self.paths).map_err(LibraryError::io("clearing pending update"))
    }

    fn recover_dir(&mut self, dir: &Path) -> Result<()> {
        let Some(pending) = read_receipt(&dir.join("record.json"))? else {
            return Ok(());
        };
        self.reconcile_update(&pending, &dir.join("previous-metadata"))?;
        fsutil::remove_path(dir).map_err(LibraryError::io("clearing pending update"))
    }

    fn reconcile_update(&mut self, pending: &PendingUpdate, backup: &Path) -> Result<()> {
        let Some(app) = self.get(&pending.previous.id) else {
            return if pending.removing {
                Ok(())
            } else {
                Err(LibraryError::Changed(pending.previous.name.clone()))
            };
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
                &app.clone(),
                &pending.pruned,
            );
        }
        if same_install(app, &pending.previous) {
            return pending
                .restore_install(&self.paths, app, backup)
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
        if let Err(error) = self.clean_committed_install(previous, cleanup.current, cleanup.pruned)
        {
            tracing::warn!(%error, "could not finish install cleanup");
        } else if let Some(pending) = pending {
            pending.finish(&self.paths);
        }
    }

    fn clean_committed_install(
        &mut self,
        previous: Option<&AppRecord>,
        current: &AppRecord,
        pruned: &[KeptVersion],
    ) -> Result<()> {
        let command = integration::remove_obsolete_command(&self.paths, previous, current)
            .map_err(LibraryError::io("removing previous PATH command"));
        self.prune_versions(&current.id, pruned).and(command)
    }

    fn prune_versions(&mut self, id: &str, pruned: &[KeptVersion]) -> Result<()> {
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
                let result = Leftover::remove_kept(&version.path, &version.sha256)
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

fn update_existing_for(paths: &Paths, id: &str, mutate: impl Fn(&mut PendingUpdate)) -> Result<()> {
    let path = app_receipt(paths, id);
    if let Some(mut pending) = read_receipt(&path)? {
        mutate(&mut pending);
        let bytes = serde_json::to_vec(&pending).map_err(io::Error::other);
        bytes
            .and_then(|bytes| fsutil::write_atomic(&path, &bytes))
            .map_err(LibraryError::io("updating pending update"))?;
    }
    let legacy = legacy_receipt(paths);
    if let Ok(Some(mut pending)) = read_receipt(&legacy) {
        if pending.previous.id == id {
            mutate(&mut pending);
            let bytes = serde_json::to_vec(&pending).map_err(io::Error::other);
            bytes
                .and_then(|bytes| fsutil::write_atomic(&legacy, &bytes))
                .map_err(LibraryError::io("updating legacy pending update"))?;
        }
    }
    Ok(())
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
