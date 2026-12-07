//! Step 3, Review & integrate: what the file is, whether it fits this
//! system, and how it will be integrated.

use std::cell::RefCell;
use std::path::Path;
use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;
use gtk::pango::WrapMode;
use oxilift_core::appimage::AppImageInfo;
use oxilift_core::library::{AppRecord, InstallMode, Integration};

use super::checks::{self, Check, Checks, Level};
use super::options::{add_disclosure_body, Form, Location};
use crate::backend::{Backend, Inspected};
use crate::cards::{copy_value, CopyValue};
use crate::cards::{kv_grid, mono};
use crate::i18n::{fill, gettext};
use crate::widgets::{self, ellipsized, hbox, label, vbox, wrapped};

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
    pub keep_both: bool,
}

/// Ways out of the review step.
pub(super) struct Handlers {
    pub install: Rc<dyn Fn(Reviewed)>,
    pub cancel: Rc<dyn Fn()>,
    pub change_file: Rc<dyn Fn()>,
    pub open_settings: Rc<dyn Fn()>,
}

/// Keeps the review controls and lets Settings refresh the destination.
#[derive(Clone)]
pub(super) struct View {
    pub widget: gtk::Widget,
    pub primary: gtk::Button,
    /// Cancel, or Skip file while more files wait.
    pub cancel: gtk::Button,
    location: Option<Rc<Location>>,
    form: Option<Rc<Form>>,
    usage: gtk::Label,
    size: u64,
}

impl View {
    pub fn restore_from(&self, previous: &Self) {
        if let (Some(form), Some(old)) = (&self.form, &previous.form) {
            form.restore_from(old);
        }
        if let (Some(location), Some(old)) = (&self.location, &previous.location) {
            location.restore_from(old);
        }
    }

    pub fn set_destination(&self, backend: &Backend, dir: &Path, in_place: bool) -> bool {
        let Some(location) = &self.location else {
            return false;
        };
        location.set_folder(backend, dir, in_place);
        self.set_free_space(None);
        true
    }

    pub fn set_free_space(&self, free: Option<u64>) {
        self.usage.set_text(&space_summary(self.size, free));
    }
}

/// Returns whether to keep both apps, or None when the user cancels this import.
pub(super) async fn choose_conflict(
    parent: &impl IsA<gtk::Widget>,
    inspected: &Inspected,
) -> Option<bool> {
    let Some(installed) = inspected.existing.as_ref().filter(|_| inspected.ambiguous) else {
        return Some(false);
    };
    let dialog = adw::AlertDialog::new(
        Some(&gettext("Keep both applications?")),
        Some(&fill("{} uses the same identifier as the installed app {}. You can install it separately or replace the installed app.", &[&inspected.info.name, &installed.name])),
    );
    dialog.add_response("cancel", &gettext("Cancel"));
    dialog.add_response("replace", &gettext("Replace installed app"));
    dialog.add_response("keep", &gettext("Keep both"));
    dialog.set_default_response(Some("keep"));
    dialog.set_close_response("cancel");
    dialog.set_response_appearance("keep", adw::ResponseAppearance::Suggested);
    dialog.set_response_appearance("replace", adw::ResponseAppearance::Destructive);
    match dialog.choose_future(Some(parent)).await.as_str() {
        "keep" => Some(true),
        "replace" => Some(false),
        _ => None,
    }
}

