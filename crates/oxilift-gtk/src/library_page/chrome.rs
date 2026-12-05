//! Library page chrome: header bar, filter/sort/view toolbar, unmanaged
//! banner and status bar.

use std::rc::Weak;

use gtk::prelude::*;
use gtk::{gio, glib};
use oxilift_core::config::LibraryView;

use super::{Action, BuildArgs, Emit, Filter, LibraryPage, Sort};
use crate::i18n::{fill, gettext, pgettext};
use crate::widgets::{hbox, icon_button, label};

pub(super) struct Header {
    pub bar: adw::HeaderBar,
    pub count_label: gtk::Label,
    pub add_icon: gtk::Image,
    pub add_label: gtk::Label,
    pub search: gtk::SearchEntry,
    pub search_box: gtk::Box,
    pub search_toggle: gtk::Button,
    /// Compact mode: search drops down under the header.
    pub search_bar: gtk::SearchBar,
    pub compact_search: gtk::SearchEntry,
    /// Compact mode: sort as an icon button ("Filter and sort").
    pub sort_icon: gtk::MenuButton,
}

pub(super) fn header(emit: &Emit) -> Header {
    let bar = crate::widgets::header_bar();
    bar.set_show_start_title_buttons(false);
    bar.set_title_widget(Some(&hbox(0)));
    let count_label = label("", &["ox-subtle", "ox-label"]);
    // "N apps in <folder>": a deep folder must not push the header's
    // buttons off screen.
    count_label.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
    count_label.set_max_width_chars(36);
    let title_box = hbox(10);
    title_box.set_margin_start(8);
    title_box.set_margin_end(8);
    title_box.append(&label(&gettext("Library"), &["ox-title"]));
    title_box.append(&count_label);
    bar.pack_start(&title_box);

    // Label normally; icon only in compact mode (see `add_compact_setters`).
    let add_icon = gtk::Image::from_icon_name("list-add-symbolic");
    add_icon.set_visible(false);
    let add_label = gtk::Label::new(Some(&gettext("Add AppImage")));
    let add_content = hbox(0);
    add_content.append(&add_icon);
    add_content.append(&add_label);
    let add_button = gtk::Button::new();
    add_button.set_child(Some(&add_content));
    add_button.add_css_class("suggested-action");
    add_button.add_css_class("text-button");
    add_button.set_tooltip_text(Some(&gettext("Add AppImage (Ctrl+O)")));
    add_button.update_property(&[gtk::accessible::Property::Label(&gettext("Add AppImage"))]);
    add_button.set_valign(gtk::Align::Center);
    connect_emit(&add_button, emit, Action::Add);
    let check = icon_button(
        "view-refresh-symbolic",
        &gettext("Check for updates (Ctrl+U)"),
    );
    connect_emit(&check, emit, Action::CheckUpdates);

    let (search, search_box) = header_search();
    let search_toggle = icon_button("system-search-symbolic", &gettext("Search (Ctrl+K)"));
    search_toggle.set_visible(false);
    let (search_bar, compact_search) = compact_search_bar(&search);
    let sort_icon = compact_sort_button();

    bar.pack_end(&add_button);
    bar.pack_end(&check);
    bar.pack_end(&search_box);
    bar.pack_end(&sort_icon);
    bar.pack_end(&search_toggle);
    Header {
        bar,
        count_label,
        add_icon,
        add_label,
        search,
        search_box,
        search_toggle,
        search_bar,
        compact_search,
        sort_icon,
    }
}

fn header_search() -> (gtk::SearchEntry, gtk::Box) {
    let search = gtk::SearchEntry::new();
    search.set_placeholder_text(Some(&gettext("Search apps")));
    search.connect_stop_search(|search| search.set_text(""));
    search.update_property(&[gtk::accessible::Property::Label(&gettext("Search apps"))]);
    search.add_css_class("ox-search");
    search.set_width_chars(10);
    search.set_max_width_chars(18);
    search.set_valign(gtk::Align::Center);
    let kbd = label("Ctrl K", &["ox-kbd"]);
    kbd.set_accessible_role(gtk::AccessibleRole::Presentation);
    kbd.set_valign(gtk::Align::Center);
    let search_box = hbox(0);
    search_box.add_css_class("ox-search-box");
    search_box.set_valign(gtk::Align::Center);
    search_box.append(&search);
    search_box.append(&kbd);
    (search, search_box)
}

