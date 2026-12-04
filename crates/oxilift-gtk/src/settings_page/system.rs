//! Advanced & diagnostics: the system check, the exported report, and
//! registering Oxilift as the handler for AppImage files.

use std::path::{Path, PathBuf};

use adw::prelude::*;
use gtk::{gio, glib};
use oxilift_core::host::Host;

use super::controls::Row;
use super::sections::Ctx;
use super::SettingsAction;
use crate::backend::{blocking, lock};
use crate::i18n::{fill, gettext};

const APPIMAGE_TYPES: [&str; 2] = ["application/vnd.appimage", "application/x-iso9660-appimage"];
/// Oxilift's desktop entry (`APP_ID` + `.desktop`).
const DESKTOP_ID: &str = "io.github.lucenx9.Oxilift.desktop";

/// Makes Oxilift the default app for AppImage files, or stops being it,
/// and checks the system took it. A failed enable puts the user's lists
/// back as they were. Blocking (reads the installed desktop entries,
/// writes `mimeapps.list`): call it on a worker.
pub(super) fn set_file_handler(on: bool) -> Result<(), String> {
    let ours = gio::AppInfo::all()
        .into_iter()
        .find(|a| a.id().as_deref() == Some(DESKTOP_ID));
    if !on {
        return stop_handling(ours.as_ref());
    }
    let Some(ours) = ours else {
        return Err(gettext(
            "Oxilift isn’t installed with a desktop entry, so the system can’t open AppImages with it",
        ));
    };
    // A list that can't be read can't be put back: change nothing.
    let before: Vec<Snapshot> = mimeapps_lists()
        .into_iter()
        .map(Snapshot::take)
        .collect::<std::io::Result<_>>()
        .map_err(|e| e.to_string())?;
    make_default(&ours).map_err(|why| match restore(&before) {
        Ok(()) => why,
        Err(e) => format!("{why} ({e})"),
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

    /// Puts the list back if it changed: the link if it was one (its
    /// target is untouched), else the bytes, or no file if there was none.
    fn restore(&self) -> std::io::Result<()> {
        let now_link = std::fs::read_link(&self.file).ok();
        if now_link == self.link && read_list(&self.file)? == self.text {
            return Ok(());
        }
        match (&self.link, &self.text) {
            (Some(target), _) => relink(target, &self.file),
            (None, Some(text)) => oxilift_core::fsutil::write_atomic(&self.file, text),
            (None, None) => oxilift_core::fsutil::remove_file(&self.file),
        }
    }
}

/// Replaces `file` with a symlink to `target`, atomically.
fn relink(target: &Path, file: &Path) -> std::io::Result<()> {
    let temp = file.with_extension("oxilift-link");
    oxilift_core::fsutil::remove_file(&temp)?;
    std::os::unix::fs::symlink(target, &temp)?;
    std::fs::rename(&temp, file)
}

/// Puts back the lists that changed; untouched ones are left as they are.
fn restore(lists: &[Snapshot]) -> std::io::Result<()> {
    lists.iter().try_for_each(Snapshot::restore)
}

/// Whether Oxilift opens AppImage files now. Blocking.
pub(super) fn is_file_handler() -> bool {
    APPIMAGE_TYPES.iter().all(|t| is_default(t))
}

fn is_default(mime: &str) -> bool {
    gio::AppInfo::default_for_type(mime, false)
        .and_then(|a| a.id())
        .as_deref()
        == Some(DESKTOP_ID)
}

fn make_default(ours: &gio::AppInfo) -> Result<(), String> {
    APPIMAGE_TYPES
        .iter()
        .try_for_each(|t| ours.set_as_default_for_type(t))
        .map_err(|e| e.to_string())?;
    // A desktop's own list (e.g. gnome-mimeapps.list) wins over the one
    // GIO writes.
    if is_file_handler() {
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
fn stop_handling(ours: Option<&gio::AppInfo>) -> Result<(), String> {
    mimeapps_lists()
        .iter()
        .try_for_each(|file| strip_list(file))
        .map_err(|e| e.to_string())?;
    if let Some(ours) = ours {
        APPIMAGE_TYPES
            .iter()
            .try_for_each(|t| ours.remove_supports_type(t))
            .map_err(|e| e.to_string())?;
    }
    if APPIMAGE_TYPES.iter().any(|t| is_default(t)) {
        Err(gettext(
            "A system setting still opens AppImage files with Oxilift",
        ))
    } else {
        Ok(())
    }
}

/// The user's `mimeapps.list` and the current desktops' own lists.
fn mimeapps_lists() -> Vec<PathBuf> {
    let dir = glib::user_config_dir();
    let desktops = std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default();
    std::iter::once("mimeapps.list".to_owned())
        .chain(
            desktops
                .split(':')
                .filter(|d| !d.is_empty() && !d.contains('/'))
                .map(|d| format!("{}-mimeapps.list", d.to_lowercase())),
        )
        .map(|name| dir.join(name))
        .collect()
}

/// Takes Oxilift out of `file`'s AppImage entries.
fn strip_list(file: &Path) -> std::io::Result<()> {
    let text = match std::fs::read_to_string(file) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    let kept = without_default(&text);
    if kept != text {
        oxilift_core::fsutil::write_atomic(file, kept.as_bytes())?;
    }
    Ok(())
}

/// `mimeapps.list` with Oxilift dropped from the AppImage types' defaults
/// and added associations.
fn without_default(text: &str) -> String {
    let mut defaults = false;
    let mut out = String::with_capacity(text.len());
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') {
            defaults = matches!(trimmed, "[Default Applications]" | "[Added Associations]");
        }
        let kept = if defaults {
            default_without(trimmed)
        } else {
            Some(line.to_owned())
        };
        if let Some(kept) = kept {
            out.push_str(&kept);
            out.push('\n');
        }
    }
    out
}

/// An association line without Oxilift for the AppImage types
/// (`None` when nothing is left); other lines as they are.
fn default_without(line: &str) -> Option<String> {
    let Some((key, apps)) = line
        .split_once('=')
        .filter(|(key, _)| APPIMAGE_TYPES.contains(&key.trim()))
    else {
        return Some(line.to_owned());
    };
    let rest: Vec<&str> = apps
        .split(';')
        .filter(|a| !a.is_empty() && a.trim() != DESKTOP_ID)
        .collect();
    (!rest.is_empty()).then(|| format!("{}={};", key.trim(), rest.join(";")))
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
    let Ok(bus) = gio::bus_get_future(gio::BusType::Session).await else {
        return false;
    };
    bus.call_future(
        Some("org.freedesktop.DBus"),
        "/org/freedesktop/DBus",
        "org.freedesktop.DBus",
        "NameHasOwner",
        Some(&("org.freedesktop.portal.Desktop",).to_variant()),
        Some(glib::VariantTy::new("(b)").unwrap_or(glib::VariantTy::ANY)),
        gio::DBusCallFlags::NONE,
        1000,
    )
    .await
    .ok()
    .and_then(|v| v.get::<(bool,)>())
    .is_some_and(|(owned,)| owned)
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
    let export = gtk::Button::with_label(&gettext("Export report"));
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

/// An update source with what may be a credential left out. GitHub
/// sources (owner, repo, tag, file pattern) are shown as they are; in any
/// other, everything after the type is taken as one URL (it may contain
/// `|`) with its query, fragment and user info hidden, or all of it if it
/// doesn't parse.
fn redact_source(source: &str) -> String {
    const GITHUB: [&str; 3] = ["github", "gh-releases-zsync", "gh-releases-direct"];
    match source.split_once('|') {
        Some((kind, _)) if GITHUB.contains(&kind) => source.to_owned(),
        Some((kind, rest)) => format!("{kind}|{}", redact_url(rest)),
        None => redact_url(source),
    }
}

fn redact_url(text: &str) -> String {
    match reqwest::Url::parse(text) {
        Ok(url) if url.has_host() => without_secrets(url),
        _ => "(unreadable, hidden)".to_owned(),
    }
}

fn without_secrets(mut url: reqwest::Url) -> String {
    let hidden = url.query().is_some()
        || url.fragment().is_some()
        || !url.username().is_empty()
        || url.password().is_some();
    url.set_query(None);
    url.set_fragment(None);
    let _ = url.set_username("");
    let _ = url.set_password(None);
    if hidden {
        format!("{url} (parts hidden)")
    } else {
        url.to_string()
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
    use super::{redact_source, without_default};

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
    fn reports_leave_out_url_credentials() {
        assert_eq!(
            redact_source("zsync|https://u:p@example.com/a.zsync?sig=secret#x"),
            "zsync|https://example.com/a.zsync (parts hidden)"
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
            "zsync|https://example.com/a (parts hidden)"
        );
        assert_eq!(
            redact_source("zsync|https://tokenprefix|rest@example.org/a"),
            "zsync|https://example.org/a (parts hidden)"
        );
        assert_eq!(
            redact_source("zsync|//tokenprefix|rest@example.org/a"),
            "zsync|(unreadable, hidden)"
        );
        assert_eq!(redact_source("invalid"), "(unreadable, hidden)");
        let plain = "gh-releases-zsync|owner|repo|latest|App-*.AppImage.zsync";
        assert_eq!(redact_source(plain), plain);
    }
}
