//! Library header, search controls, and collection summary.

use std::cell::Cell;
use std::rc::Weak;

use gtk::prelude::*;
use gtk::{gio, glib};
use oxilift_core::config::LibraryView;

use super::{Action, BuildArgs, Emit, Filter, LibraryPage, Sort};
use crate::i18n::{fill, gettext, plural};
use crate::widgets::{ellipsized, hbox, label, vbox};

pub(super) struct Header {
    pub bar: adw::HeaderBar,
    pub add_label: gtk::Label,
    pub check_label: gtk::Label,
}

pub(super) fn header(emit: &Emit) -> Header {
    let bar = crate::widgets::header_bar();
    bar.set_show_start_title_buttons(false);
    bar.set_title_widget(Some(&hbox(0)));
    let title = ellipsized(&gettext("Library"), &["ox-title"]);
    title.set_margin_start(8);
    bar.pack_start(&title);

    let (add, add_label) = header_action(
        "list-add-symbolic",
        &gettext("Add AppImage"),
        &gettext("Add AppImage (Ctrl+O)"),
    );
    add.add_css_class("suggested-action");
    add.add_css_class("ox-add-app");
    connect_emit(&add, emit, Action::Add);
    let (check, check_label) = header_action(
        "view-refresh-symbolic",
        &gettext("Check for updates"),
        &gettext("Check for updates (Ctrl+U)"),
    );
    check.add_css_class("ox-outline");
    connect_emit(&check, emit, Action::CheckUpdates);
    bar.pack_end(&add);
    bar.pack_end(&check);
    Header {
        bar,
        add_label,
        check_label,
    }
}

fn header_action(icon: &str, title: &str, tooltip: &str) -> (gtk::Button, gtk::Label) {
    let content = hbox(6);
    content.append(&gtk::Image::from_icon_name(icon));
    let label = ellipsized(title, &[]);
    content.append(&label);
    let button = gtk::Button::new();
    button.set_child(Some(&content));
    button.set_tooltip_text(Some(tooltip));
    button.update_property(&[gtk::accessible::Property::Label(title)]);
    button.set_valign(gtk::Align::Center);
    keep_focus(&button, |button| {
        button.grab_focus();
    });
    (button, label)
}

fn search_field() -> (gtk::SearchEntry, gtk::Box, gtk::Box) {
    let search = gtk::SearchEntry::new();
    search.set_placeholder_text(Some(&gettext("Search apps")));
    search.update_property(&[
        gtk::accessible::Property::Label(&gettext("Search apps")),
        gtk::accessible::Property::KeyShortcuts("Control+k Control+f"),
    ]);
    search.connect_stop_search(|search| search.set_text(""));
    search.set_hexpand(true);
    search.add_css_class("ox-search");
    search.set_width_chars(10);
    search.set_valign(gtk::Align::Center);
    let focus = |search: &gtk::SearchEntry| {
        if let Some(text) = search.delegate().and_downcast::<gtk::Text>() {
            text.grab_focus_without_selecting();
        }
    };
    keep_focus(&search, focus);

    let shortcut = label("Ctrl K", &["ox-kbd"]);
    shortcut.set_accessible_role(gtk::AccessibleRole::Presentation);
    shortcut.set_valign(gtk::Align::Center);
    let show_shortcut = |search: &gtk::SearchEntry, shortcut: &gtk::Label| {
        let focused = search.state_flags().contains(gtk::StateFlags::FOCUS_WITHIN);
        shortcut.set_visible(!focused && search.text().is_empty());
    };
    let badge = shortcut.clone();
    search.connect_state_flags_changed(move |search, _| show_shortcut(search, &badge));
    let badge = shortcut.clone();
    search.connect_changed(move |search| show_shortcut(search, &badge));

    let search_box = hbox(0);
    search_box.add_css_class("ox-search-box");
    search_box.set_hexpand(true);
    search_box.append(&search);
    let shortcut_slot = hbox(0);
    shortcut_slot.append(&shortcut);
    search_box.append(&shortcut_slot);

    // Include the icon, padding and badge without claiming GTK's text gestures.
    let click = gtk::GestureClick::new();
    click.set_propagation_phase(gtk::PropagationPhase::Capture);
    let entry = search.clone();
    click.connect_pressed(move |_, _, _, _| focus(&entry));
    search_box.add_controller(click);
    (search, search_box, shortcut_slot)
}

fn keep_focus<W: IsA<gtk::Widget>>(widget: &W, restore: fn(&W)) {
    widget.connect_state_flags_changed(move |widget, previous| {
        let focused = gtk::StateFlags::FOCUS_WITHIN;
        if !previous.contains(focused) || widget.state_flags().contains(focused) {
            return;
        }
        if crate::widgets::hidden_by_breakpoint(widget) {
            restore_on_next_layout(widget, restore);
        }
    });
}

