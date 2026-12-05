//! Desktop integration: menu entry, icon, MIME handlers, PATH link.
//!
//! [`apply`] converges the desktop to an app's [`Integration`] switches; it
//! is idempotent, so callers just call it after any change. Menu entries run
//! the app through its stable launcher link (see [`Paths::launcher`]), so an
//! update or rollback never has to touch them.

use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::appimage::{Icon, IconFormat};
use crate::desktop_entry::{DesktopFile, MAIN_GROUP};
use crate::fsutil;
use crate::library::{AppRecord, LaunchOptions};
use crate::paths::Paths;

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
    if let Some(d) = desktop {
        fsutil::write_atomic(&dir.join(TEMPLATE), d.to_string().as_bytes())?;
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
        let entry = desktop_entry(paths, app, &launcher, icon_name.as_deref());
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
) -> DesktopFile {
    let template = std::fs::read_to_string(paths.app_meta_dir(&app.id).join(TEMPLATE)).ok();
    let mut entry = match template {
        Some(text) => DesktopFile::parse(&text),
        // Name is set below, where values are sanitized.
        None => DesktopFile::parse(
            "[Desktop Entry]\nType=Application\nExec=AppRun\nCategories=Utility;\n",
        ),
    };
    let launch = &app.settings.launch;
    for group in entry.groups() {
        if let Some(exec) = entry.get(&group, "Exec").map(str::to_owned) {
            entry.set(&group, "Exec", &rewrite_exec(&exec, launcher, launch));
        }
    }
    entry.remove(MAIN_GROUP, "TryExec");
    // GIO would start it over D-Bus and skip Exec; AppImages own no such service.
    entry.remove(MAIN_GROUP, "DBusActivatable");
    if app.settings.menu_name.is_some() {
        // A custom name takes precedence in every desktop language.
        entry.remove(MAIN_GROUP, "Name");
    }
    entry.set(MAIN_GROUP, "Name", app.menu_name());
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
    entry
}

/// Replaces the program of an `Exec` line with the launcher, adding launch
/// options and keeping the original arguments and field codes.
pub fn rewrite_exec(exec: &str, launcher: &Path, launch: &LaunchOptions) -> String {
    let exec = exec.trim_start();
    let (program, rest) = split_arg(exec);
    let (env, rest) = if matches!(
        program.trim_matches('"'),
        "env" | "/usr/bin/env" | "/bin/env"
    ) {
        let command = after_env_options(rest);
        let prefix = exec[..exec.len() - command.len()].trim_end();
        (Some(prefix), split_arg(command).1)
    } else {
        (None, rest)
    };
    let mut parts = Vec::new();
    if let Some(prefix) = env {
        parts.push(prefix.to_owned());
    }
    if !launch.env.is_empty() {
        if env.is_none() {
            parts.push("env".to_owned());
        }
        parts.extend(
            launch
                .env
                .iter()
                .map(|(k, v)| quote_arg(&format!("{k}={v}"))),
        );
    }
    let launcher = launcher.to_string_lossy();
    if launcher.contains('%') {
        // GIO probes the executable before expanding field codes. Put the
        // path in an argument and forward it without shell interpolation.
        parts.extend([
            "/bin/sh".into(),
            "-c".into(),
            quote_arg(r#"exec "$0" "$@""#),
        ]);
    }
    parts.push(quote_arg(&launcher));
    parts.extend(launch.args.iter().map(|a| quote_arg(a)));
    if !rest.is_empty() {
        parts.push(rest.to_owned());
    }
    parts.join(" ")
}

fn split_arg(exec: &str) -> (&str, &str) {
    let end = if let Some(quoted) = exec.strip_prefix('"') {
        let mut escaped = false;
        quoted
            .char_indices()
            .find(|&(_, c)| {
                let close = c == '"' && !escaped;
                escaped = c == '\\' && !escaped;
                close
            })
            .map_or(exec.len(), |(i, _)| i + 2)
    } else {
        exec.find(char::is_whitespace).unwrap_or(exec.len())
    };
    (&exec[..end], exec[end..].trim_start())
}

fn after_env_options(args: &str) -> &str {
    let mut args = skip_env_flags(args);
    loop {
        let (arg, rest) = split_arg(args);
        if !arg.contains('=') {
            return args;
        }
        args = rest;
    }
}

fn skip_env_flags(mut args: &str) -> &str {
    loop {
        let (arg, rest) = split_arg(args);
        let arg = arg.trim_matches('"');
        args = match arg {
            "--" => {
                return match split_arg(rest) {
                    ("-" | "\"-\"", after_dash) => after_dash,
                    _ => rest,
                };
            }
            "-" => return rest,
            "-i" | "--ignore-environment" => rest,
            "-u" | "--unset" | "-C" | "--chdir" => split_arg(rest).1,
            _ if ["-u", "-C", "--unset=", "--chdir="]
                .iter()
                .any(|option| arg.starts_with(option)) =>
            {
                rest
            }
            _ => return args,
        };
    }
}

/// Quotes per the Desktop Entry spec, then escapes for the string level.
fn quote_arg(arg: &str) -> String {
    const RESERVED: &[char] = &[
        ' ', '\t', '\n', '\r', '"', '\'', '\\', '>', '<', '~', '|', '&', ';', '$', '*', '?', '#',
        '(', ')', '`',
    ];
    let arg = arg.replace('%', "%%");
    let quoted = if arg.contains(RESERVED) || arg.is_empty() {
        let mut s = String::from("\"");
        for c in arg.chars() {
            if matches!(c, '"' | '`' | '$' | '\\') {
                s.push('\\');
            }
            s.push(c);
        }
        s.push('"');
        s
    } else {
        arg
    };
    quoted
        .replace('\\', "\\\\")
        .replace('\n', "\\n")
        .replace('\r', "\\r")
        .replace('\t', "\\t")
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
            "/usr/bin/env -u FOO -- BAR=1 /test/launcher %F"
        );
        assert_eq!(
            rewrite_exec(
                r#"/usr/bin/env -uFOO "APP.SETTING=1" /original %F"#,
                launcher,
                &LaunchOptions::default()
            ),
            r#"/usr/bin/env -uFOO "APP.SETTING=1" /test/launcher %F"#
        );
        assert_eq!(
            rewrite_exec(
                "env -- - FIXTURE=1 /bin/echo marker",
                launcher,
                &LaunchOptions::default()
            ),
            "env -- - FIXTURE=1 /test/launcher marker"
        );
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
