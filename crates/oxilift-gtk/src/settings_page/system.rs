//! Advanced & diagnostics: the system check, the exported report, and
//! registering Oxilift as the handler for AppImage files.

use std::path::{Path, PathBuf};

use adw::prelude::*;
use gio_unix::DesktopAppInfo;
use gtk::{gio, glib};
use oxilift_core::host::Host;
use oxilift_core::updates::Source;

use super::controls::Row;
use super::sections::Ctx;
use super::SettingsAction;
use crate::backend::{blocking, lock};
use crate::i18n::{fill, gettext};

const APPIMAGE_TYPES: [&str; 2] = ["application/vnd.appimage", "application/x-iso9660-appimage"];
/// Oxilift's desktop entry (`APP_ID` + `.desktop`).
const DESKTOP_ID: &str = "io.github.lucenx9.Oxilift.desktop";
const INTEGRATED_DESKTOP_ID: &str = "oxilift-io.github.lucenx9.Oxilift.desktop";
const DESKTOP_IDS: [&str; 2] = [DESKTOP_ID, INTEGRATED_DESKTOP_ID];

/// Makes Oxilift the default app for AppImage files, or stops being it,
/// and checks the system took it. A failed change puts the user's lists
/// back as they were. Blocking (reads the installed desktop entries,
/// writes `mimeapps.list`): call it on a worker.
pub(super) fn set_file_handler(on: bool) -> Result<(), String> {
    let handlers = installed_handlers();
    let config_lists = mimeapps_lists(&glib::user_config_dir());
    if !on {
        return stop_handling(&handlers, config_lists, legacy_lists());
    }
    let Some(ours) = handlers.first() else {
        return Err(gettext(
            "Oxilift isn’t installed with a desktop entry, so the system can’t open AppImages with it",
        ));
    };
    let before = snapshots(config_lists)?;
    make_default(ours).map_err(|why| restore_error(&before, why))
}

fn snapshots(files: Vec<PathBuf>) -> Result<Vec<Snapshot>, String> {
    files
        .into_iter()
        .map(Snapshot::take)
        .collect::<std::io::Result<_>>()
        .map_err(|e| e.to_string())
}

fn installed_handlers() -> Vec<DesktopAppInfo> {
    let dirs: Vec<_> = std::iter::once(glib::user_data_dir())
        .chain(glib::system_data_dirs())
        .collect();
    let appdir = std::env::var_os("APPDIR").map(PathBuf::from);
    DESKTOP_IDS
        .iter()
        .filter_map(|id| find_host_handler(id, &dirs, appdir.as_deref()))
        .collect()
}

fn find_host_handler(id: &str, dirs: &[PathBuf], appdir: Option<&Path>) -> Option<DesktopAppInfo> {
    let resolved_mount = appdir.and_then(|path| path.canonicalize().ok());
    dirs.iter().find_map(|dir| {
        let file = dir.join("applications").join(id);
        let resolved = file.canonicalize().ok()?;
        if appdir.is_some_and(|mount| file.starts_with(mount))
            || resolved_mount
                .as_ref()
                .is_some_and(|mount| resolved.starts_with(mount))
        {
            return None;
        }
        DesktopAppInfo::from_filename(file)
    })
}

