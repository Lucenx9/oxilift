//! Settings: one category at a time, with search across all categories.
//!
//! Changes save at once; the window applies them (theme, update policy,
//! library reload) when told through [`SettingsAction`].

use std::{cell::Cell, rc::Rc};

use adw::prelude::*;
use gtk::{gdk, glib};

use crate::backend::Backend;
use crate::i18n::{fill, gettext, normalize_search};
use crate::widgets::{self, hbox, label, vbox};

mod controls;
mod sections;
mod system;

#[derive(Debug, Clone)]
pub enum SettingsAction {
    /// Leave Settings.
    Back,
    /// Saved; nothing else to apply.
    Saved,
    /// Folders changed: reload the library.
    Reload,
    /// Update or storage settings changed: tell the updater.
    Updates,
    /// Theme, accent or density changed.
    Appearance,
    Language,
    Toast(String),
}

type Emit = Rc<dyn Fn(SettingsAction)>;

/// One titled group of rows. Rows keep their search text.
struct Section {
    id: &'static str,
    icon: &'static str,
    title: String,
    root: gtk::Box,
    groups: Vec<Group>,
}

struct Group {
    title: Option<gtk::Label>,
    root: gtk::Box,
    panel: gtk::Box,
    rows: Vec<(String, gtk::Widget)>,
}

impl Section {
    fn new(id: &'static str, title: &str, icon: &'static str) -> Self {
        let root = vbox(12);
        let title_label = heading(title);
        title_label.add_css_class("category");
        root.append(&title_label);
        let group = Group::new(None);
        root.append(&group.root);
        Self {
            id,
            icon,
            title: title.to_owned(),
            root,
            groups: vec![group],
        }
    }

    fn push(&mut self, search: &str, row: gtk::Box) {
        self.groups[0].push(search, row);
    }

    fn add(&mut self, (search, row): (String, gtk::Box)) {
        self.push(&search, row);
    }

    fn add_group(&mut self, group: Group) {
        self.root.append(&group.root);
        self.groups.push(group);
    }

    fn filter(&self, query: &str) -> bool {
        let all = query.is_empty() || normalize_search(&self.title).contains(query);
        let mut any = false;
        for group in &self.groups {
            any |= group.filter(query, all);
        }
        any
    }
}

impl Group {
    fn new(title: Option<&str>) -> Self {
        let root = vbox(8);
        let title = title.map(|text| {
            let label = heading(text);
            label.add_css_class("ox-settings-group-heading");
            root.append(&label);
            label
        });
        let panel = vbox(0);
        panel.add_css_class("ox-panel");
        panel.add_css_class("ox-set-group");
        root.append(&panel);
        Self {
            title,
            root,
            panel,
            rows: Vec::new(),
        }
    }

    fn push(&mut self, search: &str, row: gtk::Box) {
        self.panel.append(&row);
        self.rows.push((normalize_search(search), row.upcast()));
    }

    fn filter(&self, query: &str, all: bool) -> bool {
        let all = all
            || self
                .title
                .as_ref()
                .is_some_and(|title| normalize_search(&title.text()).contains(query));
        let mut any = false;
        for (search, row) in &self.rows {
            let shown = all || search.contains(query) || labels_match(row, query);
            row.set_visible(shown);
            any |= shown;
        }
        self.root.set_visible(any);
        any
    }
}

fn labels_match(row: &gtk::Widget, query: &str) -> bool {
    let mut text = String::new();
    label_texts(row, &mut text);
    normalize_search(&text).contains(query)
}

fn label_texts(widget: &gtk::Widget, out: &mut String) {
    if let Some(l) = widget.downcast_ref::<gtk::Label>() {
        out.push('\n');
        out.push_str(&l.text());
    }
    let mut child = widget.first_child();
    while let Some(c) = child {
        label_texts(&c, out);
        child = c.next_sibling();
    }
}

pub struct SettingsPage {
    root: adw::ToolbarView,
    split: adw::NavigationSplitView,
    exit: gtk::Button,
    categories_back: gtk::Button,
    scroller: gtk::ScrolledWindow,
    language: gtk::DropDown,
    nav: gtk::ListBox,
    sections: Vec<Section>,
    active: Cell<usize>,
    kept: gtk::Label,
    results_title: gtk::Label,
    no_match: gtk::Label,
    search: gtk::SearchEntry,
    search_area: adw::Clamp,
}

