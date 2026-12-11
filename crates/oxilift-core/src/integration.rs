//! Desktop integration: menu entry, icon, MIME handlers, PATH link.
//!
//! [`apply`] converges the desktop to an app's [`Integration`] switches; it
//! is idempotent, so callers just call it after any change. Menu entries run
//! the app through its stable launcher link (see [`Paths::launcher`]), so an
//! update or rollback never has to touch them.

use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use gio_unix::{prelude::AppInfoExt, DesktopAppInfo};

use crate::appimage::{Icon, IconFormat};
use crate::desktop_entry::{value_is_blank, DesktopFile, MAIN_GROUP};
use crate::fsutil;
use crate::library::AppRecord;
use crate::paths::Paths;

mod exec;
pub use exec::rewrite_exec;

const TEMPLATE: &str = "template.desktop";
const STANDARD_SIZES: [u32; 11] = [16, 22, 24, 32, 48, 64, 96, 128, 192, 256, 512];

/// Saves the AppImage's own `.desktop` file and icon so integration can be
/// re-applied later without reading the AppImage again.
pub fn store_metadata(
    paths: &Paths,
    id: &str,
    desktop: Option<&DesktopFile>,
    icon: Option<&Icon>,
) -> io::Result<()> {
    let dir = paths.app_meta_dir(id);
    std::fs::create_dir_all(&dir)?;
    let template = dir.join(TEMPLATE);
    match desktop {
        Some(entry) => fsutil::write_atomic(&template, entry.to_string().as_bytes())?,
        None => fsutil::remove_file(&template)?,
    }
    if let Some(icon) = icon {
        for ext in ["png", "svg"] {
            fsutil::remove_file(&dir.join(format!("icon.{ext}")))?;
        }
        fsutil::write_atomic(&dir.join(format!("icon.{}", icon.extension())), &icon.bytes)?;
    }
    Ok(())
}

/// The stored icon of an installed app, for display.
pub fn icon_path(paths: &Paths, id: &str) -> Option<PathBuf> {
    ["svg", "png"]
        .iter()
        .map(|ext| paths.app_meta_dir(id).join(format!("icon.{ext}")))
        .find(|p| p.exists())
}

/// Whether Oxilift's desktop entry is shown for the current desktop.
pub fn menu_entry_allows_display(paths: &Paths, id: &str) -> bool {
    DesktopAppInfo::from_filename(paths.desktop_file(id))
        .is_some_and(|entry| !entry.is_hidden() && entry.should_show())
}

/// Makes the desktop match `app.settings.integration`. Always (re)points the
/// launcher link at the current AppImage.
pub fn apply(paths: &Paths, app: &AppRecord) -> io::Result<()> {
    apply_recording(paths, app, |_| {})
}

pub(crate) fn apply_recording(
    paths: &Paths,
    app: &AppRecord,
    mut changed: impl FnMut(&Path),
) -> io::Result<()> {
    let launcher = paths.launcher(&app.id);
    fsutil::symlink_atomic(&app.path, &launcher)?;
    changed(&launcher);
    let wanted = app.settings.integration;

    let icon_name = if wanted.icon {
        install_icon(paths, &app.id, &mut changed)?
    } else {
        remove_icons(paths, &app.id, &mut changed)?;
        None
    };

    let desktop = paths.desktop_file(&app.id);
    if wanted.menu_entry {
        let (entry, _) = desktop_entry(paths, app, &launcher, icon_name.as_deref());
        fsutil::write_atomic(&desktop, entry.to_string().as_bytes())?;
        changed(&desktop);
    } else {
        remove_artifact(&desktop, &mut changed)?;
    }

    let link = paths.bin_dir.join(app.command_name());
    if wanted.add_to_path {
        link_command(&launcher, &link)?;
        changed(&link);
    } else if points_to(&link, &launcher) {
        remove_artifact(&link, &mut changed)?;
    }
    refresh_caches(paths);
    Ok(())
}

/// Every file integration created for `app` that exists now.
pub fn artifacts(paths: &Paths, app: &AppRecord) -> Vec<PathBuf> {
    let mut out = desktop_artifacts(paths, app);
    let metadata = paths.app_meta_dir(&app.id);
    if metadata.symlink_metadata().is_ok() {
        out.push(metadata);
    }
    out
}

