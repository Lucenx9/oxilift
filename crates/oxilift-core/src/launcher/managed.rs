//! Expand the generated desktop command, then exec the image under the library
//! lock. GIO's desktop launcher returns after spawning gio-launch-desktop,
//! before the updater can necessarily see the image in /proc.

use std::io;
use std::path::{Path, PathBuf};

use crate::desktop_entry::MAIN_GROUP;
use crate::library::AppRecord;
use crate::paths::Paths;
use crate::{fsutil, integration};

/// Starts the current managed image with its menu arguments and environment.
/// The returned launch represents the image or, for a terminal app, its emulator.
/// The caller holds the library lock through process spawn.
pub fn launch_managed(paths: &Paths, app: &AppRecord) -> io::Result<super::Launch> {
    let (desktop, exec) = integration::managed_entry(paths, app);
    let entry = desktop.to_string();
    let operands = exec.operands();
    if entry.contains('\0') || operands.contains('\0') {
        return Err(invalid("NUL in desktop entry"));
    }
    let keyfile = glib::KeyFile::new();
    keyfile
        .load_from_data(&entry, glib::KeyFileFlags::NONE)
        .map_err(invalid)?;
    keyfile.set_value(MAIN_GROUP, "Exec", &operands);
    let arguments = keyfile.string(MAIN_GROUP, "Exec").map_err(invalid)?;
    let filename = || desktop_filename(paths, app, &entry);
    let argv = expand(&arguments, &keyfile, filename)?;
    let directory = keyfile.string(MAIN_GROUP, "Path").ok();
    let directory = directory
        .as_deref()
        .filter(|s| !s.is_empty())
        .map(Path::new);
    if keyfile.boolean(MAIN_GROUP, "Terminal").unwrap_or(false) {
        // A terminal can dispatch asynchronously. Use the reviewed image's
        // concrete path, which staged updates retain for desktop launches.
        let image = std::path::absolute(&app.path)?;
        return super::terminal::launch(&exec.terminal_argv(&image, directory, argv)?);
    }
    let launcher = paths.launcher(&app.id);
    let mut command = super::host_command(&launcher);
    if let Some(directory) = directory {
        command.current_dir(directory);
    }
    exec.configure(&mut command, argv)?;
    super::spawn(command)
}

fn desktop_filename(paths: &Paths, app: &AppRecord, entry: &str) -> io::Result<PathBuf> {
    let menu = paths.desktop_file(&app.id);
    if app.settings.integration.menu_entry && matches_entry(&menu, entry) {
        return Ok(menu);
    }
    // %k names a usable desktop file even when there is no valid public menu entry.
    let private = paths.app_meta_dir(&app.id).join("launch.desktop");
    fsutil::write_atomic(&private, entry.as_bytes())?;
    Ok(private)
}

fn matches_entry(path: &Path, entry: &str) -> bool {
    use std::io::Read;
    let Ok(Some(file)) = fsutil::open_regular_follow(path) else {
        return false;
    };
    let mut bytes = Vec::with_capacity(entry.len());
    file.take(entry.len() as u64 + 1)
        .read_to_end(&mut bytes)
        .is_ok()
        && bytes == entry.as_bytes()
}

fn invalid(message: impl std::fmt::Display) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.to_string())
}

/// As in GDesktopAppInfo, substitute shell-quoted metadata *before* GLib
/// tokenizes Exec. Library activation supplies no file or URL arguments.
fn expand(
    exec: &str,
    keyfile: &glib::KeyFile,
    filename: impl Fn() -> io::Result<PathBuf>,
) -> io::Result<Vec<std::ffi::OsString>> {
    let mut expanded = String::new();
    let mut chars = exec.chars();
    while let Some(c) = chars.next() {
        if c != '%' {
            expanded.push(c);
            continue;
        }
        match chars.next() {
            Some('%') | None => expanded.push('%'),
            Some('i') => {
                expanded.push_str("--icon ");
                let icon = keyfile
                    .locale_string(MAIN_GROUP, "Icon", None)
                    .map_err(invalid)?;
                push_quoted(&mut expanded, icon.as_str());
            }
            Some('c') => {
                let name = keyfile
                    .locale_string(MAIN_GROUP, "Name", None)
                    .map_err(invalid)?;
                push_quoted(&mut expanded, name.as_str());
            }
            Some('k') => push_quoted(&mut expanded, filename()?),
            _ => {}
        }
    }
    glib::shell_parse_argv(expanded).map_err(invalid)
}

fn push_quoted(out: &mut String, value: impl AsRef<std::ffi::OsStr>) {
    out.push_str(&glib::shell_quote(value).to_string_lossy());
}
