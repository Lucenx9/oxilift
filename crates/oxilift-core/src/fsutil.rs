//! Small filesystem helpers shared by the core modules.

use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

use rustix::fs::{self, AtFlags, Dir, FileType, Mode, OFlags};
use rustix::io::Errno;

/// Writes `bytes` to a temp file next to `path`, then renames it over `path`.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    write_atomic_with_permissions(path, bytes, None)
}

pub(crate) fn write_atomic_with_permissions(
    path: &Path,
    bytes: &[u8],
    permissions: Option<std::fs::Permissions>,
) -> io::Result<()> {
    let dir = parent(path)?;
    std::fs::create_dir_all(dir)?;
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    tmp.write_all(bytes)?;
    if let Some(permissions) = permissions {
        tmp.as_file().set_permissions(permissions)?;
    }
    tmp.as_file().sync_all()?;
    tmp.persist(path).map_err(|e| e.error)?;
    Ok(())
}

/// Points `link` at `target`, replacing any existing link atomically.
pub fn symlink_atomic(target: &Path, link: &Path) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;

    let dir = parent(link)?;
    std::fs::create_dir_all(dir)?;
    let staging = tempfile::Builder::new()
        .permissions(std::fs::Permissions::from_mode(0o700))
        .tempdir_in(dir)?;
    let tmp = staging.path().join("link");
    std::os::unix::fs::symlink(target, &tmp)?;
    std::fs::rename(tmp, link)
}

/// `rename`, falling back to copy + remove across filesystems. The copy goes
/// through a temp file in the destination directory, so `to` never holds a
/// partial file.
pub fn move_file(from: &Path, to: &Path) -> io::Result<()> {
    if let Some(dir) = to.parent() {
        std::fs::create_dir_all(dir)?;
    }
    match std::fs::rename(from, to) {
        Ok(()) => Ok(()),
        Err(e) if e.raw_os_error() == Some(Errno::XDEV.raw_os_error()) => {
            copy_file(from, to)?;
            std::fs::remove_file(from)
        }
        Err(e) => Err(e),
    }
}

/// Copies a regular file (following symlinks) through a temp file and renames into place.
pub fn copy_file(from: &Path, to: &Path) -> io::Result<()> {
    let dir = parent(to)?;
    std::fs::create_dir_all(dir)?;
    let mut src = open_regular_follow(from)?.ok_or_else(|| {
        io::Error::new(io::ErrorKind::InvalidInput, "source is not a regular file")
    })?;
    let permissions = src.metadata()?.permissions();
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    io::copy(&mut src, tmp.as_file_mut())?;
    tmp.as_file().set_permissions(permissions)?;
    tmp.as_file().sync_all()?;
    tmp.persist(to).map_err(|e| e.error)?;
    Ok(())
}

/// Grants the file owner execute permission without widening other access.
pub fn set_executable(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let mut perms = std::fs::metadata(path)?.permissions();
    perms.set_mode(perms.mode() | 0o100);
    std::fs::set_permissions(path, perms)
}

/// Adds owner execute permission to an open file when it needs it.
pub(crate) fn ensure_executable(file: &std::fs::File) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;

    let metadata = file.metadata()?;
    let mut permissions = metadata.permissions();
    let execute_mask = if metadata.uid() == rustix::process::geteuid().as_raw() {
        0o100
    } else {
        0o111
    };
    if permissions.mode() & execute_mask == 0 {
        permissions.set_mode(permissions.mode() | 0o100);
        file.set_permissions(permissions)?;
    }
    Ok(())
}

/// Total size of a file or directory tree; symlinks are not followed.
pub fn disk_usage(path: &Path) -> u64 {
    let mut total = 0u64;
    let mut visited = std::collections::HashSet::new();
    let mut stack = vec![path.to_path_buf()];
    while let Some(current) = stack.pop() {
        let Ok(meta) = std::fs::symlink_metadata(&current) else {
            continue;
        };
        if !meta.is_dir() {
            total = total.saturating_add(meta.len());
            continue;
        }
        if !visited.insert((meta.dev(), meta.ino())) {
            continue;
        }
        if let Ok(entries) = std::fs::read_dir(&current) {
            for entry in entries.flatten() {
                stack.push(entry.path());
            }
        }
    }
    total
}

/// Device and inode of the directory, following symlinks.
pub fn directory_id(path: &Path) -> Option<(u64, u64)> {
    let file = path.metadata().ok()?;
    file.is_dir().then(|| (file.dev(), file.ino()))
}

