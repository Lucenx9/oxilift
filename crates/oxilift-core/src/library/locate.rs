//! Reconnect a missing AppImage without re-importing its metadata or settings.

use std::fs::File;
use std::path::Path;

use super::pending_update::{PendingUpdate, PreviousLauncher};
use super::removal::FileStamp;
use super::{AppRecord, Library, LibraryError, Result};
use crate::{appimage, fsutil};

impl Library {
    /// Points the existing installation at the original bytes in a new location.
    pub fn locate_appimage(&mut self, expected: &AppRecord, selected: &Path) -> Result<()> {
        self.recover_update()?;
        let current = &self.apps[self.index(&expected.id)?];
        if current.removing || !same_install(current, expected) {
            return Err(LibraryError::Changed(current.name.clone()));
        }
        require_missing(&current.path)?;
        let path = std::path::absolute(selected)
            .map_err(LibraryError::io("locating the selected file"))?;
        let verified = verify_image(&path, current)?;
        let stamp = verified.1;
        self.check_source(&path, None)
            .map_err(|error| match error {
                LibraryError::Changed(_) => LibraryError::ImageManaged,
                error => error,
            })?;

        let launcher = self.paths.launcher(&current.id);
        let previous_link = PreviousLauncher::read(&launcher)
            .map_err(LibraryError::io("reading the previous launcher"))?;
        let mut next = current.clone();
        next.path = path;
        let pending = PendingUpdate::begin_reconnect(&self.paths, current, &next, previous_link)?;
        if let Err(error) = reconnect_launcher(current, &next.path, verified, &launcher) {
            pending.finish(&self.paths);
            return Err(error);
        }
        #[cfg(test)]
        super::tests::interrupt_update("before-save");
        // A selected symlink may itself resolve through the launcher we switched.
        let saved = if FileStamp::target(&launcher) == Some(stamp) {
            self.save_record(next)
        } else {
            Err(LibraryError::Changed(next.path.display().to_string()))
        };
        if let Err(error) = saved {
            match self.recover_update() {
                Ok(()) => {}
                Err(error) => tracing::warn!(%error, "could not restore the previous launcher"),
            }
            return Err(error);
        }
        #[cfg(test)]
        super::tests::interrupt_update("after-save");
        pending.finish(&self.paths);
        Ok(())
    }
}

fn same_install(current: &AppRecord, expected: &AppRecord) -> bool {
    (&current.path, &current.sha256, current.installed_at)
        == (&expected.path, &expected.sha256, expected.installed_at)
}

fn reconnect_launcher(
    current: &AppRecord,
    path: &Path,
    (file, stamp): (File, FileStamp),
    launcher: &Path,
) -> Result<()> {
    use rustix::fs::{accessat, Access, AtFlags, CWD};

    require_missing(&current.path)?;
    fsutil::ensure_executable(&file).map_err(LibraryError::io("making the AppImage executable"))?;
    accessat(CWD, path, Access::EXEC_OK, AtFlags::EACCESS)
        .map_err(|error| LibraryError::io("checking whether the AppImage can run")(error.into()))?;
    if FileStamp::target(path) != Some(stamp) {
        return Err(LibraryError::Changed(current.name.clone()));
    }
    fsutil::symlink_atomic(path, launcher).map_err(LibraryError::io("reconnecting the launcher"))
}

fn require_missing(path: &Path) -> Result<()> {
    match path.metadata() {
        Ok(meta) if meta.is_file() => Err(LibraryError::ImagePresent),
        Ok(_) => Ok(()),
        Err(error)
            if fsutil::path_is_missing(&error)
                || error.raw_os_error() == Some(rustix::io::Errno::LOOP.raw_os_error()) =>
        {
            Ok(())
        }
        Err(error) => Err(LibraryError::io("checking the recorded AppImage path")(
            error,
        )),
    }
}

fn verify_image(path: &Path, app: &AppRecord) -> Result<(File, FileStamp)> {
    let read_error = |error| LibraryError::io("reading the selected file")(error);
    let file = fsutil::open_regular_follow(path)
        .map_err(read_error)?
        .ok_or(LibraryError::ImageMismatch)?;
    let stamp =
        FileStamp::from_stat(rustix::fs::fstat(&file).map_err(|error| read_error(error.into()))?);
    if appimage::sha256_at(&file).map_err(read_error)? != app.sha256 {
        return Err(LibraryError::ImageMismatch);
    }
    Ok((file, stamp))
}
