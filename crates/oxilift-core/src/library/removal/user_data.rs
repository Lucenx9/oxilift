use std::ffi::{OsStr, OsString};
use std::io;
use std::os::fd::{AsRawFd, OwnedFd};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use rustix::fs::{self, AtFlags, Mode, OFlags, RenameFlags};
use rustix::io::Errno;

use crate::fsutil;

const DATA: &str = "data";

type DirectoryId = (u64, u64);

pub(super) fn remove(path: &Path, id: DirectoryId) -> io::Result<u64> {
    if super::directory_id(path) != Some(id) || path.canonicalize().as_deref().ok() != Some(path) {
        return Ok(0);
    }
    let staging = Staging::new(path)?;
    match staging.move_in() {
        Ok(()) => staging.finish(id),
        Err(Errno::NOENT | Errno::ISDIR | Errno::NOTDIR) => Ok(0),
        Err(e) => Err(e.into()),
    }
}

/// Keeps the parent and staging directories open for the entire operation.
struct Staging {
    parent: OwnedFd,
    dir: OwnedFd,
    name: OsString,
    original: OsString,
}

impl Staging {
    fn new(path: &Path) -> io::Result<Self> {
        let parent = path
            .parent()
            .ok_or_else(|| io::Error::other("no data directory parent"))?;
        let original = filename(path)?.to_owned();
        let parent = fs::open(parent, dir_flags(), Mode::empty())?;
        let staging = tempfile::Builder::new()
            .prefix(".oxilift-removing-")
            .permissions(std::fs::Permissions::from_mode(0o700))
            .tempdir_in(fd_path(&parent))?
            .keep();
        let name = filename(&staging)?.to_owned();
        let dir = fs::openat(&parent, &name, dir_flags(), Mode::empty())?;
        Ok(Self {
            parent,
            dir,
            name,
            original,
        })
    }

    fn move_in(&self) -> rustix::io::Result<()> {
        // Reserve an empty directory in our private staging area. A plain rename
        // can replace that directory on filesystems without RENAME_NOREPLACE.
        fs::mkdirat(&self.dir, DATA, Mode::RWXU)?;
        let result = fs::renameat(&self.parent, &self.original, &self.dir, DATA);
        if result.is_err() {
            let _ = fs::unlinkat(&self.dir, DATA, AtFlags::REMOVEDIR);
        }
        result
    }

    fn finish(&self, id: DirectoryId) -> io::Result<u64> {
        let outcome = self.delete_reviewed(id);
        if let Ok(Some(freed)) = outcome {
            return Ok(freed);
        }
        self.restore()?;
        outcome.map(|_| 0)
    }

    fn delete_reviewed(&self, id: DirectoryId) -> io::Result<Option<u64>> {
        let dir = match fs::openat(&self.dir, DATA, dir_flags(), Mode::empty()) {
            Ok(dir) => dir,
            Err(Errno::NOTDIR | Errno::LOOP) => return Ok(None),
            Err(e) => return Err(e.into()),
        };
        if stat_id(fs::fstat(&dir)?) != id {
            return Ok(None);
        }
        let freed = clear_directory(&dir)?;
        remove_if_same(&self.dir, OsStr::new(DATA), &dir)?;
        Ok(Some(freed))
    }

    fn restore(&self) -> io::Result<()> {
        fs::renameat_with(
            &self.dir,
            DATA,
            &self.parent,
            &self.original,
            RenameFlags::NOREPLACE,
        )
        .map_err(|e| {
            let anchor = fd_path(&self.dir);
            let kept = std::fs::read_link(&anchor).unwrap_or(anchor).join(DATA);
            io::Error::other(format!("{e}. Data kept at {}", kept.display()))
        })
    }
}

impl Drop for Staging {
    fn drop(&mut self) {
        let _ = remove_if_same(&self.parent, &self.name, &self.dir);
    }
}

