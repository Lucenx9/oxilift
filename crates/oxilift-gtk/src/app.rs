//! `AdwApplication`: startup, window, opening `.AppImage` files, shortcuts.

use std::path::PathBuf;
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gio, glib};

use crate::backend::Backend;
use crate::i18n::gettext;
use crate::theme::Styler;
use crate::update_center::UpdateCenter;
use crate::window::Ui;

pub fn run() -> glib::ExitCode {
    let app = adw::Application::builder()
        .application_id(crate::APP_ID)
        .flags(gio::ApplicationFlags::HANDLES_OPEN)
        .build();
    let ui: Rc<std::cell::RefCell<Option<Rc<Ui>>>> = Rc::default();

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
        app.connect_activate(move |app| {
            if let Some(w) = window(app, &ui) {
                w.present();
            }
        });
    }
    {
        let ui = ui.clone();
        app.connect_open(move |app, files, _| {
            let paths: Vec<PathBuf> = files.iter().filter_map(|f| f.path()).collect();
            if let Some(w) = window(app, &ui) {
                w.present();
                w.open(paths);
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
        if let Some(ui) = ui.borrow().as_ref() {
            ui.backend.flush_config();
        }
    });
    app.run()
}

fn window(app: &adw::Application, slot: &Rc<std::cell::RefCell<Option<Rc<Ui>>>>) -> Option<Rc<Ui>> {
    if let Some(ui) = slot.borrow().as_ref() {
        return Some(ui.clone());
    }
    let styler = Styler::install();
    let loaded = Backend::load().and_then(|b| {
        let center = {
            let cfg = b.config.borrow();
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
    let ui = Ui::new(app, backend, styler, center);
    *slot.borrow_mut() = Some(ui.clone());
    Some(ui)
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
/// the repository's `assets/icons` when running from a checkout.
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
