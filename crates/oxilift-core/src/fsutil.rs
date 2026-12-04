//! Small filesystem helpers shared by the core modules.

use std::io::{self, Write};
use std::path::Path;

/// Writes `bytes` to a temp file next to `path`, then renames it over `path`.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let dir = parent(path)?;
    std::fs::create_dir_all(dir)?;
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    tmp.write_all(bytes)?;
    tmp.as_file().sync_all()?;
    tmp.persist(path).map_err(|e| e.error)?;
    Ok(())
}

/// Points `link` at `target`, replacing any existing link atomically.
pub fn symlink_atomic(target: &Path, link: &Path) -> io::Result<()> {
    let dir = parent(link)?;
    std::fs::create_dir_all(dir)?;
    let tmp = dir.join(format!(
        ".{}.tmp-{}",
        link.file_name()
            .map(|n| n.to_string_lossy())
            .unwrap_or_default(),
        std::process::id()
    ));
    let _ = std::fs::remove_file(&tmp);
    std::os::unix::fs::symlink(target, &tmp)?;
    std::fs::rename(&tmp, link)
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
        Err(e) if e.raw_os_error() == Some(18) => {
            copy_file(from, to)?;
            std::fs::remove_file(from)
        }
        Err(e) => Err(e),
    }
}

/// Copies through a temp file and renames into place.
pub fn copy_file(from: &Path, to: &Path) -> io::Result<()> {
    let dir = parent(to)?;
    std::fs::create_dir_all(dir)?;
    let tmp = tempfile::NamedTempFile::new_in(dir)?;
    std::fs::copy(from, tmp.path())?;
    tmp.persist(to).map_err(|e| e.error)?;
    Ok(())
}

pub fn set_executable(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let mut perms = std::fs::metadata(path)?.permissions();
    perms.set_mode(perms.mode() | 0o755);
    std::fs::set_permissions(path, perms)
}

/// Total size of a file or directory tree; symlinks are not followed.
pub fn disk_usage(path: &Path) -> u64 {
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return 0;
    };
    if !meta.is_dir() {
        return meta.len();
    }
    std::fs::read_dir(path)
        .map(|entries| entries.flatten().map(|e| disk_usage(&e.path())).sum())
        .unwrap_or(0)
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

/// Removes a folder that should hold only files: its files and links go
/// (except those in `keep`), anything else in it (a folder put there)
/// stays, and so does the folder then. Never deletes recursively. A link
/// or file found in the folder's place is removed itself, never followed.
/// A missing folder is fine.
pub fn remove_flat_dir(path: &Path, keep: &[&Path]) -> io::Result<()> {
    if !is_real_dir(path)? {
        return remove_file(path);
    }
    for entry in std::fs::read_dir(path)? {
        remove_flat_entry(&entry?, keep)?;
    }
    if let Err(e) = std::fs::remove_dir(path) {
        tracing::warn!("kept {}: {e}", path.display());
    }
    Ok(())
}

/// A folder, not a link to one; a missing path isn't.
fn is_real_dir(path: &Path) -> io::Result<bool> {
    match std::fs::symlink_metadata(path) {
        Ok(m) => Ok(m.is_dir()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

fn remove_flat_entry(entry: &std::fs::DirEntry, keep: &[&Path]) -> io::Result<()> {
    let file = entry.path();
    if entry.file_type()?.is_dir() {
        tracing::warn!("left {} alone: it is a folder", file.display());
        Ok(())
    } else if keep.contains(&file.as_path()) {
        Ok(())
    } else {
        remove_file(&file)
    }
}

/// What [`remove_flat_dir`] frees: the files and links directly in `path`
/// (0 unless it is a real folder).
pub fn flat_size(path: &Path) -> u64 {
    if !std::fs::symlink_metadata(path).is_ok_and(|m| m.is_dir()) {
        return 0;
    }
    std::fs::read_dir(path)
        .map(|entries| {
            entries
                .flatten()
                .filter(|e| e.file_type().is_ok_and(|t| !t.is_dir()))
                .map(|e| disk_usage(&e.path()))
                .sum()
        })
        .unwrap_or(0)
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
}
