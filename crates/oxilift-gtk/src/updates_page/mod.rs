//! Updates center: available updates with each job's
//! state, apps that aren't checked automatically, and the history.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;

use adw::prelude::*;
use oxilift_core::updates::{self, GithubSuggestion, Support};

use crate::backend::Entry;
use crate::i18n::{fill, gettext, plural};
use crate::update_center::{Change, Pending, State, UpdateCenter};
use crate::widgets::{self, ellipsized, hbox, vbox};

mod history;
mod rows;

#[derive(Debug, Clone)]
pub enum UpdatesAction {
    /// Use a found GitHub repo as an app's update source.
    UseSource(Box<GithubSuggestion>),
    EditSource(Box<Entry>),
    ViewLog,
    Toast(String),
}

type Emit = Rc<dyn Fn(UpdatesAction)>;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum SourceAction {
    Edit,
    UseGithub,
}

type SourceButtons = HashMap<(String, SourceAction), gtk::Button>;

pub struct UpdatesPage {
    root: adw::ToolbarView,
    adaptive: adw::BreakpointBin,
    checked: gtk::Label,
    check: CheckButton,
    update_all: gtk::Button,
    available: Section,
    activity: Section,
    verify: Section,
    failed: Section,
    manual: Manual,
    history: history::Pane,
    rows: RefCell<HashMap<String, rows::Live>>,
    source_buttons: RefCell<SourceButtons>,
    entries: RefCell<Vec<Entry>>,
    center: Rc<UpdateCenter>,
    emit: Emit,
}

struct Section {
    root: gtk::Box,
    heading: gtk::Box,
    title: gtk::Label,
    meta: gtk::Label,
    list: gtk::Box,
}

struct Manual {
    toggle: gtk::Expander,
    count: gtk::Label,
    list: gtk::Box,
}

impl Manual {
    fn new() -> Self {
        let name = gettext("Not checked automatically");
        let title = widgets::wrapped(&name, &["ox-section-title"]);
        let count = widgets::count_badge();
        count.set_accessible_role(gtk::AccessibleRole::Presentation);
        let heading = hbox(8);
        heading.append(&title);
        heading.append(&count);
        let list = update_list();
        let toggle = gtk::Expander::new(None);
        toggle.set_label_widget(Some(&heading));
        toggle.update_property(&[gtk::accessible::Property::Label(&name)]);
        toggle.set_child(Some(&list));
        toggle.set_expanded(true);
        toggle.add_css_class("ox-update-disclosure");
        Self {
            toggle,
            count,
            list,
        }
    }
}

impl UpdatesPage {
    pub fn new(center: Rc<UpdateCenter>, emit: Emit) -> Rc<Self> {
        let (bar, check) = header();
        let checked = widgets::wrapped("", &["ox-muted", "ox-label"]);
        let status = hbox(7);
        let clock = gtk::Image::from_icon_name("document-open-recent-symbolic");
        clock.add_css_class("ox-muted");
        clock.set_accessible_role(gtk::AccessibleRole::Presentation);
        status.append(&clock);
        status.append(&checked);

        let update_all = gtk::Button::new();
        update_all.add_css_class("suggested-action");
        update_all.add_css_class("ox-update-all");
        update_all.set_valign(gtk::Align::Center);
        let available = section("", None, Some(&update_all));
        available.title.add_css_class("ox-updates-title");
        let activity = section(&gettext("Update activity"), None, None);
        let verify = section("", None, None);
        let failed = section("", Some("dialog-warning-symbolic"), None);
        failed.list.remove_css_class("ox-panel");
        failed.list.add_css_class("ox-update-check-errors");
        let manual = Manual::new();
        let history = history::Pane::new();

        let body = vbox(18);
        body.add_css_class("ox-updates-main");
        body.append(&status);
        body.append(&available.root);
        body.append(&activity.root);
        body.append(&verify.root);
        body.append(&failed.root);
        body.append(&manual.toggle);
        body.append(history.widget());
        let scroller = gtk::ScrolledWindow::new();
        scroller.set_hscrollbar_policy(gtk::PolicyType::Never);
        scroller.set_child(Some(&body));
        let adaptive = adaptive_content(&scroller, &check, &available.heading, &update_all);
        let root = adw::ToolbarView::new();
        root.add_css_class("ox-content");
        root.add_top_bar(&bar);
        root.set_content(Some(&adaptive));

        let page = Rc::new(Self {
            root,
            adaptive,
            checked,
            check,
            update_all,
            available,
            activity,
            verify,
            failed,
            manual,
            history,
            rows: RefCell::default(),
            source_buttons: RefCell::default(),
            entries: RefCell::default(),
            center,
            emit,
        });
        page.connect_actions();
        page.render();
        page
    }

