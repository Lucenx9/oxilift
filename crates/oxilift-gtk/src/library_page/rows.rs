//! The identity, version, status and actions shared by the Library views.

use gtk::{glib, prelude::*};

use super::{Action, Emit};
use crate::backend::{Entry, Status};
use crate::i18n::{fill, gettext};
use crate::widgets::{ellipsized, hbox, label, text_scale, vbox, wrapped};

pub(super) const LAUNCH: &str = "library-launch";
pub(super) const DETAILS: &str = "library-details";
pub(super) const ADOPT: &str = "library-adopt";

pub(super) fn version(entry: &Entry, compact: bool) -> gtk::Box {
    let line = vbox(0);
    let classes: &[&str] = if compact {
        &["ox-mono-small", "ox-muted"]
    } else {
        &["ox-mono"]
    };
    if let Some(current) = entry.version.as_deref().or((!compact).then_some("—")) {
        let current = ellipsized(current, classes);
        current.set_max_width_chars(14);
        line.append(&current);
    }
    if let Some(next) = &entry.update {
        let available = ellipsized(
            &fill("Available {}", &[next]),
            &["ox-label", "ox-library-available"],
        );
        available.set_max_width_chars(24);
        available.set_ellipsize(gtk::pango::EllipsizeMode::Start);
        line.append(&available);
    }
    line.set_valign(gtk::Align::Center);
    line
}

pub(super) fn status(entry: &Entry, compact: bool) -> gtk::Widget {
    let status_label = |text: &str, classes: &[&str]| {
        if compact {
            let label = wrapped(text, classes);
            label.set_ellipsize(gtk::pango::EllipsizeMode::End);
            // Reserve another line for very large text while keeping smaller rows short.
            label
                .settings()
                .bind_property("gtk-font-name", &label, "lines")
                .transform_to(move |binding, _: Option<glib::GString>| {
                    let settings = binding.source()?.downcast::<gtk::Settings>().ok()?;
                    Some(1 + i32::from(text_scale(&settings) >= 2.0))
                })
                .sync_create()
                .build();
            label.set_tooltip_text(Some(text));
            label
        } else {
            label(text, classes)
        }
    };
    let status = vbox(0);
    status.set_valign(gtk::Align::Center);
    let menu = hbox(5);
    let description = match entry.status {
        Status::Integrated => {
            let mark = gtk::Image::from_icon_name("object-select-symbolic");
            mark.add_css_class("ox-library-integrated");
            mark.set_accessible_role(gtk::AccessibleRole::Presentation);
            menu.append(&mark);
            gettext("In app menu")
        }
        Status::NotIntegrated => gettext("Outside app menu"),
        Status::Unmanaged => gettext("Ready to import"),
    };
    let description = status_label(&description, &["ox-label", "ox-muted"]);
    menu.append(&description);
    status.append(&menu);
    if entry.missing {
        let text = gettext("File missing");
        let classes = &["ox-label", "ox-library-missing"];
        let missing = if compact {
            let warning = wrapped(&text, classes);
            // Avoid measuring the row with the warning wrapped one letter per line.
            warning.set_width_chars(5);
            warning
        } else {
            label(&text, classes)
        };
        missing.set_tooltip_text(Some(&fill(
            "Not found at {}",
            &[&crate::paths_display(&entry.path)],
        )));
        status.append(&missing);
    }
    status.upcast()
}

pub(super) fn launch(entry: &Entry, emit: &Emit) -> gtk::Widget {
    let button = action_button(&gettext("Launch"), &fill("Launch {}", &[&entry.name]));
    let content = hbox(4);
    content.append(&gtk::Image::from_icon_name("media-playback-start-symbolic"));
    content.append(&label(&gettext("Launch"), &[]));
    button.set_child(Some(&content));
    button.set_sensitive(!entry.missing);
    button.set_widget_name(LAUNCH);
    super::chrome::connect_emit(&button, emit, Action::Launch(entry.clone()));
    button.upcast()
}

pub(super) fn inspect(entry: &Entry, emit: &Emit) -> gtk::Widget {
    if entry.record.is_some() {
        let button = action_button(&gettext("Details"), &fill("Details for {}", &[&entry.name]));
        button.set_widget_name(DETAILS);
        super::chrome::connect_emit(&button, emit, Action::Details(entry.clone()));
        button.upcast()
    } else {
        let button = action_button(&gettext("Import"), &fill("Import {}", &[&entry.name]));
        button.add_css_class("ox-library-import");
        button.set_widget_name(ADOPT);
        super::chrome::connect_emit(&button, emit, Action::Adopt(vec![entry.path.clone()]));
        button.upcast()
    }
}

fn action_button(title: &str, description: &str) -> gtk::Button {
    let button = gtk::Button::new();
    button.add_css_class("flat");
    button.add_css_class("ox-library-action");
    button.set_valign(gtk::Align::Center);
    button.set_child(Some(&label(title, &[])));
    button.set_tooltip_text(Some(description));
    button.update_property(&[gtk::accessible::Property::Label(description)]);
    button
}
