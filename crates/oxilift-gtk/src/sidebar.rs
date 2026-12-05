//! Sidebar (216 px) and its compact form, the 52 px icon rail.

use std::path::PathBuf;
use std::rc::Rc;

use adw::prelude::*;

use crate::backend::{Snapshot, SourceKind};
use crate::i18n::{fill, gettext, n_, plural};
use crate::widgets::{self, hbox, icon_button, label, vbox};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Page {
    Library,
    Updates,
    Import,
    Settings,
}

#[derive(Debug, Clone)]
pub enum SidebarAction {
    Navigate(Page),
    Location(PathBuf),
}

#[allow(dead_code)] // updates_badge/rail_dot are driven in Milestone 6
pub struct Sidebar {
    pub root: gtk::Box,
    pub rail: gtk::Box,
    nav: gtk::ListBox,
    library_count: gtk::Label,
    updates_badge: gtk::Label,
    rail_dot: gtk::Box,
    /// Locations and update sources; swapped for `steps` while importing.
    browse: gtk::Box,
    steps: (gtk::Box, Vec<gtk::Box>),
    queue: QueueCard,
    on_updates: std::cell::Cell<bool>,
    locations: gtk::ListBox,
    sources: gtk::Box,
    storage_label: gtk::Label,
    storage_bar: (gtk::Box, gtk::Box),
    rail_buttons: Vec<(Page, gtk::Button)>,
}

const NAV: [(Page, &str, &str); 3] = [
    (Page::Library, "view-grid-symbolic", n_("Library")),
    (Page::Updates, "oxilift-updates-symbolic", n_("Updates")),
    (Page::Import, "oxilift-import-symbolic", n_("Import")),
];

impl Sidebar {
    pub fn new(on_action: Rc<dyn Fn(SidebarAction)>) -> Rc<Self> {
        let root = vbox(0);
        root.add_css_class("ox-sidebar");
        root.set_size_request(216, -1);
        root.set_hexpand(false);
        root.append(&brand_header());
        // The middle scrolls, so Storage and Settings stay on screen at the
        // 480 px minimum height or with large text.
        let middle = vbox(0);
        let scroller = gtk::ScrolledWindow::new();
        scroller.set_hscrollbar_policy(gtk::PolicyType::Never);
        scroller.set_vexpand(true);
        scroller.set_child(Some(&middle));
        root.append(&scroller);
        let nav = build_nav(&on_action);
        middle.append(&nav.list);
        let browse = vbox(0);
        browse.append(&caption(&gettext("Locations")));
        let locations = build_locations(&on_action);
        browse.append(&locations);
        browse.append(&caption(&gettext("Update sources")));
        let sources = vbox(9);
        sources.set_margin_start(18);
        sources.set_margin_end(18);
        browse.append(&sources);
        middle.append(&browse);
        let steps = build_steps();
        middle.append(&steps.0);
        let queue = QueueCard::new();
        middle.append(&queue.root);
        let (footer, storage_label, storage_bar) = build_footer(&on_action);
        root.append(&footer);

        let (rail, rail_buttons, rail_dot) = build_rail(on_action);
        let sidebar = Rc::new(Self {
            root,
            rail,
            nav: nav.list,
            library_count: nav.library_count,
            updates_badge: nav.updates_badge,
            rail_dot,
            browse,
            steps,
            queue,
            on_updates: std::cell::Cell::new(false),
            locations,
            sources,
            storage_label,
            storage_bar,
            rail_buttons,
        });
        sidebar.select(Page::Library);
        sidebar
    }

    /// Download queue summary; shown on the Updates page while something
    /// is downloading.
    pub fn set_queue(&self, queue: Option<crate::update_center::Queue>) {
        self.queue.set(queue);
        self.queue
            .root
            .set_visible(self.on_updates.get() && queue.is_some());
    }

    pub fn select(&self, page: Page) {
        self.on_updates.set(page == Page::Updates);
        self.queue
            .root
            .set_visible(page == Page::Updates && self.queue.has_jobs.get());
        let row = NAV
            .iter()
            .position(|(p, _, _)| *p == page)
            .and_then(|i| i32::try_from(i).ok())
            .and_then(|i| self.nav.row_at_index(i));
        let had_focus = self.nav.focus_child().is_some();
        self.nav.select_row(row.as_ref());
        // A shortcut changed pages: keep the focus ring on the selection.
        if let Some(row) = row.filter(|_| had_focus) {
            row.grab_focus();
        }
        for (p, b) in &self.rail_buttons {
            mark_active(b, *p == page);
        }
    }

