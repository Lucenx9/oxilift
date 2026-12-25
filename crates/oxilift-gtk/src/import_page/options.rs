//! Desktop integration and AppImage placement controls.

use std::cell::Cell;
use std::path::Path;
use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;
use oxilift_core::appimage::AppImageInfo;
use oxilift_core::config::IntegrationDefaults;
use oxilift_core::library::{command_name, AppRecord, AppSettings, InstallMode, Integration};

use crate::backend::Backend;
use crate::cards::{handler_title, panel};
use crate::i18n::{fill, gettext, n_};
use crate::widgets::{self, hbox, label, vbox, wrapped};

/// The integration checkboxes and the menu name.
pub(super) struct Form {
    menu: gtk::CheckButton,
    icon: gtk::CheckButton,
    handlers: gtk::CheckButton,
    path: gtk::CheckButton,
    name: gtk::Entry,
    /// Wanted, but unavailable for this file. Its control shows as off; a
    /// later version may still bring it.
    absent_icon: bool,
    absent_handlers: bool,
}

impl Form {
    /// Defaults: the installed app's settings, else Settings → Desktop
    /// integration. `has_icon`: in the file, or saved from the installed app.
    pub fn new(
        defaults: &IntegrationDefaults,
        info: &AppImageInfo,
        has_icon: bool,
        existing: Option<&AppRecord>,
    ) -> Rc<Self> {
        let base = existing
            .map(|r| r.settings.clone())
            .unwrap_or_else(|| AppSettings {
                integration: Integration {
                    menu_entry: defaults.menu_entry,
                    icon: defaults.icon,
                    mime_handlers: defaults.mime_handlers,
                    add_to_path: defaults.add_to_path,
                },
                ..AppSettings::default()
            });
        let i = &base.integration;
        let menu_on = i.menu_entry;
        let (handler_text, handles) = handler_title(&info.mime_types);
        let check = |active: bool, sensitive: bool| {
            let c = gtk::CheckButton::new();
            c.set_active(active && sensitive);
            c.set_sensitive(sensitive);
            c
        };
        let form = Self {
            menu: check(i.menu_entry, true),
            icon: check(i.icon, has_icon),
            handlers: check(i.mime_handlers, handles),
            path: check(i.add_to_path, true),
            name: gtk::Entry::new(),
            absent_icon: i.icon && !has_icon,
            absent_handlers: i.mime_handlers && !handles,
        };
        // Handlers are registered by the menu entry's .desktop file.
        form.handlers.set_sensitive(handles && menu_on);
        let handlers = form.handlers.clone();
        form.menu
            .connect_toggled(move |m| handlers.set_sensitive(handles && m.is_active()));
        form.name
            .set_placeholder_text(Some(&gettext("Use the app’s default name")));
        form.name
            .set_text(base.menu_name.as_deref().unwrap_or_default());
        let icon_text = if has_icon {
            gettext("Install icon")
        } else {
            gettext("Install icon · none in this AppImage")
        };
        set_check_label(&form.icon, &glib::markup_escape_text(&icon_text));
        set_check_label(&form.handlers, &glib::markup_escape_text(&handler_text));
        set_check_label(
            &form.path,
            &fill(
                "Add to PATH as <tt>{}</tt>",
                &[&glib::markup_escape_text(&command_name(
                    &info.name,
                    &info.app_id,
                ))],
            ),
        );
        Rc::new(form)
    }

