//! Keyboard shortcuts window (Ctrl+?), from the accelerators in `app.rs`.

use crate::i18n::gettext;
use gtk::prelude::*;

/// (group, [(title, accelerator)])
fn groups() -> Vec<(String, Vec<(String, &'static str)>)> {
    vec![
        (
            gettext("General"),
            vec![
                (gettext("Search apps"), "<Control>k <Control>f"),
                (gettext("Import an AppImage"), "<Control>o"),
                (gettext("Check for updates"), "<Control>u"),
                (gettext("Settings"), "<Control>comma"),
                (gettext("Go back"), "<Alt>Left Escape"),
                (gettext("Reload the library"), "F5"),
                (gettext("Keyboard shortcuts"), "<Control>question"),
                (gettext("Close the window"), "<Control>w"),
                (gettext("Quit"), "<Control>q"),
            ],
        ),
        (
            gettext("Library"),
            vec![
                (gettext("Launch the selected app"), "Return"),
                (gettext("Remove the selected app"), "Delete"),
            ],
        ),
        (
            gettext("Import"),
            vec![(gettext("Cancel the file under review"), "Escape")],
        ),
    ]
}

pub fn window() -> gtk::ShortcutsWindow {
    let section = gtk::glib::Object::builder::<gtk::ShortcutsSection>()
        .property("section-name", "main")
        .build();
    for (title, items) in groups() {
        let group = gtk::glib::Object::builder::<gtk::ShortcutsGroup>()
            .property("title", title)
            .build();
        for (title, accel) in items {
            let shortcut = gtk::glib::Object::builder::<gtk::ShortcutsShortcut>()
                .property("title", title)
                .property("accelerator", accel)
                .build();
            group.add_shortcut(&shortcut);
        }
        section.add_group(&group);
    }
    let window = gtk::glib::Object::builder::<gtk::ShortcutsWindow>()
        .property("modal", true)
        .build();
    window.add_section(&section);
    // The help overlay handles these shortcuts locally.
    let shortcuts = gtk::ShortcutController::new();
    shortcuts.add_shortcut(gtk::Shortcut::new(
        gtk::ShortcutTrigger::parse_string("<Control>w"),
        Some(gtk::NamedAction::new("window.close")),
    ));
    shortcuts.add_shortcut(gtk::Shortcut::new(
        gtk::ShortcutTrigger::parse_string("<Control>q"),
        Some(gtk::CallbackAction::new(|_, _| {
            if let Some(app) = gtk::gio::Application::default() {
                app.quit();
            }
            gtk::glib::Propagation::Stop
        })),
    ));
    window.add_controller(shortcuts);
    window
}
