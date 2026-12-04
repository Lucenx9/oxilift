//! Step 3, Review & integrate: what the file is, whether it fits this
//! system, and how it will be integrated.

use std::path::Path;
use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;
use oxilift_core::appimage::AppImageInfo;
use oxilift_core::library::{command_name, AppRecord, AppSettings, InstallMode, Integration};

use super::checks::{self, Check, Level};
use crate::backend::{Backend, Inspected};
use crate::cards::{handler_title, kv_grid, mono, panel};
use crate::i18n::{fill, gettext};
use crate::widgets::{self, ellipsized, hbox, label, vbox};

/// What the user chose on the review step. Only these fields change on an
/// installed app; its other settings are kept.
pub(super) struct Reviewed {
    pub integration: Integration,
    pub menu_name: Option<String>,
    pub mode: InstallMode,
}

/// The file under review.
pub(super) struct Subject<'a> {
    pub path: &'a Path,
    pub inspected: &'a Inspected,
}

/// Ways out of the review step.
pub(super) struct Handlers {
    pub install: Rc<dyn Fn(Reviewed)>,
    pub cancel: Rc<dyn Fn()>,
    pub change_file: Rc<dyn Fn()>,
    pub open_settings: Rc<dyn Fn()>,
}

/// The review screen: two columns of cards over a footer with the actions.
/// Also returns the primary button, to enable again after a failed install.
pub(super) fn view(
    backend: &Backend,
    subject: &Subject,
    handlers: &Handlers,
) -> (gtk::Widget, gtk::Button) {
    let info = &subject.inspected.info;
    let existing = subject.inspected.existing.as_ref();
    let checks = checks::checks(info, &subject.inspected.host);
    let same_file = existing.is_some_and(|r| r.sha256 == info.sha256);

    let left = vbox(14);
    left.append(&file_card(info, subject.inspected.icon.clone(), handlers));
    left.append(&checklist(&checks));
    let right = vbox(14);
    if let Some(record) = existing {
        right.append(&existing_banner(info, record, same_file));
    }
    let form = Form::new(backend, info, existing);
    right.append(&form.card());
    let mode = install_mode(backend, subject);
    right.append(&location_card(backend, subject.path, &mode, handlers));

    let columns = hbox(14);
    columns.set_homogeneous(true);
    columns.add_css_class("ox-import-columns");
    columns.append(&left);
    columns.append(&right);
    let scroller = gtk::ScrolledWindow::new();
    scroller.set_hscrollbar_policy(gtk::PolicyType::Never);
    scroller.set_vexpand(true);
    scroller.set_child(Some(&columns));

    let page = vbox(0);
    page.append(&scroller);
    let primary = gtk::Button::with_label(&if existing.is_some() {
        gettext("Install update")
    } else {
        gettext("Install")
    });
    primary.add_css_class("suggested-action");
    primary.set_sensitive(!checks::blocking(&checks) && !same_file);
    let install = handlers.install.clone();
    primary.connect_clicked(move |b| {
        b.set_sensitive(false);
        let (integration, menu_name) = form.chosen();
        install(Reviewed {
            integration,
            menu_name,
            mode: mode.chosen(),
        });
    });
    let usage = (info.size, subject.inspected.free);
    page.append(&footer(usage, &primary, handlers));
    let adaptive = adw::BreakpointBin::new();
    adaptive.set_size_request(460, 120);
    let narrow = adw::Breakpoint::new(adw::BreakpointCondition::new_length(
        adw::BreakpointConditionLengthType::MaxWidth,
        720.0,
        adw::LengthUnit::Px,
    ));
    narrow.add_setter(
        &columns,
        "orientation",
        Some(&gtk::Orientation::Vertical.to_value()),
    );
    narrow.add_setter(&columns, "homogeneous", Some(&false.to_value()));
    adaptive.set_child(Some(&page));
    adaptive.add_breakpoint(narrow);
    (adaptive.upcast(), primary)
}