impl SettingsPage {
    pub fn new(window: &adw::ApplicationWindow, backend: Rc<Backend>, emit: Emit) -> Rc<Self> {
        let ctx = Rc::new(sections::Ctx {
            backend,
            emit: emit.clone(),
        });
        let (storage, kept) = sections::storage(&ctx);
        let (appearance, language) = sections::appearance(&ctx);
        let sections = vec![
            storage,
            sections::updates(&ctx),
            sections::integration(&ctx),
            appearance,
            sections::notifications(&ctx),
            sections::advanced(&ctx),
            sections::about(&emit),
        ];

        let nav = section_navigation(&sections);
        let exit = back_button(&gettext("Back"));
        let sidebar = sidebar(&nav, &exit);
        let (scroller, results_title, no_match) = preferences(&sections);
        let split = adw::NavigationSplitView::new();
        split.add_css_class("ox-settings-split");
        split.set_min_sidebar_width(240.0);
        split.set_max_sidebar_width(240.0);
        split.set_sidebar(Some(&adw::NavigationPage::new(
            &sidebar,
            &gettext("Settings sections"),
        )));
        split.set_content(Some(&adw::NavigationPage::new(
            &scroller,
            &gettext("Settings"),
        )));
        split.set_show_content(true);

        let categories_back =
            widgets::icon_button("go-previous-symbolic", &gettext("All categories"));
        categories_back.set_visible(false);
        let search = search_entry();
        let search_area = adw::Clamp::new();
        search_area.set_maximum_size(260);
        search_area.set_tightening_threshold(260);
        search_area.set_child(Some(&search));
        let root = adw::ToolbarView::new();
        root.add_css_class("ox-content");
        root.add_top_bar(&header(&categories_back, &search_area));
        root.set_content(Some(&split));
        let page = Rc::new(Self {
            root,
            split,
            exit,
            categories_back,
            scroller,
            nav,
            language,
            sections,
            active: Cell::new(0),
            kept,
            results_title,
            no_match,
            search,
            search_area,
        });
        page.connect(&emit);
        page.connect_search_capture(window);
        page.connect_back_keys(window, emit);
        page.filter();
        page
    }

    pub fn widget(&self) -> gtk::Widget {
        self.root.clone().upcast()
    }

    pub fn focus(&self) {
        if !self.search.text().is_empty() {
            self.focus_search();
        } else if self.categories_back.is_visible() {
            self.categories_back.grab_focus();
        } else {
            self.exit.grab_focus();
        }
    }

    pub fn show_language(&self) {
        self.show_section("appearance");
        self.language.grab_focus();
    }

    pub fn focus_search(&self) {
        self.search.grab_focus();
    }

    pub fn refresh_search(self: &Rc<Self>) {
        if self.search.text().is_empty() {
            return;
        }
        let weak = Rc::downgrade(self);
        glib::idle_add_local_once(move || {
            if let Some(page) = weak.upgrade() {
                page.filter();
            }
        });
    }

    /// Bytes used by kept versions, for the versions row.
    pub fn set_kept_size(&self, bytes: u64) {
        self.kept.set_text(&fill(
            "For rollback · uses {} now",
            &[&widgets::human_size(bytes)],
        ));
    }

    pub fn add_compact_setters(&self, bp: &adw::Breakpoint) {
        bp.add_setter(&self.split, "collapsed", Some(&true.to_value()));
        bp.add_setter(&self.search_area, "maximum-size", Some(&192_i32.to_value()));
    }

    fn connect(self: &Rc<Self>, emit: &Emit) {
        self.exit.connect_clicked({
            let emit = emit.clone();
            move |_| emit(SettingsAction::Back)
        });
        self.categories_back.connect_clicked({
            let weak = Rc::downgrade(self);
            move |_| {
                if let Some(page) = weak.upgrade() {
                    page.show_categories();
                }
            }
        });
        let sync_back = {
            let back = self.categories_back.downgrade();
            move |split: &adw::NavigationSplitView| {
                if let Some(back) = back.upgrade() {
                    back.set_visible(split.is_collapsed() && split.shows_content());
                }
            }
        };
        self.split.connect_collapsed_notify({
            let sync_back = sync_back.clone();
            move |split| {
                if split.is_collapsed() {
                    split.add_css_class("ox-collapsed");
                } else {
                    split.remove_css_class("ox-collapsed");
                    split.set_show_content(true);
                }
                sync_back(split);
            }
        });
        self.split.connect_show_content_notify(sync_back);
        self.nav.connect_row_activated({
            let weak = Rc::downgrade(self);
            move |_, row| {
                if let (Some(page), Ok(index)) = (weak.upgrade(), usize::try_from(row.index())) {
                    page.reveal(index);
                }
            }
        });
        self.search.connect_search_started(|entry| {
            entry.grab_focus();
        });
        self.search.connect_changed({
            let weak = Rc::downgrade(self);
            move |_| {
                if let Some(page) = weak.upgrade() {
                    page.update_preferences();
                }
            }
        });
        self.search.connect_stop_search({
            let weak = Rc::downgrade(self);
            let emit = emit.clone();
            move |_| {
                if let Some(page) = weak.upgrade() {
                    page.go_back(&emit);
                }
            }
        });
    }

