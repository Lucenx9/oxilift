//! Settings (`Settings.dc.html`): its own sidebar (back, sections, version)
//! and a two-column grid of grouped preference rows, with search.
//!
//! Changes save at once; the window applies them (theme, update policy,
//! library reload) when told through [`SettingsAction`].

use std::rc::Rc;

use adw::prelude::*;
use gtk::{glib, graphene};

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
    Toast(String),
}

type Emit = Rc<dyn Fn(SettingsAction)>;

/// One titled group of rows. Rows keep their search text.
struct Section {
    id: &'static str,
    title: String,
    root: gtk::Box,
    group: gtk::Box,
    rows: Vec<(String, gtk::Widget)>,
}

impl Section {
    fn new(id: &'static str, title: &str) -> Self {
        let root = vbox(8);
        root.set_valign(gtk::Align::Start);
        root.append(&label(title, &["ox-section-title"]));
        let group = vbox(0);
        group.add_css_class("ox-panel");
        group.add_css_class("ox-set-group");
        root.append(&group);
        Self {
            id,
            title: title.to_owned(),
            root,
            group,
            rows: Vec::new(),
        }
    }

    /// The row is found by `search` and by every text it shows, such as
    /// its description ("For rollback").
    fn push(&mut self, search: &str, row: gtk::Box) {
        self.group.append(&row);
        self.rows.push((normalize_search(search), row.upcast()));
    }

    fn add(&mut self, (search, row): (String, gtk::Box)) {
        self.push(&search, row);
    }

    /// Shows the rows matching `query` (all when the title matches);
    /// returns whether any are shown.
    fn filter(&self, query: &str) -> bool {
        let all = query.is_empty() || normalize_search(&self.title).contains(query);
        let mut any = false;
        for (search, row) in &self.rows {
            let shown = all || search.contains(query) || labels_match(row, query);
            row.set_visible(shown);
            any |= shown;
        }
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
    root: gtk::Box,
    sidebar: gtk::Box,
    back: gtk::Button,
    scroller: gtk::ScrolledWindow,
    flow: gtk::FlowBox,
    nav: gtk::ListBox,
    sections: Vec<Section>,
    kept: gtk::Label,
    no_match: gtk::Label,
    search: gtk::SearchEntry,
}

impl SettingsPage {
    pub fn new(backend: Rc<Backend>, emit: Emit) -> Rc<Self> {
        let ctx = Rc::new(sections::Ctx {
            backend,
            emit: emit.clone(),
        });
        let (storage, kept) = sections::storage(&ctx);
        let sections = vec![
            storage,
            sections::updates(&ctx),
            sections::integration(&ctx),
            sections::appearance(&ctx),
            sections::notifications(&ctx),
            sections::advanced(&ctx),
            sections::legal(),
        ];
        let flow = gtk::FlowBox::new();
        flow.add_css_class("ox-settings-grid");
        flow.set_selection_mode(gtk::SelectionMode::None);
        flow.set_homogeneous(false);
        flow.set_min_children_per_line(1);
        flow.set_max_children_per_line(2);
        flow.set_column_spacing(24);
        flow.set_row_spacing(16);
        flow.set_valign(gtk::Align::Start);
        for s in &sections {
            flow.append(&s.root);
        }
        let mut child = flow.first_child();
        while let Some(c) = child {
            c.set_focusable(false);
            child = c.next_sibling();
        }
        let (main, back, scroller, search, no_match) = main_area(&flow, &emit);
        let (section_list, nav) = section_navigation(&sections, &scroller.vadjustment());
        let sidebar = sidebar(&section_list, &emit);
        // Escape clears the search, then leaves Settings (GNOME convention).
        let e = emit.clone();
        search.connect_stop_search(move |s| {
            if s.text().is_empty() {
                e(SettingsAction::Back);
            } else {
                s.set_text("");
            }
        });
        let root = hbox(0);
        root.append(&sidebar);
        root.append(&main);
        search.connect_search_started(|entry| {
            entry.grab_focus();
        });
        search.set_key_capture_widget(Some(&root));
        install_shortcuts(&root, &emit);
        let page = Rc::new(Self {
            root,
            sidebar,
            back,
            scroller,
            flow,
            nav,
            sections,
            kept,
            no_match,
            search: search.clone(),
        });
        page.connect(&search);
        page
    }

