//! Update history, newest first, in the same scroll area as the updates.

use adw::prelude::*;
use oxilift_core::updates::{FailureReason, HistoryEntry};

use crate::i18n::{fill, gettext};
use crate::widgets::{self, ellipsized, hbox, label, vbox};

const RECENT: usize = 3;
const SHOWN: usize = 50;

pub(super) struct Pane {
    root: gtk::Box,
    empty: gtk::Label,
    recent: gtk::Box,
    earlier: gtk::Expander,
    older: gtk::Box,
}

impl Pane {
    pub fn new() -> Self {
        let root = vbox(8);
        root.add_css_class("ox-history");
        let head = hbox(12);
        let title = label(&gettext("History"), &["ox-section-title"]);
        title.set_accessible_role(gtk::AccessibleRole::Heading);
        head.append(&title);
        let empty = widgets::wrapped(&gettext("No activity recorded."), &["ox-muted", "ox-label"]);
        head.append(&empty);
        root.append(&head);

        let recent = vbox(0);
        recent.set_accessible_role(gtk::AccessibleRole::List);
        root.append(&recent);
        let older = vbox(0);
        older.set_accessible_role(gtk::AccessibleRole::List);
        let earlier = gtk::Expander::new(Some(&gettext("Earlier activity")));
        earlier.add_css_class("ox-update-disclosure");
        earlier.set_child(Some(&older));
        root.append(&earlier);
        Self {
            root,
            empty,
            recent,
            earlier,
            older,
        }
    }

    pub fn widget(&self) -> &gtk::Box {
        &self.root
    }

    pub fn show(&self, history: &[HistoryEntry], name_of: impl Fn(&str) -> Option<String>) {
        super::clear(&self.recent);
        super::clear(&self.older);
        self.empty.set_visible(history.is_empty());
        self.recent.set_visible(!history.is_empty());
        self.earlier.set_visible(history.len() > RECENT);
        let now = widgets::now();
        for (index, h) in history.iter().take(SHOWN).enumerate() {
            let name = name_of(&h.app_id).unwrap_or_else(|| h.name.clone());
            let list = if index < RECENT {
                &self.recent
            } else {
                &self.older
            };
            list.append(&item(h, &name, now));
        }
    }
}

fn item(h: &HistoryEntry, name: &str, now: u64) -> gtk::Widget {
    let row = hbox(10);
    row.add_css_class("ox-history-item");
    row.set_accessible_role(gtk::AccessibleRole::ListItem);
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
    image.set_accessible_role(gtk::AccessibleRole::Presentation);
    row.append(&image);
    let text = vbox(2);
    text.set_hexpand(true);
    text.append(&ellipsized(name, &["ox-label", "ox-row-title"]));
    let from = h.from.as_deref().unwrap_or("—");
    let to = h.to.as_deref().unwrap_or("—");
    let mut change = format!("{outcome} · {from} → {to}");
    if h.delta && h.bytes_downloaded > 0 {
        change.push_str(&fill(
            " · delta {}",
            &[&widgets::human_size(h.bytes_downloaded).replace(' ', "\u{a0}")],
        ));
    }
    text.append(&widgets::wrapped(&change, &["ox-label", "ox-muted"]));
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