pub(super) fn view(backend: &Backend, subject: &Subject, handlers: &Handlers) -> View {
    let inspected = subject.inspected;
    let info = &inspected.info;
    let existing = inspected.existing.as_ref().filter(|_| !subject.keep_both);
    let replacing = existing.filter(|_| inspected.existing_file_present);
    let checks = checks::checks(info, &inspected.host);
    let same_file = replacing.is_some() && inspected.installed_copy;
    let blocked = checks.blocker().is_some() || same_file;

    let content = vbox(8);
    content.add_css_class("ox-import-body");
    let (head, change_caption) = file_head(info, inspected.icon.clone(), handlers, !blocked);
    content.append(&head);
    content.append(&check_summary(&checks));
    if let Some(record) = replacing {
        content.append(&existing_banner(info, record, same_file));
    }

    let columns = hbox(12);
    columns.set_homogeneous(true);
    let details = gtk::ListBox::new();
    details.add_css_class("boxed-list");
    details.add_css_class("ox-import-disclosures");
    details.set_selection_mode(gtk::SelectionMode::None);
    let (primary, location, form) = if blocked {
        let change = review_button(&gettext("Choose another file…"), WrapMode::WordChar);
        connect_change_file(&change, handlers);
        (change, None, None)
    } else {
        let location = Rc::new(Location::new(
            backend,
            subject.path,
            inspected.in_place && inspected.destination == backend.apps_dir(),
            &handlers.open_settings,
        ));
        let form = Form::new(backend, info, existing);
        details.append(&form.row(info));
        columns.append(&location.card);
        let label = match replacing {
            Some(record) if record.sha256 == info.sha256 => gettext("Reinstall"),
            Some(_) => gettext("Install update"),
            None => gettext("Install"),
        };
        (
            install_button(handlers, &label, form.clone(), location.clone()),
            Some(location),
            Some(form),
        )
    };
    details.append(&file_details(info, &checks.format));
    columns.append(&details);
    columns.set_valign(gtk::Align::Start);
    details.set_valign(gtk::Align::Start);
    content.append(&columns);

    let usage = usage_label(&checks, same_file, info.size, inspected.free);
    let footer = footer(&usage, primary, handlers);
    View {
        widget: adaptive_panel(&content, &columns, &footer, change_caption.as_ref()),
        primary: footer.primary,
        cancel: footer.cancel,
        location,
        form,
        usage,
        size: info.size,
    }
}

fn usage_label(checks: &Checks, same_file: bool, size: u64, free: Option<u64>) -> gtk::Label {
    let note = if checks.blocker().is_some() {
        gettext("Installation blocked")
    } else if same_file {
        gettext("Already installed")
    } else {
        space_summary(size, free)
    };
    wrapped(&note, &["ox-muted", "ox-import-usage"])
}

fn install_button(
    handlers: &Handlers,
    label: &str,
    form: Rc<Form>,
    location: Rc<Location>,
) -> gtk::Button {
    let primary = review_button(label, WrapMode::WordChar);
    let install = handlers.install.clone();
    primary.connect_clicked(move |button| {
        button.set_sensitive(false);
        let (integration, menu_name) = form.chosen();
        install(Reviewed {
            integration,
            menu_name,
            mode: location.chosen(),
        });
    });
    primary
}

fn adaptive_panel(
    content: &gtk::Box,
    columns: &gtk::Box,
    footer: &Footer,
    change_caption: Option<&gtk::Label>,
) -> gtk::Widget {
    let clamp = adw::Clamp::new();
    clamp.set_maximum_size(1060);
    clamp.set_tightening_threshold(960);
    clamp.set_child(Some(content));
    let scroller = gtk::ScrolledWindow::new();
    scroller.set_hscrollbar_policy(gtk::PolicyType::Never);
    scroller.set_vexpand(true);
    scroller.set_child(Some(&clamp));

    let page = vbox(0);
    page.append(&scroller);
    page.append(&footer.bar);
    let adaptive = adw::BreakpointBin::new();
    adaptive.set_size_request(460, 120);
    let settings = columns.settings();
    let narrow = widgets::width_breakpoint(720.0, &settings);
    // The disk summary wraps, so reserve the two-row footer for larger labels.
    let tight = widgets::width_breakpoint_with_text_allowance(460.0, 180.0, &settings);
    for breakpoint in [&narrow, &tight] {
        breakpoint.add_setter(
            columns,
            "orientation",
            Some(&gtk::Orientation::Vertical.to_value()),
        );
        breakpoint.add_setter(columns, "homogeneous", Some(&false.to_value()));
    }
    tight.add_setter(
        &footer.bar,
        "orientation",
        Some(&gtk::Orientation::Vertical.to_value()),
    );
    if let Some(caption) = change_caption {
        tight.add_setter(caption, "visible", Some(&false.to_value()));
    }
    // Let long actions request less width in the compact footer.
    if let Some(caption) = footer.primary.child().and_downcast::<gtk::Label>() {
        tight.add_setter(
            &caption,
            "natural-wrap-mode",
            Some(&gtk::NaturalWrapMode::Inherit.to_value()),
        );
    }
    adaptive.set_child(Some(&page));
    adaptive.add_breakpoint(narrow);
    adaptive.add_breakpoint(tight);
    adaptive.upcast()
}