/// Compact mode's search: a bar under the header whose field mirrors the
/// header's (one query, two places to type it).
fn compact_search_bar(search: &gtk::SearchEntry) -> (gtk::SearchBar, gtk::SearchEntry) {
    let compact_search = gtk::SearchEntry::new();
    compact_search.set_placeholder_text(Some(&gettext("Search apps")));
    compact_search.update_property(&[gtk::accessible::Property::Label(&gettext("Search apps"))]);
    compact_search.set_hexpand(true);
    compact_search
        .bind_property("text", search, "text")
        .bidirectional()
        .build();
    let search_bar = gtk::SearchBar::new();
    search_bar.set_child(Some(&compact_search));
    search_bar.connect_entry(&compact_search);
    search_bar.set_show_close_button(true);
    search_bar.set_visible(false);
    (search_bar, compact_search)
}

/// Compact mode's "Sort" icon button (same menu as the toolbar).
fn compact_sort_button() -> gtk::MenuButton {
    let sort_icon = gtk::MenuButton::new();
    sort_icon.set_icon_name("view-sort-descending-symbolic");
    // Muted like the search and refresh icons beside it.
    sort_icon.add_css_class("ox-icon");
    sort_icon.set_menu_model(Some(&sort_menu()));
    sort_icon.set_valign(gtk::Align::Center);
    sort_icon.set_tooltip_text(Some(&gettext("Sort")));
    sort_icon.update_property(&[gtk::accessible::Property::Label(&gettext("Sort"))]);
    sort_icon.set_visible(false);
    sort_icon
}

/// Emits a fixed action when `button` is clicked.
pub(super) fn connect_emit(button: &gtk::Button, emit: &Emit, action: Action) {
    let emit = emit.clone();
    button.connect_clicked(move |_| emit(action.clone()));
}

pub(super) struct Toolbar {
    pub bar: gtk::Box,
    pub chips: Vec<(Filter, gtk::ToggleButton, gtk::Label)>,
    pub sort_button: gtk::MenuButton,
    pub list_toggle: gtk::ToggleButton,
    pub grid_toggle: gtk::ToggleButton,
}

pub(super) fn toolbar(a: &BuildArgs, emit: &Emit) -> Toolbar {
    let bar = hbox(10);
    bar.set_margin_start(20);
    bar.set_margin_end(20);
    bar.set_size_request(-1, 46);

    let segmented = segmented_group(&gettext("Filter"));
    segmented.add_css_class("ox-library-filters");
    let chips: Vec<_> = [
        (Filter::All, gettext("All")),
        // TRANSLATORS: a filter over apps; plural where the language agrees.
        (Filter::Integrated, pgettext("filter", "Integrated")),
        (Filter::Updates, gettext("Updates")),
        (Filter::Unmanaged, pgettext("filter", "Unmanaged")),
    ]
    .into_iter()
    .map(|(f, text)| filter_chip(f, &text, a))
    .collect();
    let first = chips.first().map(|(_, b, _)| b.clone());
    for (i, (_, b, _)) in chips.iter().enumerate() {
        if i > 0 {
            b.set_group(first.as_ref());
        }
        segmented.append(b);
    }
    if let Some(first) = &first {
        first.set_active(true);
    }
    segmented.set_halign(gtk::Align::Start);
    let filters = crate::widgets::horizontal_strip(&segmented);
    filters.set_hexpand(true);
    filters.set_valign(gtk::Align::Center);
    bar.append(&filters);
    let sort_button = sort_button();
    bar.append(&sort_button);

    let views = segmented_group(&gettext("View"));
    let list_toggle = view_toggle("view-list-symbolic", &gettext("List view"));
    let grid_toggle = view_toggle("view-grid-symbolic", &gettext("Grid view"));
    grid_toggle.set_group(Some(&list_toggle));
    list_toggle.set_active(true);
    for (button, view) in [
        (&list_toggle, LibraryView::List),
        (&grid_toggle, LibraryView::Grid),
    ] {
        connect_view_toggle(button, view, a.weak.clone(), emit.clone());
        views.append(button);
    }
    bar.append(&views);
    Toolbar {
        bar,
        chips,
        sort_button,
        list_toggle,
        grid_toggle,
    }
}

fn segmented_group(name: &str) -> gtk::Box {
    let b = hbox(2);
    b.add_css_class("ox-segmented");
    b.set_valign(gtk::Align::Center);
    b.update_property(&[gtk::accessible::Property::Label(name)]);
    b
}

fn filter_chip(f: Filter, text: &str, a: &BuildArgs) -> (Filter, gtk::ToggleButton, gtk::Label) {
    let b = gtk::ToggleButton::new();
    // The caption and count are child labels; name the button itself.
    b.update_property(&[gtk::accessible::Property::Label(text)]);
    let inner = hbox(6);
    inner.append(&label(text, &[]));
    let count = label("0", &["ox-count"]);
    inner.append(&count);
    b.set_child(Some(&inner));
    let q = a.query.clone();
    let filter = a.filter.clone();
    let weak = a.weak.clone();
    b.connect_toggled(move |b| {
        if !b.is_active() {
            return;
        }
        q.filter.set(Some(f));
        filter.changed(gtk::FilterChange::Different);
        if let Some(p) = weak.upgrade() {
            p.refresh_visible_state();
        }
    });
    (f, b, count)
}

