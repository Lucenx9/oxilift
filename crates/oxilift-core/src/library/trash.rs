//! Recoverable moves into the freedesktop Trash. Both renames stay on
//! the source filesystem and refuse to replace an existing directory entry.

use std::ffi::OsStr;
use std::fs::File;
use std::io::{self, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

use rustix::fs::{self, AtFlags, Mode, OFlags, RenameFlags};
use rustix::io::Errno;
use serde::{Deserialize, Serialize};

use super::{removal::FileStamp, LibraryError};
use crate::paths::Paths;

mod location;
use location::{Location, Trash};

/// Saved with the pending removal until cleanup and the library write finish.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct PendingTrash {
    location: Location,
    name: String,
    image: FileStamp,
    info_id: (u64, u64),
    parent_id: (u64, u64),
    files_id: (u64, u64),
}

impl Trash {
    fn reserve_name(&self, path: &Path, contents: &str) -> io::Result<(String, (u64, u64))> {
        let original = path
            .file_name()
            .and_then(OsStr::to_str)
            .ok_or_else(|| io::Error::other("missing AppImage filename"))?;
        for index in 0u64.. {
            let name = trash_name(original, index);
            match fs::statat(&self.files, &name, AtFlags::SYMLINK_NOFOLLOW) {
                Ok(_) => continue,
                Err(Errno::NOENT) => {}
                Err(e) => return Err(e.into()),
            }
            match self.reserve(&name, contents) {
                Ok(info_id) => return Ok((name, info_id)),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            }
        }
        Err(io::Error::other("no available Trash filename"))
    }

    fn reserve(&self, name: &str, contents: &str) -> io::Result<(u64, u64)> {
        let info = format!("{name}.trashinfo");
        let flags = OFlags::CREATE | OFlags::EXCL | OFlags::WRONLY | OFlags::CLOEXEC;
        let mut file = File::from(fs::openat(
            &self.info,
            &info,
            flags,
            Mode::RUSR | Mode::WUSR,
        )?);
        let result = (|| {
            file.write_all(contents.as_bytes())?;
            file.sync_all()?;
            file_id(&file)
        })();
        if result.is_err() {
            let _ = fs::unlinkat(&self.info, &info, AtFlags::empty());
        }
        result
    }
}

impl PendingTrash {
    pub(super) fn reserve(paths: &Paths, path: &Path, image: FileStamp) -> super::Result<Self> {
        let location = Location::select(paths, path).map_err(LibraryError::io("locating Trash"))?;
        Self::reserve_at(location, paths, path, image)
    }

    fn reserve_at(
        preferred: Location,
        paths: &Paths,
        path: &Path,
        image: FileStamp,
    ) -> super::Result<Self> {
        let parent_id = source_dir(path)
            .and_then(|parent| file_id(&parent))
            .map_err(LibraryError::io("opening the AppImage directory"))?;
        let reserve = |location: Location| {
            let trash = location
                .open(paths, true)
                .map_err(|e| destination_error(path, e))?;
            let files_id = file_id(&trash.files).map_err(LibraryError::io("checking Trash"))?;
            let contents = location
                .original_path(path)
                .and_then(|original| restore_info(&original))
                .map_err(LibraryError::io("preparing the Trash restore path"))?;
            let (name, info_id) = trash
                .reserve_name(path, &contents)
                .map_err(|e| destination_error(path, e))?;
            Ok(Self {
                location,
                name,
                image,
                info_id,
                parent_id,
                files_id,
            })
        };
        let fallback = preferred.fallback();
        reserve(preferred).or_else(|error| match fallback {
            Some(location) if matches!(error, LibraryError::TrashUnavailable { .. }) => {
                reserve(location)
            }
            _ => Err(error),
        })
    }

    pub(super) fn move_in(&self, paths: &Paths, path: &Path) -> super::Result<()> {
        let trash = self
            .open_reserved(paths)
            .map_err(LibraryError::io("checking the Trash reservation"))?;
        let (parent, name) = self
            .source(path)
            .map_err(LibraryError::io("checking the AppImage directory"))?;
        let dest = OsStr::new(&self.name);
        fs::renameat_with(&parent, name, &trash.files, dest, RenameFlags::NOREPLACE)
            .map_err(|e| move_error(path, e.into()))?;
        verify_moved((&parent, name), (&trash.files, dest), self.image)
            .map_err(LibraryError::io("verifying the AppImage moved to Trash"))
    }

    pub(super) fn restore(&self, paths: &Paths, path: &Path) -> io::Result<()> {
        let (parent, name) = self.source(path)?;
        let original = entry_stamp(&parent, name)?;
        if original == Some(self.image) {
            // The move failed, or a previous restore succeeded before the library was saved.
            return self.discard_unused_info(paths);
        }
        if original.is_some() {
            return Err(io::Error::other("the original AppImage path is occupied"));
        }
        let trash = self.open_trash(paths)?;
        let payload = self.payload(&trash)?;
        if payload.is_none() {
            // The desktop emptied this Trash. Only matching, unused restore info remains ours.
            return self.discard_unused_info(paths);
        }
        self.verify_info(&trash)?;
        if payload != Some(self.image) {
            return Err(io::Error::other("the file in Trash has changed"));
        }
        fs::renameat_with(
            &trash.files,
            &self.name,
            &parent,
            name,
            RenameFlags::NOREPLACE,
        )?;
        verify_moved(
            (&trash.files, OsStr::new(&self.name)),
            (&parent, name),
            self.image,
        )?;
        fs::unlinkat(&trash.info, self.info_name(), AtFlags::empty())?;
        Ok(())
    }