fn file_card(
    info: &AppImageInfo,
    icon: Option<gtk::gdk::Texture>,
    handlers: &Handlers,
) -> gtk::Widget {
    let card = vbox(0);
    card.add_css_class("ox-panel");
    let head = hbox(12);
    head.add_css_class("ox-file-head");
    head.append(&widgets::app_tile_texture(&info.name, icon, 48));
    let names = vbox(2);
    names.set_valign(gtk::Align::Center);
    names.set_hexpand(true);
    names.append(&ellipsized(&info.name, &["ox-section-title", "ox-large"]));
    names.append(&ellipsized(
        &file_name(&info.path),
        &["ox-mono-small", "ox-muted"],
    ));
    head.append(&names);
    let change = gtk::Button::with_label(&gettext("Change file"));
    change.add_css_class("ox-link");
    change.add_css_class("flat");
    change.set_valign(gtk::Align::Center);
    let h = handlers.change_file.clone();
    change.connect_clicked(move |_| h());
    head.append(&change);
    card.append(&head);

    let text = |t: &str| -> gtk::Widget { label(t, &[]).upcast() };
    let size = hbox(6);
    size.append(&mono(&widgets::human_size(info.size)));
    let format = match &info.compression {
        Some(c) => format!("(squashfs, {c})"),
        None => format!("({})", info.kind),
    };
    size.append(&label(&format, &["ox-mono", "ox-subtle"]));
    let categories = if info.categories.is_empty() {
        "—".to_owned()
    } else {
        info.categories.join(", ")
    };
    let grid = kv_grid(vec![
        (
            gettext("Version"),
            mono(info.version.as_deref().unwrap_or("—")),
        ),
        (gettext("Size"), size.upcast()),
        (gettext("Architecture"), mono(&info.arch.to_string())),
        (gettext("App ID"), mono(&info.app_id)),
        (gettext("Categories"), text(&categories)),
        (
            gettext("Update info"),
            raw(info.update_info.as_deref().unwrap_or("—")),
        ),
        (gettext("SHA-256"), raw(&info.sha256)),
    ]);
    grid.add_css_class("ox-file-facts");
    card.append(&grid);
    card.upcast()
}

