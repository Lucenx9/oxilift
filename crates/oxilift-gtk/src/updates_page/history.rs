//! Right pane: what was updated, newest first.

use adw::prelude::*;
use oxilift_core::updates::HistoryEntry;

use crate::i18n::{fill, gettext};
use crate::widgets::{self, ellipsized, hbox, label, vbox};

const SHOWN: usize = 50;

/// The pane and the list inside it.
pub(super) fn pane() -> (gtk::Box, gtk::Box) {
    let pane = vbox(0);
    pane.add_css_class("ox-history");
    pane.set_size_request(292, -1);
    let title = label(&gettext("History"), &["ox-section-title"]);
    title.set_margin_bottom(10);
    pane.append(&title);
    let list = vbox(0);
    let scroller = gtk::ScrolledWindow::new();
    scroller.set_hscrollbar_policy(gtk::PolicyType::Never);
    scroller.set_vexpand(true);
    scroller.set_child(Some(&list));
    pane.append(&scroller);
    (pane, list)
}

/// `name_of` maps an app id to its current name (the history stores ids).
pub(super) fn show(
    list: &gtk::Box,
    history: &[HistoryEntry],
    name_of: impl Fn(&str) -> Option<String>,
) {
    while let Some(c) = list.first_child() {
        list.remove(&c);
    }
    if history.is_empty() {
        let empty = label(&gettext("Nothing updated yet."), &["ox-muted", "ox-label"]);
        list.append(&empty);
        return;
    }
    let now = widgets::now();
    for h in history.iter().rev().take(SHOWN) {
        let name = name_of(&h.app_id).unwrap_or_else(|| h.name.clone());
        list.append(&item(h, &name, now));
    }
}

fn item(h: &HistoryEntry, name: &str, now: u64) -> gtk::Widget {
    let row = hbox(10);
    row.add_css_class("ox-history-item");
    let (icon, class, outcome) = if h.ok {
        ("object-select-symbolic", "ox-ok", gettext("Updated"))
    } else {
        ("window-close-symbolic", "ox-error-text", gettext("Failed"))
    };
    let image = gtk::Image::from_icon_name(icon);
    image.add_css_class(class);
    image.set_valign(gtk::Align::Start);
    image.update_property(&[gtk::accessible::Property::Label(&outcome)]);
    row.append(&image);
    let text = vbox(2);
    text.set_hexpand(true);
    text.append(&ellipsized(name, &["ox-label", "ox-row-title"]));
    let from = h.from.as_deref().unwrap_or("—");
    let to = h.to.as_deref().unwrap_or("—");
    let mut change = format!("{from} → {to}");
    if h.delta && h.bytes_downloaded > 0 {
        change.push_str(&fill(
            " · delta {}",
            &[&widgets::human_size(h.bytes_downloaded)],
        ));
    }
    text.append(&label(&change, &["ox-mono-small", "ox-muted"]));
    if !h.note.is_empty() {
        let note = label(&h.note, &["ox-label", "ox-subtle"]);
        note.set_wrap(true);
        text.append(&note);
    }
    row.append(&text);
    let when = label(
        &widgets::relative_time(Some(h.at), now),
        &["ox-mono-small", "ox-subtle"],
    );
    when.set_valign(gtk::Align::Start);
    row.append(&when);
    row.upcast()
}