    pub(super) fn discard_unused_info(&self, paths: &Paths) -> io::Result<()> {
        let Ok(trash) = self.open_reserved(paths) else {
            return Ok(());
        };
        if self.payload(&trash)?.is_none() {
            fs::unlinkat(&trash.info, self.info_name(), AtFlags::empty())?;
        }
        Ok(())
    }

    fn source<'a>(&self, path: &'a Path) -> io::Result<(File, &'a OsStr)> {
        let parent = source_dir(path)?;
        if file_id(&parent)? != self.parent_id {
            return Err(io::Error::other("the AppImage directory has changed"));
        }
        let name = path
            .file_name()
            .ok_or_else(|| io::Error::other("missing AppImage filename"))?;
        Ok((parent, name))
    }

    fn open_reserved(&self, paths: &Paths) -> io::Result<Trash> {
        let trash = self.open_trash(paths)?;
        self.verify_info(&trash)?;
        Ok(trash)
    }

    fn open_trash(&self, paths: &Paths) -> io::Result<Trash> {
        self.validate_name()?;
        let trash = self.location.open(paths, false)?;
        if file_id(&trash.files)? != self.files_id {
            return Err(io::Error::other("the Trash files directory has changed"));
        }
        Ok(trash)
    }

    fn verify_info(&self, trash: &Trash) -> io::Result<()> {
        let info = fs::statat(&trash.info, self.info_name(), AtFlags::SYMLINK_NOFOLLOW)?;
        if (info.st_dev, info.st_ino) != self.info_id {
            return Err(io::Error::other(
                "the restore information in Trash has changed",
            ));
        }
        Ok(())
    }

    fn info_name(&self) -> String {
        format!("{}.trashinfo", self.name)
    }

    fn payload(&self, trash: &Trash) -> io::Result<Option<FileStamp>> {
        entry_stamp(&trash.files, OsStr::new(&self.name))
    }

    fn validate_name(&self) -> io::Result<()> {
        if Path::new(&self.name).file_name() != Some(OsStr::new(&self.name)) {
            return Err(io::Error::other("invalid Trash filename"));
        }
        Ok(())
    }
}

/// Verify the entry actually renamed. A replacement racing the rename goes
/// back to its original name, provided that name is still free.
fn verify_moved(
    (from, name): (&File, &OsStr),
    (to, dest): (&File, &OsStr),
    expected: FileStamp,
) -> io::Result<()> {
    if entry_stamp(to, dest)? != Some(expected) {
        fs::renameat_with(to, dest, from, name, RenameFlags::NOREPLACE)?;
        return Err(io::Error::other("AppImage changed during the Trash move"));
    }
    Ok(())
}

fn destination_error(path: &Path, error: io::Error) -> LibraryError {
    use io::ErrorKind::*;
    if matches!(
        error.kind(),
        PermissionDenied | ReadOnlyFilesystem | NotFound | NotADirectory | Unsupported
    ) || error.raw_os_error() == Some(Errno::LOOP.raw_os_error())
    {
        return LibraryError::TrashUnavailable {
            path: path.into(),
            source: error,
        };
    }
    LibraryError::io("preparing Trash")(error)
}

fn move_error(path: &Path, error: io::Error) -> LibraryError {
    // NOREPLACE is rejected with EINVAL by some NFS and FUSE filesystems.
    match error.raw_os_error().map(Errno::from_raw_os_error) {
        Some(Errno::INVAL | Errno::OPNOTSUPP | Errno::NOSYS | Errno::XDEV) => {
            LibraryError::TrashUnavailable {
                path: path.into(),
                source: error,
            }
        }
        _ => LibraryError::io(format!("moving {} to Trash", path.display()))(error),
    }
}

fn file_id(file: &File) -> io::Result<(u64, u64)> {
    let stat = file.metadata()?;
    Ok((stat.dev(), stat.ino()))
}

fn entry_stamp(dir: &File, name: &OsStr) -> io::Result<Option<FileStamp>> {
    match fs::statat(dir, name, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(stat) => Ok(Some(FileStamp::from_stat(stat))),
        Err(Errno::NOENT) => Ok(None),
        Err(e) => Err(e.into()),
    }
}

fn source_dir(path: &Path) -> io::Result<File> {
    let dir = path
        .parent()
        .ok_or_else(|| io::Error::other("missing AppImage directory"))?;
    let flags = OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC;
    Ok(File::from(fs::open(dir, flags, Mode::empty())?))
}

fn trash_name(original: &str, index: u64) -> String {
    let suffix = if index == 0 {
        String::new()
    } else {
        format!(".{index}")
    };
    let max = 255 - ".trashinfo".len() - suffix.len();
    let end = original.floor_char_boundary(max.min(original.len()));
    format!("{}{suffix}", &original[..end])
}

fn restore_info(path: &Path) -> io::Result<String> {
    let encoded = glib::Uri::escape_bytes(path.as_os_str().as_bytes(), Some("/"));
    let date = glib::DateTime::now_local()
        .and_then(|now| now.format("%Y-%m-%dT%H:%M:%S"))
        .map_err(io::Error::other)?;
    Ok(format!(
        "[Trash Info]\nPath={encoded}\nDeletionDate={date}\n"
    ))
}

#[cfg(test)]
mod tests;
