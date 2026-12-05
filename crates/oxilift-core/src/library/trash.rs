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

use super::removal::FileStamp;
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
    pub(super) fn reserve(paths: &Paths, path: &Path, image: FileStamp) -> io::Result<Self> {
        Self::reserve_at(Location::select(paths, path)?, paths, path, image)
    }

    fn reserve_at(
        preferred: Location,
        paths: &Paths,
        path: &Path,
        image: FileStamp,
    ) -> io::Result<Self> {
        let parent = source_dir(path)?;
        let parent_id = file_id(&parent)?;
        let reserve = |location: Location| {
            let trash = location.open(paths, true)?;
            let files_id = file_id(&trash.files)?;
            let contents = restore_info(&location.original_path(path)?)?;
            let (name, info_id) = trash.reserve_name(path, &contents)?;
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
            Some(location) => reserve(location),
            None => Err(error),
        })
    }

    pub(super) fn move_in(&self, paths: &Paths, path: &Path) -> io::Result<()> {
        let trash = self.open_reserved(paths)?;
        let (parent, name) = self.source(path)?;
        move_reviewed(
            (&parent, name),
            (&trash.files, OsStr::new(&self.name)),
            self.image,
        )
    }

    pub(super) fn restore(&self, paths: &Paths, path: &Path) -> io::Result<()> {
        let (parent, name) = self.source(path)?;
        if entry_stamp(&parent, name)? == Some(self.image) {
            // The move failed, or a previous restore succeeded before the library was saved.
            return self.discard_unused_info(paths);
        }
        let trash = self.open_trash(paths)?;
        let payload = self.payload(&trash)?;
        if payload.is_none() {
            // A desktop may have emptied Trash while cleanup was interrupted.
            // No image remains to restore; a missing library entry can be reviewed again.
            return self.discard_unused_info(paths);
        }
        self.verify_info(&trash)?;
        if payload != Some(self.image) {
            return Err(io::Error::other("the file in Trash has changed"));
        }
        move_reviewed(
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
fn move_reviewed(
    (from, name): (&File, &OsStr),
    (to, dest): (&File, &OsStr),
    expected: FileStamp,
) -> io::Result<()> {
    fs::renameat_with(from, name, to, dest, RenameFlags::NOREPLACE)?;
    if entry_stamp(to, dest)? != Some(expected) {
        fs::renameat_with(to, dest, from, name, RenameFlags::NOREPLACE)?;
        return Err(io::Error::other("AppImage changed during the Trash move"));
    }
    Ok(())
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
