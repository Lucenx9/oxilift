//! Updates center (`Updates.dc.html`): available updates with each job's
//! state, apps that aren't checked automatically, and the history.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;

use adw::prelude::*;
use oxilift_core::updates::{self, Support};

use crate::backend::Entry;
use crate::i18n::{fill, gettext, plural};
use crate::update_center::{Change, UpdateCenter};
use crate::widgets::{self, ellipsized, hbox, label, vbox};

mod history;
mod rows;

#[derive(Debug, Clone)]
pub enum UpdatesAction {
    /// Use a found GitHub repo as an app's update source.
    UseSource {
        id: String,
        source: Option<String>,
    },
    EditSource(Box<Entry>),
    ViewLog,
}

type Emit = Rc<dyn Fn(UpdatesAction)>;

pub struct UpdatesPage {
    root: adw::ToolbarView,
    adaptive: adw::BreakpointBin,
    checked: gtk::Label,
    check: CheckButton,
    update_all: gtk::Button,
    available: Section,
    failed: Section,
    manual: Section,
    history: history::Pane,
    rows: RefCell<HashMap<String, rows::Live>>,
    entries: RefCell<Vec<Entry>>,
    center: Rc<UpdateCenter>,
    emit: Emit,
}

/// A titled list ("Available", "Not checked automatically").
struct Section {
    root: gtk::Box,
    meta: gtk::Label,
    list: gtk::Box,
}

impl UpdatesPage {
    pub fn new(center: Rc<UpdateCenter>, emit: Emit) -> Rc<Self> {
        let (bar, checked, check, update_all) = header();
        let available = section(&gettext("Available"));
        let failed = section(&gettext("Couldn’t check"));
        let manual = section(&gettext("Not checked automatically"));
        let left = vbox(18);
        left.add_css_class("ox-updates-main");
        left.append(&available.root);
        left.append(&failed.root);
        left.append(&manual.root);
        let scroller = gtk::ScrolledWindow::new();
        scroller.set_hscrollbar_policy(gtk::PolicyType::Never);
        scroller.set_hexpand(true);
        scroller.set_vexpand(true);
        scroller.set_child(Some(&left));
        let body = hbox(0);
        body.append(&scroller);
        let history = history::Pane::new(&body, &left);
        let adaptive = adw::BreakpointBin::new();
        adaptive.set_size_request(460, 120);
        let narrow = widgets::width_breakpoint(800.0, &body.settings());
        // Large text or a narrow window: the header keeps its buttons on screen.
        narrow.add_setter(&check.text, "visible", Some(&false.to_value()));
        narrow.add_setter(&checked, "visible", Some(&false.to_value()));
        narrow.add_setter(
            &check.button,
            "css-classes",
            Some(&gtk::glib::StrV::from(["ox-outline", "ox-check-compact"]).to_value()),
        );
        adaptive.set_child(Some(&body));
        adaptive.add_breakpoint(narrow);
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
            failed,
            manual,
            history,
            rows: RefCell::default(),
            entries: RefCell::default(),
            center,
            emit,
        });
        let weak = Rc::downgrade(&page);
        page.adaptive.connect_current_breakpoint_notify(move |_| {
            if let Some(page) = weak.upgrade() {
                page.render_history();
            }
        });
        page.connect_header();
        page.render();
        page
    }

    pub fn widget(&self) -> gtk::Widget {
        self.root.clone().upcast()
    }

    fn connect_header(self: &Rc<Self>) {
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
                if let (Some(live), Some(p)) = (self.rows.borrow().get(id), state.pending.get(id)) {
                    live.set_progress(p);
                }
            }
            Change::List | Change::Installed(_) => self.render(),
            Change::Found(_) | Change::Failed(..) => {}
        }
    }

    fn render(&self) {
        self.render_header();
        self.render_available();
        self.render_failed();
        self.render_manual();
        self.render_history();
    }

    fn render_history(&self) {
        self.history.show(
            &self.center.history(),
            self.adaptive.current_breakpoint().is_some(),
            |id| self.name_of(id),
        );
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
        let actionable = state.actionable().count();
        self.update_all.set_visible(actionable > 0);
        if let Some(count) = self
            .update_all
            .child()
            .and_then(|c| c.last_child())
            .and_downcast::<gtk::Label>()
        {
            count.set_text(&actionable.to_string());
        }
        self.update_all
            .update_property(&[gtk::accessible::Property::Label(&plural(
                "Update all ({n})",
                "Update all ({n})",
                actionable,
            ))]);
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
        clear(&self.available.list);
        self.rows.borrow_mut().clear();
        let state = self.center.state();
        let (mut size, mut saved) = (0, 0);
        for (id, pending) in &state.pending {
            let Some(entry) = self.entry(id) else {
                continue;
            };
            size += pending.available.as_ref().and_then(|a| a.size).unwrap_or(0);
            saved += pending.progress.map_or(0, |p| p.delta_saved);
            let (row, live) = rows::available(&entry, pending, self);
            self.available.list.append(&row);
            self.rows.borrow_mut().insert(id.clone(), live);
        }
        let n = self.rows.borrow().len();
        let mut meta = if state.checking {
            gettext("Checking…")
        } else if n > 0 {
            fill(
                "{} · {}",
                &[
                    &plural("{n} app", "{n} apps", n),
                    &widgets::human_size(size),
                ],
            )
        } else if state.last_checked.is_none() {
            gettext("Not checked yet")
        } else if state.all_checked() {
            gettext("Everything is up to date")
        } else {
            gettext("No updates found")
        };
        if saved > 0 {
            meta.push_str(&fill(
                ", {} saved by delta updates",
                &[&widgets::human_size(saved)],
            ));
        }
        self.available.meta.set_text(&meta);
        self.available.list.set_visible(n > 0);
    }

    fn render_failed(&self) {
        clear(&self.failed.list);
        let state = self.center.state();
        let mut causes: BTreeMap<String, Vec<&Entry>> = BTreeMap::new();
        let entries = self.entries.borrow();
        for entry in entries.iter() {
            if let Some(error) = entry.id().and_then(|id| state.failures.get(id)) {
                causes.entry(error.text()).or_default().push(entry);
            }
        }
        let n = causes.values().map(Vec::len).sum();
        for (reason, mut apps) in causes {
            apps.sort_by_key(|app| &app.name);
            self.failed
                .list
                .append(&rows::check_failed(&apps, &reason, &self.emit));
        }
        self.failed.meta.set_text(&plural("{n} app", "{n} apps", n));
        self.failed.root.set_visible(n > 0);
    }

    fn render_manual(&self) {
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
                Support::Unknown => rows::unknown(entry, state.suggestions.get(&record.id), self),
            };
            self.manual.list.append(&row);
            n += 1;
        }
        self.manual.meta.set_text(&plural("{n} app", "{n} apps", n));
        self.manual.root.set_visible(n > 0);
    }
}