fn clear_directory(dir: &OwnedFd) -> io::Result<u64> {
    std::fs::read_dir(fd_path(dir))?.try_fold(0, |freed, entry| {
        let path = entry?.path();
        let size = fsutil::disk_usage(&path);
        fsutil::remove_path(&path)?;
        Ok(freed + size)
    })
}

fn remove_if_same(parent: &OwnedFd, name: &OsStr, dir: &OwnedFd) -> io::Result<()> {
    let entry = fs::statat(parent, name, AtFlags::SYMLINK_NOFOLLOW)?;
    if stat_id(entry) != stat_id(fs::fstat(dir)?) {
        return Err(io::Error::other("directory moved during cleanup"));
    }
    // The final unlink can remove an empty directory only.
    fs::unlinkat(parent, name, AtFlags::REMOVEDIR)?;
    Ok(())
}

fn filename(path: &Path) -> io::Result<&OsStr> {
    path.file_name()
        .ok_or_else(|| io::Error::other("missing directory name"))
}

fn stat_id(stat: fs::Stat) -> DirectoryId {
    (stat.st_dev, stat.st_ino)
}

fn dir_flags() -> OFlags {
    OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC
}

fn fd_path(dir: &OwnedFd) -> PathBuf {
    PathBuf::from(format!("/proc/self/fd/{}", dir.as_raw_fd()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_replaced_staging_path_cannot_redirect_cleanup() {
        let root = tempfile::tempdir().unwrap();
        let original = root.path().join("config");
        std::fs::create_dir(&original).unwrap();
        std::fs::write(original.join("data"), b"ours").unwrap();
        let id = super::super::directory_id(&original).unwrap();
        let staging = Staging::new(&original).unwrap();
        staging.move_in().unwrap();
        let path = root.path().join(&staging.name);
        let relocated = root.path().join("relocated");
        std::fs::rename(&path, &relocated).unwrap();
        std::fs::create_dir_all(path.join(DATA)).unwrap();
        let unrelated = path.join(DATA).join("unrelated");
        std::fs::write(&unrelated, b"keep").unwrap();

        assert_eq!(staging.finish(id).unwrap(), 4);
        drop(staging);
        assert_eq!(std::fs::read(unrelated).unwrap(), b"keep");
        assert!(!relocated.join(DATA).exists());
    }

    #[test]
    fn staging_does_not_replace_an_occupied_destination_or_move_a_racing_link() {
        let root = tempfile::tempdir().unwrap();
        let original = root.path().join("config");
        std::fs::create_dir(&original).unwrap();
        let staging = Staging::new(&original).unwrap();
        let reserved = fd_path(&staging.dir).join(DATA);
        std::fs::write(&reserved, b"foreign").unwrap();
        assert_eq!(staging.move_in(), Err(Errno::EXIST));
        assert_eq!(std::fs::read(&reserved).unwrap(), b"foreign");

        std::fs::remove_file(&reserved).unwrap();
        std::fs::remove_dir(&original).unwrap();
        std::os::unix::fs::symlink("elsewhere", &original).unwrap();
        assert!(staging.move_in().is_err());
        assert_eq!(original.read_link().unwrap(), Path::new("elsewhere"));
        assert!(!reserved.exists());
    }

    #[test]
    fn unexpected_staged_data_goes_back_to_its_old_path() {
        let root = tempfile::tempdir().unwrap();
        let original = root.path().join("config");
        let reviewed = root.path().join("reviewed");
        std::fs::create_dir(&reviewed).unwrap();
        let id = super::super::directory_id(&reviewed).unwrap();
        std::fs::create_dir(&original).unwrap();
        std::fs::write(original.join("keep"), b"keep").unwrap();
        let staging = Staging::new(&original).unwrap();
        staging.move_in().unwrap();

        assert_eq!(staging.finish(id).unwrap(), 0);
        assert_eq!(std::fs::read(original.join("keep")).unwrap(), b"keep");
    }
}