    pub fn widget(&self) -> gtk::Widget {
        self.root.clone().upcast()
    }

    pub fn focus(&self) {
        if !self.search.text().is_empty() {
            self.focus_search();
        } else if self.back.is_visible() {
            self.back.grab_focus();
        } else if let Some(row) = self.nav.selected_row().filter(|row| row.is_mapped()) {
            row.grab_focus();
        } else {
            self.root.child_focus(gtk::DirectionType::TabForward);
        }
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
                page.filter(&page.search.text());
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

    /// Below 900 px the sidebar goes; a back button takes its place.
    pub fn add_compact_setters(&self, bp: &adw::Breakpoint) {
        bp.add_setter(&self.sidebar, "visible", Some(&false.to_value()));
        bp.add_setter(&self.back, "visible", Some(&true.to_value()));
    }

    pub fn add_narrow_setters(&self, bp: &adw::Breakpoint) {
        bp.add_setter(&self.flow, "max-children-per-line", Some(&1u32.to_value()));
    }

    fn connect(self: &Rc<Self>, search: &gtk::SearchEntry) {
        let weak = Rc::downgrade(self);
        self.scroller
            .vadjustment()
            .connect_value_changed(move |adjustment| {
                if let Some(page) = weak.upgrade() {
                    page.select_at_scroll(adjustment);
                }
            });
        let weak = Rc::downgrade(self);
        self.nav.connect_row_activated(move |_, row| {
            let Some(page) = weak.upgrade() else {
                return;
            };
            page.reveal(usize::try_from(row.index()).unwrap_or(0));
        });
        let weak = Rc::downgrade(self);
        search.connect_search_changed(move |e| {
            if let Some(page) = weak.upgrade() {
                page.filter(&e.text());
            }
        });
    }

    /// Paired sections share a vertical position. Keep the chosen column
    /// until a different pair reaches the top of the viewport.
    fn select_at_scroll(&self, adjustment: &gtk::Adjustment) {
        if !self.search.text().is_empty() {
            self.nav.unselect_all();
            return;
        }
        let top = adjustment.value();
        let bottom = top > 0.0 && top + adjustment.page_size() >= adjustment.upper() - 1.0;
        let cutoff = if bottom { f64::INFINITY } else { top + 17.0 };
        let selected = self.nav.selected_row().map(|row| row.index());
        let positions = self.sections.iter().enumerate().filter_map(|(i, section)| {
            let origin = section
                .root
                .compute_point(&self.flow, &graphene::Point::zero())?;
            Some((i, origin.y().round() as i32))
        });
        let index = positions
            .take_while(|(_, y)| f64::from(*y) <= cutoff)
            .max_by_key(|(i, y)| (*y, selected == Some(*i as i32), std::cmp::Reverse(*i)))
            .map_or(0, |(i, _)| i);
        self.select_nav(index);
    }

    fn select_nav(&self, index: usize) {
        self.nav
            .select_row(self.nav.row_at_index(index as i32).as_ref());
    }

    fn scroll_to(&self, section: &Section) {
        let target = section
            .root
            .compute_point(&self.flow, &graphene::Point::new(0.0, 0.0));
        if let Some(p) = target {
            let adj = self.scroller.vadjustment();
            adj.set_value((f64::from(p.y()) - 16.0).max(0.0));
        }
        section.root.child_focus(gtk::DirectionType::TabForward);
    }

    fn filter(&self, query: &str) {
        let query = query.trim();
        let normalized = normalize_search(query);
        let mut any = false;
        for s in &self.sections {
            let shown = s.filter(&normalized);
            // The FlowBoxChild, so hidden sections leave no gap.
            if let Some(child) = s.root.parent() {
                child.set_visible(shown);
            }
            any |= shown;
        }
        self.select_at_scroll(&self.scroller.vadjustment());
        self.no_match.set_visible(!any);
        self.no_match
            .set_text(&fill("No settings match “{}”", &[query]));
    }

    /// Shows the section with `id` (from elsewhere, e.g. the import
    /// screen's *Change…* goes to Storage).
    pub fn show_section(self: &Rc<Self>, id: &str) {
        if let Some(i) = self.sections.iter().position(|s| s.id == id) {
            self.reveal(i);
        }
    }

    /// Clears a leftover search, which could hide the section, then
    /// scrolls to it. Sections it brings back have no position until the
    /// next layout, so the scroll waits a frame then.
    fn reveal(self: &Rc<Self>, i: usize) {
        if self.search.text().is_empty() {
            self.scroll_to_index(i);
            return;
        }
        self.search.set_text("");
        self.filter("");
        let weak = Rc::downgrade(self);
        let laid_out = std::cell::Cell::new(false);
        self.flow.add_tick_callback(move |_, _| {
            // The first tick precedes the layout that places the sections.
            if !laid_out.replace(true) {
                return glib::ControlFlow::Continue;
            }
            if let Some(page) = weak.upgrade() {
                page.scroll_to_index(i);
            }
            glib::ControlFlow::Break
        });
    }

    fn scroll_to_index(&self, i: usize) {
        if let Some(s) = self.sections.get(i) {
            self.scroll_to(s);
            self.select_nav(i);
        }
    }
}

/// Escape (outside a text field) and Alt+Left leave Settings, as in
/// Details. In the search field Escape goes through `stop-search`.
fn install_shortcuts(root: &gtk::Box, emit: &Emit) {
    let keys = gtk::EventControllerKey::new();
    let e = emit.clone();
    keys.connect_key_pressed(move |keys, key, _, state| {
        let typing = keys.widget().is_some_and(|w| widgets::typing(&w));
        let back = (key == gtk::gdk::Key::Escape && !typing)
            || (key == gtk::gdk::Key::Left && state.contains(gtk::gdk::ModifierType::ALT_MASK));
        if back {
            e(SettingsAction::Back);
            return glib::Propagation::Stop;
        }
        glib::Propagation::Proceed
    });
    root.add_controller(keys);
}

/// Back link, section navigation, and the version at the bottom.
fn sidebar(section_list: &gtk::Stack, emit: &Emit) -> gtk::Box {
    let side = vbox(0);
    side.add_css_class("ox-sidebar");
    side.set_size_request(216, -1);
    let back = gtk::Button::new();
    back.add_css_class("flat");
    back.add_css_class("ox-back");
    back.set_valign(gtk::Align::Center);
    let content = hbox(8);
    content.append(&gtk::Image::from_icon_name("go-previous-symbolic"));
    content.append(&label(&gettext("Back"), &["ox-title"]));
    back.set_child(Some(&content));
    back.set_tooltip_text(Some(&gettext("Back")));
    back.update_property(&[gtk::accessible::Property::Label(&gettext("Back"))]);
    let e = emit.clone();
    back.connect_clicked(move |_| e(SettingsAction::Back));
    let head = hbox(0);
    head.add_css_class("ox-sidebar-head");
    head.append(&back);
    side.append(&head);
    side.append(section_list);
    side.append(&about());
    side
}

fn section_navigation(
    sections: &[Section],
    scroll: &gtk::Adjustment,
) -> (gtk::Stack, gtk::ListBox) {
    let nav = gtk::ListBox::new();
    nav.add_css_class("ox-nav");
    nav.set_selection_mode(gtk::SelectionMode::Single);
    nav.update_property(&[gtk::accessible::Property::Label(&gettext(
        "Settings sections",
    ))]);
    for s in sections {
        let row = gtk::ListBoxRow::new();
        let l = label(&s.title, &[]);
        row.set_child(Some(&l));
        nav.append(&row);
    }
    nav.select_row(nav.row_at_index(0).as_ref());
    nav.set_margin_start(8);
    nav.set_margin_end(8);
    nav.set_valign(gtk::Align::Start);

    // Keep the sidebar width stable so toggling navigation cannot reflow the grid.
    let stack = gtk::Stack::new();
    stack.set_vexpand(true);
    stack.set_vhomogeneous(false);
    stack.add_named(&vbox(0), Some("empty"));
    stack.add_named(&nav, Some("sections"));
    let weak = stack.downgrade();
    scroll.connect_changed(move |adjustment| {
        if let Some(stack) = weak.upgrade() {
            let page = adjustment.page_size();
            let can_scroll = page > 0.0 && adjustment.upper() - adjustment.lower() > page;
            stack.set_visible_child_name(if can_scroll { "sections" } else { "empty" });
        }
    });
    (stack, nav)
}

fn about() -> gtk::Box {
    let foot = vbox(2);
    foot.add_css_class("ox-settings-about");
    let name = hbox(8);
    let mark = gtk::Image::from_icon_name(crate::APP_ID);
    mark.set_pixel_size(16);
    name.append(&mark);
    name.append(&label("Oxilift", &["ox-about-name"]));
    name.append(&label(
        env!("CARGO_PKG_VERSION"),
        &["ox-mono-small", "ox-subtle"],
    ));
    foot.append(&name);
    let line = label(&system::toolkit_line(), &["ox-subtle", "ox-label"]);
    line.set_wrap(true);
    foot.append(&line);
    foot
}

/// Header (title, search) over the scrolling grid.
fn main_area(
    flow: &gtk::FlowBox,
    emit: &Emit,
) -> (
    adw::ToolbarView,
    gtk::Button,
    gtk::ScrolledWindow,
    gtk::SearchEntry,
    gtk::Label,
) {
    let bar = crate::widgets::header_bar();
    bar.set_show_start_title_buttons(false);
    bar.set_title_widget(Some(&hbox(0)));
    let back = widgets::icon_button("go-previous-symbolic", &gettext("Back"));
    back.set_visible(false);
    let e = emit.clone();
    back.connect_clicked(move |_| e(SettingsAction::Back));
    bar.pack_start(&back);
    let title = label(&gettext("Settings"), &["ox-title"]);
    title.set_margin_start(8);
    bar.pack_start(&title);
    let search = gtk::SearchEntry::new();
    search.add_css_class("ox-settings-search");
    search.set_placeholder_text(Some(&gettext("Search settings")));
    search.update_property(&[gtk::accessible::Property::Label(&gettext(
        "Search settings",
    ))]);
    search.set_width_chars(10);
    search.set_max_width_chars(25);
    search.set_valign(gtk::Align::Center);
    bar.pack_end(&search);

    let content = vbox(0);
    content.add_css_class("ox-settings-main");
    let no_match = widgets::wrapped("", &["ox-muted"]);
    no_match.set_visible(false);
    no_match.set_halign(gtk::Align::Center);
    no_match.set_margin_top(40);
    content.append(flow);
    content.append(&no_match);
    let scroller = gtk::ScrolledWindow::new();
    scroller.set_hscrollbar_policy(gtk::PolicyType::Never);
    scroller.set_vexpand(true);
    scroller.set_child(Some(&content));
    let view = adw::ToolbarView::new();
    view.add_css_class("ox-content");
    view.set_hexpand(true);
    view.add_top_bar(&bar);
    view.set_content(Some(&scroller));
    (view, back, scroller, search, no_match)
}