/// A selectable raw string that wraps anywhere, without adding hyphens.
fn raw(text: &str) -> gtk::Widget {
    let l = label(text, &["ox-mono"]);
    l.set_wrap(true);
    l.set_wrap_mode(gtk::pango::WrapMode::Char);
    let attrs = gtk::pango::AttrList::new();
    attrs.insert(gtk::pango::AttrInt::new_insert_hyphens(false));
    l.set_attributes(Some(&attrs));
    l.set_selectable(true);
    l.upcast()
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

fn checklist(checks: &[Check]) -> gtk::Widget {
    let (card, body) = panel(&gettext("Security & compatibility"), None, true);
    body.add_css_class("ox-checklist");
    for c in checks {
        let (icon, class) = match c.level {
            Level::Ok => ("object-select-symbolic", "ox-ok"),
            Level::Warn => ("dialog-warning-symbolic", "ox-warn"),
            Level::Error => ("dialog-error-symbolic", "ox-error-text"),
            Level::Info => ("help-about-symbolic", "ox-subtle"),
        };
        let row = hbox(10);
        let image = gtk::Image::from_icon_name(icon);
        image.add_css_class(class);
        image.set_valign(gtk::Align::Start);
        image.set_accessible_role(gtk::AccessibleRole::Presentation);
        row.append(&image);
        let text = label(&c.text, &[]);
        text.set_wrap(true);
        text.set_hexpand(true);
        if c.level == Level::Error {
            text.add_css_class("ox-error-text");
        }
        row.append(&text);
        body.append(&row);
    }
    card.upcast()
}

fn existing_banner(info: &AppImageInfo, record: &AppRecord, same_file: bool) -> gtk::Widget {
    let current = record.version.as_deref().unwrap_or("—");
    let installed = fill("{} {} is already installed.", &[&record.name, current]);
    let rest = if same_file {
        gettext("This is the same file, so there is nothing to install.")
    } else if info.version.as_deref() == record.version.as_deref() {
        gettext("This will replace it and keep the current file for rollback.")
    } else {
        fill(
            "This will install as an update and keep {} for rollback.",
            &[current],
        )
    };
    let banner = hbox(10);
    banner.add_css_class("ox-import-banner");
    let icon = gtk::Image::from_icon_name(if same_file {
        "object-select-symbolic"
    } else {
        "oxilift-updates-symbolic"
    });
    icon.set_valign(gtk::Align::Start);
    icon.set_accessible_role(gtk::AccessibleRole::Presentation);
    banner.append(&icon);
    let text = label("", &[]);
    text.set_markup(&format!(
        "<b>{}</b> {}",
        glib::markup_escape_text(&installed),
        glib::markup_escape_text(&rest)
    ));
    text.set_wrap(true);
    text.set_hexpand(true);
    banner.append(&text);
    banner.upcast()
}

/// The integration checkboxes and the menu name.
struct Form {
    base: AppSettings,
    app_name: String,
    menu: gtk::CheckButton,
    icon: gtk::CheckButton,
    handlers: gtk::CheckButton,
    path: gtk::CheckButton,
    name: gtk::Entry,
}

impl Form {
    /// Defaults: the installed app's settings, else Settings → Desktop
    /// integration.
    fn new(backend: &Backend, info: &AppImageInfo, existing: Option<&AppRecord>) -> Rc<Self> {
        let base = existing.map(|r| r.settings.clone()).unwrap_or_else(|| {
            let d = &backend.config.borrow().integration;
            AppSettings {
                integration: Integration {
                    menu_entry: d.menu_entry,
                    icon: d.icon,
                    mime_handlers: d.mime_handlers,
                    add_to_path: d.add_to_path,
                },
                ..AppSettings::default()
            }
        });
        let i = &base.integration;
        let (handler_text, handles) = handler_title(&info.mime_types);
        let check = |active: bool, sensitive: bool| {
            let c = gtk::CheckButton::new();
            c.set_active(active && sensitive);
            c.set_sensitive(sensitive);
            c
        };
        let form = Self {
            menu: check(i.menu_entry, true),
            icon: check(i.icon, info.icon.is_some()),
            handlers: check(i.mime_handlers, handles),
            path: check(i.add_to_path, true),
            name: gtk::Entry::new(),
            app_name: info.name.clone(),
            base,
        };
        form.name
            .set_text(form.base.menu_name.as_deref().unwrap_or(info.name.as_str()));
        set_check_label(
            &form.menu,
            &glib::markup_escape_text(&gettext("Add to app menu")),
        );
        let icon_text = if info.icon.is_some() {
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

    fn card(&self) -> gtk::Widget {
        let (card, body) = panel(&gettext("Desktop integration"), None, false);
        body.set_spacing(2);
        for c in [&self.menu, &self.icon, &self.handlers, &self.path] {
            c.add_css_class("ox-check");
            body.append(c);
        }
        let name_label = label(&gettext("Name in app menu"), &["ox-label", "ox-muted"]);
        name_label.set_margin_top(8);
        body.append(&name_label);
        self.name
            .update_property(&[gtk::accessible::Property::Label(&gettext(
                "Name in app menu",
            ))]);
        let menu = self.menu.clone();
        self.name.set_sensitive(menu.is_active());
        let name = self.name.clone();
        menu.connect_toggled(move |m| name.set_sensitive(m.is_active()));
        body.append(&self.name);
        card.upcast()
    }

    fn chosen(&self) -> (Integration, Option<String>) {
        let name = self.name.text().trim().to_owned();
        let integration = Integration {
            menu_entry: self.menu.is_active(),
            icon: self.icon.is_active(),
            mime_handlers: self.handlers.is_active(),
            add_to_path: self.path.is_active(),
        };
        let menu_name = (!name.is_empty() && name != self.app_name).then_some(name);
        (integration, menu_name)
    }
}

fn set_check_label(check: &gtk::CheckButton, markup: &str) {
    let l = label("", &[]);
    l.set_markup(markup);
    l.set_ellipsize(gtk::pango::EllipsizeMode::End);
    check.set_child(Some(&l));
}

/// Where the file ends up: a file already in the apps folder (an adopted
/// one, usually) stays put; anything else is moved or copied there.
enum ModeChoice {
    InPlace,
    MoveOrCopy(gtk::CheckButton),
}

impl ModeChoice {
    fn chosen(&self) -> InstallMode {
        match self {
            Self::InPlace => InstallMode::InPlace,
            Self::MoveOrCopy(move_button) if move_button.is_active() => InstallMode::Move,
            Self::MoveOrCopy(_) => InstallMode::Copy,
        }
    }
}

fn install_mode(backend: &Backend, subject: &Subject) -> ModeChoice {
    if subject.path.parent() == Some(backend.apps_dir().as_path()) {
        return ModeChoice::InPlace;
    }
    let move_button = mode_button(&gettext("Move file"));
    move_button.set_active(backend.config.borrow().storage.move_on_import);
    ModeChoice::MoveOrCopy(move_button)
}

fn location_card(
    backend: &Backend,
    path: &Path,
    mode: &ModeChoice,
    handlers: &Handlers,
) -> gtk::Widget {
    let (card, body) = panel(&gettext("Install location"), None, false);
    body.set_spacing(10);
    let row = hbox(8);
    let dir = label(
        &backend.display(&backend.apps_dir()),
        &["ox-mono", "ox-code"],
    );
    dir.set_hexpand(true);
    dir.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
    dir.set_selectable(true);
    row.append(&dir);
    let change = gtk::Button::with_label(&gettext("Change…"));
    change.set_tooltip_text(Some(&gettext(
        "The apps folder is set in Settings → Storage",
    )));
    let h = handlers.open_settings.clone();
    change.connect_clicked(move |_| h());
    row.append(&change);
    body.append(&row);
    match mode {
        ModeChoice::InPlace => {
            let note = label(
                &gettext("Already in the apps folder; it stays where it is."),
                &["ox-muted"],
            );
            note.set_wrap(true);
            body.append(&note);
        }
        ModeChoice::MoveOrCopy(move_button) => {
            let copy = mode_button(&gettext("Copy, keep original"));
            copy.set_group(Some(move_button));
            copy.set_active(!move_button.is_active());
            let radios = hbox(16);
            radios.append(move_button);
            radios.append(&copy);
            let from = fill(
                "From {}",
                &[&backend.display(path.parent().unwrap_or(path))],
            );
            radios.set_tooltip_text(Some(&from));
            body.append(&radios);
        }
    }
    card.upcast()
}

fn mode_button(text: &str) -> gtk::CheckButton {
    let button = gtk::CheckButton::new();
    button.set_child(Some(&widgets::wrapped(text, &[])));
    button.update_property(&[gtk::accessible::Property::Label(text)]);
    button
}

/// `usage`: (bytes the app takes, bytes free where it goes).
fn footer(usage: (u64, Option<u64>), primary: &gtk::Button, handlers: &Handlers) -> gtk::Widget {
    let (size, free) = usage;
    let bar = hbox(8);
    bar.add_css_class("ox-import-footer");
    let mut text = fill("Uses {}", &[&widgets::human_size(size)]);
    if let Some(free) = free {
        text.push_str(&fill(" · {} free", &[&widgets::human_size(free)]));
    }
    let usage = widgets::wrapped(&text, &["ox-muted"]);
    usage.set_hexpand(true);
    bar.append(&usage);
    let cancel = gtk::Button::with_label(&gettext("Cancel"));
    let h = handlers.cancel.clone();
    cancel.connect_clicked(move |_| h());
    bar.append(&cancel);
    bar.append(primary);
    // Focus lands in the review (so Escape reaches it) on the button that
    // can act: Install, or Cancel when the file can't be installed.
    let (p, c) = (primary.downgrade(), cancel.downgrade());
    bar.connect_map(move |_| {
        match (p.upgrade(), c.upgrade()) {
            (Some(p), _) if p.is_sensitive() => p.grab_focus(),
            (_, Some(c)) => c.grab_focus(),
            _ => false,
        };
    });
    bar.upcast()
}