fn sort_button() -> gtk::MenuButton {
    let button = gtk::MenuButton::new();
    button.add_css_class("ox-sort");
    button.set_valign(gtk::Align::Center);
    button.set_label(&fill("Sort: {}", &[&Sort::RecentlyUsed.title()]));
    button.set_menu_model(Some(&sort_menu()));
    button
}

fn sort_menu() -> gio::Menu {
    let menu = gio::Menu::new();
    for (_, id, title) in Sort::ALL {
        menu.append(Some(&gettext(title)), Some(&format!("lib.sort::{id}")));
    }
    menu
}

fn view_toggle(icon: &str, name: &str) -> gtk::ToggleButton {
    let b = gtk::ToggleButton::new();
    b.set_icon_name(icon);
    b.set_tooltip_text(Some(name));
    b.update_property(&[gtk::accessible::Property::Label(name)]);
    b
}

fn connect_view_toggle(
    button: &gtk::ToggleButton,
    view: LibraryView,
    weak: Weak<LibraryPage>,
    emit: Emit,
) {
    button.connect_toggled(move |b| {
        let Some(p) = weak.upgrade().filter(|_| b.is_active()) else {
            return;
        };
        if p.view.get() != view {
            p.view.set(view);
            p.refresh_visible_state();
            emit(Action::ViewChanged(view));
        }
    });
}

pub(super) struct Banner {
    pub bar: gtk::Box,
    pub text: gtk::Label,
}

pub(super) fn banner(weak: Weak<LibraryPage>) -> Banner {
    let bar = hbox(10);
    bar.add_css_class("ox-banner");
    bar.set_margin_start(20);
    bar.set_margin_end(20);
    bar.set_margin_bottom(10);
    bar.append(&gtk::Image::from_icon_name("help-about-symbolic"));
    let text = label("", &[]);
    text.set_wrap(true);
    text.set_hexpand(true);
    bar.append(&text);
    let review = gtk::Button::with_label(&gettext("Review"));
    review.connect_clicked(move |_| {
        if let Some(p) = weak.upgrade() {
            p.set_filter(Filter::Unmanaged);
        }
    });
    bar.append(&review);
    bar.set_visible(false);
    Banner { bar, text }
}

pub(super) struct Footer {
    pub bar: gtk::Box,
    pub check: gtk::Label,
    pub updates: gtk::Label,
    pub dir: gtk::Label,
}

pub(super) fn footer() -> Footer {
    let bar = hbox(14);
    bar.add_css_class("ox-statusbar");
    let check = crate::widgets::ellipsized("", &[]);
    let updates = crate::widgets::ellipsized("", &[]);
    let dir = crate::widgets::ellipsized("", &["ox-mono-small"]);
    dir.set_hexpand(true);
    dir.set_xalign(1.0);
    bar.append(&check);
    bar.append(&updates);
    bar.append(&dir);
    Footer {
        bar,
        check,
        updates,
        dir,
    }
}

/// `lib.sort` action backing the sort menu.
pub(super) fn install_sort_action(
    root: &adw::ToolbarView,
    a: &BuildArgs,
    button: &gtk::MenuButton,
) {
    let group = gio::SimpleActionGroup::new();
    let action = gio::SimpleAction::new_stateful(
        "sort",
        Some(glib::VariantTy::STRING),
        &"recent".to_variant(),
    );
    let sort = a.sort.clone();
    let sorter = a.sorter.clone();
    let button = button.clone();
    action.connect_activate(move |action, param| {
        let Some(id) = param.and_then(|p| p.get::<String>()) else {
            return;
        };
        action.set_state(&id.to_variant());
        let s = Sort::from_id(&id);
        sort.set(s);
        button.set_label(&fill("Sort: {}", &[&s.title()]));
        sorter.changed(gtk::SorterChange::Different);
    });
    group.add_action(&action);
    root.insert_action_group("lib", Some(&group));
}

pub(super) fn connect_search(header: &Header, a: &BuildArgs) {
    let q = a.query.clone();
    let filter = a.filter.clone();
    let weak = a.weak.clone();
    header.search.connect_search_changed(move |s| {
        *q.text.borrow_mut() = s.text().to_string();
        filter.changed(gtk::FilterChange::Different);
        if let Some(p) = weak.upgrade() {
            p.refresh_visible_state();
        }
    });
    let weak = a.weak.clone();
    header.search_toggle.connect_clicked(move |_| {
        if let Some(p) = weak.upgrade() {
            p.focus_search();
        }
    });
}
