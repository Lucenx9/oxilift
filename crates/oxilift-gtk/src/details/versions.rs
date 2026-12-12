//! Versions & rollback: available, current and kept versions.

use adw::prelude::*;
use gtk::glib;
use oxilift_core::library::KeptVersion;

use super::parts::{caption, panel, small_button, Ctx};
use super::{short_date, DetailsAction};
use crate::i18n::{fill, gettext, pgettext, plural};
use crate::widgets::{self, hbox, label};

pub(super) struct Card {
    pub widget: gtk::Widget,
    rollback: Vec<(KeptVersion, gtk::Button)>,
    in_use: gtk::Label,
}

impl Card {
    pub(super) fn set_running(&self, running: bool) {
        self.in_use.set_visible(running);
    }

    pub(super) fn focused_rollback(&self) -> Option<&KeptVersion> {
        self.rollback
            .iter()
            .find_map(|(version, button)| button.is_focus().then_some(version))
    }

    pub(super) fn focus_rollback(&self, version: &KeptVersion) -> bool {
        self.rollback
            .iter()
            .find(|(candidate, _)| candidate == version)
            .is_some_and(|(_, button)| button.is_sensitive() && button.grab_focus())
    }
}

pub(super) fn versions(ctx: &Ctx) -> Card {
    let keep = ctx.backend.config.borrow().storage.keep_versions.max(1); // D37
    let keep = usize::try_from(keep).unwrap_or(usize::MAX);
    let (card, body) = panel(
        &gettext("Versions & rollback"),
        Some(&caption(&plural(
            "Keeps {n} previous",
            "Keeps {n} previous",
            keep,
        ))),
        true,
    );
    if let Some(next) = &ctx.entry.update {
        let install = small_button(&gettext("Install"));
        let emit = ctx.emit.clone();
        let id = ctx.record.id.clone();
        install.connect_clicked(move |_| emit(DetailsAction::Update(id.clone())));
        body.append(&row(
            next,
            &pgettext("version", "Available"),
            &install.upcast(),
            "available",
        ));
    }
    let r = &ctx.record;
    let current_note = fill("Current · installed {}", &[&short_date(r.installed_at)]);
    let in_use = label(&gettext("In use"), &["ox-ok", "ox-label"]);
    in_use.set_visible(ctx.entry.running);
    body.append(&row(
        r.version.as_deref().unwrap_or("—"),
        &current_note,
        in_use.upcast_ref(),
        "current",
    ));
    let mut kept: Vec<&KeptVersion> = r.versions.iter().collect();
    kept.sort_by_key(|version| std::cmp::Reverse(version.installed_at));
    let mut rollback = Vec::with_capacity(kept.len());
    for version in kept {
        let (row, button) = kept_row(ctx, version);
        body.append(&row);
        rollback.push((version.clone(), button));
    }
    Card {
        widget: card.upcast(),
        rollback,
        in_use,
    }
}

fn kept_row(ctx: &Ctx, v: &KeptVersion) -> (gtk::Box, gtk::Button) {
    let version = v.version.as_deref().unwrap_or("—");
    let button = small_button(&gettext("Roll back"));
    button.set_tooltip_text(Some(&fill("Make {} current again", &[version])));
    let size = ctx.entry.kept_sizes.get(&v.path).copied();
    button.set_sensitive(size.is_some());
    let (c, sha, name) = (ctx.clone(), v.sha256.clone(), version.to_owned());
    button.connect_clicked(move |b| {
        disable_rollback(b, || {
            if let Some(page) = c.page.upgrade() {
                page.focus();
            }
        });
        rollback(&c, sha.clone(), name.clone(), b.clone());
    });
    let note = size.map_or_else(
        || gettext("File missing"),
        |size| fill("Kept · {}", &[&widgets::human_size(size)]),
    );
    (row(version, &note, button.upcast_ref(), "kept"), button)
}

fn disable_rollback(button: &gtk::Button, focus_tab: impl FnOnce()) {
    // Disabling a focused button clears focus before the Versions card refreshes.
    if button.is_focus() {
        focus_tab();
    }
    button.set_sensitive(false);
}

fn row(version: &str, note: &str, trailing: &gtk::Widget, class: &str) -> gtk::Box {
    let row = hbox(10);
    row.add_css_class("ox-version-row");
    row.add_css_class(class);
    let v = widgets::ellipsized(version, &["ox-mono", "ox-version"]);
    v.set_size_request(64, -1);
    v.set_max_width_chars(18);
    row.append(&v);
    let n = widgets::wrapped(note, &["ox-muted", "ox-label"]);
    n.set_wrap_mode(gtk::pango::WrapMode::Word);
    n.set_hexpand(true);
    row.append(&n);
    trailing.set_valign(gtk::Align::Center);
    row.append(trailing);
    row
}

fn rollback(ctx: &Ctx, sha256: String, version: String, button: gtk::Button) {
    let ctx = ctx.clone();
    glib::spawn_future_local(async move {
        match ctx.backend.rollback(&ctx.record.id, sha256).await {
            Ok(_) => {
                ctx.toast(fill("{} is back on {}", &[&ctx.record.name, &version]));
                (ctx.emit)(DetailsAction::Changed(ctx.record.id));
            }
            Err(e) => {
                button.set_sensitive(true);
                ctx.fail(&gettext("Couldn’t roll back"), &e);
            }
        }
    });
}

pub(super) fn versions_note(ctx: &Ctx) -> gtk::Widget {
    let keep = ctx.backend.config.borrow().storage.keep_versions.max(1); // D37
    let newest = plural("the newest one", "the newest {n}", keep as usize);
    let text = fill(
        "When {} updates, the version it replaces is kept so you can roll back. Oxilift keeps {} and deletes older ones; change this in Settings → Storage. Rolling back keeps the current version too.",
        &[&ctx.record.name, &newest],
    );
    let l = label(&text, &["ox-muted"]);
    l.set_wrap(true);
    l.upcast()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[gtk::test]
    #[ignore = "requires a GTK display"]
    fn rollback_focus_distinguishes_copies_of_the_same_version() {
        let kept: KeptVersion = serde_json::from_value(serde_json::json!({
            "version": "1.0", "path": "/apps/older.AppImage",
            "sha256": "same-digest", "size": 1, "installed_at": 1,
        }))
        .unwrap();
        let mut missing = kept.clone();
        missing.path = "/apps/newer.AppImage".into();
        let disabled = gtk::Button::with_label("Roll back");
        disabled.set_sensitive(false);
        let enabled = gtk::Button::with_label("Roll back");
        let tab = gtk::Button::with_label("Versions");
        let row = hbox(0);
        row.append(&tab);
        row.append(&disabled);
        row.append(&enabled);
        let card = Card {
            widget: row.upcast(),
            rollback: vec![(missing.clone(), disabled), (kept.clone(), enabled.clone())],
            in_use: gtk::Label::new(None),
        };
        let window = gtk::Window::builder().child(&card.widget).build();
        window.present();

        assert!(card.focus_rollback(&kept));
        assert!(enabled.is_focus());
        assert_eq!(card.focused_rollback(), Some(&kept));
        assert!(!card.focus_rollback(&missing));
        disable_rollback(&enabled, || {
            tab.grab_focus();
        });
        assert!(tab.is_focus());
        assert!(!enabled.is_sensitive());
        window.close();
    }
}