pub(crate) fn desktop_artifacts(paths: &Paths, app: &AppRecord) -> Vec<PathBuf> {
    let launcher = paths.launcher(&app.id);
    let link = paths.bin_dir.join(app.command_name());
    let mut out: Vec<PathBuf> = [paths.desktop_file(&app.id), launcher.clone()]
        .into_iter()
        .chain(icon_files(paths, &app.id))
        .filter(|p| p.symlink_metadata().is_ok())
        .collect();
    if points_to(&link, &launcher) {
        out.push(link);
    }
    out
}

/// Runs `update-desktop-database` and `gtk-update-icon-cache` when present.
pub fn refresh_caches(paths: &Paths) {
    let apps = paths.applications_dir();
    if apps.is_dir() {
        run_quietly("update-desktop-database", &[apps.as_os_str()]);
    }
    let hicolor = paths.hicolor_dir();
    // GTK rescans a theme's icons only when the theme folder itself changes.
    if let Ok(dir) = std::fs::File::open(&hicolor) {
        let _ = dir.set_modified(std::time::SystemTime::now());
    }
    if hicolor.join("index.theme").exists() {
        run_quietly(
            "gtk-update-icon-cache",
            &["-q".as_ref(), "-f".as_ref(), hicolor.as_os_str()],
        );
    }
}

fn run_quietly(program: &str, args: &[&std::ffi::OsStr]) {
    let result = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    if let Err(e) = result {
        tracing::debug!("{program} not run: {e}");
    }
}

fn desktop_entry(
    paths: &Paths,
    app: &AppRecord,
    launcher: &Path,
    icon: Option<&str>,
) -> (DesktopFile, exec::DesktopExec) {
    let template = std::fs::read_to_string(paths.app_meta_dir(&app.id).join(TEMPLATE)).ok();
    let fallback = || {
        // Name is set below, where values are sanitized.
        DesktopFile::parse("[Desktop Entry]\nType=Application\nExec=AppRun\nCategories=Utility;\n")
    };
    let mut entry = template
        .map(|text| {
            let mut parsed = DesktopFile::parse(&text);
            parsed.sanitize_for_glib();
            parsed.ensure_main_group_first();
            parsed
        })
        .filter(valid_desktop_template)
        .unwrap_or_else(fallback);
    entry.set(MAIN_GROUP, "Type", "Application");
    let launch = &app.settings.launch;
    let main = exec::DesktopExec::new(entry.main("Exec").unwrap_or("AppRun"), launch);
    entry.set(MAIN_GROUP, "Exec", &main.render(launcher));
    for group in entry
        .groups()
        .into_iter()
        .filter(|group| group != MAIN_GROUP)
    {
        if let Some(exec) = entry.get(&group, "Exec").map(str::to_owned) {
            entry.set(&group, "Exec", &rewrite_exec(&exec, launcher, launch));
        }
    }
    entry.remove(MAIN_GROUP, "TryExec");
    // GIO would start it over D-Bus and skip Exec; AppImages own no such service.
    entry.remove(MAIN_GROUP, "DBusActivatable");
    set_desktop_name(&mut entry, app);
    entry.set(
        MAIN_GROUP,
        "Icon",
        icon.unwrap_or("application-x-executable"),
    );
    if !app.settings.integration.mime_handlers {
        entry.remove(MAIN_GROUP, "MimeType");
    }
    entry.set(
        MAIN_GROUP,
        "X-AppImage-Version",
        app.version.as_deref().unwrap_or(""),
    );
    entry.set(MAIN_GROUP, "X-Oxilift-AppId", &app.id);
    (entry, main)
}

fn set_desktop_name(entry: &mut DesktopFile, app: &AppRecord) {
    let custom = app.settings.menu_name.is_some();
    // Only a packaged Name is already a desktop-file value. AppStream and
    // filename fallbacks are plain text, so they need escaping.
    let packaged = entry.main("Name").is_some_and(|name| !value_is_blank(name));
    if custom {
        entry.remove(MAIN_GROUP, "Name");
    } else {
        entry.remove_blank_name_translations();
    }
    let name = app.menu_name();
    if custom || !packaged {
        let name = name.replace('\0', " ");
        let keyfile = glib::KeyFile::new();
        keyfile.set_string(MAIN_GROUP, "Name", &name);
        let encoded = keyfile
            .value(MAIN_GROUP, "Name")
            .map_or(name, |value| value.replace('\t', r"\t"));
        entry.set(MAIN_GROUP, "Name", &encoded);
    } else {
        entry.set(MAIN_GROUP, "Name", name);
    }
}