    fn connect_search_capture(&self, window: &adw::ApplicationWindow) {
        let sync = {
            let window = window.downgrade();
            let search = self.search.downgrade();
            let root = self.root.downgrade();
            move || {
                let (Some(window), Some(search), Some(root)) =
                    (window.upgrade(), search.upgrade(), root.upgrade())
                else {
                    return;
                };
                let capture = root.is_mapped() && window.visible_dialog().is_none();
                search.set_key_capture_widget(capture.then_some(&window));
            }
        };
        // A click outside the search entry can leave the window without focus.
        self.root.connect_map({
            let sync = sync.clone();
            move |_| sync()
        });
        self.root.connect_unmap({
            let sync = sync.clone();
            move |_| sync()
        });
        let handler = window.connect_visible_dialog_notify(move |_| sync());
        let handler_cell = Cell::new(Some(handler));
        let window = window.downgrade();
        self.root.connect_destroy(move |_| {
            if let (Some(window), Some(handler)) = (window.upgrade(), handler_cell.take()) {
                window.disconnect(handler);
            }
        });
    }

    fn connect_back_keys(self: &Rc<Self>, window: &adw::ApplicationWindow, emit: Emit) {
        let keys = gtk::EventControllerKey::new();
        let weak = Rc::downgrade(self);
        let window_ref = window.downgrade();
        keys.connect_key_pressed(move |keys, key, _, state| {
            if window_ref
                .upgrade()
                .is_some_and(|window| window.visible_dialog().is_some())
            {
                return glib::Propagation::Proceed;
            }
            let typing = keys.widget().is_some_and(|w| widgets::typing(&w));
            let back = (key == gdk::Key::Escape && !typing)
                || (key == gdk::Key::Left && state.contains(gdk::ModifierType::ALT_MASK));
            if let (true, Some(page)) = (back, weak.upgrade().filter(|page| page.root.is_mapped()))
            {
                page.go_back(&emit);
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        window.add_controller(keys.clone());
        let window = window.downgrade();
        self.root.connect_destroy(move |_| {
            if let Some(window) = window.upgrade() {
                window.remove_controller(&keys);
            }
        });
    }

    fn filter(&self) {
        let text = self.search.text();
        let query = normalize_search(text.trim());
        let searching = !query.is_empty();
        let any = self.filter_sections(&query);
        self.results_title.set_visible(searching);
        if searching {
            self.scroller.add_css_class("ox-settings-results");
        } else {
            self.scroller.remove_css_class("ox-settings-results");
        }
        let no_match = searching && !any;
        self.no_match.set_visible(no_match);
        if no_match {
            self.no_match
                .set_text(&fill("No settings match “{}”", &[text.trim()]));
        }
    }

    fn filter_sections(&self, query: &str) -> bool {
        let searching = !query.is_empty();
        let mut any = false;
        for (index, section) in self.sections.iter().enumerate() {
            let active = !searching && index == self.active.get();
            let shown = (searching || active) && section.filter(query);
            section.root.set_visible(shown);
            if let Some(row) = self.nav.row_at_index(index as i32) {
                crate::sidebar::mark_active(&row, active);
            }
            any |= shown;
        }
        any
    }

    fn scroll_to_top(&self) {
        let scroll = self.scroller.vadjustment();
        scroll.set_value(scroll.lower());
    }

    fn update_preferences(&self) {
        self.filter();
        self.scroll_to_top();
        if !self.search.text().trim().is_empty() {
            self.split.set_show_content(true);
        }
    }

    fn clear_search(&self) {
        if self.search.text().is_empty() {
            self.update_preferences();
        } else {
            self.search.set_text("");
        }
    }

    fn show_categories(&self) {
        self.clear_search();
        self.split.set_show_content(false);
        if let Some(row) = self.nav.row_at_index(self.active.get() as i32) {
            row.grab_focus();
        }
    }

    fn go_back(&self, emit: &Emit) {
        if !self.search.text().is_empty() {
            self.search.set_text("");
        } else if self.split.is_collapsed() && self.split.shows_content() {
            self.show_categories();
        } else {
            emit(SettingsAction::Back);
        }
    }

    /// Opens a category directly, for example Storage from Import's Change button.
    pub fn show_section(&self, id: &str) {
        if let Some(index) = self.sections.iter().position(|section| section.id == id) {
            self.reveal(index);
            self.sections[index]
                .root
                .child_focus(gtk::DirectionType::TabForward);
        }
    }

    fn reveal(&self, index: usize) {
        self.active.set(index);
        self.clear_search();
        self.split.set_show_content(true);
    }
}

fn heading(text: &str) -> gtk::Label {
    let title = gtk::Label::builder()
        .label(text)
        .xalign(0.0)
        .wrap(true)
        .accessible_role(gtk::AccessibleRole::Heading)
        .build();
    title.add_css_class("ox-settings-heading");
    title
}

fn back_button(text: &str) -> gtk::Button {
    let back = gtk::Button::new();
    back.add_css_class("flat");
    back.add_css_class("ox-back");
    back.set_valign(gtk::Align::Center);
    let content = hbox(8);
    content.append(&gtk::Image::from_icon_name("go-previous-symbolic"));
    content.append(&label(text, &["ox-title"]));
    back.set_child(Some(&content));
    back.set_tooltip_text(Some(text));
    back.update_property(&[gtk::accessible::Property::Label(text)]);
    back
}

fn sidebar(nav: &gtk::ListBox, exit: &gtk::Button) -> gtk::Box {
    let side = vbox(0);
    side.add_css_class("ox-settings-sidebar");
    let head = hbox(0);
    head.add_css_class("ox-sidebar-head");
    head.append(exit);
    side.append(&clamp(&head));

    let scroll = gtk::ScrolledWindow::new();
    scroll.set_hscrollbar_policy(gtk::PolicyType::Never);
    scroll.set_vexpand(true);
    scroll.set_child(Some(&clamp(nav)));
    side.append(&scroll);
    side
}

fn section_navigation(sections: &[Section]) -> gtk::ListBox {
    let nav = gtk::ListBox::new();
    nav.add_css_class("ox-nav");
    nav.set_selection_mode(gtk::SelectionMode::None);
    nav.update_property(&[gtk::accessible::Property::Label(&gettext(
        "Settings sections",
    ))]);
    for section in sections {
        let row = gtk::ListBoxRow::new();
        row.update_property(&[gtk::accessible::Property::Label(&section.title)]);
        let content = hbox(10);
        let icon = gtk::Image::from_icon_name(section.icon);
        icon.set_pixel_size(16);
        icon.set_accessible_role(gtk::AccessibleRole::Presentation);
        content.append(&icon);
        let title = widgets::wrapped(&section.title, &[]);
        title.set_hexpand(true);
        content.append(&title);
        row.set_child(Some(&content));
        nav.append(&row);
    }
    nav.set_margin_start(8);
    nav.set_margin_end(8);
    nav.set_valign(gtk::Align::Start);
    nav
}

fn header(back: &gtk::Button, search_area: &adw::Clamp) -> adw::HeaderBar {
    let bar = widgets::header_bar();
    bar.set_show_start_title_buttons(false);
    bar.set_title_widget(Some(&hbox(0)));
    bar.pack_start(back);
    let title = widgets::ellipsized(&gettext("Settings"), &["ox-title"]);
    title.set_ellipsize(gtk::pango::EllipsizeMode::End);
    title.set_margin_start(8);
    bar.pack_start(&title);
    bar.pack_end(search_area);
    bar
}

fn search_entry() -> gtk::SearchEntry {
    let search = gtk::SearchEntry::new();
    search.add_css_class("ox-settings-search");
    search.set_placeholder_text(Some(&gettext("Search settings")));
    search.update_property(&[gtk::accessible::Property::Label(&gettext(
        "Search settings",
    ))]);
    search.set_width_chars(6);
    search.set_max_width_chars(25);
    search.set_valign(gtk::Align::Center);
    search
}

fn preferences(sections: &[Section]) -> (gtk::ScrolledWindow, gtk::Label, gtk::Label) {
    let content = vbox(20);
    content.add_css_class("ox-settings-main");
    let results_title = heading(&gettext("Search results"));
    content.append(&results_title);
    for section in sections {
        content.append(&section.root);
    }
    let no_match = widgets::wrapped("", &["ox-muted"]);
    content.append(&no_match);
    let scroller = gtk::ScrolledWindow::new();
    scroller.set_hscrollbar_policy(gtk::PolicyType::Never);
    scroller.set_child(Some(&clamp(&content)));
    (scroller, results_title, no_match)
}

fn clamp(child: &impl IsA<gtk::Widget>) -> adw::Clamp {
    let clamp = adw::Clamp::new();
    clamp.set_maximum_size(688);
    clamp.set_tightening_threshold(688);
    clamp.set_child(Some(child));
    clamp
}