    /// Keyboard focus on the selected page's row.
    pub fn focus_current(&self) {
        if let Some(row) = self.nav.selected_row() {
            row.grab_focus();
        }
    }

    /// Shows the import steps with `step` current (5: all done), or the
    /// locations and sources for `None`.
    pub fn set_import_step(&self, step: Option<usize>) {
        self.browse.set_visible(step.is_none());
        self.steps.0.set_visible(step.is_some());
        let Some(step) = step else {
            return;
        };
        for (i, row) in self.steps.1.iter().enumerate() {
            mark_step(row, i + 1, step);
        }
    }

    #[allow(dead_code)] // wired by the Updates screen (Milestone 6)
    pub fn set_updates(&self, n: usize) {
        self.updates_badge.set_text(&n.to_string());
        self.updates_badge.set_visible(n > 0);
        self.updates_badge
            .update_property(&[gtk::accessible::Property::Label(&plural(
                "{n} update available",
                "{n} updates available",
                n,
            ))]);
        self.rail_dot.set_visible(n > 0);
        // The rail shows only a dot; say the count in words.
        let rail_label = if n > 0 {
            plural("Updates, {n} available", "Updates, {n} available", n)
        } else {
            gettext("Updates")
        };
        if let Some((_, b)) = self.rail_buttons.iter().find(|(p, _)| *p == Page::Updates) {
            b.set_tooltip_text(Some(&rail_label));
            b.update_property(&[gtk::accessible::Property::Label(&rail_label)]);
        }
    }

    pub fn set_snapshot(&self, snap: &Snapshot, display: impl Fn(&std::path::Path) -> String) {
        self.library_count.set_text(&snap.entries.len().to_string());
        // Rebuilding drops keyboard focus; give it back to the same folder.
        let focused = self.locations.focus_child().map(|r| r.widget_name());
        while let Some(row) = self.locations.row_at_index(0) {
            self.locations.remove(&row);
        }
        for (dir, n) in &snap.locations {
            let row = gtk::ListBoxRow::new();
            row.set_widget_name(&format!("loc:{}", dir.display()));
            let b = hbox(10);
            b.append(&gtk::Image::from_icon_name("folder-symbolic"));
            let name = label(&display(dir), &["ox-mono"]);
            name.set_hexpand(true);
            name.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
            name.set_max_width_chars(17);
            b.append(&name);
            b.append(&label(&n.to_string(), &["ox-mono-small", "ox-subtle"]));
            row.set_child(Some(&b));
            row.set_tooltip_text(Some(&fill("Show apps in {}", &[&display(dir)])));
            self.locations.append(&row);
            if focused.as_ref() == Some(&row.widget_name()) {
                row.grab_focus();
            }
        }

        while let Some(child) = self.sources.first_child() {
            self.sources.remove(&child);
        }
        let count = |k: SourceKind| {
            snap.entries
                .iter()
                .filter(|e| e.record.is_some() && e.source == k)
                .count()
        };
        let unknown = snap
            .entries
            .iter()
            .filter(|e| e.source == SourceKind::Unknown)
            .count();
        for (dot, text, n) in [
            (
                "ok",
                "GitHub Releases".to_owned(),
                count(SourceKind::GitHub),
            ),
            ("ok", "zsync".to_owned(), count(SourceKind::Zsync)),
            ("warn", gettext("Other / in-app"), count(SourceKind::InApp)),
            ("unknown", gettext("Unknown"), unknown),
        ] {
            let row = hbox(8);
            let d = gtk::Box::new(gtk::Orientation::Horizontal, 0);
            d.add_css_class("ox-dot");
            d.add_css_class(dot);
            d.set_valign(gtk::Align::Center);
            row.append(&d);
            let l = widgets::wrapped(&text, &["ox-label", "ox-muted"]);
            l.set_hexpand(true);
            row.append(&l);
            row.append(&label(&n.to_string(), &["ox-mono-small", "ox-subtle"]));
            self.sources.append(&row);
        }
    }