fn valid_desktop_template(parsed: &DesktopFile) -> bool {
    let text = parsed.to_string();
    if text.contains('\0') {
        return false;
    }
    let keyfile = glib::KeyFile::new();
    keyfile
        .load_from_data(&text, glib::KeyFileFlags::NONE)
        .is_ok()
        && keyfile.start_group().as_deref() == Some(MAIN_GROUP)
}

/// Build the same command even for installations with menu integration disabled.
pub(crate) fn managed_entry(paths: &Paths, app: &AppRecord) -> (DesktopFile, exec::DesktopExec) {
    let icon = (app.settings.integration.icon && !icon_files(paths, &app.id).is_empty())
        .then(|| icon_name(&app.id));
    desktop_entry(paths, app, &paths.launcher(&app.id), icon.as_deref())
}

fn icon_name(id: &str) -> String {
    format!("oxilift-{id}")
}

fn install_icon(
    paths: &Paths,
    id: &str,
    changed: &mut impl FnMut(&Path),
) -> io::Result<Option<String>> {
    let Some(src) = icon_path(paths, id) else {
        return Ok(None);
    };
    let bytes = std::fs::read(&src)?;
    let Some(icon) = Icon::from_bytes(bytes) else {
        return Ok(None);
    };
    remove_icons(paths, id, changed)?;
    let dir = match icon.format {
        IconFormat::Svg => "scalable".to_owned(),
        IconFormat::Png => {
            let size = nearest_standard_size(icon.size.unwrap_or(256));
            format!("{size}x{size}")
        }
    };
    let name = icon_name(id);
    let dest = paths
        .hicolor_dir()
        .join(dir)
        .join("apps")
        .join(format!("{name}.{}", icon.extension()));
    fsutil::write_atomic(&dest, &icon.bytes)?;
    changed(&dest);
    Ok(Some(name))
}

fn nearest_standard_size(size: u32) -> u32 {
    STANDARD_SIZES
        .iter()
        .copied()
        .min_by_key(|s| s.abs_diff(size))
        .unwrap_or(256)
}

fn icon_files(paths: &Paths, id: &str) -> Vec<PathBuf> {
    let name = icon_name(id);
    let Ok(dirs) = std::fs::read_dir(paths.hicolor_dir()) else {
        return Vec::new();
    };
    dirs.flatten()
        .flat_map(|d| ["png", "svg"].map(|ext| d.path().join("apps").join(format!("{name}.{ext}"))))
        .filter(|p| p.symlink_metadata().is_ok())
        .collect()
}

fn remove_icons(paths: &Paths, id: &str, changed: &mut impl FnMut(&Path)) -> io::Result<()> {
    icon_files(paths, id)
        .iter()
        .try_for_each(|p| remove_artifact(p, changed))
}

