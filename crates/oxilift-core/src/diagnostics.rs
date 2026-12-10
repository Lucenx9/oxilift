//! Read-only checks of the local runtime and saved library.

use std::os::unix::fs::FileTypeExt;
use std::path::Path;

use crate::{appimage, config::Config, fsutil, host::Host, library::Library, paths::Paths};

pub struct AppCheck {
    pub id: String,
    pub image: ImageStatus,
    pub launcher_ok: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ImageStatus {
    Ready,
    Missing,
    NotExecutable,
}

pub struct Report {
    pub host: Host,
    pub fuse_device: bool,
    pub dwarfs_readers: bool,
    pub config_readable: bool,
    pub apps: Option<Vec<AppCheck>>,
}

pub fn inspect(paths: &Paths) -> Report {
    let apps = Library::read_apps(paths).ok().map(|apps| {
        apps.into_iter()
            .map(|app| {
                let launcher = paths.launcher(&app.id);
                let launcher_ok = launcher.is_symlink()
                    && matches!(
                        (launcher.canonicalize(), app.path.canonicalize()),
                        (Ok(target), Ok(installed)) if target == installed
                    );
                AppCheck {
                    id: app.id,
                    image: image_status(&app.path),
                    launcher_ok,
                }
            })
            .collect()
    });
    Report {
        host: Host::current(),
        fuse_device: Path::new("/dev/fuse")
            .metadata()
            .is_ok_and(|m| m.file_type().is_char_device()),
        dwarfs_readers: appimage::dwarfs_readers_available(),
        config_readable: Config::load(&paths.config_file()).is_ok(),
        apps,
    }
}

fn image_status(path: &Path) -> ImageStatus {
    match path.metadata() {
        Ok(meta) if meta.is_file() && fsutil::check_executable(path).is_ok() => ImageStatus::Ready,
        Ok(meta) if meta.is_file() => ImageStatus::NotExecutable,
        _ => ImageStatus::Missing,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn image_status_checks_execute_access_for_the_owner() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("Demo.AppImage");
        fs::write(&path, b"disposable fixture").unwrap();
        let mode = if rustix::process::geteuid().is_root() {
            0o600
        } else {
            0o601
        };
        fs::set_permissions(&path, fs::Permissions::from_mode(mode)).unwrap();
        assert!(image_status(&path) == ImageStatus::NotExecutable);

        fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
        assert!(image_status(&path) == ImageStatus::Ready);
    }
}
