//! Sidebar (216 px) and its compact form, the 52 px icon rail.

use std::path::PathBuf;
use std::rc::Rc;

use adw::prelude::*;

mod footer;
mod locations;
mod release_notes;

use crate::backend::{AppsVolume, Snapshot, SourceKind};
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
    locations: locations::Locations,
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
    pub fn new(on_action: Rc<dyn Fn(SidebarAction)>, window: &adw::ApplicationWindow) -> Rc<Self> {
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
        let locations = locations::Locations::new(&on_action);
        browse.append(&locations.list);
        browse.append(&caption(&gettext("Update sources")));
        let sources = vbox(6);
        sources.set_margin_start(18);
        sources.set_margin_end(18);
        browse.append(&sources);
        middle.append(&browse);
        let steps = build_steps();
        middle.append(&steps.0);
        let queue = QueueCard::new();
        middle.append(&queue.root);
        let (footer, storage_label, storage_bar) = footer::build(&on_action, window);
        root.append(&footer);

        let (rail, rail_buttons, rail_dot) = build_rail(on_action, window);
        Rc::new(Self {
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
        })
    }

    /// Download queue summary; shown on the Updates page while something
    /// is downloading.
    pub fn set_queue(&self, queue: Option<crate::update_center::Queue>) {
        self.queue.set(queue);
        self.queue
            .root
            .set_visible(self.on_updates.get() && queue.is_some());
    }

    pub fn select(&self, page: Page, location: Option<&std::path::Path>) {
        self.on_updates.set(page == Page::Updates);
        self.queue
            .root
            .set_visible(page == Page::Updates && self.queue.has_jobs.get());
        let folder_active = self.locations.mark_dir(location);
        let had_focus = self.nav.focus_child().is_some();
        for (row, (item, _, _)) in self.nav_rows().zip(NAV) {
            let active = !folder_active && item == page;
            mark_active(&row, active);
            if active && had_focus {
                row.grab_focus();
            }
        }
        for (p, b) in &self.rail_buttons {
            mark_active(b, *p == page);
        }
    }

    fn nav_rows(&self) -> impl Iterator<Item = gtk::ListBoxRow> + '_ {
        (0..).map_while(|i| self.nav.row_at_index(i))
    }

    /// Keyboard focus on the selected page's row.
    pub fn focus_current(&self) {
        if self.rail.is_visible() {
            if let Some((_, b)) = self
                .rail_buttons
                .iter()
                .find(|(_, b)| b.has_css_class("active"))
            {
                b.grab_focus();
            }
        } else if let Some(row) = self
            .nav_rows()
            .chain(self.locations.rows())
            .find(|row| row.has_css_class("active"))
        {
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
                "{n} update to handle",
                "{n} updates to handle",
                n,
            ))]);
        self.rail_dot.set_visible(n > 0);
        // The rail shows only a dot; say the count in words.
        let rail_label = if n > 0 {
            plural("Updates, {n} to handle", "Updates, {n} to handle", n)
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
        if self.locations.set(&snap.locations, &display) {
            self.select(Page::Library, None);
        }
        self.set_sources(snap);
    }

    fn set_sources(&self, snap: &Snapshot) {
        while let Some(child) = self.sources.first_child() {
            self.sources.remove(&child);
        }
        for (kind, text) in [
            (SourceKind::GitHub, "GitHub Releases".to_owned()),
            (
                SourceKind::Codeberg,
                widgets::source_label(SourceKind::Codeberg),
            ),
            (
                SourceKind::GitLab,
                widgets::source_label(SourceKind::GitLab),
            ),
            (SourceKind::Https, widgets::source_label(SourceKind::Https)),
            (SourceKind::Zsync, "zsync".to_owned()),
            (SourceKind::InApp, gettext("In-app update")),
            (SourceKind::Unknown, gettext("Unknown source")),
        ] {
            let unknown = kind == SourceKind::Unknown;
            let count = snap
                .entries
                .iter()
                .filter(|e| e.source == kind && (unknown || e.record.is_some()))
                .count();
            if count == 0 {
                continue;
            }

            let row = source_row(kind);
            row.set_baseline_position(gtk::BaselinePosition::Top);
            if unknown {
                row.add_css_class("ox-source-unknown");
            }
            let name = widgets::wrapped(&text, &["ox-label", "ox-muted"]);
            name.set_hexpand(true);
            name.set_valign(gtk::Align::BaselineCenter);
            row.append(&name);
            let count = label(
                &count.to_string(),
                &["ox-mono-small", "ox-subtle", "ox-source-count"],
            );
            count.set_valign(gtk::Align::BaselineCenter);
            row.append(&count);
            self.sources.append(&row);
        }
        if self.sources.first_child().is_none() {
            self.sources.append(&widgets::wrapped(
                &gettext("No apps in the library"),
                &["ox-label", "ox-muted"],
            ));
        }
    }

    /// The label totals the library. The bar shows its files on the apps volume.
    pub fn set_storage(&self, (current, kept): (u64, u64), volume: AppsVolume) {
        self.storage_label
            .set_text(&crate::widgets::human_size(current.saturating_add(kept)));
        let (current_width, kept_width) =
            storage_widths(volume.current, volume.kept, volume.capacity);
        self.storage_bar.0.set_size_request(current_width, 4);
        self.storage_bar.1.set_size_request(kept_width, 4);
        self.storage_label.set_tooltip_text(Some(&fill(
            "{} in current versions, {} kept for rollback",
            &[
                &crate::widgets::human_size(current),
                &crate::widgets::human_size(kept),
            ],
        )));
    }
}

