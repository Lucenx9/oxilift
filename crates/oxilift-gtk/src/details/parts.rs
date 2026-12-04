//! Shared pieces for the details cards: the per-render context and the
//! card/row/key-value building blocks.

use std::rc::Weak;

use adw::prelude::*;
use gtk::glib;
use oxilift_core::library::{AppRecord, AppSettings};

use super::{DetailsAction, DetailsPage, Emit};
use crate::backend::{Backend, Entry};
use crate::i18n::fill;
use crate::widgets::{hbox, label, vbox};

/// Everything a card needs: the app, the backend and the way back out.
#[derive(Clone)]
pub(super) struct Ctx {
    pub backend: std::rc::Rc<Backend>,
    pub entry: Entry,
    pub record: AppRecord,
    pub emit: Emit,
    pub page: Weak<DetailsPage>,
}

impl Ctx {
    pub fn toast(&self, text: String) {
        (self.emit)(DetailsAction::Toast(text));
    }

    pub fn fail(&self, what: &str, e: &anyhow::Error) {
        self.toast(fill("{}: {}", &[what, &format!("{e:#}")]));
    }

    pub fn display(&self, path: &std::path::Path) -> String {
        self.backend.display(path)
    }

    /// Saves a settings change and reports through `done(ok)`. `quiet` keeps
    /// the page as it is (the control already shows the new state);
    /// otherwise the page re-renders when the library reloads.
    pub fn save(
        &self,
        change: impl FnOnce(&mut AppSettings) + Send + 'static,
        quiet: bool,
        done: impl FnOnce(bool) + 'static,
    ) {
        let ctx = self.clone();
        glib::spawn_future_local(async move {
            match ctx.backend.update_settings(&ctx.record.id, change).await {
                Ok(record) => {
                    if let (true, Some(page)) = (quiet, ctx.page.upgrade()) {
                        page.remember(record);
                    }
                    done(true);
                    (ctx.emit)(DetailsAction::Changed);
                }
                Err(e) => {
                    done(false);
                    ctx.fail(&crate::i18n::gettext("Couldn’t save the change"), &e);
                }
            }
        });
    }
}

/// A card. `divided` puts a rule under the header (list-style cards).
/// Returns the card and the body to fill.
pub(super) fn panel(
    title: &str,
    trailing: Option<&gtk::Widget>,
    divided: bool,
) -> (gtk::Box, gtk::Box) {
    let card = vbox(0);
    card.add_css_class("ox-panel");
    let header = hbox(4);
    header.add_css_class("ox-panel-header");
    if divided {
        header.add_css_class("divided");
    }
    let t = label(title, &["ox-section-title"]);
    t.set_hexpand(true);
    header.append(&t);
    if let Some(w) = trailing {
        header.append(w);
    }
    card.append(&header);
    let body = vbox(0);
    body.add_css_class("ox-panel-body");
    if !divided {
        body.add_css_class("plain");
    }
    card.append(&body);
    (card, body)
}

/// Header caption on the right of a card title.
pub(super) fn caption(text: &str) -> gtk::Widget {
    label(text, &["ox-mono-small", "ox-subtle"]).upcast()
}

/// Preference row: title (+ optional mono subtitle) on the left, control right.
pub(super) fn pref_row(
    title: &gtk::Widget,
    subtitle: Option<&str>,
    control: &impl IsA<gtk::Widget>,
) -> gtk::Box {
    let row = hbox(10);
    row.add_css_class("ox-pref-row");
    let text = vbox(1);
    text.set_valign(gtk::Align::Center);
    text.set_hexpand(true);
    text.append(title);
    if let Some(s) = subtitle {
        text.append(&crate::widgets::ellipsized(
            s,
            &["ox-mono-small", "ox-subtle"],
        ));
    }
    row.append(&text);
    control.set_valign(gtk::Align::Center);
    row.append(control);
    row
}

/// Two-column key/value grid (92 px keys).
pub(super) fn kv_grid(rows: Vec<(String, gtk::Widget)>) -> gtk::Grid {
    let grid = gtk::Grid::new();
    grid.set_column_spacing(10);
    grid.set_row_spacing(7);
    grid.add_css_class("ox-kv");
    for (i, (key, value)) in rows.into_iter().enumerate() {
        let row = i32::try_from(i).unwrap_or(i32::MAX);
        let k = label(&key, &["ox-subtle"]);
        k.set_size_request(92, -1);
        k.set_valign(gtk::Align::Start);
        grid.attach(&k, 0, row, 1, 1);
        value.set_hexpand(true);
        grid.attach(&value, 1, row, 1, 1);
    }
    grid
}

/// Mono value that can be selected and copied.
pub(super) fn mono(text: &str) -> gtk::Widget {
    let l = crate::widgets::ellipsized(text, &["ox-mono"]);
    l.set_selectable(true);
    l.upcast()
}

/// Small text button (24 px, used inside cards).
pub(super) fn small_button(text: &str) -> gtk::Button {
    let b = gtk::Button::with_label(text);
    b.add_css_class("ox-small");
    b.set_valign(gtk::Align::Center);
    b
}

/// Icon + text status; never color alone.
pub(super) fn status_line(icon: &str, text: &str, class: &str) -> gtk::Widget {
    let b = hbox(4);
    b.add_css_class(class);
    let image = gtk::Image::from_icon_name(icon);
    image.set_accessible_role(gtk::AccessibleRole::Presentation);
    b.append(&image);
    b.append(&gtk::Label::new(Some(text)));
    b.upcast()
}
