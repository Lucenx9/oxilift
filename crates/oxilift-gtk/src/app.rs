//! `AdwApplication`: startup, window, opening `.AppImage` files, shortcuts.

use std::cell::Cell;
use std::ffi::OsStr;
use std::path::PathBuf;
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gio, glib};
use oxilift_core::paths::Paths;

use crate::backend::Backend;
use crate::i18n::gettext;
use crate::theme::Styler;
use crate::update_center::UpdateCenter;
use crate::window::Ui;

type RestartTarget = Rc<Cell<Option<PathBuf>>>;

pub fn run() -> glib::ExitCode {
    let app = adw::Application::builder()
        .application_id(crate::APP_ID)
        .flags(gio::ApplicationFlags::HANDLES_OPEN)
        .build();
    app.set_option_context_description(Some(&crate::cli::help()));
    let ui: Rc<std::cell::RefCell<Option<Rc<Ui>>>> = Rc::default();
    let restart = RestartTarget::default();

    app.connect_startup(|app| {
        set_accels(app);
        if let Some(display) = gtk::gdk::Display::default() {
            let theme = gtk::IconTheme::for_display(&display);
            for dir in icon_dirs() {
                theme.add_search_path(dir);
            }
        }
        gtk::Window::set_default_icon_name(crate::APP_ID);
    });
    {
        let ui = ui.clone();
        let restart = restart.clone();
        app.connect_activate(move |app| {
            if let Some(w) = window(app, &ui, &restart) {
                w.present();
            }
        });
    }
    {
        let ui = ui.clone();
        let restart = restart.clone();
        app.connect_open(move |app, files, _| {
            if let Some(w) = window(app, &ui, &restart) {
                w.present();
                w.open(files);
            }
        });
    }
    // A settings change saved just before quitting must not be lost with
    // the worker thread. The windows are hidden first, so waiting on the
    // write here freezes nothing on screen.
    app.connect_shutdown(move |app| {
        for w in app.windows() {
            w.set_visible(false);
        }
        if let Some(display) = gtk::gdk::Display::default() {
            display.sync();
        }
        if let Some(ui) = ui.borrow_mut().take() {
            ui.flush_on_exit();
        }
    });
    finish(app.run(), restart.take())
}

fn finish(status: glib::ExitCode, launcher: Option<PathBuf>) -> glib::ExitCode {
    let Some(launcher) = launcher else {
        return status;
    };
    // In-flight workers can retain the writer lock until this process exits.
    let lock = Paths::from_env().library_lock_file();
    let command = [
        OsStr::new("/bin/sh"),
        OsStr::new("-c"),
        OsStr::new("flock --exclusive --timeout 30 -- \"$1\" true && exec \"$2\""),
        OsStr::new("oxilift-restart"),
        lock.as_os_str(),
        launcher.as_os_str(),
    ];
    match gio::Subprocess::newv(&command, gio::SubprocessFlags::NONE) {
        Ok(_) => status,
        Err(error) => {
            tracing::error!(path = %launcher.display(), %error, "could not restart Oxilift");
            glib::ExitCode::FAILURE
        }
    }
}

fn window(
    app: &adw::Application,
    slot: &Rc<std::cell::RefCell<Option<Rc<Ui>>>>,
    restart: &RestartTarget,
) -> Option<Rc<Ui>> {
    if let Some(ui) = slot.borrow().as_ref() {
        return Some(ui.clone());
    }
    // Without a Ui, the only window explains why Oxilift couldn't start.
    if let Some(error) = app.windows().first() {
        error.present();
        return None;
    }
    let styler = Styler::install();
    let loaded = Backend::load().and_then(|b| {
        let center = {
            let cfg = b.config.borrow();
            crate::i18n::set_language(cfg.appearance.language.as_deref());
            UpdateCenter::new(&cfg, &b.paths, b.library.clone())?
        };
        Ok((Rc::new(b), center))
    });
    let (backend, center) = match loaded {
        Ok(loaded) => loaded,
        Err(e) => {
            tracing::error!("{e:#}");
            let dialog = adw::AlertDialog::new(
                Some(&gettext("Oxilift can’t start")),
                Some(&format!("{e:#}")),
            );
            dialog.add_response("close", &gettext("Close"));
            let win = adw::ApplicationWindow::new(app);
            dialog.connect_response(Some("close"), {
                let window = win.downgrade();
                move |_, _| {
                    if let Some(window) = window.upgrade() {
                        window.close();
                    }
                }
            });
            win.present();
            dialog.present(Some(&win));
            return None;
        }
    };
    {
        let cfg = backend.config.borrow();
        styler.apply(cfg.appearance.theme, cfg.appearance.accent);
        crate::logging::set_level(&cfg.advanced.log_level);
    }
    install_restart_action(app, &backend, restart);
    let ui = Ui::new(app, backend, styler, center);
    *slot.borrow_mut() = Some(ui.clone());
    Some(ui)
}

fn install_restart_action(app: &adw::Application, backend: &Rc<Backend>, next: &RestartTarget) {
    let action = gio::SimpleAction::new_stateful(
        crate::self_update::RESTART_ACTION,
        None,
        &("", "").to_variant(),
    );
    action.set_enabled(false);
    app.add_action(&action);
    crate::self_update::schedule(app, backend, {
        let backend = Rc::downgrade(backend);
        let app = app.downgrade();
        let next = next.clone();
        move |launcher, version| {
            action.connect_activate(move |_, _| {
                if let Some(app) = app.upgrade() {
                    next.set(Some(launcher.clone()));
                    app.quit();
                }
            });
            if let Some(backend) = backend.upgrade() {
                crate::self_update::load_notes(action.clone(), version, &backend);
                action.set_enabled(true);
            }
        }
    });
}

fn set_accels(app: &adw::Application) {
    for (action, keys) in [
        ("win.search", &["<Control>k", "<Control>f"][..]),
        ("win.import", &["<Control>o"]),
        ("win.check-updates", &["<Control>u"]),
        ("win.settings", &["<Control>comma"]),
        ("win.reload", &["F5"]),
        ("win.show-help-overlay", &["<Control>question"]),
        ("window.close", &["<Control>w"]),
        ("app.quit", &["<Control>q"]),
    ] {
        app.set_accels_for_action(action, keys);
    }
    let quit = gio::SimpleAction::new("quit", None);
    let a = app.clone();
    quit.connect_activate(move |_, _| a.quit());
    app.add_action(&quit);
}

/// Icon search paths: the installed hicolor theme next to the binary, or
/// the GTK crate's `data/icons` when running from a checkout.
fn icon_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(prefix) = std::env::current_exe()
        .ok()
        .and_then(|e| Some(e.parent()?.parent()?.to_path_buf()))
    {
        dirs.push(prefix.join("share/icons"));
    }
    dirs.push(PathBuf::from(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/data/icons"
    )));
    dirs
}
