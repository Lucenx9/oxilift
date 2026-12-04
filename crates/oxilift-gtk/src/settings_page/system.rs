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

/// Makes Oxilift the default app for AppImage files, or stops being it.
/// ponytail: runs on the GTK thread (reads the desktop entries that declare
/// AppInfo's types, writes `mimeapps.list`); only on a switch toggle.
pub(super) fn set_file_handler(on: bool) -> Result<(), String> {
    let id = format!("{}.desktop", crate::APP_ID);
    let ours = gio::AppInfo::all_for_type(APPIMAGE_TYPES[0])
        .into_iter()
        .find(|a| a.id().as_deref() == Some(id.as_str()));
    let Some(ours) = ours else {
        return Err(gettext(
            "Oxilift isn’t installed with a desktop entry, so the system can’t open AppImages with it",
        ));
    };
    for t in APPIMAGE_TYPES {
        let result = if on {
            ours.set_as_default_for_type(t)
        } else if gio::AppInfo::default_for_type(t, false).and_then(|a| a.id())
            == Some(id.clone().into())
        {
            gio::AppInfo::reset_type_associations(t);
            Ok(())
        } else {
            Ok(())
        };
        result.map_err(|e| e.to_string())?;
    }
    Ok(())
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

/// Writes a plain-text report for bug reports. The GitHub token is left out.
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
                let source = a.update_source().unwrap_or("none");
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
