//! Read-only checks of the local runtime and saved library.

use std::os::unix::fs::{FileTypeExt, PermissionsExt};
use std::path::Path;

use crate::{appimage, config::Config, host::Host, library::Library, paths::Paths};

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
        Ok(meta) if meta.is_file() && meta.permissions().mode() & 0o111 != 0 => ImageStatus::Ready,
        Ok(meta) if meta.is_file() => ImageStatus::NotExecutable,
        _ => ImageStatus::Missing,
    }
}