fn file_head(
    info: &AppImageInfo,
    icon: Option<gtk::gdk::Texture>,
    handlers: &Handlers,
    allow_change: bool,
) -> (gtk::Box, Option<gtk::Label>) {
    let head = hbox(12);
    head.add_css_class("ox-file-head");
    head.append(&widgets::app_tile_texture(&info.name, icon, 44));
    let names = vbox(2);
    names.set_valign(gtk::Align::Center);
    names.set_hexpand(true);
    names.append(&ellipsized(&info.name, &["ox-display"]));
    let filename = file_name(&info.path);
    let name = ellipsized(&filename, &["ox-mono-small", "ox-muted"]);
    name.set_tooltip_text(Some(&filename));
    names.append(&name);
    let size = widgets::human_size(info.size);
    let summary = match info.version.as_deref() {
        Some(version) => fill("Version {} · {}", &[version, &size]),
        None => size,
    };
    names.append(&wrapped(&summary, &["ox-muted", "ox-label"]));
    head.append(&names);
    let caption = allow_change.then(|| change_file_action(&head, handlers));
    (head, caption)
}

fn change_file_action(head: &gtk::Box, handlers: &Handlers) -> gtk::Label {
    let title = gettext("Change file…");
    let change = gtk::Button::new();
    change.add_css_class("ox-outline");
    change.set_valign(gtk::Align::Center);
    change.set_tooltip_text(Some(&title));
    change.update_property(&[gtk::accessible::Property::Label(&title)]);
    let content = hbox(6);
    let icon = gtk::Image::from_icon_name("document-open-symbolic");
    icon.set_accessible_role(gtk::AccessibleRole::Presentation);
    content.append(&icon);
    let caption = gtk::Label::new(Some(&title));
    content.append(&caption);
    change.set_child(Some(&content));
    connect_change_file(&change, handlers);
    head.append(&change);
    caption
}

fn connect_change_file(change: &gtk::Button, handlers: &Handlers) {
    let open = handlers.change_file.clone();
    change.connect_clicked(move |_| open());
}

fn review_button(title: &str, wrap_mode: WrapMode) -> gtk::Button {
    let button = gtk::Button::with_label(title);
    if let Some(caption) = button.child().and_downcast::<gtk::Label>() {
        caption.set_wrap(true);
        caption.set_wrap_mode(wrap_mode);
        // Prefer a full line when there is room, even in a taller footer.
        caption.set_natural_wrap_mode(gtk::NaturalWrapMode::None);
        caption.set_justify(gtk::Justification::Center);
    }
    button
}

fn file_details(info: &AppImageInfo, format_check: &Check) -> adw::ExpanderRow {
    let row = adw::ExpanderRow::new();
    row.set_title(&gettext("File details and checks"));
    row.set_subtitle(&gettext("App ID, updates, SHA-256"));
    let body = vbox(8);
    body.add_css_class("ox-import-expanded");
    if format_check.level == Level::Ok {
        body.append(&check_row(format_check));
    }
    let text = |t: &str| -> gtk::Widget { label(t, &[]).upcast() };
    let size = hbox(6);
    size.append(&mono(&widgets::human_size(info.size)));
    let format = match &info.compression {
        Some(c) if c == "DwarFS" => "(DwarFS)".to_owned(),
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
            info.update_info.as_deref().map(raw).unwrap_or_else(|| {
                widgets::wrapped(&gettext("No update info embedded"), &["ox-muted"]).upcast()
            }),
        ),
        (
            gettext("SHA-256"),
            copy_value(raw(&info.sha256), CopyValue::Sha256(&info.sha256)),
        ),
    ]);
    body.append(&grid);
    body.append(&wrapped(
        &gettext("Compare the SHA-256 above with the one the publisher lists."),
        &["ox-muted"],
    ));
    if info.self_updating {
        body.append(&wrapped(
            &gettext("Updates itself. Oxilift won’t check it for updates."),
            &["ox-muted"],
        ));
    }
    body.append(&wrapped(
        &gettext(
            "AppImages aren’t sandboxed: this one can read your home folder and use the network.",
        ),
        &["ox-muted"],
    ));
    add_disclosure_body(&row, &body);
    row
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

fn check_summary(checks: &Checks) -> gtk::Box {
    let summary = vbox(0);
    summary.add_css_class("ox-panel");
    summary.add_css_class("ox-import-checks");
    summary.append(&check_row(&checks.system));
    if checks.format.level != Level::Ok {
        summary.append(&check_row(&checks.format));
    }
    summary.append(&check_row(&checks.signature));
    summary
}