    pub fn row(self: &Rc<Self>, info: &AppImageInfo) -> adw::ExpanderRow {
        let hidden = info
            .desktop_entry
            .as_ref()
            .and_then(|d| d.main("NoDisplay"))
            == Some("true");
        let (menu_label, name_label) = if hidden {
            (
                gettext("Register desktop entry (hidden from app menu)"),
                gettext("Desktop entry name"),
            )
        } else {
            (gettext("Add to app menu"), gettext("Name in app menu"))
        };
        self.menu
            .set_child(Some(&widgets::wrapped(&menu_label, &[])));
        self.menu
            .update_property(&[gtk::accessible::Property::Label(&menu_label)]);
        let body = vbox(3);
        body.add_css_class("ox-import-expanded");
        for c in [&self.menu, &self.icon, &self.handlers] {
            c.add_css_class("ox-check");
            body.append(c);
        }
        if !info.mime_types.is_empty() {
            let hint = gettext("File associations require a desktop entry.");
            self.handlers
                .update_property(&[gtk::accessible::Property::Description(&hint)]);
            let note = wrapped(&hint, &["ox-muted", "ox-label"]);
            note.set_margin_start(24);
            body.append(&note);
        }
        self.path.add_css_class("ox-check");
        body.append(&self.path);
        let caption = label(&name_label, &["ox-label", "ox-muted"]);
        caption.set_margin_top(8);
        body.append(&caption);
        self.name
            .update_property(&[gtk::accessible::Property::Label(&name_label)]);
        let menu = self.menu.clone();
        self.name.set_sensitive(menu.is_active());
        let name = self.name.clone();
        menu.connect_toggled(move |m| name.set_sensitive(m.is_active()));
        self.name.add_css_class("ox-entry");
        body.append(&self.name);
        let row = adw::ExpanderRow::new();
        row.set_title(&gettext("Desktop integration"));
        add_disclosure_body(&row, &body);
        self.bind_summary(&row, hidden);
        row
    }

    fn bind_summary(self: &Rc<Self>, row: &adw::ExpanderRow, hidden: bool) {
        row.set_subtitle(&self.summary(hidden));
        for check in [&self.menu, &self.icon, &self.handlers, &self.path] {
            let form = Rc::downgrade(self);
            let row = row.downgrade();
            check.connect_toggled(move |_| {
                if let (Some(form), Some(row)) = (form.upgrade(), row.upgrade()) {
                    row.set_subtitle(&form.summary(hidden));
                }
            });
        }
    }

    fn summary(&self, hidden: bool) -> String {
        let menu = self.menu.is_active();
        let enabled: Vec<_> = [
            (
                menu,
                if hidden {
                    n_("Desktop entry")
                } else {
                    n_("App menu")
                },
            ),
            (self.icon.is_active(), n_("App icon")),
            (menu && self.handlers.is_active(), n_("File associations")),
            (self.path.is_active(), n_("Terminal command")),
        ]
        .into_iter()
        .filter(|(on, _)| *on)
        .map(|(_, label)| gettext(label))
        .collect();
        if enabled.is_empty() {
            gettext("No integration options selected")
        } else {
            enabled.join(" · ")
        }
    }

    pub fn restore_from(&self, old: &Self) {
        self.menu.set_active(old.menu.is_active());
        self.icon.set_active(old.icon.is_active());
        self.handlers.set_active(old.handlers.is_active());
        self.path.set_active(old.path.is_active());
        self.name.set_text(&old.name.text());
    }

    pub fn chosen(&self) -> (Integration, Option<String>) {
        let name = self.name.text().trim().to_owned();
        let integration = Integration {
            menu_entry: self.menu.is_active(),
            icon: self.icon.is_active() || self.absent_icon,
            mime_handlers: self.handlers.is_active() || self.absent_handlers,
            add_to_path: self.path.is_active(),
        };
        let menu_name = (!name.is_empty()).then_some(name);
        (integration, menu_name)
    }
}

pub(super) fn add_disclosure_body(row: &adw::ExpanderRow, body: &gtk::Box) {
    let content = gtk::ListBoxRow::builder()
        .activatable(false)
        .selectable(false)
        .focusable(false)
        .child(body)
        .build();
    row.add_row(&content);
}

fn set_check_label(check: &gtk::CheckButton, markup: &str) {
    let l = label("", &[]);
    l.set_markup(markup);
    l.set_wrap(true);
    l.set_wrap_mode(gtk::pango::WrapMode::WordChar);
    l.set_hexpand(true);
    check.update_property(&[gtk::accessible::Property::Label(&l.text())]);
    check.set_child(Some(&l));
}

pub(super) struct Location {
    pub card: gtk::Box,
    folder: gtk::Label,
    in_place: Cell<bool>,
    note: gtk::Label,
    transfer: gtk::Box,
    move_button: gtk::CheckButton,
    copy_button: gtk::CheckButton,
}

