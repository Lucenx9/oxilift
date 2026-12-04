//! Controls for preference rows (`Settings.dc.html`): switch, dropdown,
//! stepper, segmented choice, theme cards, accent swatches.

use adw::prelude::*;

use crate::widgets::{hbox, label, vbox};

/// A preference row: title and optional description on the left, the
/// control on the right. `mono` sets the description in the mono face (paths).
pub(super) struct Row<'a> {
    pub title: &'a str,
    pub description: Option<&'a str>,
    pub mono: bool,
}

impl Row<'_> {
    pub fn plain(title: &str) -> Row<'_> {
        Row {
            title,
            description: None,
            mono: false,
        }
    }

    pub fn described<'a>(title: &'a str, description: &'a str) -> Row<'a> {
        Row {
            title,
            description: Some(description),
            mono: false,
        }
    }

    /// Builds the row; also returns the description label, for rows whose
    /// description changes.
    pub fn build(&self, control: &impl IsA<gtk::Widget>) -> (gtk::Box, Option<gtk::Label>) {
        let row = hbox(16);
        row.add_css_class("ox-set-row");
        let text = vbox(2);
        text.set_hexpand(true);
        text.set_valign(gtk::Align::Center);
        let title = label(self.title, &[]);
        title.set_wrap(true);
        text.append(&title);
        let description = self.description.map(|d| {
            let classes: &[&str] = if self.mono {
                &["ox-set-desc", "ox-mono-small"]
            } else {
                &["ox-set-desc"]
            };
            let l = label(d, classes);
            l.set_wrap(true);
            l.set_wrap_mode(gtk::pango::WrapMode::WordChar);
            text.append(&l);
            l
        });
        row.append(&text);
        control.set_valign(gtk::Align::Center);
        // The control is named by the row's title for screen readers.
        control
            .as_ref()
            .update_relation(&[gtk::accessible::Relation::LabelledBy(&[title.upcast_ref()])]);
        row.append(control);
        (row, description)
    }
}

pub(super) fn switch(active: bool, on: impl Fn(bool) + 'static) -> gtk::Switch {
    let s = gtk::Switch::new();
    s.set_active(active);
    s.connect_active_notify(move |s| on(s.is_active()));
    s
}

/// A dropdown over `options` (value, label).
pub(super) fn choice<T: Copy + PartialEq + 'static>(
    options: Vec<(T, String)>,
    current: T,
    on: impl Fn(T) + 'static,
) -> gtk::DropDown {
    let labels: Vec<&str> = options.iter().map(|(_, l)| l.as_str()).collect();
    let d = gtk::DropDown::from_strings(&labels);
    d.add_css_class("ox-select");
    if let Some(i) = options.iter().position(|(v, _)| *v == current) {
        d.set_selected(u32::try_from(i).unwrap_or(0));
    }
    d.connect_selected_notify(move |d| {
        let picked = usize::try_from(d.selected())
            .ok()
            .and_then(|i| options.get(i));
        if let Some((v, _)) = picked {
            on(*v);
        }
    });
    d
}

/// − n + within `range`.
pub(super) fn stepper(
    value: u32,
    range: std::ops::RangeInclusive<u32>,
    on: impl Fn(u32) + 'static,
) -> gtk::Box {
    let b = hbox(0);
    b.add_css_class("ox-stepper");
    let less = gtk::Button::with_label("−");
    let more = gtk::Button::with_label("+");
    less.update_property(&[gtk::accessible::Property::Label(&crate::i18n::gettext(
        "Fewer",
    ))]);
    more.update_property(&[gtk::accessible::Property::Label(&crate::i18n::gettext(
        "More",
    ))]);
    let shown = label(&value.to_string(), &["ox-mono"]);
    shown.set_width_chars(2);
    shown.set_xalign(0.5);
    b.append(&less);
    b.append(&shown);
    b.append(&more);
    let current = std::rc::Rc::new(std::cell::Cell::new(value));
    let on = std::rc::Rc::new(on);
    let (lo, hi) = (*range.start(), *range.end());
    let sync = {
        let (less, more, shown) = (less.downgrade(), more.downgrade(), shown.downgrade());
        move |v: u32| {
            if let (Some(l), Some(m), Some(s)) = (less.upgrade(), more.upgrade(), shown.upgrade()) {
                l.set_sensitive(v > lo);
                m.set_sensitive(v < hi);
                s.set_text(&v.to_string());
            }
        }
    };
    sync(value);
    for (button, delta) in [(&less, -1i64), (&more, 1)] {
        let (current, on, sync) = (current.clone(), on.clone(), sync.clone());
        button.connect_clicked(move |_| {
            let next = i64::from(current.get()) + delta;
            let next = u32::try_from(next).unwrap_or(lo).clamp(lo, hi);
            current.set(next);
            sync(next);
            on(next);
        });
    }
    b
}