    /// Current versions (copper) and kept versions (grey) as shares of
    /// the disk. Segments get at least 2 px so non-zero use stays visible.
    pub fn set_storage(&self, current: u64, kept: u64, disk: Option<u64>) {
        const TROUGH: f64 = 184.0;
        let used = current + kept;
        self.storage_label
            .set_text(&crate::widgets::human_size(used));
        let width = |bytes: u64| -> i32 {
            let share = disk
                .filter(|d| *d > 0)
                .map_or(0.0, |d| bytes as f64 / d as f64);
            let px = (share * TROUGH).round();
            if bytes > 0 {
                px.clamp(2.0, TROUGH) as i32
            } else {
                0
            }
        };
        self.storage_bar.0.set_size_request(width(current), 4);
        self.storage_bar.1.set_size_request(width(kept), 4);
        self.storage_label.set_tooltip_text(Some(&fill(
            "{} in current versions, {} kept for rollback",
            &[
                &crate::widgets::human_size(current),
                &crate::widgets::human_size(kept),
            ],
        )));
    }
}

fn brand_header() -> gtk::WindowHandle {
    let b = hbox(10);
    b.set_size_request(-1, 52);
    b.set_margin_start(16);
    b.set_margin_end(16);
    let mark = gtk::Image::from_icon_name(crate::APP_ID);
    mark.set_pixel_size(20);
    mark.set_accessible_role(gtk::AccessibleRole::Presentation);
    b.append(&mark);
    b.append(&label("Oxilift", &["ox-brand"]));
    let version = label(env!("CARGO_PKG_VERSION"), &["ox-mono-small", "ox-subtle"]);
    version.set_hexpand(true);
    version.set_xalign(1.0);
    b.append(&version);
    let handle = gtk::WindowHandle::new();
    handle.set_child(Some(&b));
    handle
}

fn caption(text: &str) -> gtk::Label {
    let l = label(&text.to_uppercase(), &["ox-caption"]);
    l.set_margin_start(18);
    l.set_margin_top(18);
    l.set_margin_bottom(6);
    l
}

fn mark_active(button: &gtk::Button, active: bool) {
    if active {
        button.add_css_class("active");
    } else {
        button.remove_css_class("active");
    }
    button.update_state(&[gtk::accessible::State::Selected(Some(active))]);
}

fn nav_row(icon: &str, text: &str, trailing: Option<&gtk::Label>) -> gtk::ListBoxRow {
    let row = gtk::ListBoxRow::new();
    let b = hbox(10);
    b.append(&gtk::Image::from_icon_name(icon));
    let l = gtk::Label::new(Some(text));
    l.set_xalign(0.0);
    l.set_hexpand(true);
    b.append(&l);
    if let Some(t) = trailing {
        t.set_valign(gtk::Align::Center);
        b.append(t);
    }
    row.set_child(Some(&b));
    row
}

fn build_rail(
    on_action: Rc<dyn Fn(SidebarAction)>,
) -> (gtk::Box, Vec<(Page, gtk::Button)>, gtk::Box) {
    let rail = vbox(4);
    rail.add_css_class("ox-rail");
    rail.set_size_request(52, -1);
    rail.set_visible(false);
    let mark = gtk::Image::from_icon_name(crate::APP_ID);
    mark.set_pixel_size(22);
    mark.set_margin_bottom(8);
    rail.append(&mark);
    let mut buttons = Vec::new();
    let dot = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    for (page, icon, text) in
        NAV.iter()
            .copied()
            .chain([(Page::Settings, "emblem-system-symbolic", n_("Settings"))])
    {
        let b = icon_button(icon, &gettext(text));
        b.set_halign(gtk::Align::Center);
        let act = on_action.clone();
        b.connect_clicked(move |_| act(SidebarAction::Navigate(page)));
        if page == Page::Updates {
            let overlay = gtk::Overlay::new();
            overlay.set_child(Some(&b));
            dot.add_css_class("ox-dot");
            dot.add_css_class("ox-rail-dot");
            dot.set_halign(gtk::Align::End);
            dot.set_valign(gtk::Align::Start);
            dot.set_visible(false);
            dot.set_can_target(false);
            overlay.add_overlay(&dot);
            overlay.set_halign(gtk::Align::Center);
            rail.append(&overlay);
        } else if page == Page::Settings {
            b.set_vexpand(true);
            b.set_valign(gtk::Align::End);
            rail.append(&b);
        } else {
            rail.append(&b);
        }
        buttons.push((page, b));
    }
    (rail, buttons, dot)
}

