//! Locate the home or per-mount Trash without following links inside it.

use std::fs::File;
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use rustix::fs::{self, Access, AtFlags, Mode, OFlags, StatxFlags, CWD};
use rustix::io::Errno;
use serde::{Deserialize, Serialize};

use crate::paths::Paths;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) enum Location {
    Home,
    Shared(PathBuf),
    Private(PathBuf),
}

pub(super) struct Trash {
    pub(super) files: File,
    pub(super) info: File,
}

impl Location {
    pub(super) fn select(paths: &Paths, path: &Path) -> io::Result<Self> {
        let parent = source_parent(path)?;
        let mount = mount_id(&parent)?;
        if mount == mount_id(&paths.data_home)? {
            return Ok(Self::Home);
        }
        let mut top = parent.as_path();
        while let Some(ancestor) = top.parent() {
            if mount_id(ancestor)? != mount {
                break;
            }
            top = ancestor;
        }
        Ok(Self::Shared(top.to_owned()))
    }

    pub(super) fn fallback(&self) -> Option<Self> {
        match self {
            Self::Shared(top) => Some(Self::Private(top.clone())),
            _ => None,
        }
    }

    pub(super) fn open(&self, paths: &Paths, create: bool) -> io::Result<Trash> {
        let uid = rustix::process::geteuid().as_raw();
        let root = match self {
            Self::Home => owned_dir(&File::open(&paths.data_home)?, "Trash", uid, create)?,
            Self::Shared(top) => {
                let shared = open_dir(&File::open(top)?, ".Trash")?;
                let meta = shared.metadata()?;
                if meta.mode() & 0o1000 == 0 || ![0, uid].contains(&meta.uid()) {
                    return Err(io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        "untrusted shared Trash directory",
                    ));
                }
                owned_dir(&shared, &uid.to_string(), uid, create)?
            }
            Self::Private(top) => {
                owned_dir(&File::open(top)?, &format!(".Trash-{uid}"), uid, create)?
            }
        };
        let trash = Trash {
            files: owned_dir(&root, "files", uid, create)?,
            info: owned_dir(&root, "info", uid, create)?,
        };
        if create {
            fs::accessat(
                &trash.files,
                ".",
                Access::WRITE_OK | Access::EXEC_OK,
                AtFlags::EACCESS,
            )?;
        }
        Ok(trash)
    }

    pub(super) fn original_path(&self, path: &Path) -> io::Result<PathBuf> {
        match self {
            Self::Home => std::path::absolute(path),
            Self::Private(top) | Self::Shared(top) => {
                let parent = source_parent(path)?;
                let relative = parent.strip_prefix(top).map_err(io::Error::other)?;
                let name = path
                    .file_name()
                    .ok_or_else(|| io::Error::other("missing filename"))?;
                Ok(relative.join(name))
            }
        }
    }
}

fn source_parent(path: &Path) -> io::Result<PathBuf> {
    path.parent()
        .ok_or_else(|| io::Error::other("missing AppImage directory"))?
        .canonicalize()
}

// The Linux mount ID distinguishes bind mounts on the same device. Older
// kernels only expose the device number; the rename still rejects EXDEV.
fn mount_id(path: &Path) -> io::Result<(u64, Option<u64>)> {
    let dev = path.metadata()?.dev();
    let id = fs::statx(CWD, path, AtFlags::empty(), StatxFlags::MNT_ID)
        .ok()
        .filter(|s| s.stx_mask & StatxFlags::MNT_ID.bits() != 0)
        .map(|s| s.stx_mnt_id);
    Ok((dev, id))
}

fn open_dir(parent: &File, name: &str) -> io::Result<File> {
    let flags = OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::PATH;
    Ok(File::from(fs::openat(parent, name, flags, Mode::empty())?))
}

fn owned_dir(parent: &File, name: &str, uid: u32, create: bool) -> io::Result<File> {
    if create {
        match fs::mkdirat(parent, name, Mode::RWXU) {
            Ok(()) | Err(Errno::EXIST) => {}
            Err(e) => return Err(e.into()),
        }
    }
    let dir = open_dir(parent, name)?;
    let meta = dir.metadata()?;
    if meta.uid() != uid || meta.mode() & 0o022 != 0 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "untrusted per-user Trash directory",
        ));
    }
    Ok(dir)
}