fn storage_widths(current: u64, kept: u64, disk: Option<u64>) -> (i32, i32) {
    const TROUGH: i32 = 180;
    // Logical file sizes can exceed capacity with sparse or compressed files.
    let capacity = disk
        .filter(|bytes| *bytes > 0)
        .map(|bytes| (bytes as f64).max(current as f64 + kept as f64));
    let width = |bytes: u64| {
        if bytes == 0 {
            return 0;
        }
        let share = capacity.map_or(0.0, |total| bytes as f64 / total);
        (share * f64::from(TROUGH)).round().max(2.0) as i32
    };
    let (current, kept) = (width(current), width(kept));
    let excess = (current + kept - TROUGH).max(0);
    if current >= kept {
        (current - excess, kept)
    } else {
        (current, kept - excess)
    }
}

fn brand_header() -> gtk::WindowHandle {
    let b = hbox(10);
    b.set_size_request(-1, 52);
    b.set_margin_start(16);
    b.set_margin_end(16);
    let mark = gtk::Image::from_icon_name(crate::APP_ID);
    mark.set_pixel_size(26);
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
    let l = label(text, &["ox-caption"]);
    l.set_margin_start(18);
    l.set_margin_top(18);
    l.set_margin_bottom(6);
    l
}

pub(crate) fn mark_active(widget: &impl IsA<gtk::Widget>, active: bool) {
    let widget = widget.as_ref();
    if active {
        widget.add_css_class("active");
    } else {
        widget.remove_css_class("active");
    }
    widget.update_state(&[gtk::accessible::State::Selected(Some(active))]);
}

fn nav_row(icon: &str, text: &str, trailing: Option<&gtk::Label>) -> gtk::ListBoxRow {
    let row = gtk::ListBoxRow::new();
    row.update_property(&[gtk::accessible::Property::Label(text)]);
    let b = hbox(10);
    b.append(&gtk::Image::from_icon_name(icon));
    let l = gtk::Label::new(Some(text));
    l.set_xalign(0.0);
    l.set_hexpand(true);
    l.set_valign(gtk::Align::BaselineCenter);
    b.append(&l);
    if let Some(t) = trailing {
        b.append(t);
    }
    row.set_child(Some(&b));
    row
}

fn build_rail(
    on_action: Rc<dyn Fn(SidebarAction)>,
    window: &adw::ApplicationWindow,
) -> (gtk::Box, Vec<(Page, gtk::Button)>, gtk::Box) {
    let rail = vbox(4);
    rail.add_css_class("ox-rail");
    rail.set_size_request(52, -1);
    rail.set_visible(false);
    let mark = gtk::Image::from_icon_name(crate::APP_ID);
    mark.set_pixel_size(22);
    mark.add_css_class("ox-rail-mark");
    mark.set_accessible_role(gtk::AccessibleRole::Presentation);
    rail.append(&mark);
    let footer = vbox(4);
    footer.set_vexpand(true);
    footer.set_valign(gtk::Align::End);
    footer.append(&footer::restart_button(window));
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
            footer.append(&b);
        } else {
            rail.append(&b);
        }
        buttons.push((page, b));
    }
    rail.append(&footer);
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
    list.set_selection_mode(gtk::SelectionMode::None);
    list.set_margin_top(4);
    let library_count = label("", &["ox-mono-small", "ox-subtle"]);
    library_count.set_valign(gtk::Align::BaselineCenter);
    let updates_badge = widgets::count_badge();
    updates_badge.add_css_class("ox-badge-accent");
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
            let number = label(&(i + 1).to_string(), &[]);
            number.set_xalign(0.5);
            badge.add_named(&number, Some("number"));
            badge.add_named(
                &gtk::Image::from_icon_name("object-select-symbolic"),
                Some("check"),
            );
            row.append(&badge);
            let title = widgets::wrapped(&gettext(name), &[]);
            title.set_hexpand(true);
            row.append(&title);
            list.append(&row);
            row
        })
        .collect();
    (list, rows)
}

fn source_row(kind: SourceKind) -> gtk::Box {
    let name = match kind {
        SourceKind::GitHub => "oxilift-source-github-symbolic",
        SourceKind::Codeberg | SourceKind::GitLab | SourceKind::Https | SourceKind::Zsync => {
            "view-refresh-symbolic"
        }
        SourceKind::InApp => "oxilift-source-inapp-symbolic",
        SourceKind::Unknown => "oxilift-source-unknown-symbolic",
    };
    let icon = gtk::Image::from_icon_name(name);
    icon.set_pixel_size(14);
    icon.set_valign(gtk::Align::Start);
    icon.set_accessible_role(gtk::AccessibleRole::Presentation);
    icon.add_css_class("ox-source-icon");

    let row = hbox(8);
    row.append(&icon);
    row
}

#[cfg(test)]
mod tests {
    use super::storage_widths;

    #[test]
    fn storage_segments_fit_the_meter_and_keep_small_groups_visible() {
        assert_eq!(storage_widths(1_000, 0, Some(2_000)), (90, 0));
        assert_eq!(storage_widths(100, 50, Some(100)), (120, 60));
        assert_eq!(storage_widths(1_000, 1, Some(1_000)), (178, 2));
        assert_eq!(storage_widths(1, 1, None), (2, 2));
    }
}