type OnAction = Rc<dyn Fn(SidebarAction)>;

struct Nav {
    list: gtk::ListBox,
    library_count: gtk::Label,
    updates_badge: gtk::Label,
}

fn nav_list(name: &str) -> gtk::ListBox {
    let list = gtk::ListBox::new();
    list.add_css_class("ox-nav");
    list.set_margin_start(8);
    list.set_margin_end(8);
    list.update_property(&[gtk::accessible::Property::Label(name)]);
    list
}

fn build_nav(on_action: &OnAction) -> Nav {
    let list = nav_list(&gettext("Main"));
    list.set_margin_top(4);
    let library_count = label("", &["ox-mono-small", "ox-subtle"]);
    let updates_badge = label("", &["ox-badge"]);
    updates_badge.set_visible(false);
    for (page, icon, text) in NAV {
        let trailing = match page {
            Page::Library => Some(&library_count),
            Page::Updates => Some(&updates_badge),
            _ => None,
        };
        list.append(&nav_row(icon, &gettext(text), trailing));
    }
    let act = on_action.clone();
    list.connect_row_activated(move |_, row| {
        let page = usize::try_from(row.index()).ok().and_then(|i| NAV.get(i));
        if let Some((page, _, _)) = page {
            act(SidebarAction::Navigate(*page));
        }
    });
    Nav {
        list,
        library_count,
        updates_badge,
    }
}

struct QueueCard {
    root: gtk::Box,
    count: gtk::Label,
    bar: gtk::ProgressBar,
    amount: gtk::Label,
    speed: gtk::Label,
    has_jobs: std::cell::Cell<bool>,
}

impl QueueCard {
    fn new() -> Self {
        let root = vbox(6);
        root.add_css_class("ox-queue-card");
        root.set_visible(false);
        root.append(&label(
            &gettext("Download queue"),
            &["ox-label", "ox-row-title"],
        ));
        let line = hbox(0);
        let active = label(&gettext("Active"), &["ox-label", "ox-muted"]);
        active.set_hexpand(true);
        line.append(&active);
        let count = label("", &["ox-mono-small", "ox-muted"]);
        line.append(&count);
        root.append(&line);
        let bar = gtk::ProgressBar::new();
        bar.add_css_class("ox-progress");
        root.append(&bar);
        let amount = widgets::wrapped("", &["ox-mono-small", "ox-subtle"]);
        let speed = widgets::wrapped("", &["ox-mono-small", "ox-subtle"]);
        let detail = vbox(2);
        detail.append(&amount);
        detail.append(&speed);
        root.append(&detail);
        Self {
            root,
            count,
            bar,
            amount,
            speed,
            has_jobs: std::cell::Cell::new(false),
        }
    }

    fn set(&self, queue: Option<crate::update_center::Queue>) {
        self.has_jobs.set(queue.is_some());
        let Some(q) = queue else {
            return;
        };
        self.count.set_text(&fill(
            "{} of {}",
            &[&q.active.to_string(), &q.total.to_string()],
        ));
        let fraction = if q.size > 0 {
            q.downloaded as f64 / q.size as f64
        } else {
            0.0
        };
        self.bar.set_fraction(fraction.clamp(0.0, 1.0));
        let human = crate::widgets::human_size;
        self.amount
            .set_text(&format!("{} / {}", human(q.downloaded), human(q.size)));
        self.speed
            .set_text(&fill("{}/s", &[&human(q.bytes_per_sec)]));
    }
}