fn check_row(check: &Check) -> gtk::Box {
    let (icon, class) = match check.level {
        Level::Ok => ("object-select-symbolic", "ox-import-ok"),
        Level::Warn => ("dialog-warning-symbolic", "ox-import-warn"),
        Level::Error => ("dialog-error-symbolic", "ox-import-error"),
        Level::Info => ("help-about-symbolic", "ox-muted"),
    };
    let row = hbox(8);
    row.add_css_class("ox-import-check-row");
    row.add_css_class(class);
    let image = gtk::Image::from_icon_name(icon);
    image.set_valign(gtk::Align::Start);
    image.set_accessible_role(gtk::AccessibleRole::Presentation);
    row.append(&image);
    let text = wrapped(&check.text, &[]);
    text.set_hexpand(true);
    row.append(&text);
    row
}

fn existing_banner(info: &AppImageInfo, record: &AppRecord, same_file: bool) -> gtk::Widget {
    let current = record.version.as_deref().unwrap_or("—");
    let installed = fill("{} {} is already installed.", &[&record.name, current]);
    let rest = if same_file {
        gettext("This is the same file, so there is nothing to install.")
    } else if info.sha256 == record.sha256 {
        gettext("This will reinstall the recorded version.")
    } else if info.version.as_deref() == record.version.as_deref() {
        gettext("This will replace it. The current version stays available for rollback if its file is unchanged.")
    } else {
        fill(
            "This will install as an update. {} stays available for rollback if its file is unchanged.",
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

fn space_summary(size: u64, free: Option<u64>) -> String {
    let mut text = widgets::human_size(size);
    if let Some(free) = free {
        text.push_str(&fill(" · {} free", &[&widgets::human_size(free)]));
    }
    text
}

struct Footer {
    bar: gtk::Box,
    primary: gtk::Button,
    cancel: gtk::Button,
}

fn footer(usage: &gtk::Label, primary: gtk::Button, handlers: &Handlers) -> Footer {
    let bar = hbox(8);
    bar.add_css_class("ox-import-footer");
    primary.add_css_class("suggested-action");
    usage.set_hexpand(true);
    usage.set_valign(gtk::Align::Center);
    bar.append(usage);
    let cancel = review_button(&gettext("Cancel"), WrapMode::Word);
    let h = handlers.cancel.clone();
    cancel.connect_clicked(move |_| h());
    let actions = hbox(8);
    actions.set_halign(gtk::Align::End);
    actions.set_valign(gtk::Align::Center);
    actions.append(&cancel);
    actions.append(&primary);
    bar.append(&actions);
    focus_review(&bar, &primary);
    Footer {
        bar,
        primary,
        cancel,
    }
}

fn focus_review(bar: &gtk::Box, primary: &gtk::Button) {
    let saved = Rc::new(RefCell::new(None::<glib::WeakRef<gtk::Widget>>));
    let previous = saved.clone();
    bar.connect_unmap(move |bar| {
        if widgets::hidden_by_breakpoint(bar) {
            let focus = bar.parent().and_then(|page| {
                page.root()
                    .and_then(|root| root.focus())
                    .filter(|w| w.is_ancestor(&page))
            });
            previous.replace(focus.map(|widget| widget.downgrade()));
        }
    });
    let primary = primary.downgrade();
    bar.connect_map(move |bar| {
        if let Some(previous) = saved.take() {
            // GTK can still clear the old focus in the frame that remaps the review.
            bar.add_tick_callback(move |_, _| {
                if let Some(widget) = previous.upgrade() {
                    widget.grab_focus();
                }
                glib::ControlFlow::Break
            });
        } else if let Some(button) = primary.upgrade() {
            button.grab_focus();
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[gtk::test]
    #[ignore = "requires a GTK display"]
    fn review_button_prefers_a_full_line_even_when_tall_enough_to_wrap() {
        let button = review_button("Installa aggiornamento", WrapMode::WordChar);
        let horizontal = gtk::Orientation::Horizontal;
        let vertical = gtk::Orientation::Vertical;
        let (_, full_width, ..) = button.measure(horizontal, -1);
        let (_, line_height, ..) = button.measure(vertical, full_width);
        let (minimum, preferred, ..) = button.measure(horizontal, line_height * 2);

        assert_eq!(preferred, full_width);
        assert!(
            minimum < full_width,
            "the long action must still be able to wrap"
        );
    }
}