/// Btrfs filesystem UUID, shared by all subvolumes on the filesystem.
pub fn btrfs_filesystem_id(path: &Path) -> Option<[u8; 16]> {
    use rustix::ioctl::{self, Opcode, Updater};

    // The Linux BTRFS_IOC_FS_INFO buffer is 1 KiB. Only the UUID is used.
    #[repr(C)]
    struct FsInfo {
        max_id: u64,
        num_devices: u64,
        fsid: [u8; 16],
        rest: [u8; 992],
    }

    const BTRFS_SUPER_MAGIC: u32 = 0x9123_683e;
    const FS_INFO: Opcode = ioctl::opcode::read::<FsInfo>(0x94, 31);

    let flags = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NONBLOCK | OFlags::NOCTTY;
    let file = fs::open(path, flags, Mode::empty()).ok()?;
    if fs::fstatfs(&file).ok()?.f_type as u32 != BTRFS_SUPER_MAGIC {
        return None;
    }
    let kind = FileType::from_raw_mode(fs::fstat(&file).ok()?.st_mode);
    if !matches!(kind, FileType::RegularFile | FileType::Directory) {
        return None;
    }
    let mut info = FsInfo {
        max_id: 0,
        num_devices: 0,
        fsid: [0; 16],
        rest: [0; 992],
    };
    // SAFETY: The descriptor refers to a Btrfs file or directory. The
    // initialized buffer matches the Linux ioctl's size, alignment and layout.
    unsafe { ioctl::ioctl(file, Updater::<FS_INFO, _>::new(&mut info)) }.ok()?;
    Some(info.fsid)
}

/// Removes a file, symlink or directory tree; missing is not an error.
pub fn remove_path(path: &Path) -> io::Result<()> {
    let result = match std::fs::symlink_metadata(path) {
        Ok(m) if m.is_dir() => std::fs::remove_dir_all(path),
        Ok(_) => std::fs::remove_file(path),
        Err(e) => Err(e),
    };
    match result {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        other => other,
    }
}

pub(crate) fn open_regular(path: &Path) -> io::Result<std::fs::File> {
    open_regular_with(path, OFlags::NOFOLLOW)?
        .ok_or_else(|| io::Error::other("expected a regular file"))
}

/// Opens a regular file (following symlinks) without blocking on FIFOs or
/// acquiring a controlling terminal. Returns `Ok(None)` for non-regular files.
pub(crate) fn open_regular_follow(path: &Path) -> io::Result<Option<std::fs::File>> {
    open_regular_with(path, OFlags::empty())
}

pub(crate) fn read_regular_follow(path: &Path) -> io::Result<Vec<u8>> {
    let mut file =
        open_regular_follow(path)?.ok_or_else(|| io::Error::other("expected a regular file"))?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    Ok(bytes)
}

pub(crate) fn check_executable(path: &Path) -> io::Result<()> {
    fs::accessat(fs::CWD, path, fs::Access::EXEC_OK, AtFlags::EACCESS).map_err(Into::into)
}

/// A symlink loop resolves to nothing, so it counts as a missing path.
pub(crate) fn path_is_missing(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
    ) || error.raw_os_error() == Some(Errno::LOOP.raw_os_error())
}

fn open_regular_with(path: &Path, extra: OFlags) -> io::Result<Option<std::fs::File>> {
    let flags = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NONBLOCK | OFlags::NOCTTY | extra;
    let file = std::fs::File::from(fs::open(path, flags, Mode::empty())?);
    Ok(file.metadata()?.is_file().then_some(file))
}

/// Inspect and unlink entries relative to an open directory, so replacing
/// its pathname cannot redirect either operation.
pub(crate) struct FlatDir(rustix::fd::OwnedFd);