/// Styles step `n` as done, current or to do, and says so to screen readers.
fn mark_step(row: &gtk::Box, n: usize, current: usize) {
    let (state, state_name) = match n.cmp(&current) {
        std::cmp::Ordering::Less => ("done", gettext("done")),
        std::cmp::Ordering::Equal => ("current", gettext("current step")),
        std::cmp::Ordering::Greater => ("todo", gettext("not started")),
    };
    for class in ["done", "current", "todo"] {
        row.remove_css_class(class);
    }
    row.add_css_class(state);
    if let Some(badge) = row.first_child().and_downcast::<gtk::Stack>() {
        badge.set_visible_child_name(if state == "done" { "check" } else { "number" });
    }
    let name = gettext(crate::import_page::STEPS[n - 1]);
    row.update_property(&[gtk::accessible::Property::Label(&format!(
        "{n}. {name}, {state_name}"
    ))]);
}

/// The four import steps: a numbered badge (a check once done) and a name.
fn build_steps() -> (gtk::Box, Vec<gtk::Box>) {
    let list = vbox(4);
    list.add_css_class("ox-steps");
    list.set_visible(false);
    list.update_property(&[gtk::accessible::Property::Label(&gettext("Import steps"))]);
    let rows = crate::import_page::STEPS
        .iter()
        .enumerate()
        .map(|(i, name)| {
            let row = hbox(10);
            row.add_css_class("ox-step");
            row.set_accessible_role(gtk::AccessibleRole::ListItem);
            let badge = gtk::Stack::new();
            badge.add_css_class("ox-step-badge");
            badge.set_valign(gtk::Align::Center);
            badge.set_size_request(22, 22);
            let number = label(&(i + 1).to_string(), &[]);
            number.set_xalign(0.5);
            badge.add_named(&number, Some("number"));
            badge.add_named(
                &gtk::Image::from_icon_name("object-select-symbolic"),
                Some("check"),
            );
            row.append(&badge);
            row.append(&widgets::wrapped(&gettext(*name), &[]));
            list.append(&row);
            row
        })
        .collect();
    (list, rows)
}

fn build_locations(on_action: &OnAction) -> gtk::ListBox {
    let list = nav_list(&gettext("Locations"));
    list.set_selection_mode(gtk::SelectionMode::None);
    let act = on_action.clone();
    list.connect_row_activated(move |_, row| {
        if let Some(p) = row.widget_name().strip_prefix("loc:") {
            act(SidebarAction::Location(PathBuf::from(p)));
        }
    });
    list
}

/// Storage meter and the Settings row, pinned to the bottom.
fn build_footer(on_action: &OnAction) -> (gtk::Box, gtk::Label, (gtk::Box, gtk::Box)) {
    let footer = vbox(10);
    footer.add_css_class("ox-sidebar-footer");
    footer.set_valign(gtk::Align::End);
    let storage_row = hbox(0);
    let storage_title = label(&gettext("Storage"), &["ox-label", "ox-muted"]);
    storage_title.set_hexpand(true);
    let storage_label = label("", &["ox-mono-small", "ox-muted"]);
    storage_row.append(&storage_title);
    storage_row.append(&storage_label);
    let (trough, storage_bar) = storage_meter();
    for w in [&storage_row, &trough] {
        w.set_margin_start(16);
        w.set_margin_end(16);
        footer.append(w);
    }

    let settings = gtk::ListBox::new();
    settings.add_css_class("ox-nav");
    settings.set_selection_mode(gtk::SelectionMode::None);
    // The footer has no side padding: a negative margin here made GTK warn.
    settings.set_margin_start(6);
    settings.set_margin_end(6);
    settings.append(&nav_row(
        "emblem-system-symbolic",
        &gettext("Settings"),
        None,
    ));
    let act = on_action.clone();
    settings.connect_row_activated(move |l, _| {
        l.unselect_all();
        act(SidebarAction::Navigate(Page::Settings));
    });
    footer.append(&settings);
    (footer, storage_label, storage_bar)
}

/// Two-segment meter: current versions (copper) and kept versions (grey).
fn storage_meter() -> (gtk::Box, (gtk::Box, gtk::Box)) {
    let trough = hbox(0);
    trough.add_css_class("ox-storage");
    trough.set_overflow(gtk::Overflow::Hidden);
    let current = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    current.add_css_class("current");
    let kept = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    kept.add_css_class("kept");
    trough.append(&current);
    trough.append(&kept);
    trough.set_accessible_role(gtk::AccessibleRole::Meter);
    trough.update_property(&[gtk::accessible::Property::Label(&gettext(
        "Disk space used by AppImages",
    ))]);
    (trough, (current, kept))
}