fn restore_on_next_layout<W: IsA<gtk::Widget>>(widget: &W, restore: fn(&W)) {
    let Some(window) = widget.root().and_downcast::<gtk::Window>() else {
        return;
    };
    let weak = widget.downgrade();
    let retry = Cell::new(true);
    window.add_tick_callback(move |_, _| {
        let Some(widget) = weak.upgrade() else {
            return glib::ControlFlow::Break;
        };
        if widget.is_mapped() {
            restore(&widget);
        } else if retry.replace(false) {
            return glib::ControlFlow::Continue;
        }
        glib::ControlFlow::Break
    });
}

pub(super) fn connect_emit(button: &gtk::Button, emit: &Emit, action: Action) {
    let emit = emit.clone();
    button.connect_clicked(move |_| emit(action.clone()));
}

pub(super) struct Toolbar {
    pub bar: gtk::Box,
    pub search: gtk::SearchEntry,
    chip_strip: gtk::ScrolledWindow,
    pub chips: Vec<(Filter, gtk::ToggleButton, gtk::Label)>,
    pub sort_label: gtk::Label,
    sort: gtk::MenuButton,
    search_shortcut: gtk::Box,
    views: gtk::Box,
    pub list_toggle: gtk::ToggleButton,
    pub grid_toggle: gtk::ToggleButton,
    summary: Summary,
}

impl Toolbar {
    pub fn add_compact_control_setters(&self, breakpoint: &adw::Breakpoint) {
        breakpoint.add_setter(&self.sort_label, "visible", Some(&false.to_value()));
        breakpoint.add_setter(&self.search_shortcut, "visible", Some(&false.to_value()));
    }

    pub fn set_has_apps(&self, has_apps: bool) {
        self.chip_strip.set_visible(has_apps);
        self.summary.bar.set_visible(has_apps);
        self.sort.set_sensitive(has_apps);
        self.views.set_sensitive(has_apps);
    }

    pub fn set_summary(&self, text: &str, found: usize) {
        if self.summary.count.text() != text {
            self.summary.count.set_text(text);
            if self.summary.count.is_mapped() {
                self.summary
                    .count
                    .announce(text, gtk::AccessibleAnnouncementPriority::Low);
            }
        }
        let text = plural(
            "{n} file found in watched folders",
            "{n} files found in watched folders",
            found,
        );
        self.summary.found_label.set_text(&text);
        self.summary.found.set_tooltip_text(Some(&text));
        self.summary
            .found
            .update_property(&[gtk::accessible::Property::Label(&text)]);
        self.summary.found.set_visible(found > 0);
    }
}

pub(super) fn toolbar(a: &BuildArgs, emit: &Emit) -> Toolbar {
    let bar = vbox(5);
    bar.add_css_class("ox-library-toolbar");

    let (search, search_box, search_shortcut) = search_field();
    let (sort, sort_label) = sort_button();
    let list_toggle = view_toggle("view-list-symbolic", &gettext("List view"));
    let grid_toggle = view_toggle("view-grid-symbolic", &gettext("Grid view"));
    grid_toggle.set_group(Some(&list_toggle));
    list_toggle.set_active(true);
    let views = segmented_group(&gettext("View"));
    views.add_css_class("ox-view-switch");
    for (button, view) in [
        (&list_toggle, LibraryView::List),
        (&grid_toggle, LibraryView::Grid),
    ] {
        connect_view_toggle(button, view, a.weak.clone(), emit.clone());
        views.append(button);
    }
    let browse = hbox(8);
    browse.append(&search_box);
    browse.append(&sort);
    browse.append(&views);

    let (chip_strip, chips) = filter_strip(a);
    let summary = Summary::new(a.weak.clone());
    bar.append(&browse);
    bar.append(&chip_strip);
    bar.append(&summary.bar);

    let toolbar = Toolbar {
        bar,
        search,
        chip_strip,
        chips,
        sort_label,
        sort,
        search_shortcut,
        views,
        list_toggle,
        grid_toggle,
        summary,
    };
    toolbar.set_has_apps(false);
    toolbar
}

type FilterChip = (Filter, gtk::ToggleButton, gtk::Label);

fn filter_strip(a: &BuildArgs) -> (gtk::ScrolledWindow, Vec<FilterChip>) {
    let group = segmented_group(&gettext("Filter"));
    group.add_css_class("ox-library-filters");
    let chips: Vec<_> = [
        (Filter::All, gettext("All")),
        (Filter::Integrated, gettext("In app menu")),
        (Filter::Updates, gettext("With updates")),
        (Filter::Unmanaged, gettext("Ready to import")),
    ]
    .into_iter()
    .map(|(filter, title)| filter_chip(filter, &title, a))
    .collect();
    let first = &chips[0].1;
    first.set_active(true);
    for (_, button, _) in &chips {
        if button != first {
            button.set_group(Some(first));
        }
        group.append(button);
    }
    group.set_halign(gtk::Align::Start);
    (crate::widgets::horizontal_strip(&group), chips)
}