/// A button that can be one of a group (toggle or radio).
trait Choice: Clone + 'static {
    fn join(&self, first: &Self);
    fn set(&self, active: bool);
    fn on_toggled(&self, f: impl Fn(bool) + 'static);
}

impl Choice for gtk::ToggleButton {
    fn join(&self, first: &Self) {
        self.set_group(Some(first));
    }
    fn set(&self, active: bool) {
        self.set_active(active);
    }
    fn on_toggled(&self, f: impl Fn(bool) + 'static) {
        self.connect_toggled(move |b| f(b.is_active()));
    }
}

impl Choice for gtk::CheckButton {
    fn join(&self, first: &Self) {
        self.set_group(Some(first));
    }
    fn set(&self, active: bool) {
        self.set_active(active);
    }
    fn on_toggled(&self, f: impl Fn(bool) + 'static) {
        self.connect_toggled(move |b| f(b.is_active()));
    }
}

/// Groups the buttons so one is active (the one for `current`) and calls
/// `on` with the value picked.
fn exclusive<T: Copy + PartialEq + 'static, B: Choice>(
    items: &[(T, B)],
    current: T,
    on: impl Fn(T) + 'static,
) {
    let on = std::rc::Rc::new(on);
    for (i, (value, b)) in items.iter().enumerate() {
        if let Some((_, first)) = items.first().filter(|_| i > 0) {
            b.join(first);
        }
        b.set(*value == current);
        let (on, value) = (on.clone(), *value);
        b.on_toggled(move |active| {
            if active {
                on(value);
            }
        });
    }
}

/// Two or more linked toggle buttons, one active ("Comfortable | Compact").
pub(super) fn segmented<T: Copy + PartialEq + 'static>(
    options: Vec<(T, String)>,
    current: T,
    on: impl Fn(T) + 'static,
) -> gtk::Box {
    let b = hbox(2);
    b.add_css_class("ox-segmented");
    let items: Vec<(T, gtk::ToggleButton)> = options
        .into_iter()
        .map(|(value, text)| (value, gtk::ToggleButton::with_label(&text)))
        .collect();
    for (_, t) in &items {
        b.append(t);
    }
    exclusive(&items, current, on);
    b
}

/// Theme cards: a preview swatch over a radio button each.
pub(super) fn theme_cards<T: Copy + PartialEq + 'static>(
    options: Vec<(T, String, &'static str)>,
    current: T,
    on: impl Fn(T) + 'static,
) -> gtk::Box {
    let b = hbox(10);
    b.update_property(&[gtk::accessible::Property::Label(&crate::i18n::gettext(
        "Theme",
    ))]);
    let mut items = Vec::new();
    for (value, text, class) in options {
        let (card, radio) = theme_card(&text, class);
        b.append(&card);
        items.push((value, radio));
    }
    exclusive(&items, current, on);
    b
}

/// One theme card. The card is marked `selected` with its radio, and
/// clicking the swatch picks it too.
fn theme_card(text: &str, class: &str) -> (gtk::Box, gtk::CheckButton) {
    let card = vbox(5);
    card.add_css_class("ox-theme-card");
    let swatch = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    swatch.add_css_class("ox-theme-swatch");
    swatch.add_css_class(class);
    swatch.set_size_request(56, 38);
    swatch.set_halign(gtk::Align::Center);
    let radio = gtk::CheckButton::with_label(text);
    let c = card.downgrade();
    radio.connect_active_notify(move |r| {
        if let Some(card) = c.upgrade() {
            card.set_css_classes(&if r.is_active() {
                vec!["ox-theme-card", "selected"]
            } else {
                vec!["ox-theme-card"]
            });
        }
    });
    let click = gtk::GestureClick::new();
    let r = radio.downgrade();
    click.connect_released(move |_, _, _, _| {
        if let Some(r) = r.upgrade() {
            r.set_active(true);
        }
    });
    swatch.add_controller(click);
    card.append(&swatch);
    card.append(&radio);
    (card, radio)
}

/// Round swatches, one pressed (Copper / System accent).
pub(super) fn swatches<T: Copy + PartialEq + 'static>(
    options: Vec<(T, String, &'static str)>,
    current: T,
    on: impl Fn(T) + 'static,
) -> gtk::Box {
    let b = hbox(8);
    let mut items = Vec::new();
    for (value, name, class) in options {
        let t = gtk::ToggleButton::new();
        t.add_css_class("ox-swatch");
        t.add_css_class(class);
        t.set_tooltip_text(Some(&name));
        t.update_property(&[gtk::accessible::Property::Label(&name)]);
        b.append(&t);
        items.push((value, t));
    }
    exclusive(&items, current, on);
    b
}
