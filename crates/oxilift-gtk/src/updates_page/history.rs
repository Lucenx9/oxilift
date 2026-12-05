//! Right pane: what was updated, newest first.

use adw::prelude::*;
use oxilift_core::updates::{FailureReason, HistoryEntry};

use crate::i18n::{fill, gettext};
use crate::widgets::{self, ellipsized, hbox, label, vbox};

const SHOWN: usize = 50;

pub(super) struct Pane {
    root: gtk::Box,
    list: gtk::Box,
    side: gtk::Box,
    below: gtk::Box,
}

impl Pane {
    pub fn new(side: &gtk::Box, below: &gtk::Box) -> Self {
        let pane = vbox(0);
        pane.add_css_class("ox-history");
        pane.set_size_request(248, -1);
        pane.set_hexpand(false);
        let title = label(&gettext("History"), &["ox-section-title"]);
        title.set_valign(gtk::Align::Start);
        pane.append(&title);
        let list = vbox(0);
        let scroller = gtk::ScrolledWindow::new();
        scroller.set_hscrollbar_policy(gtk::PolicyType::Never);
        scroller.set_vexpand(true);
        scroller.set_hexpand(true);
        scroller.set_propagate_natural_height(true);
        scroller.set_max_content_height(260);
        scroller.set_child(Some(&list));
        pane.append(&scroller);
        side.append(&pane);
        Self {
            root: pane,
            list,
            side: side.clone(),
            below: below.clone(),
        }
    }

    pub fn show(
        &self,
        history: &[HistoryEntry],
        narrow: bool,
        name_of: impl Fn(&str) -> Option<String>,
    ) {
        let stacked = narrow || history.is_empty();
        if self.root.has_css_class("stacked") != stacked {
            stack(&self.root, &self.side, &self.below, stacked);
        }
        let empty = history.is_empty();
        self.root.set_orientation(if empty {
            gtk::Orientation::Horizontal
        } else {
            gtk::Orientation::Vertical
        });
        self.root.set_spacing(if empty { 12 } else { 8 });
        show(&self.list, history, name_of);
    }
}

/// Compact: History moves under the lists, into their scroller, so the
/// lists keep the height and there is one scrollbar. Wide: back to the side.
fn stack(pane: &gtk::Box, side_by_side: &gtk::Box, lists: &gtk::Box, stacked: bool) {
    let (from, to) = if stacked {
        (side_by_side, lists)
    } else {
        (lists, side_by_side)
    };
    pane.set_size_request(if stacked { -1 } else { 248 }, -1);
    from.remove(pane);
    to.append(pane);
    if let Some(scroller) = pane.last_child().and_downcast::<gtk::ScrolledWindow>() {
        scroller.set_vscrollbar_policy(if stacked {
            gtk::PolicyType::Never
        } else {
            gtk::PolicyType::Automatic
        });
    }
    if stacked {
        pane.add_css_class("stacked");
    } else {
        pane.remove_css_class("stacked");
    }
}

/// `name_of` maps an app id to its current name (the history stores ids).
fn show(list: &gtk::Box, history: &[HistoryEntry], name_of: impl Fn(&str) -> Option<String>) {
    while let Some(c) = list.first_child() {
        list.remove(&c);
    }
    if history.is_empty() {
        let empty = label(&gettext("Nothing updated yet."), &["ox-muted", "ox-label"]);
        list.append(&empty);
        return;
    }
    let now = widgets::now();
    for h in history.iter().take(SHOWN) {
        let name = name_of(&h.app_id).unwrap_or_else(|| h.name.clone());
        list.append(&item(h, &name, now));
    }
}

fn item(h: &HistoryEntry, name: &str, now: u64) -> gtk::Widget {
    let row = hbox(10);
    row.add_css_class("ox-history-item");
    let (icon, class, outcome) = if h.ok {
        ("object-select-symbolic", "ox-ok", gettext("Updated"))
    } else if h.note == "cancelled" {
        ("window-close-symbolic", "ox-muted", gettext("Cancelled"))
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
            &[&widgets::human_size(h.bytes_downloaded).replace(' ', "\u{a0}")],
        ));
    }
    text.append(&widgets::wrapped(&change, &["ox-mono-small", "ox-muted"]));
    if let Some(note) = history_note(h) {
        text.append(&widgets::wrapped(&note, &["ox-label", "ox-subtle"]));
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

fn history_note(entry: &HistoryEntry) -> Option<String> {
    if let Some(reason) = entry.failure {
        return Some(widgets::update_failure_text(reason));
    }
    match entry.note.as_str() {
        "unverified" if entry.ok => Some(gettext("Not verified")),
        "" | "cancelled" => None,
        note if entry.ok => Some(note.to_owned()),
        note => Some(widgets::update_failure_text(legacy_failure(note))),
    }
}

/// Older history stores the error's Display string without a reason.
fn legacy_failure(note: &str) -> FailureReason {
    use FailureReason::*;

    [
        ("no published SHA-256 checksum", NoChecksum),
        ("checksum mismatch:", ChecksumMismatch),
        ("size mismatch:", SizeMismatch),
        ("AppImage exceeds the ", ImageTooLarge),
        ("downloaded AppImage has id ", WrongApp),
        ("downloaded AppImage has architecture ", WrongArchitecture),
        ("installed app ", AppChanged),
        ("effective update source for ", AppChanged),
        ("HTTP request failed:", Network),
        ("HTTP request timed out:", Timeout),
        ("invalid zsync control file:", InvalidDownload),
        ("invalid HTTP range response:", InvalidDownload),
    ]
    .into_iter()
    .find_map(|(prefix, reason)| note.starts_with(prefix).then_some(reason))
    .unwrap_or(Other)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn older_failures_use_the_same_reasons_as_new_history() {
        assert_eq!(
            legacy_failure("checksum mismatch: expected aaaa, got bbbb"),
            FailureReason::ChecksumMismatch
        );
        assert_eq!(legacy_failure("filesystem error"), FailureReason::Other);
    }
}
