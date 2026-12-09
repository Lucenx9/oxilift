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
            had_metadata: false,
        }
        .write_receipt(paths)
    }

    fn write_receipt(self, paths: &Paths) -> Result<Self> {
        let bytes = serde_json::to_vec(&self).map_err(io::Error::other);
        bytes
            .and_then(|bytes| fsutil::write_atomic(&receipt(paths), &bytes))
            .map_err(LibraryError::io("recording pending update"))?;
        Ok(self)
    }

    pub(super) fn metadata_backup(paths: &Paths) -> PathBuf {
        directory(paths).join("previous-metadata")
    }

    pub(super) fn finish_after_error(&self, paths: &Paths) {
        // A failed metadata restore leaves its backup for the next recovery.
        if matches!(exists(&Self::metadata_backup(paths)), Ok(false)) {
            self.finish(paths);
        }
    }

    pub(super) fn finish(&self, paths: &Paths) {
        if let Err(error) = clear(paths) {
            tracing::warn!(%error, "could not clear pending update");
        }
    }

    fn restore_metadata(&self, paths: &Paths) -> io::Result<()> {
        let metadata = paths.app_meta_dir(&self.previous.id);
        let backup = Self::metadata_backup(paths);
        if exists(&backup)? {
            fsutil::remove_path(&metadata)?;
            fs::rename(backup, metadata)?;
        } else if !self.had_metadata {
            fsutil::remove_path(&metadata)?;
        }
        Ok(())
    }

    fn restore_install(&self, paths: &Paths, app: &AppRecord) -> io::Result<()> {
        if let Some(previous) = &self.previous_launcher {
            return previous.restore(&paths.launcher(&app.id));
        }
        self.restore_metadata(paths)?;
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
    pub(super) fn recover_update(&mut self) -> Result<()> {
        let bytes = match fs::read(receipt(&self.paths)) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(LibraryError::io("reading pending update")(error)),
        };
        let pending: PendingUpdate = serde_json::from_slice(&bytes)
            .map_err(io::Error::other)
            .map_err(LibraryError::io("reading pending update"))?;
        self.reconcile_update(&pending)?;
        clear(&self.paths).map_err(LibraryError::io("clearing pending update"))
    }

    fn reconcile_update(&mut self, pending: &PendingUpdate) -> Result<()> {
        let app = self
            .get(&pending.previous.id)
            .ok_or_else(|| LibraryError::Changed(pending.previous.name.clone()))?;
        if same_install(app, &pending.next) {
            return self.clean_committed_install(
                Some(&pending.previous),
                &app.clone(),
                &pending.pruned,
            );
        }
        if same_install(app, &pending.previous) {
            return pending
                .restore_install(&self.paths, app)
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

fn matches_digest(path: &Path, sha256: &str) -> bool {
    fsutil::open_regular(path)
        .and_then(|file| appimage::sha256_at(&file))
        .is_ok_and(|hash| hash == sha256)
}

fn clear(paths: &Paths) -> io::Result<()> {
    fsutil::remove_path(&PendingUpdate::metadata_backup(paths))?;
    fsutil::remove_file(&receipt(paths))
}

fn directory(paths: &Paths) -> PathBuf {
    paths.state_dir().join("pending-update")
}

fn receipt(paths: &Paths) -> PathBuf {
    directory(paths).join("record.json")
}

fn exists(path: &Path) -> io::Result<bool> {
    match path.symlink_metadata() {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}