impl Location {
    pub fn new(
        backend: &Backend,
        source: &Path,
        in_place: bool,
        open_settings: &Rc<dyn Fn()>,
    ) -> Self {
        let change_label = gettext("Open storage settings");
        let change = gtk::Button::new();
        change.set_child(Some(&wrapped(&change_label, &[])));
        change.update_property(&[gtk::accessible::Property::Label(&change_label)]);
        change.add_css_class("link");
        change.set_halign(gtk::Align::Start);
        let open_settings = open_settings.clone();
        change.connect_clicked(move |_| open_settings());
        let (card, body) = panel(&gettext("Destination"), None, false);
        card.add_css_class("ox-import-location");
        card.set_valign(gtk::Align::Start);
        body.set_spacing(4);

        let directory = backend.display(source.parent().unwrap_or(source));
        let folder = directory_label("");
        let paths = hbox(12);
        paths.set_homogeneous(true);
        paths.append(&path_row(
            &gettext("Source folder"),
            &directory_label(&directory),
        ));
        paths.append(&path_row(&gettext("App folder"), &folder));
        body.append(&paths);
        body.append(&change);

        let note = wrapped(
            &gettext("Already in the apps folder; it stays where it is."),
            &["ox-muted"],
        );
        body.append(&note);
        let move_button = mode_button(&gettext("Move original"));
        move_button.set_active(backend.config.borrow().storage.move_on_import);
        let copy = mode_button(&gettext("Copy and keep original"));
        copy.set_group(Some(&move_button));
        copy.set_active(!move_button.is_active());
        let transfer = hbox(14);
        transfer.append(&move_button);
        transfer.append(&copy);
        body.append(&transfer);
        let location = Self {
            card,
            folder,
            in_place: Cell::new(false),
            note,
            transfer,
            move_button,
            copy_button: copy,
        };
        location.set_folder(backend, &backend.apps_dir(), in_place);
        location
    }

    pub fn set_folder(&self, backend: &Backend, dir: &Path, in_place: bool) {
        self.folder.set_text(&backend.display(dir));
        self.folder.set_tooltip_text(Some(&backend.display(dir)));
        self.in_place.set(in_place);
        self.note.set_visible(in_place);
        self.transfer.set_visible(!in_place);
    }

    pub fn restore_from(&self, old: &Self) {
        self.move_button.set_active(old.move_button.is_active());
        self.copy_button.set_active(old.copy_button.is_active());
    }

    pub fn chosen(&self) -> InstallMode {
        if self.in_place.get() {
            InstallMode::InPlace
        } else if self.move_button.is_active() {
            InstallMode::Move
        } else {
            InstallMode::Copy
        }
    }
}

fn path_row(title: &str, path: &gtk::Label) -> gtk::Box {
    let row = vbox(1);
    row.set_valign(gtk::Align::Start);
    row.append(&wrapped(title, &["ox-muted", "ox-label"]));
    row.append(path);
    row
}

fn directory_label(path: &str) -> gtk::Label {
    let label = wrapped(path, &["ox-mono", "ox-muted"]);
    label.set_wrap_mode(gtk::pango::WrapMode::WordChar);
    label.set_selectable(true);
    label.set_tooltip_text(Some(path));
    label
}

fn mode_button(text: &str) -> gtk::CheckButton {
    let button = gtk::CheckButton::new();
    button.set_child(Some(&widgets::wrapped(text, &[])));
    button.update_property(&[gtk::accessible::Property::Label(text)]);
    button
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxilift_core::{appimage, testing::Fixture};

    #[gtk::test]
    #[ignore = "requires a GTK display"]
    fn choices_this_file_cannot_offer_keep_their_saved_value() {
        let dir = tempfile::tempdir().unwrap();
        let image = dir.path().join("Plain.AppImage");
        let desktop = b"[Desktop Entry]\nType=Application\nName=Plain\nExec=AppRun\n";
        Fixture::default()
            .file("plain.desktop", desktop)
            .write_to(&image)
            .unwrap();
        let info = appimage::inspect(&image).unwrap();
        assert!(info.icon.is_none() && info.mime_types.is_empty());

        for wanted in [true, false] {
            let defaults = IntegrationDefaults {
                icon: wanted,
                mime_handlers: wanted,
                ..IntegrationDefaults::default()
            };
            let form = Form::new(&defaults, &info, false, None);
            assert!(!form.icon.is_active() && !form.handlers.is_active());
            let (chosen, _) = form.chosen();
            assert_eq!((chosen.icon, chosen.mime_handlers), (wanted, wanted));

            // An icon saved from the installed version is still offered.
            let form = Form::new(&defaults, &info, true, None);
            assert_eq!(form.icon.is_active(), wanted);
            form.icon.set_active(!wanted);
            assert_eq!(form.chosen().0.icon, !wanted);
        }
    }
}