    pub fn restore_from(&self, previous: &Self) {
        self.manual
            .toggle
            .set_expanded(previous.manual.toggle.is_expanded());
        self.history
            .toggle
            .set_expanded(previous.history.toggle.is_expanded());
    }

    pub fn widget(&self) -> gtk::Widget {
        self.root.clone().upcast()
    }

    fn connect_actions(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.check.button.connect_clicked(move |_| {
            if let Some(p) = weak.upgrade() {
                p.center.check();
            }
        });
        let weak = Rc::downgrade(self);
        self.update_all.connect_clicked(move |_| {
            if let Some(p) = weak.upgrade() {
                p.center.update_all();
            }
        });
        let weak = Rc::downgrade(self);
        self.history.connect_clear(move || {
            if let Some(page) = weak.upgrade() {
                gtk::glib::spawn_future_local(async move { page.clear_history().await });
            }
        });
    }

    /// New library data (names, icons, sources).
    pub fn set_entries(&self, entries: &[Entry]) {
        *self.entries.borrow_mut() = entries.to_vec();
        self.render();
    }

    pub fn on_change(&self, change: &Change) {
        match change {
            Change::Progress(id) => {
                let state = self.center.state();
                let progress = state
                    .pending
                    .get(id)
                    .and_then(|p| p.progress)
                    .or_else(|| state.unverified.get(id).and_then(|u| u.progress));
                if let (Some(live), Some(p)) = (self.rows.borrow().get(id), progress) {
                    live.set_progress(&p);
                }
            }
            Change::List | Change::Installed(_) => self.render(),
            Change::Found(_) | Change::Failed(..) | Change::Compared { .. } => {}
        }
    }

    fn render(&self) {
        self.render_header();
        self.render_available();
        self.render_sources();
        self.render_history();
    }

    fn render_history(&self) {
        self.history
            .show(&self.center.history(), |id| self.name_of(id));
    }

    async fn clear_history(&self) {
        let message = match self.history.clear(&self.center).await {
            Ok(true) => {
                self.render_history();
                if self.check.button.is_mapped() {
                    self.check.button.grab_focus();
                }
                gettext("History cleared")
            }
            Ok(false) => return,
            Err(error) => fill(
                "Couldn’t clear update history ({})",
                &[&widgets::error_text(&error)],
            ),
        };
        (self.emit)(UpdatesAction::Toast(message));
    }

    /// Redraws the "N min ago" texts. History rows hold no focusable
    /// widgets, so redrawing them can't move focus.
    pub fn refresh_times(&self) {
        self.render_header();
        self.render_history();
    }

    fn render_header(&self) {
        let state = self.center.state();
        let text = if state.checking {
            gettext("Checking…")
        } else {
            match state.last_checked {
                Some(t) => widgets::checked_ago(widgets::now().saturating_sub(t)),
                None => gettext("Not checked yet"),
            }
        };
        self.checked.set_text(&text);
        self.check.set_checking(state.checking);
    }

    /// Display name of an installed app.
    pub fn name_of(&self, id: &str) -> Option<String> {
        self.entry(id).map(|e| e.name)
    }

    fn entry(&self, id: &str) -> Option<Entry> {
        self.entries
            .borrow()
            .iter()
            .find(|e| e.id() == Some(id))
            .cloned()
    }