struct CheckButton {
    button: gtk::Button,
    text: gtk::Label,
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
        let text = gtk::Label::new(Some(&gettext("Check now")));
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
        self.indicator
            .set_visible_child_name(if checking { "busy" } else { "idle" });
        self.spinner.set_spinning(checking);
        // Keep the tab stop while UpdateCenter ignores repeated checks.
        let label = if checking {
            gettext("Checking…")
        } else {
            gettext("Check now")
        };
        self.button
            .update_property(&[gtk::accessible::Property::Label(&label)]);
        self.button.update_state(&[
            gtk::accessible::State::Busy(checking),
            gtk::accessible::State::Disabled(checking),
        ]);
    }
}

fn header() -> (adw::HeaderBar, gtk::Label, CheckButton, gtk::Button) {
    let bar = crate::widgets::header_bar();
    bar.set_show_start_title_buttons(false);
    bar.set_title_widget(Some(&hbox(0)));
    let title = hbox(10);
    title.set_margin_start(8);
    title.set_margin_end(8);
    let name = ellipsized(&gettext("Updates"), &["ox-title"]);
    name.set_ellipsize(gtk::pango::EllipsizeMode::End);
    title.append(&name);
    let checked = ellipsized("", &["ox-subtle", "ox-label"]);
    checked.set_max_width_chars(24);
    title.append(&checked);
    bar.pack_start(&title);

    let check = CheckButton::new();

    let all = gtk::Button::new();
    let content = hbox(8);
    let caption = ellipsized(&gettext("Update all"), &[]);
    caption.set_ellipsize(gtk::pango::EllipsizeMode::End);
    content.append(&caption);
    let count = label("0", &["ox-badge"]);
    count.set_xalign(0.5);
    count.set_valign(gtk::Align::Center);
    content.append(&count);
    all.set_child(Some(&content));
    all.add_css_class("suggested-action");
    // Same height as Check now and Library's Add AppImage.
    all.add_css_class("text-button");
    all.add_css_class("ox-update-all");
    all.set_valign(gtk::Align::Center);
    all.set_visible(false);
    bar.pack_end(&all);
    bar.pack_end(&check.button);
    (bar, checked, check, all)
}

fn section(title: &str) -> Section {
    let root = vbox(10);
    let head = hbox(8);
    head.append(&widgets::wrapped(title, &["ox-section-title"]));
    let meta = widgets::wrapped("", &["ox-subtle", "ox-label"]);
    head.append(&meta);
    root.append(&head);
    let list = vbox(0);
    list.add_css_class("ox-panel");
    list.add_css_class("ox-update-list");
    root.append(&list);
    Section { root, meta, list }
}

fn clear(b: &gtk::Box) {
    while let Some(c) = b.first_child() {
        b.remove(&c);
    }
}