impl FlatDir {
    pub(crate) fn open(path: &Path) -> io::Result<Option<Self>> {
        let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        match fs::open(path, flags, Mode::empty()) {
            Ok(fd) => Ok(Some(Self(fd))),
            Err(Errno::NOTDIR | Errno::LOOP | Errno::NOENT) => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    pub(crate) fn size(&self, name: &std::ffi::OsStr) -> io::Result<Option<u64>> {
        file_size_at(&self.0, name)
    }

    pub(crate) fn remove_file(&self, name: &std::ffi::OsStr) -> io::Result<u64> {
        remove_file_at(&self.0, name)
    }

    pub(crate) fn entry_path(&self, name: &std::ffi::OsStr) -> std::path::PathBuf {
        std::path::PathBuf::from(format!("/proc/self/fd/{}", self.0.as_raw_fd())).join(name)
    }

    pub(crate) fn file_names(&self) -> io::Result<Vec<std::ffi::OsString>> {
        use std::os::unix::ffi::OsStrExt;
        Dir::read_from(&self.0)?
            .filter_map(|entry| match entry {
                Ok(entry) if entry.file_type() == FileType::Directory => None,
                Ok(entry) => Some(Ok(std::ffi::OsStr::from_bytes(
                    entry.file_name().to_bytes(),
                )
                .to_owned())),
                Err(e) => Some(Err(e.into())),
            })
            .collect()
    }
}

pub(crate) fn file_size(path: &Path) -> u64 {
    file_size_at(fs::CWD, path.as_os_str())
        .ok()
        .flatten()
        .unwrap_or(0)
}

pub(crate) fn remove_file_counted(path: &Path) -> io::Result<u64> {
    remove_file_at(fs::CWD, path.as_os_str())
}

fn file_size_at(dir: impl rustix::fd::AsFd, name: &std::ffi::OsStr) -> io::Result<Option<u64>> {
    match fs::statat(dir, name, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(stat) if FileType::from_raw_mode(stat.st_mode) != FileType::Directory => {
            Ok(Some(stat.st_size as u64))
        }
        Ok(_) | Err(Errno::NOENT) => Ok(None),
        Err(e) => Err(e.into()),
    }
}

fn remove_file_at(dir: impl rustix::fd::AsFd, name: &std::ffi::OsStr) -> io::Result<u64> {
    let Some(size) = file_size_at(&dir, name)? else {
        return Ok(0);
    };
    match fs::unlinkat(dir, name, AtFlags::empty()) {
        Ok(()) => Ok(size),
        Err(Errno::NOENT) => Ok(0),
        Err(e) => Err(e.into()),
    }
}

/// Removes a file (never a directory); a missing one is fine.
pub fn remove_file(path: &Path) -> io::Result<()> {
    match std::fs::remove_file(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        other => other,
    }
}

pub fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn parent(path: &Path) -> io::Result<&Path> {
    path.parent()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "path has no parent"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flat_directory_operations_stay_with_the_open_directory() {
        let root = tempfile::tempdir().unwrap();
        let managed = root.path().join("managed");
        let moved = root.path().join("moved");
        let other = root.path().join("other");
        std::fs::create_dir(&managed).unwrap();
        std::fs::create_dir(&other).unwrap();
        let name = std::ffi::OsStr::new("version");
        std::fs::write(managed.join(name), b"old").unwrap();
        std::fs::write(other.join(name), b"keep").unwrap();
        let dir = FlatDir::open(&managed).unwrap().unwrap();

        std::fs::rename(&managed, &moved).unwrap();
        std::os::unix::fs::symlink(&other, &managed).unwrap();
        assert!(FlatDir::open(&managed).unwrap().is_none());
        assert_eq!(dir.file_names().unwrap(), [name]);
        assert_eq!(dir.remove_file(name).unwrap(), 3);
        assert!(!moved.join(name).exists());
        assert_eq!(std::fs::read(other.join(name)).unwrap(), b"keep");
    }

    #[test]
    fn atomic_helpers() {
        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("a/b.txt");
        write_atomic(&f, b"one").unwrap();
        write_atomic(&f, b"two").unwrap();
        assert_eq!(std::fs::read(&f).unwrap(), b"two");

        let link = dir.path().join("bin/x");
        symlink_atomic(&f, &link).unwrap();
        symlink_atomic(&f, &link).unwrap();
        assert_eq!(std::fs::read_link(&link).unwrap(), f);

        let moved = dir.path().join("c/d.txt");
        move_file(&f, &moved).unwrap();
        assert!(!f.exists() && moved.exists());
        assert_eq!(
            disk_usage(dir.path()),
            3 + std::fs::symlink_metadata(&link).unwrap().len()
        );
        remove_path(&dir.path().join("c")).unwrap();
        remove_path(&dir.path().join("nope")).unwrap();
        assert!(!moved.exists());
    }

    #[test]
    fn copy_file_rejects_non_regular_source_and_follows_file_symlinks() {
        let dir = tempfile::tempdir().unwrap();
        let subdir = dir.path().join("subdir");
        std::fs::create_dir(&subdir).unwrap();
        let err = copy_file(&subdir, &dir.path().join("out")).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);

        let real = dir.path().join("real.bin");
        let link = dir.path().join("link.bin");
        let copied = dir.path().join("copied.bin");
        std::fs::write(&real, b"hello").unwrap();
        std::os::unix::fs::symlink(&real, &link).unwrap();
        copy_file(&link, &copied).unwrap();
        assert_eq!(std::fs::read(&copied).unwrap(), b"hello");
    }
}