    fn render_available(&self) {
        let focused = self.focused_update();
        let bulk_focused = self.update_all.is_focus();
        clear(&self.available.list);
        clear(&self.activity.list);
        clear(&self.verify.list);
        let state = self.center.state();
        let mut summary = AvailableSummary::default();
        let mut rows = self.rows.borrow_mut();
        rows.clear();
        for (id, pending) in &state.pending {
            let Some(entry) = self.entry(id) else {
                continue;
            };
            let live = rows::available(&entry, pending, state.checking, self);
            let section = if pending.is_actionable() {
                summary.add(pending);
                &self.available
            } else {
                &self.activity
            };
            section.list.append(live.widget());
            rows.insert(id.clone(), live);
        }
        self.render_unverified(&state, &mut rows);
        let has_activity = self.activity.list.first_child().is_some();
        let empty = rows.is_empty();
        self.activity.root.set_visible(has_activity);
        self.available.root.set_visible(summary.count > 0 || empty);
        self.available.list.set_visible(summary.count > 0);
        self.update_all.set_visible(summary.count > 0);
        if empty {
            self.available.title.set_text(&empty_title(&state));
            self.available.meta.set_text("");
        } else if summary.count > 0 {
            summary.show(&self.available, &self.update_all);
        }

        drop(rows);
        self.restore_update_focus(focused, bulk_focused && summary.count == 0);
    }

    fn render_unverified(&self, state: &State, rows: &mut HashMap<String, rows::Live>) {
        let mut count = 0usize;
        for (id, item) in &state.unverified {
            let Some(entry) = self.entry(id) else {
                continue;
            };
            let live = rows::unverified(&entry, item, self);
            self.verify.list.append(live.widget());
            rows.insert(id.clone(), live);
            count += 1;
        }
        self.verify
            .title
            .set_text(&plural("Release to check", "Releases to check", count));
        self.verify.root.set_visible(count > 0);
    }

    fn restore_update_focus(
        &self,
        focused: Option<(String, Option<gtk::glib::GString>)>,
        bulk_hidden: bool,
    ) {
        let rows = self.rows.borrow();
        let target = focused
            .as_ref()
            .and_then(|(id, action)| rows.get(id).map(|row| (row, action)));
        if let Some((row, action)) = target {
            row.restore_focus(action.as_deref());
        } else if focused.is_some() || bulk_hidden {
            self.check.button.grab_focus();
        }
    }

    fn focused_update(&self) -> Option<(String, Option<gtk::glib::GString>)> {
        let focus = self.root.root()?.focus()?;
        self.rows.borrow().iter().find_map(|(id, row)| {
            (focus == *row.widget() || focus.is_ancestor(row.widget()))
                .then(|| (id.clone(), rows::action_name(&focus)))
        })
    }

    fn render_sources(&self) {
        let focused = self
            .source_buttons
            .borrow()
            .iter()
            .find(|(_, button)| button.is_focus())
            .map(|(key, _)| key.clone());
        let mut buttons = SourceButtons::new();
        self.render_failed(&mut buttons);
        self.render_manual(&mut buttons);
        let had_focus = focused.is_some();
        let target = focused.and_then(|key| {
            // A refreshed suggestion can replace the old action for this app.
            buttons
                .get(&key)
                .or_else(|| buttons.get(&(key.0, SourceAction::Edit)))
                .cloned()
        });
        *self.source_buttons.borrow_mut() = buttons;
        if let Some(button) = target {
            if !button.grab_focus() {
                self.check.button.grab_focus();
            }
        } else if had_focus {
            self.check.button.grab_focus();
        }
    }