/// A list's bytes; `None` if it doesn't exist.
fn read_list(file: &Path) -> std::io::Result<Option<Vec<u8>>> {
    match std::fs::read(file) {
        Ok(text) => Ok(Some(text)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

/// A MIME list as it was: its bytes, and where it pointed if it was a
/// symlink (GIO replaces a link it writes through with a file).
struct Snapshot {
    file: PathBuf,
    text: Option<Vec<u8>>,
    link: Option<PathBuf>,
}

impl Snapshot {
    fn take(file: PathBuf) -> std::io::Result<Self> {
        Ok(Self {
            text: read_list(&file)?,
            link: std::fs::read_link(&file).ok(),
            file,
        })
    }

    fn strip_associations(&self) -> std::io::Result<()> {
        // A preceding list may also be this list's symlink target.
        let Some(bytes) = read_list(&self.file)? else {
            return Ok(());
        };
        let text = std::str::from_utf8(&bytes).map_err(std::io::Error::other)?;
        let kept = without_default(text);
        if kept != text {
            oxilift_core::fsutil::write_atomic(&self.file, kept.as_bytes())?;
        }
        Ok(())
    }

    /// Puts the list back if it changed: the link if it was one (its
    /// target is untouched), else the bytes, or no file if there was none.
    fn restore(&self) -> std::io::Result<()> {
        let now_link = std::fs::read_link(&self.file).ok();
        if now_link == self.link && read_list(&self.file)? == self.text {
            return Ok(());
        }
        match (&self.link, &self.text) {
            (Some(target), _) => oxilift_core::fsutil::symlink_atomic(target, &self.file),
            (None, Some(text)) => oxilift_core::fsutil::write_atomic(&self.file, text),
            (None, None) => oxilift_core::fsutil::remove_file(&self.file),
        }
    }
}

fn restore_error(lists: &[Snapshot], why: String) -> String {
    // Try every list even if restoring one fails.
    let mut result = Ok(());
    for list in lists {
        result = result.and(list.restore());
    }
    match result {
        Ok(()) => why,
        Err(e) => format!("{why} ({e})"),
    }
}

/// Whether Oxilift opens either AppImage type. A partial default still
/// needs an active switch so the user can turn it off. Blocking.
pub(super) fn is_file_handler() -> bool {
    let handlers = installed_handlers();
    APPIMAGE_TYPES.iter().any(|t| is_default(t, &handlers))
}

fn is_default(mime: &str, handlers: &[DesktopAppInfo]) -> bool {
    let Some(id) = gio::AppInfo::default_for_type(mime, false).and_then(|a| a.id()) else {
        return false;
    };
    handlers
        .iter()
        .any(|handler| handler.id().as_ref() == Some(&id))
}

fn make_default(ours: &DesktopAppInfo) -> Result<(), String> {
    APPIMAGE_TYPES
        .iter()
        .try_for_each(|t| ours.set_as_default_for_type(t))
        .map_err(|e| e.to_string())?;
    // A desktop's own list (e.g. gnome-mimeapps.list) wins over the one
    // GIO writes.
    if APPIMAGE_TYPES
        .iter()
        .all(|t| is_default(t, std::slice::from_ref(ours)))
    {
        Ok(())
    } else {
        Err(gettext(
            "Another app is set to open AppImage files in this desktop’s settings",
        ))
    }
}

/// Takes Oxilift out of every user list's defaults and added associations
/// for AppImages, then has GIO mark it as not handling them (its desktop
/// entry still declares the types). Other choices are left as they are.
fn stop_handling(
    handlers: &[DesktopAppInfo],
    config: Vec<PathBuf>,
    legacy: Vec<PathBuf>,
) -> Result<(), String> {
    let mut before = snapshots(config)?;
    // GIO ignores unreadable legacy lists. Leave them available for the same fallback.
    before.extend(legacy.into_iter().filter_map(|file| {
        let snapshot = Snapshot::take(file).ok()?;
        std::str::from_utf8(snapshot.text.as_deref()?).ok()?;
        Some(snapshot)
    }));

    let change = || {
        before
            .iter()
            .try_for_each(Snapshot::strip_associations)
            .map_err(|e| e.to_string())?;
        for ours in handlers {
            APPIMAGE_TYPES
                .iter()
                .try_for_each(|t| ours.remove_supports_type(t))
                .map_err(|e| e.to_string())?;
        }
        if APPIMAGE_TYPES.iter().any(|t| is_default(t, handlers)) {
            Err(gettext(
                "A system setting still opens AppImage files with Oxilift",
            ))
        } else {
            Ok(())
        }
    };
    change().map_err(|why| restore_error(&before, why))
}

/// The generic and desktop-specific MIME lists in a user directory.
fn mimeapps_lists(dir: &Path) -> Vec<PathBuf> {
    let desktops = std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default();
    std::iter::once("mimeapps.list".to_owned())
        .chain(
            desktops
                .split(':')
                .filter(|d| !d.is_empty() && !d.contains('/'))
                .map(|d| format!("{}-mimeapps.list", d.to_ascii_lowercase())),
        )
        .map(|name| dir.join(name))
        .collect()
}

fn legacy_lists() -> Vec<PathBuf> {
    let legacy = glib::user_data_dir().join("applications");
    let mut files = mimeapps_lists(&legacy);
    files.push(legacy.join("defaults.list"));
    files
}

/// `mimeapps.list` with Oxilift dropped from the AppImage types' defaults
/// and added associations.
fn without_default(text: &str) -> String {
    let mut defaults = false;
    let mut out = String::with_capacity(text.len());
    for line in text.split_inclusive('\n') {
        let trimmed = line.trim();
        if trimmed.starts_with('[') {
            defaults = matches!(trimmed, "[Default Applications]" | "[Added Associations]");
        }
        let kept = if defaults {
            default_without(line)
        } else {
            Some(line.to_owned())
        };
        if let Some(kept) = kept {
            out.push_str(&kept);
        }
    }
    out
}

/// An association line without Oxilift for the AppImage types
/// (`None` when nothing is left); other lines as they are.
fn default_without(line: &str) -> Option<String> {
    let content = line.trim_end_matches(['\r', '\n']);
    let ending = &line[content.len()..];
    let Some((key, apps)) = content
        .split_once('=')
        .filter(|(key, _)| APPIMAGE_TYPES.contains(&key.trim()))
    else {
        return Some(line.to_owned());
    };
    let ids = apps.split(';');
    let ours = |id: &str| DESKTOP_IDS.contains(&id.trim());
    if !ids.clone().any(ours) {
        return Some(line.to_owned());
    }
    let rest: Vec<_> = ids.filter(|id| !ours(id)).collect();
    rest.iter()
        .any(|id| !id.trim().is_empty())
        .then(|| format!("{key}={}{ending}", rest.join(";")))
}

/// What the system offers AppImages, for the check row and the report.
#[derive(Debug, Clone)]
struct System {
    fuse: String,
    glibc: Option<(u32, u32)>,
    portal: bool,
}

impl System {
    fn summary(&self) -> String {
        let glibc = self.glibc.map_or_else(
            || gettext("glibc unknown"),
            |(a, b)| format!("glibc {a}.{b}"),
        );
        let portal = if self.portal {
            gettext("portal available")
        } else {
            gettext("no desktop portal")
        };
        format!("{} · {glibc} · {portal}", self.fuse)
    }
}

/// FUSE as AppImages need it: `fusermount3`/`fusermount` to mount, and
/// libfuse 2 for older runtimes.
fn fuse() -> String {
    let in_path = |name: &str| {
        std::env::var_os("PATH")
            .is_some_and(|p| std::env::split_paths(&p).any(|d| d.join(name).exists()))
    };
    let libfuse2 = [
        "/usr/lib/x86_64-linux-gnu",
        "/usr/lib/aarch64-linux-gnu",
        "/usr/lib64",
        "/usr/lib",
        "/lib/x86_64-linux-gnu",
    ]
    .iter()
    .any(|d| Path::new(d).join("libfuse.so.2").exists());
    let mount = if in_path("fusermount3") {
        "FUSE 3"
    } else if in_path("fusermount") {
        "FUSE 2"
    } else {
        return gettext("no FUSE");
    };
    if libfuse2 {
        format!("{mount} + libfuse2")
    } else {
        mount.to_owned()
    }
}

async fn portal() -> bool {
    const PORTAL: &str = "org.freedesktop.portal.Desktop";
    let Ok(bus) = gio::bus_get_future(gio::BusType::Session).await else {
        return false;
    };
    let lookup = |method, parameters: Option<&glib::Variant>| {
        bus.call_future(
            Some("org.freedesktop.DBus"),
            "/org/freedesktop/DBus",
            "org.freedesktop.DBus",
            method,
            parameters,
            None,
            gio::DBusCallFlags::NONE,
            1000,
        )
    };
    let active = lookup("NameHasOwner", Some(&(PORTAL,).to_variant()))
        .await
        .ok()
        .and_then(|v| v.get::<(bool,)>())
        .is_some_and(|(owned,)| owned);
    active
        || lookup("ListActivatableNames", None)
            .await
            .ok()
            .and_then(|v| v.get::<(Vec<String>,)>())
            .is_some_and(|(names,)| names.iter().any(|name| name == PORTAL))
}

async fn system() -> System {
    let (fuse, glibc) = blocking(|| (fuse(), Host::current().glibc))
        .await
        .unwrap_or_else(|_| (gettext("FUSE unknown"), None));
    System {
        fuse,
        glibc,
        portal: portal().await,
    }
}

/// "GTK 4.14 · libadwaita 1.5 · Wayland · GNOME"
pub(super) fn toolkit_line() -> String {
    let display = gtk::gdk::Display::default()
        .map(|d| {
            if d.type_().name().contains("Wayland") {
                "Wayland"
            } else {
                "X11"
            }
        })
        .unwrap_or("—");
    let mut line = format!(
        "GTK {}.{} · libadwaita {}.{} · {display}",
        gtk::major_version(),
        gtk::minor_version(),
        adw::major_version(),
        adw::minor_version()
    );
    if let Ok(desktop) = std::env::var("XDG_CURRENT_DESKTOP") {
        if let Some(first) = desktop.split(':').next().filter(|d| !d.is_empty()) {
            line.push_str(" · ");
            line.push_str(first);
        }
    }
    line
}

pub(super) fn check_row(ctx: &std::rc::Rc<Ctx>) -> (String, gtk::Box) {
    let title = gettext("System check");
    let export = gtk::Button::with_label(&gettext("Export report…"));
    export.add_css_class("ox-select");
    let checking = gettext("Checking…");
    let (row, desc) = Row::described(&title, &checking).build(&export);
    if let Some(desc) = desc {
        let weak = desc.downgrade();
        glib::spawn_future_local(async move {
            let s = system().await;
            if let Some(d) = weak.upgrade() {
                d.set_text(&s.summary());
            }
        });
    }
    let c = ctx.clone();
    export.connect_clicked(move |b| {
        let dialog = gtk::FileDialog::builder()
            .title(gettext("Export report"))
            .modal(true)
            .initial_name("oxilift-report.txt")
            .build();
        let c = c.clone();
        let parent = b.root().and_downcast::<gtk::Window>();
        dialog.save(parent.as_ref(), gio::Cancellable::NONE, move |r| {
            if let Some(path) = r.ok().and_then(|f| f.path()) {
                glib::spawn_future_local(export_report(c, path));
            }
        });
    });
    (title, row)
}

/// Keep only a recognized source type and its validated repository or URL
/// origin. Tags, asset patterns and URL paths can contain credentials.
fn redact_source(source: &str) -> String {
    if let Some(url) = source.strip_prefix("zsync|") {
        return format!("zsync|{}", url_origin(url));
    }
    let kind = source.split('|').next().unwrap_or_default();
    match Source::parse(source) {
        Ok(Source::GithubReleases { owner, repo, .. })
        | Ok(Source::GithubDirect { owner, repo, .. })
        | Ok(Source::GithubAsset { owner, repo, .. })
        | Ok(Source::Codeberg { owner, repo, .. }) => {
            format!("{kind}|{owner}|{repo} (release fields hidden)")
        }
        Ok(Source::GitLab { project, .. }) => {
            format!("gitlab|{project} (release fields hidden)")
        }
        Ok(Source::Https { url, .. }) => format!("https|{}", url_origin(url.as_str())),
        _ => url_origin(source),
    }
}

fn url_origin(text: &str) -> String {
    match reqwest::Url::parse(text) {
        Ok(url) if matches!(url.scheme(), "http" | "https") => {
            format!(
                "{} (URL details hidden)",
                url.origin().ascii_serialization()
            )
        }
        _ => "(unreadable, hidden)".to_owned(),
    }
}

/// Writes a plain-text report for bug reports. The GitHub token and URL
/// parts that may be credentials are left out.
async fn export_report(ctx: std::rc::Rc<Ctx>, path: PathBuf) {
    let system = system().await;
    let mut config = ctx.backend.config.borrow().clone();
    if config.updates.github_token.is_some() {
        config.updates.github_token = Some("(set, not shown)".into());
    }
    let header = format!(
        "Oxilift {}\n{}\n{}\nArchitecture: {}\n",
        env!("CARGO_PKG_VERSION"),
        toolkit_line(),
        system.summary(),
        Host::current().arch,
    );
    let library = ctx.backend.library.clone();
    let written = blocking(move || -> std::io::Result<()> {
        let apps: String = lock(&library)
            .apps()
            .iter()
            .map(|a| {
                let version = a.version.as_deref().unwrap_or("?");
                let source = a
                    .update_source()
                    .map_or_else(|| "none".into(), redact_source);
                format!("  {} {version} (update source: {source})\n", a.id)
            })
            .collect();
        let config = toml::to_string_pretty(&config).unwrap_or_default();
        let text = format!("{header}\nApps:\n{apps}\nSettings:\n{config}");
        std::fs::write(&path, text)
    })
    .await;
    let message = match written {
        Ok(Ok(())) => gettext("Report saved"),
        Ok(Err(e)) => fill("Couldn’t save the report: {}", &[&e.to_string()]),
        Err(e) => fill("Couldn’t save the report: {}", &[&format!("{e:#}")]),
    };
    (ctx.emit)(SettingsAction::Toast(message));
}

#[cfg(test)]
mod tests {
    use super::{
        find_host_handler, redact_source, stop_handling, without_default, Snapshot, DESKTOP_IDS,
    };

    #[test]
    fn file_handler_uses_only_desktop_files_that_outlive_the_bundle() {
        let env = tempfile::tempdir().unwrap();
        let mount = env.path().join("appdir");
        let bundled_data = mount.join("usr/share");
        let host_data = env.path().join("host");
        let dirs = [bundled_data.clone(), host_data.clone()];
        for dir in &dirs {
            std::fs::create_dir_all(dir.join("applications")).unwrap();
        }
        let desktop = b"[Desktop Entry]\nType=Application\nName=Oxilift\nExec=/bin/true %F\n";
        for id in DESKTOP_IDS {
            std::fs::write(bundled_data.join("applications").join(id), desktop).unwrap();
            assert!(find_host_handler(id, &dirs, Some(&mount)).is_none());
            let installed = host_data.join("applications").join(id);
            std::fs::write(&installed, desktop).unwrap();
            let handler = find_host_handler(id, &dirs, Some(&mount)).unwrap();
            assert_eq!(handler.filename(), Some(installed));
        }
    }

    #[test]
    fn handler_rollback_preserves_the_original_link_target() {
        let dir = tempfile::tempdir().unwrap();
        let list = dir.path().join("mimeapps.list");
        let target = list.with_extension("oxilift-link");
        let relative = target.file_name().unwrap();
        std::fs::write(&target, b"previous defaults").unwrap();
        std::os::unix::fs::symlink(relative, &list).unwrap();
        let snapshot = Snapshot::take(list.clone()).unwrap();

        oxilift_core::fsutil::write_atomic(&list, b"new defaults").unwrap();
        snapshot.restore().unwrap();

        assert_eq!(
            std::fs::read_link(&list).unwrap(),
            std::path::Path::new(relative)
        );
        assert_eq!(std::fs::read(&list).unwrap(), b"previous defaults");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 2);
    }

    #[test]
    fn failed_handler_opt_out_preserves_the_other_defaults() {
        for unreadable in [true, false] {
            let dir = tempfile::tempdir().unwrap();
            let generic = dir.path().join("mimeapps.list");
            let desktop = dir.path().join("gnome-mimeapps.list");
            let original = "[Default Applications]\napplication/vnd.appimage=io.github.lucenx9.Oxilift.desktop;other.desktop;\n";
            std::fs::write(&generic, original).unwrap();
            if unreadable {
                std::fs::create_dir(&desktop).unwrap();
            } else {
                std::fs::write(&desktop, [0xff]).unwrap();
            }

            assert!(stop_handling(&[], vec![generic.clone(), desktop], vec![]).is_err());

            assert_eq!(std::fs::read_to_string(generic).unwrap(), original);
        }
    }

    #[test]
    fn handler_opt_out_keeps_a_legacy_link_to_the_config_list() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("mimeapps.list");
        let legacy = dir.path().join("defaults.list");
        std::fs::write(
            &config,
            "[Default Applications]\napplication/vnd.appimage=io.github.lucenx9.Oxilift.desktop;other.desktop;\n",
        )
        .unwrap();
        std::os::unix::fs::symlink(&config, &legacy).unwrap();

        stop_handling(&[], vec![config.clone()], vec![legacy.clone()]).unwrap();

        assert_eq!(std::fs::read_link(legacy).unwrap(), config);
        assert_eq!(
            std::fs::read_to_string(config).unwrap(),
            "[Default Applications]\napplication/vnd.appimage=other.desktop;\n"
        );
    }

    #[test]
    fn turning_off_the_handler_keeps_other_choices() {
        assert_eq!(super::DESKTOP_ID, format!("{}.desktop", crate::APP_ID));
        let list = "[Default Applications]\n\
            application/vnd.appimage=io.github.lucenx9.Oxilift.desktop;other.desktop;\n\
            application/x-iso9660-appimage=io.github.lucenx9.Oxilift.desktop;\n\
            text/plain=io.github.lucenx9.Oxilift.desktop;\n\
            [Added Associations]\n\
            application/vnd.appimage=io.github.lucenx9.Oxilift.desktop;\n";
        assert_eq!(
            without_default(list),
            "[Default Applications]\n\
            application/vnd.appimage=other.desktop;\n\
            text/plain=io.github.lucenx9.Oxilift.desktop;\n\
            [Added Associations]\n"
        );
    }

    #[test]
    fn turning_off_the_handler_preserves_unrelated_lines_and_newlines() {
        let list = concat!(
            "[Default Applications]\r\n",
            "  # App defaults defined by the user\r\n",
            "application/vnd.appimage=alternative.desktop\r\n",
            "application/x-iso9660-appimage=io.github.lucenx9.Oxilift.desktop;another.desktop;\r\n",
            "text/plain=unrelated.desktop;",
        );
        assert_eq!(
            without_default(list),
            concat!(
                "[Default Applications]\r\n",
                "  # App defaults defined by the user\r\n",
                "application/vnd.appimage=alternative.desktop\r\n",
                "application/x-iso9660-appimage=another.desktop;\r\n",
                "text/plain=unrelated.desktop;",
            )
        );
    }

    #[test]
    fn reports_leave_out_url_credentials() {
        assert_eq!(
            redact_source("zsync|https://u:p@example.com/a.zsync?sig=secret#x"),
            "zsync|https://example.com (URL details hidden)"
        );
        for malformed in [
            "zsync|https://example.com:99999/a?token=secret",
            "zsync|updates.example/app.zsync?token=secret",
            "zsync|updates.example/app.zsync?token=id|secret",
        ] {
            assert_eq!(redact_source(malformed), "zsync|(unreadable, hidden)");
        }
        assert_eq!(
            redact_source("zsync|https://example.com/a?token=id|secret"),
            "zsync|https://example.com (URL details hidden)"
        );
        assert_eq!(
            redact_source("zsync|https://tokenprefix|rest@example.org/a"),
            "zsync|https://example.org (URL details hidden)"
        );
        assert_eq!(
            redact_source("zsync|//tokenprefix|rest@example.org/a"),
            "zsync|(unreadable, hidden)"
        );
        assert_eq!(redact_source("invalid"), "(unreadable, hidden)");
        assert_eq!(
            redact_source("https://example.com/path-secret?token=id|secret"),
            "https://example.com (URL details hidden)"
        );
        assert_eq!(
            redact_source("gh-releases-zsync|owner|repo|latest|https://host/file?sig=secret"),
            "gh-releases-zsync|owner|repo (release fields hidden)"
        );
        assert_eq!(
            redact_source("gh-releases-direct|owner|repo|https://host/file?sig=secret|App-*"),
            "gh-releases-direct|owner|repo (release fields hidden)"
        );
        assert_eq!(
            redact_source("github|invalid?owner|repo|https://host/path-secret"),
            "(unreadable, hidden)"
        );
        assert_eq!(
            redact_source("codeberg|owner|repo|pattern-secret"),
            "codeberg|owner|repo (release fields hidden)"
        );
        assert_eq!(
            redact_source("gitlab|group/nested/demo|pattern-secret"),
            "gitlab|group/nested/demo (release fields hidden)"
        );
        assert_eq!(
            redact_source(
                "https|https://example.com/a?sig=secret|https://hash.example.com/b?token=secret"
            ),
            "https|https://example.com (URL details hidden)"
        );
    }
}