fn sort_button() -> (gtk::MenuButton, gtk::Label) {
    let button = gtk::MenuButton::new();
    button.add_css_class("ox-sort");
    button.set_valign(gtk::Align::Center);
    button.set_menu_model(Some(&sort_menu()));
    // Keep the title readable until the search field needs the space.
    let title = ellipsized("", &[]);
    title.set_max_width_chars(18);
    let icon = gtk::Image::from_icon_name("view-sort-ascending-symbolic");
    icon.set_accessible_role(gtk::AccessibleRole::Presentation);
    title
        .bind_property("visible", &icon, "visible")
        .invert_boolean()
        .sync_create()
        .build();
    let content = hbox(0);
    content.append(&title);
    content.append(&icon);
    button.set_child(Some(&content));
    button.set_always_show_arrow(true);
    button.update_property(&[gtk::accessible::Property::Label(&gettext("Sort"))]);
    set_sort_title(&title, Sort::RecentlyUsed);
    (button, title)
}

fn set_sort_title(label: &gtk::Label, sort: Sort) {
    let title = sort.title();
    label.set_text(&title);
    if let Some(button) = label.ancestor(gtk::MenuButton::static_type()) {
        let description = fill("Sort: {}", &[&title]);
        button.set_tooltip_text(Some(&description));
        button.update_property(&[gtk::accessible::Property::Description(&title)]);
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
    let inner = hbox(5);
    let caption = label(text, &[]);
    caption.set_valign(gtk::Align::BaselineCenter);
    inner.append(&caption);
    let count = label("0", &["ox-count"]);
    count.set_valign(gtk::Align::BaselineCenter);
    inner.append(&count);
    b.set_child(Some(&inner));
    let q = a.query.clone();
    let filter = a.filter.clone();
    let weak = a.weak.clone();
    b.connect_toggled(move |b| {
        if !b.is_active() {
            return;
        }
        q.filter.set(f);
        filter.changed(gtk::FilterChange::Different);
        if let Some(p) = weak.upgrade() {
            p.refresh_visible_state();
        }
    });
    (f, b, count)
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

struct Summary {
    bar: gtk::Box,
    count: gtk::Label,
    found: gtk::Button,
    found_label: gtk::Label,
}

impl Summary {
    fn new(weak: Weak<LibraryPage>) -> Self {
        let bar = hbox(8);
        bar.add_css_class("ox-library-summary");
        let count = ellipsized("", &["ox-muted"]);
        count.set_hexpand(true);
        bar.append(&count);

        let found = gtk::Button::new();
        found.add_css_class("flat");
        found.add_css_class("ox-library-found");
        let found_label = ellipsized("", &[]);
        found_label.set_max_width_chars(32);
        let content = hbox(5);
        content.append(&gtk::Image::from_icon_name("text-x-generic-symbolic"));
        content.append(&found_label);
        content.append(&gtk::Image::from_icon_name("go-next-symbolic"));
        found.set_child(Some(&content));
        found.connect_clicked(move |_| {
            if let Some(page) = weak.upgrade() {
                page.focus_filter(Filter::Unmanaged);
            }
        });
        bar.append(&found);
        Self {
            bar,
            count,
            found,
            found_label,
        }
    }
}

pub(super) struct Footer {
    pub bar: gtk::Box,
    pub check: gtk::Label,
    pub dir: gtk::Label,
}

pub(super) fn footer() -> Footer {
    let bar = hbox(14);
    bar.add_css_class("ox-statusbar");
    let check = ellipsized("", &[]);
    let dir = ellipsized("", &["ox-mono-small"]);
    dir.set_hexpand(true);
    dir.set_xalign(1.0);
    bar.append(&check);
    bar.append(&dir);
    Footer { bar, check, dir }
}

pub(super) fn install_sort_action(root: &adw::ToolbarView, a: &BuildArgs, title: &gtk::Label) {
    let group = gio::SimpleActionGroup::new();
    let action = gio::SimpleAction::new_stateful(
        "sort",
        Some(glib::VariantTy::STRING),
        &"recent".to_variant(),
    );
    let sort = a.sort.clone();
    let sorter = a.sorter.clone();
    let title = title.clone();
    action.connect_activate(move |action, param| {
        let Some(id) = param.and_then(|p| p.get::<String>()) else {
            return;
        };
        action.set_state(&id.to_variant());
        let next = Sort::from_id(&id);
        sort.set(next);
        set_sort_title(&title, next);
        sorter.changed(gtk::SorterChange::Different);
    });
    group.add_action(&action);
    root.insert_action_group("lib", Some(&group));
}

pub(super) fn connect_search(search: &gtk::SearchEntry, a: &BuildArgs) {
    let query = a.query.clone();
    let filter = a.filter.clone();
    let weak = a.weak.clone();
    search.connect_search_changed(move |search| {
        query.set_text(&search.text());
        filter.changed(gtk::FilterChange::Different);
        if let Some(page) = weak.upgrade() {
            page.refresh_visible_state();
        }
    });
}