    fn render_failed(&self, buttons: &mut SourceButtons) {
        clear(&self.failed.list);
        let state = self.center.state();
        let mut causes = BTreeMap::<_, Vec<_>>::new();
        let entries = self.entries.borrow();
        let failures = entries.iter().filter_map(|entry| {
            let id = entry.id()?;
            let error = state.failures.get(id)?;
            // Checks with a source action stay in one row per app.
            Some((
                (error.text(), error.can_change_source().then_some(id)),
                entry,
            ))
        });
        for (cause, entry) in failures {
            causes.entry(cause).or_default().push(entry);
        }
        let n = causes.values().map(Vec::len).sum();
        for ((reason, source_owner), mut apps) in causes {
            apps.sort_by_key(|app| &app.name);
            let (row, action) = rows::check_failed(&apps, &reason, source_owner.map(|_| self));
            if let (Some(id), Some(button)) = (source_owner, action) {
                buttons.insert((id.to_owned(), SourceAction::Edit), button);
            }
            self.failed.list.append(&row);
        }
        self.failed.title.set_text(&plural(
            "Couldn’t check {n} app",
            "Couldn’t check {n} apps",
            n,
        ));
        self.failed.root.set_visible(n > 0);
    }

    fn render_manual(&self, buttons: &mut SourceButtons) {
        clear(&self.manual.list);
        let state = self.center.state();
        let mut n = 0;
        for entry in self.entries.borrow().iter() {
            let Some(record) = &entry.record else {
                continue;
            };
            let row = match updates::classify(record) {
                Support::Supported(_) => continue,
                Support::Unavailable => rows::in_app(entry),
                Support::Unknown => {
                    let (row, actions) =
                        rows::unknown(entry, state.github_suggestion(record), self);
                    for (action, button) in actions {
                        buttons.insert((record.id.clone(), action), button);
                    }
                    row
                }
            };
            self.manual.list.append(&row);
            n += 1;
        }
        let count = plural("{n} app", "{n} apps", n);
        self.manual.count.set_text(&n.to_string());
        self.manual
            .toggle
            .update_property(&[gtk::accessible::Property::Description(&count)]);
        self.manual.toggle.set_visible(n > 0);
    }
}

struct CheckButton {
    button: gtk::Button,
    text: gtk::Stack,
    indicator: gtk::Stack,
    spinner: gtk::Spinner,
}

impl CheckButton {
    fn new() -> Self {
        let spinner = gtk::Spinner::new();
        let indicator = gtk::Stack::new();
        indicator.add_named(
            &gtk::Image::from_icon_name("view-refresh-symbolic"),
            Some("idle"),
        );
        indicator.add_named(&spinner, Some("busy"));
        let text = gtk::Stack::new();
        text.set_hhomogeneous(true);
        text.add_named(&widgets::label(&gettext("Check now"), &[]), Some("idle"));
        text.add_named(&widgets::label(&gettext("Checking…"), &[]), Some("busy"));
        let content = hbox(6);
        content.append(&indicator);
        content.append(&text);
        let button = gtk::Button::new();
        button.set_child(Some(&content));
        button.add_css_class("ox-outline");
        button.set_valign(gtk::Align::Center);
        button.set_tooltip_text(Some(&gettext("Check for updates (Ctrl+U)")));
        Self {
            button,
            text,
            indicator,
            spinner,
        }
    }

    fn set_checking(&self, checking: bool) {
        let child = if checking { "busy" } else { "idle" };
        self.indicator.set_visible_child_name(child);
        self.text.set_visible_child_name(child);
        self.spinner.set_spinning(checking);
        // Keep the tab stop while UpdateCenter ignores repeated checks.
        if let Some(label) = self.text.visible_child().and_downcast::<gtk::Label>() {
            self.button
                .update_property(&[gtk::accessible::Property::Label(&label.text())]);
        }
        self.button.update_state(&[
            gtk::accessible::State::Busy(checking),
            gtk::accessible::State::Disabled(checking),
        ]);
    }
}

fn header() -> (adw::HeaderBar, CheckButton) {
    let bar = crate::widgets::header_bar();
    bar.set_show_start_title_buttons(false);
    bar.set_title_widget(Some(&hbox(0)));
    let name = ellipsized(&gettext("Updates"), &["ox-title"]);
    name.set_margin_start(8);
    name.set_margin_end(8);
    name.set_ellipsize(gtk::pango::EllipsizeMode::End);
    bar.pack_start(&name);
    let check = CheckButton::new();
    bar.pack_end(&check.button);
    (bar, check)
}