fn remove_artifact(path: &Path, changed: &mut impl FnMut(&Path)) -> io::Result<()> {
    match std::fs::remove_file(path) {
        Ok(()) => {
            changed(path);
            Ok(())
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

pub(crate) fn points_to(link: &Path, target: &Path) -> bool {
    std::fs::read_link(link).is_ok_and(|t| t == target)
}

pub(crate) fn remove_obsolete_command(
    paths: &Paths,
    previous: Option<&AppRecord>,
    current: &AppRecord,
) -> io::Result<()> {
    let Some(previous) = previous.filter(|app| app.settings.integration.add_to_path) else {
        return Ok(());
    };
    let name = previous.command_name();
    let link = paths.bin_dir.join(&name);
    if name != current.command_name() && points_to(&link, &paths.launcher(&previous.id)) {
        fsutil::remove_file(&link)?;
    }
    Ok(())
}

fn link_command(launcher: &Path, link: &Path) -> io::Result<()> {
    if link.symlink_metadata().is_ok() && !points_to(link, launcher) {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            format!("{} already exists and is not Oxilift's", link.display()),
        ));
    }
    fsutil::symlink_atomic(launcher, link)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::LaunchOptions;
    use exec::quote_arg;

    #[test]
    fn cache_refresh_marks_the_icon_theme_changed() {
        let root = tempfile::tempdir().unwrap();
        let paths = Paths::under(root.path());
        let hicolor = paths.hicolor_dir();
        std::fs::create_dir_all(&hicolor).unwrap();
        let past = std::time::SystemTime::now() - std::time::Duration::from_secs(3600);
        std::fs::File::open(&hicolor)
            .unwrap()
            .set_modified(past)
            .unwrap();
        refresh_caches(&paths);
        assert!(hicolor.metadata().unwrap().modified().unwrap() > past);
    }

    #[test]
    fn exec_rewrite_preserves_env_assignments_and_then_overrides_them() {
        let launcher = Path::new("/test/launcher");
        let launch = LaunchOptions {
            env: [("FOO".into(), "override".into())].into(),
            ..LaunchOptions::default()
        };
        assert_eq!(
            rewrite_exec(r#"env "FOO=a b" BAR=1 /usr/bin/demo %U"#, launcher, &launch),
            r#"env "FOO=a b" BAR=1 FOO=override /test/launcher %U"#
        );
        assert_eq!(
            rewrite_exec(
                "/usr/bin/env -u FOO -- BAR=1 demo %F",
                launcher,
                &LaunchOptions::default()
            ),
            "env -u FOO BAR=1 /test/launcher %F"
        );
        assert_eq!(
            rewrite_exec(
                r#"/usr/bin/env -uFOO "APP.SETTING=1" /original %F"#,
                launcher,
                &LaunchOptions::default()
            ),
            "env -u FOO APP.SETTING=1 /test/launcher %F"
        );
        assert_eq!(
            rewrite_exec(
                "env -- - FIXTURE=1 /bin/echo marker",
                launcher,
                &LaunchOptions::default()
            ),
            "env -i FIXTURE=1 /test/launcher marker"
        );
    }

    #[test]
    fn unsupported_env_options_cannot_select_another_program() {
        let path = Path::new("/test/launcher");
        let exec = rewrite_exec(
            "env --split-string=AppRun original",
            path,
            &LaunchOptions::default(),
        );
        assert_eq!(exec, "/test/launcher");
    }

    #[test]
    fn env_receives_equals_in_the_launcher_path_as_an_argument() {
        let path = Path::new("/test/a=b/image");
        let exec = rewrite_exec(
            "env MODE=1 AppRun --profile",
            path,
            &LaunchOptions::default(),
        );
        assert!(exec.starts_with("env MODE=1 /bin/sh -c "));
        assert!(exec.ends_with(" /test/a=b/image --profile"));
    }

    #[test]
    fn exec_rewrite_passes_percent_paths_as_arguments() {
        let exec = rewrite_exec(
            "oxilift %F",
            Path::new("/test/50% off/oxilift"),
            &LaunchOptions::default(),
        );
        assert!(exec.starts_with("/bin/sh -c "));
        assert!(exec.ends_with(r#""/test/50%% off/oxilift" %F"#));
    }

    #[test]
    fn exec_rewrite_keeps_field_codes_and_quotes() {
        let launcher = Path::new("/home/u/.local/share/oxilift/bin/md.obsidian");
        let none = LaunchOptions::default();
        assert_eq!(
            rewrite_exec("AppRun --no-sandbox %U", launcher, &none),
            "/home/u/.local/share/oxilift/bin/md.obsidian --no-sandbox %U"
        );
        assert_eq!(
            rewrite_exec("\"/opt/my app/run\" %F", launcher, &none),
            "/home/u/.local/share/oxilift/bin/md.obsidian %F"
        );
        let opts = LaunchOptions {
            args: vec!["--ozone-platform=wayland".into(), "two words".into()],
            env: vec![("GDK_SCALE".into(), "2".into())],
        };
        assert_eq!(
            rewrite_exec("obsidian %U", launcher, &opts),
            "env GDK_SCALE=2 /home/u/.local/share/oxilift/bin/md.obsidian --ozone-platform=wayland \"two words\" %U"
        );
    }

    #[test]
    fn quoting_escapes_for_both_levels() {
        assert_eq!(quote_arg("a$b"), "\"a\\\\$b\"");
        assert_eq!(quote_arg("100%"), "100%%");
        assert_eq!(quote_arg(""), "\"\"");
    }

    #[test]
    fn standard_icon_sizes() {
        assert_eq!(nearest_standard_size(48), 48);
        assert_eq!(nearest_standard_size(500), 512);
        assert_eq!(nearest_standard_size(1), 16);
    }
}
