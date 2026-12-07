//! Recovers an interrupted updater install using the record in `library.json`.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::{AppRecord, Leftover, Library, LibraryError, Result};
use crate::{appimage, fsutil, integration, launcher, paths::Paths};

#[derive(Serialize, Deserialize)]
pub(super) struct PendingUpdate {
    previous: AppRecord,
    next: AppRecord,
    source: PathBuf,
    had_metadata: bool,
}

impl PendingUpdate {
    pub(super) fn begin(
        paths: &Paths,
        previous: &AppRecord,
        next: &AppRecord,
        source: &Path,
    ) -> Result<Self> {
        let record = Self {
            previous: previous.clone(),
            next: next.clone(),
            source: source.to_owned(),
            had_metadata: exists(&paths.app_meta_dir(&previous.id))
                .map_err(LibraryError::io("checking metadata before update"))?,
        };
        let bytes = serde_json::to_vec(&record).map_err(io::Error::other);
        bytes
            .and_then(|bytes| fsutil::write_atomic(&receipt(paths), &bytes))
            .map_err(LibraryError::io("recording pending update"))?;
        Ok(record)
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

    fn discard_uncommitted_image(&self) -> io::Result<()> {
        let installed = &self.next.path;
        if *installed == self.source || *installed == self.previous.path {
            return Ok(());
        }
        let source_is_intact = fsutil::open_regular(&self.source)
            .and_then(|file| appimage::sha256_at(&file))
            .is_ok_and(|hash| hash == self.next.sha256);
        if source_is_intact && !launcher::is_running(installed) {
            Leftover::remove_kept(installed, &self.next.sha256)?;
        }
        Ok(())
    }
}

impl Library {
    pub(super) fn recover_update(&self) -> Result<()> {
        let bytes = match fs::read(receipt(&self.paths)) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(LibraryError::io("reading pending update")(error)),
        };
        let pending: PendingUpdate = serde_json::from_slice(&bytes)
            .map_err(io::Error::other)
            .map_err(LibraryError::io("reading pending update"))?;
        self.reconcile_update(&pending)
            .and_then(|()| clear(&self.paths))
            .map_err(LibraryError::io("recovering pending update"))
    }

    fn reconcile_update(&self, pending: &PendingUpdate) -> io::Result<()> {
        let paths = &self.paths;
        match self.get(&pending.previous.id) {
            Some(app) if *app == pending.next => {
                integration::remove_obsolete_command(paths, Some(&pending.previous), app)
            }
            Some(app) if *app == pending.previous => {
                pending.restore_metadata(paths)?;
                integration::apply(paths, app)?;
                integration::remove_obsolete_command(paths, Some(&pending.next), app)?;
                pending.discard_uncommitted_image()
            }
            _ => Ok(()),
        }
    }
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