fn adaptive_content(
    content: &gtk::ScrolledWindow,
    check: &CheckButton,
    heading: &gtk::Box,
    bulk: &gtk::Button,
) -> adw::BreakpointBin {
    let bin = adw::BreakpointBin::new();
    bin.set_size_request(460, 120);
    bin.set_child(Some(content));
    let compact = widgets::width_breakpoint(800.0, &bin);
    let stacked = widgets::width_breakpoint(560.0, &bin);
    stacked.add_setter(
        heading,
        "orientation",
        Some(&gtk::Orientation::Vertical.to_value()),
    );
    stacked.add_setter(bulk, "halign", Some(&gtk::Align::Start.to_value()));
    for breakpoint in [compact, stacked] {
        breakpoint.add_setter(&check.text, "visible", Some(&false.to_value()));
        bin.add_breakpoint(breakpoint);
    }
    bin
}

fn section(title: &str, icon: Option<&str>, action: Option<&gtk::Button>) -> Section {
    let root = vbox(9);
    let head = hbox(10);
    let title = widgets::wrapped(title, &["ox-section-title"]);
    title.set_accessible_role(gtk::AccessibleRole::Heading);
    let meta = widgets::wrapped("", &["ox-muted", "ox-label"]);
    let text = vbox(3);
    text.set_hexpand(true);
    text.append(&title);
    text.append(&meta);
    meta.connect_label_notify(|meta| meta.set_visible(!meta.text().is_empty()));
    meta.set_visible(false);
    if let Some(icon) = icon {
        let icon = gtk::Image::from_icon_name(icon);
        icon.add_css_class("ox-muted");
        icon.set_accessible_role(gtk::AccessibleRole::Presentation);
        head.append(&icon);
    }
    head.append(&text);
    if let Some(action) = action {
        head.append(action);
    }
    root.append(&head);
    let list = update_list();
    root.append(&list);
    Section {
        root,
        heading: head,
        title,
        meta,
        list,
    }
}

fn update_list() -> gtk::Box {
    let list = vbox(0);
    list.set_accessible_role(gtk::AccessibleRole::List);
    list.add_css_class("ox-panel");
    list
}

fn empty_title(state: &State) -> String {
    if state.checking {
        gettext("Checking for updates…")
    } else if state.last_checked.is_none() {
        gettext("No update check yet")
    } else if !state.failures.is_empty() {
        gettext("Update check incomplete")
    } else if state.all_checked() {
        gettext("Checked apps are up to date")
    } else {
        gettext("No updates found")
    }
}

#[derive(Default)]
struct AvailableSummary {
    count: usize,
    downloads: usize,
    bytes: Option<u64>,
}

impl AvailableSummary {
    fn add(&mut self, pending: &Pending) {
        self.count += 1;
        if pending.is_ready_to_download() {
            self.downloads += 1;
            let size = pending.available.as_ref().and_then(|update| update.size);
            self.bytes = if self.downloads == 1 {
                size
            } else {
                self.bytes
                    .zip(size)
                    .map(|(sum, size)| sum.saturating_add(size))
            };
        }
    }

    fn show(&self, section: &Section, button: &gtk::Button) {
        let n = self.count;
        let (title, action) = if self.downloads == n {
            (
                plural("{n} update available", "{n} updates available", n),
                plural("Update {n} app", "Update {n} apps", n),
            )
        } else {
            (
                plural("{n} update to handle", "{n} updates to handle", n),
                plural("Continue {n} update", "Continue {n} updates", n),
            )
        };
        section.title.set_text(&title);
        button.set_label(&action);
        section.meta.set_text(
            &self
                .bytes
                .filter(|_| self.downloads == n)
                .map_or_else(String::new, |bytes| {
                    fill("{} estimated download", &[&widgets::human_size(bytes)])
                }),
        );
    }
}

fn clear(b: &gtk::Box) {
    while let Some(c) = b.first_child() {
        b.remove(&c);
    }
}
