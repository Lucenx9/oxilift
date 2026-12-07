//! Card building blocks shared by the details and import screens: the
//! titled panel, preference rows, key/value grids and status lines.

use adw::prelude::*;

use crate::i18n::{fill, gettext, plural};
use crate::widgets::{hbox, label, vbox, wrapped};

/// A card. `divided` puts a rule under the header (list-style cards).
/// Returns the card and the body to fill.
pub fn panel(title: &str, trailing: Option<&gtk::Widget>, divided: bool) -> (gtk::Box, gtk::Box) {
    let card = vbox(0);
    card.add_css_class("ox-panel");
    let header = hbox(4);
    header.add_css_class("ox-panel-header");
    if divided {
        header.add_css_class("divided");
    }
    let t = wrapped(title, &["ox-section-title"]);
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
pub fn caption(text: &str) -> gtk::Widget {
    wrapped(text, &["ox-mono-small", "ox-subtle"]).upcast()
}

/// Preference row: title (+ optional mono subtitle) on the left, control right.
pub fn pref_row(
    title: &gtk::Widget,
    subtitle: Option<&str>,
    control: &impl IsA<gtk::Widget>,
) -> gtk::Box {
    let row = hbox(10);
    row.add_css_class("ox-pref-row");
    let text = vbox(1);
    text.set_valign(gtk::Align::Center);
    text.set_hexpand(true);
    if let Some(title) = title.downcast_ref::<gtk::Label>() {
        title.set_wrap(true);
        title.set_wrap_mode(gtk::pango::WrapMode::WordChar);
    }
    text.append(title);
    if let Some(s) = subtitle {
        let path = crate::widgets::ellipsized(s, &["ox-mono-small", "ox-subtle"]);
        path.set_ellipsize(gtk::pango::EllipsizeMode::Start);
        text.append(&path);
    }
    row.append(&text);
    control.set_valign(gtk::Align::Center);
    row.append(control);
    row
}

/// Two-column key/value grid (92 px keys).
pub fn kv_grid(rows: Vec<(String, gtk::Widget)>) -> gtk::Grid {
    let grid = gtk::Grid::new();
    grid.set_column_spacing(10);
    grid.set_row_spacing(7);
    grid.add_css_class("ox-kv");
    for (i, (key, value)) in rows.into_iter().enumerate() {
        let row = i32::try_from(i).unwrap_or(i32::MAX);
        let baseline = value.is::<gtk::Label>() || value.is::<gtk::Box>();
        let k = label(&key, &["ox-subtle"]);
        k.set_size_request(92, -1);
        k.set_wrap(true);
        k.set_wrap_mode(gtk::pango::WrapMode::WordChar);
        if baseline {
            grid.set_row_baseline_position(row, gtk::BaselinePosition::Top);
            k.set_valign(gtk::Align::BaselineCenter);
            value.set_valign(gtk::Align::BaselineCenter);
        } else {
            k.set_valign(gtk::Align::Start);
        }
        grid.attach(&k, 0, row, 1, 1);
        value.set_hexpand(true);
        grid.attach(&value, 1, row, 1, 1);
    }
    grid
}

/// Mono value that can be selected and copied.
pub fn mono(text: &str) -> gtk::Widget {
    let l = crate::widgets::ellipsized(text, &["ox-mono"]);
    l.set_selectable(true);
    l.upcast()
}

pub enum CopyValue<'a> {
    Path(&'a std::path::Path),
    Sha256(&'a str),
}

/// Pair a displayed value with the button that copies its full text.
pub fn copy_value(value: gtk::Widget, content: CopyValue<'_>) -> gtk::Widget {
    let (full, action, confirmation) = match content {
        CopyValue::Path(path) => (
            path.to_string_lossy().into_owned(),
            gettext("Copy path"),
            gettext("Path copied"),
        ),
        CopyValue::Sha256(hash) => (
            hash.to_owned(),
            gettext("Copy SHA-256"),
            gettext("SHA-256 copied"),
        ),
    };
    let row = hbox(6);
    row.set_baseline_position(gtk::BaselinePosition::Center);
    value.set_hexpand(true);
    value.set_valign(gtk::Align::BaselineCenter);
    row.append(&value);
    let button = crate::widgets::icon_button("edit-copy-symbolic", &action);
    button.connect_clicked(move |b| {
        b.clipboard().set_text(&full);
        if let Some(overlay) = b
            .ancestor(adw::ToastOverlay::static_type())
            .and_downcast::<adw::ToastOverlay>()
        {
            overlay.add_toast(adw::Toast::new(&confirmation));
        }
    });
    row.append(&button);
    row.upcast()
}

/// Small text button (24 px, used inside cards).
pub fn small_button(text: &str) -> gtk::Button {
    let b = gtk::Button::with_label(text);
    b.add_css_class("ox-small");
    b.set_valign(gtk::Align::Center);
    b
}

/// Icon + text status; never color alone.
pub fn status_line(icon: &str, text: &str, class: &str) -> gtk::Widget {
    let b = hbox(4);
    b.add_css_class(class);
    let image = gtk::Image::from_icon_name(icon);
    image.set_accessible_role(gtk::AccessibleRole::Presentation);
    b.append(&image);
    b.append(&wrapped(text, &[]));
    b.upcast()
}

/// "Open obsidian:// links", "Open 3 file types", or why it is off.
pub fn handler_title(mime_types: &[String]) -> (String, bool) {
    let schemes: Vec<String> = mime_types
        .iter()
        .filter_map(|m| m.strip_prefix("x-scheme-handler/"))
        .map(|s| format!("{s}://"))
        .collect();
    let files = mime_types.len() - schemes.len();
    let title = match (schemes.is_empty(), files) {
        (false, 0) => fill("Open {} links", &[&schemes.join(", ")]),
        (false, n) => fill(
            "Open {} links and {}",
            &[
                &schemes.join(", "),
                &plural("{n} file type", "{n} file types", n),
            ],
        ),
        (true, 0) => gettext("Opens no file types or links"),
        (true, n) => plural("Open {n} file type", "Open {n} file types", n),
    };
    (title, !mime_types.is_empty())
}

#[cfg(test)]
mod tests {
    use super::handler_title;

    #[test]
    fn handler_titles() {
        let m = |v: &[&str]| v.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        assert_eq!(
            handler_title(&m(&["x-scheme-handler/obsidian"])),
            ("Open obsidian:// links".to_owned(), true)
        );
        assert_eq!(
            handler_title(&m(&["image/png", "image/svg+xml"])),
            ("Open 2 file types".to_owned(), true)
        );
        assert!(!handler_title(&[]).1);
    }
}
