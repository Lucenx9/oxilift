//! Update history, newest first, in the same scroll area as the updates.

use adw::prelude::*;
use oxilift_core::updates::{FailureReason, HistoryEntry};

use crate::i18n::{fill, gettext};
use crate::update_center::UpdateCenter;
use crate::widgets::{self, ellipsized, hbox, label, vbox};

const SHOWN: usize = 50;

pub(super) struct Pane {
    root: gtk::Box,
    empty: gtk::Box,
    pub(super) toggle: gtk::Expander,
    list: gtk::Box,
    clear: gtk::Button,
}

impl Pane {
    pub fn new() -> Self {
        let root = vbox(0);
        root.add_css_class("ox-history");
        let title = gettext("History");
        let empty = hbox(12);
        let heading = label(&title, &["ox-section-title"]);
        heading.set_accessible_role(gtk::AccessibleRole::Heading);
        heading.set_valign(gtk::Align::BaselineCenter);
        let empty_note =
            widgets::wrapped(&gettext("No activity recorded."), &["ox-muted", "ox-label"]);
        empty_note.set_valign(gtk::Align::BaselineCenter);
        empty.append(&heading);
        empty.append(&empty_note);
        root.append(&empty);

        let list = vbox(0);
        list.set_accessible_role(gtk::AccessibleRole::List);
        let clear = gtk::Button::with_label(&gettext("Clear history…"));
        clear.add_css_class("flat");
        clear.set_halign(gtk::Align::End);
        let body = vbox(4);
        body.set_margin_top(4);
        body.append(&clear);
        body.append(&list);
        let toggle = gtk::Expander::new(None);
        toggle.add_css_class("ox-update-disclosure");
        let heading = widgets::wrapped(&title, &["ox-section-title"]);
        heading.set_hexpand(true);
        toggle.set_label_widget(Some(&heading));
        toggle.update_property(&[gtk::accessible::Property::Label(&title)]);
        toggle.set_child(Some(&body));
        root.append(&toggle);
        Self {
            root,
            empty,
            toggle,
            list,
            clear,
        }
    }

    pub fn widget(&self) -> &gtk::Box {
        &self.root
    }

    pub fn connect_clear(&self, callback: impl Fn() + 'static) {
        self.clear.connect_clicked(move |_| callback());
    }

    pub async fn clear(&self, center: &UpdateCenter) -> anyhow::Result<bool> {
        if !confirm_clear(&self.root).await {
            return Ok(false);
        }
        self.clear.set_sensitive(false);
        let result = center.clear_history().await;
        self.clear.set_sensitive(true);
        result?;
        self.toggle.set_expanded(false);
        Ok(true)
    }

    pub fn show(&self, history: &[HistoryEntry], name_of: impl Fn(&str) -> Option<String>) {
        super::clear(&self.list);
        self.empty.set_visible(history.is_empty());
        self.toggle.set_visible(!history.is_empty());
        let now = widgets::now();
        for h in history.iter().take(SHOWN) {
            let name = name_of(&h.app_id).unwrap_or_else(|| h.name.clone());
            self.list.append(&item(h, &name, now));
        }
    }
}

async fn confirm_clear(parent: &gtk::Box) -> bool {
    let dialog = adw::AlertDialog::new(
        Some(&gettext("Clear history?")),
        Some(&gettext(
            "This permanently deletes history. Installed apps and active updates stay.",
        )),
    );
    let scale = widgets::text_scale(&parent.settings());
    if scale > 2.0 {
        dialog.add_css_class("ox-compact-confirmation");
    }
    dialog.add_response("cancel", &gettext("Cancel"));
    dialog.add_response("clear", &gettext("Clear history"));
    dialog.set_response_appearance("clear", adw::ResponseAppearance::Destructive);
    dialog.set_default_response(Some("cancel"));
    dialog.set_close_response("cancel");
    dialog.choose_future(Some(parent)).await == "clear"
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
