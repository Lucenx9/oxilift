//! Application details: hero, tabs and the cards that
//! change an installed app's integration, launch options and versions.
//!
//! The page talks to the backend itself for per-app changes and tells the
//! window through [`DetailsAction`] when the library needs reloading.

use std::cell::RefCell;
use std::rc::{Rc, Weak};

use adw::prelude::*;
use gtk::{gdk, gio, glib};

use crate::backend::{Backend, Entry};
use crate::i18n::{fill, gettext};
use crate::widgets::{self, ellipsized, hbox, icon_button, label, vbox};

mod files;
mod hero;
mod launch;
mod launch_tab;
mod overview;
mod parts;
mod source_dialog;
mod versions;

pub(crate) use source_dialog::source_dialog;

#[derive(Debug, Clone)]
pub enum DetailsAction {
    Back,
    Launch(Entry),
    Remove(Entry),
    EditSource(Entry),
    /// Start this app's update and show the Updates page.
    Update(String),
    /// Something changed on disk; the window reloads the library.
    Changed,
    Toast(String),
}

type Emit = Rc<dyn Fn(DetailsAction)>;

pub struct DetailsPage {
    root: adw::ToolbarView,
    back: gtk::Button,
    section: gtk::Label,
    crumb: gtk::Label,
    hero: gtk::Box,
    tab_buttons: Vec<(&'static str, gtk::ToggleButton)>,
    version_count: gtk::Label,
    version_cards: RefCell<Option<[versions::Card; 2]>>,
    columns: gtk::Grid,
    left: gtk::Box,
    right: gtk::Box,
    launch_summary: gtk::Box,
    removal: gtk::Box,
    file_summary: gtk::Box,
    versions: gtk::Box,
    launch: gtk::Box,
    files: gtk::Box,
    shown: RefCell<Option<Entry>>,
    editor: RefCell<Option<launch_tab::Form>>,
    backend: Rc<Backend>,
    emit: Emit,
    weak: Weak<Self>,
}

impl DetailsPage {
    pub fn new(backend: Rc<Backend>, emit: Emit) -> Rc<Self> {
        Rc::new_cyclic(|weak: &Weak<Self>| {
            let (header, back, section, crumb) = header(&emit);
            let hero = hbox(16);
            hero.add_css_class("ox-hero");
            let columns = gtk::Grid::new();
            columns.set_column_spacing(14);
            columns.set_row_spacing(14);
            columns.set_column_homogeneous(true);
            let (left, right) = (vbox(14), vbox(14));
            let launch_summary = vbox(0);
            left.set_hexpand(true);
            right.set_hexpand(true);
            columns.attach(&left, 0, 0, 1, 1);
            columns.attach(&right, 1, 0, 1, 1);
            let (versions, launch, files) = (vbox(14), vbox(14), vbox(14));

            let overview = vbox(14);
            let (removal, file_summary) = (vbox(0), vbox(0));
            overview.append(&columns);
            overview.append(&removal);
            let tabs = gtk::Stack::new();
            tabs.set_hhomogeneous(false);
            // Give the selected panel room before the hero metadata takes its natural height.
            tabs.set_size_request(-1, 72);
            tabs.set_vexpand(true);
            tabs.set_transition_type(gtk::StackTransitionType::None);
            for (child, name) in [
                (overview.upcast_ref::<gtk::Widget>(), "overview"),
                (versions.upcast_ref(), "versions"),
                (launch.upcast_ref(), "launch"),
                (files.upcast_ref(), "files"),
            ] {
                tabs.add_named(&tab_scroller(child), Some(name));
            }
            let (strip, tab_buttons, version_count) = tab_strip(&tabs);
            let body = vbox(0);
            body.append(&hero);
            body.append(&strip);
            body.append(&tabs);
            let root = adw::ToolbarView::new();
            root.add_css_class("ox-content");
            root.add_top_bar(&header);
            root.set_content(Some(&body));
            install_shortcuts(&root, &emit);

            Self {
                root,
                back,
                section,
                crumb,
                hero,
                tab_buttons,
                version_count,
                version_cards: RefCell::default(),
                columns,
                left,
                right,
                launch_summary,
                removal,
                file_summary,
                versions,
                launch,
                files,
                shown: RefCell::new(None),
                editor: RefCell::default(),
                backend,
                emit,
                weak: weak.clone(),
            }
        })
    }

    pub fn widget(&self) -> gtk::Widget {
        self.root.clone().upcast()
    }

    pub fn restore_from(&self, old: &Self) {
        let Some(entry) = old.shown.borrow().clone() else {
            return;
        };
        self.show(entry);
        if let Some((tab, _)) = old
            .tab_buttons
            .iter()
            .find(|(_, button)| button.is_active())
        {
            self.select_tab(tab);
        }
        if let (Some(new), Some(old)) = (&*self.editor.borrow(), &*old.editor.borrow()) {
            new.restore_from(old);
        }
    }

    pub fn set_back_target(&self, section: &str, action: &str) {
        self.section.set_text(section);
        self.back.set_tooltip_text(Some(action));
        self.back
            .update_property(&[gtk::accessible::Property::Label(action)]);
    }

    /// The app on screen, if any.
    pub fn app_id(&self) -> Option<String> {
        self.shown
            .borrow()
            .as_ref()
            .and_then(|e| e.id().map(str::to_owned))
    }

    /// The update offered for the app on screen changed (a check finished).
    /// Redraws what shows it (hero, versions), not a launch draft.
    pub fn set_update(&self, update: Option<String>) {
        let ctx = {
            let mut shown = self.shown.borrow_mut();
            let Some(e) = shown.as_mut().filter(|e| e.update != update) else {
                return;
            };
            let Some(record) = e.record.clone() else {
                return;
            };
            e.update = update;
            self.ctx(e.clone(), record)
        };
        self.render(&ctx, false, false);
    }

    /// Shows `entry` (a managed app). Re-renders only when what is on screen
    /// would change, so a toggled switch keeps keyboard focus.
    pub fn show(&self, entry: Entry) {
        let Some(record) = entry.record.clone() else {
            return;
        };
        let same = Sameness::of(self.shown.borrow().as_ref(), &entry, &record);
        if same.except_running {
            if let Some(cards) = self.version_cards.borrow().as_ref() {
                for card in cards {
                    card.set_running(entry.running);
                }
            }
            self.shown.replace(Some(entry));
            return;
        }
        let first = self.app_id().as_deref() != Some(record.id.as_str());
        if first {
            self.version_cards.take();
        }
        *self.shown.borrow_mut() = Some(entry.clone());
        self.crumb.set_text(&record.name);
        let ctx = self.ctx(entry, record);
        // Launching (last used), running or update state keep the
        // launch-options draft; only new launch options rebuild the editor.
        self.render(&ctx, !same.settings, !same.launch);
        if first {
            self.select_tab("overview");
        }
    }

    /// Records a change made from this page and refreshes everything that
    /// shows it, except the integration card whose switch has focus.
    /// Ignored when another app is on screen by now.
    fn remember(&self, record: oxilift_core::library::AppRecord) {
        let (ctx, launch_changed) = {
            let mut shown = self.shown.borrow_mut();
            let Some(e) = shown
                .as_mut()
                .filter(|e| e.id() == Some(record.id.as_str()))
            else {
                return;
            };
            let launch_changed = e
                .record
                .as_ref()
                .is_some_and(|old| old.settings.launch != record.settings.launch);
            e.record = Some(record.clone());
            (self.ctx(e.clone(), record), launch_changed)
        };
        self.render(&ctx, false, false);
        if launch_changed {
            fill_box(&self.launch_summary, [overview::launch_summary(&ctx)]);
        }
    }

    /// Redraws the app on screen after a Settings change (e.g. how many
    /// versions are kept), keeping any launch-options draft.
    pub fn refresh(&self) {
        let ctx = {
            let shown = self.shown.borrow();
            let Some((e, r)) = shown.as_ref().and_then(|e| Some((e, e.record.clone()?))) else {
                return;
            };
            self.ctx(e.clone(), r)
        };
        self.render(&ctx, false, false);
    }

    /// Keyboard focus on the current tab. Without it the clicked library
    /// row's button vanishes, focus falls back to the sidebar, and Escape
    /// can't go back.
    pub fn focus(&self) {
        if let Some((_, b)) = self.tab_buttons.iter().find(|(_, b)| b.is_active()) {
            b.grab_focus();
        }
    }

    /// Forgets the app on screen, so opening it again starts fresh.
    pub fn forget(&self) {
        self.shown.borrow_mut().take();
        self.version_cards.take();
    }

    fn ctx(&self, entry: Entry, record: oxilift_core::library::AppRecord) -> parts::Ctx {
        parts::Ctx {
            backend: self.backend.clone(),
            entry,
            record,
            emit: self.emit.clone(),
            page: self.weak.clone(),
        }
    }

    fn select_tab(&self, name: &str) {
        if let Some((_, b)) = self.tab_buttons.iter().find(|(n, _)| *n == name) {
            b.set_active(true);
        }
    }

    fn edit_launch_options(&self) {
        self.select_tab("launch");
        let focused = self.launch.root().and_then(|root| root.focus());
        if !focused.is_some_and(|widget| widget.is_ancestor(&self.launch)) {
            self.launch.child_focus(gtk::DirectionType::TabForward);
        }
    }

    /// One column below 820 px (`DESIGN.md`, Window & layout).
    pub fn add_narrow_setters(&self, bp: &adw::Breakpoint) {
        bp.add_setter(
            &self.hero,
            "orientation",
            Some(&gtk::Orientation::Vertical.to_value()),
        );
        bp.add_setter(&self.hero, "spacing", Some(&8i32.to_value()));
        if let Some(layout) = self.columns.layout_manager() {
            let right = layout.layout_child(&self.right);
            bp.add_setter(&right, "column", Some(&0i32.to_value()));
            bp.add_setter(&right, "row", Some(&1i32.to_value()));
        }
    }

    /// Builds the page for `ctx`. `full: false` (a quiet save) leaves the
    /// integration card the user may be in alone, with its focused switch.
    /// Only `launch` rebuilds the launch editor, dropping any draft.
    fn render(&self, ctx: &parts::Ctx, full: bool, launch: bool) {
        fill_box(&self.hero, hero::hero(ctx, &self.hero));
        if launch {
            let (widget, form) = launch_tab::editor(ctx);
            fill_box(&self.launch, [widget]);
            self.editor.replace(Some(form));
        }
        if full {
            fill_box(&self.removal, [overview::remove(ctx)]);
            fill_box(&self.launch_summary, [overview::launch_summary(ctx)]);
            fill_box(
                &self.left,
                [
                    overview::integration(ctx),
                    self.file_summary.clone().upcast(),
                ],
            );
        }
        let (overview_file, overview_data) = files::file(ctx);
        let (files_file, files_data) = files::file(ctx);
        files::fill_user_data(ctx, [overview_data, files_data]);
        fill_box(&self.file_summary, [overview_file]);
        self.render_version_cards(ctx);
        fill_box(&self.files, [files_file, files::installed_files(ctx)]);
        let count = (ctx.record.versions.len() + 1).to_string();
        self.version_count.set_text(&count);
        if let Some((_, b)) = self.tab_buttons.iter().find(|(n, _)| *n == "versions") {
            b.update_property(&[gtk::accessible::Property::Label(&fill(
                "Versions {}",
                &[&count],
            ))]);
        }
    }

    fn render_version_cards(&self, ctx: &parts::Ctx) {
        let focused = self.version_cards.borrow().as_ref().and_then(|cards| {
            cards.iter().enumerate().find_map(|(index, card)| {
                card.focused_rollback()
                    .map(|digest| (index, digest.to_owned()))
            })
        });
        let cards = [versions::versions(ctx), versions::versions(ctx)];
        let [overview, versions] = &cards;
        fill_box(
            &self.right,
            [
                overview::update_source(ctx),
                overview.widget.clone(),
                self.launch_summary.clone().upcast(),
            ],
        );
        fill_box(
            &self.versions,
            [versions.widget.clone(), versions::versions_note(ctx)],
        );
        if let Some((index, digest)) = focused {
            let restored = cards[index]
                .rollback
                .iter()
                .find(|(candidate, _)| *candidate == digest)
                .is_some_and(|(_, button)| button.is_sensitive() && button.grab_focus());
            if !restored {
                self.focus();
            }
        }
        self.version_cards.replace(Some(cards));
    }
}

/// Text tabs aligned to the start of the row.
fn tab_strip(
    stack: &gtk::Stack,
) -> (
    gtk::ScrolledWindow,
    Vec<(&'static str, gtk::ToggleButton)>,
    gtk::Label,
) {
    // Tab roles, so screen readers announce "tab 2 of 4, selected".
    let strip = glib::Object::builder::<gtk::Box>()
        .property("orientation", gtk::Orientation::Horizontal)
        .property("accessible-role", gtk::AccessibleRole::TabList)
        .build();
    strip.add_css_class("ox-tabs");
    strip.update_property(&[gtk::accessible::Property::Label(&gettext("Sections"))]);
    let version_count = widgets::count_badge();
    version_count.set_accessible_role(gtk::AccessibleRole::Presentation);
    let mut buttons: Vec<(&'static str, gtk::ToggleButton)> = Vec::new();
    for (name, title) in [
        ("overview", gettext("Overview")),
        ("versions", gettext("Versions")),
        ("launch", gettext("Launch options")),
        ("files", gettext("Files & data")),
    ] {
        let b = glib::Object::builder::<gtk::ToggleButton>()
            .property("accessible-role", gtk::AccessibleRole::Tab)
            .build();
        if name == "versions" {
            let content = hbox(6);
            content.append(&gtk::Label::new(Some(&title)));
            content.append(&version_count);
            b.set_child(Some(&content));
        } else {
            b.set_label(&title);
        }
        // Each tab names its own panel, and the panel takes the tab's name.
        if let Some(panel) = stack.child_by_name(name) {
            b.update_relation(&[gtk::accessible::Relation::Controls(&[panel.upcast_ref()])]);
            panel.update_relation(&[gtk::accessible::Relation::LabelledBy(&[b.upcast_ref()])]);
        }
        b.update_state(&[gtk::accessible::State::Selected(Some(false))]);
        if let Some((_, first)) = buttons.first() {
            b.set_group(Some(first));
        }
        let stack = stack.clone();
        b.connect_toggled(move |b| {
            b.update_state(&[gtk::accessible::State::Selected(Some(b.is_active()))]);
            if b.is_active() {
                stack.set_visible_child_name(name);
            }
        });
        strip.append(&b);
        buttons.push((name, b));
    }
    let scroll = crate::widgets::horizontal_strip(&strip);
    scroll.add_css_class("ox-tabs-frame");
    (scroll, buttons, version_count)
}

fn fill_box(target: &gtk::Box, children: impl IntoIterator<Item = gtk::Widget>) {
    while let Some(child) = target.first_child() {
        target.remove(&child);
    }
    for child in children {
        target.append(&child);
    }
}

/// A tab's page: a tab panel (role set at construction), scrolling.
fn tab_scroller(child: &gtk::Widget) -> gtk::Box {
    child.set_margin_start(24);
    child.set_margin_end(24);
    child.set_margin_top(16);
    child.set_margin_bottom(24);
    let scroll = gtk::ScrolledWindow::new();
    scroll.set_hscrollbar_policy(gtk::PolicyType::Never);
    scroll.set_vexpand(true);
    scroll.set_child(Some(child));
    let panel = glib::Object::builder::<gtk::Box>()
        .property("orientation", gtk::Orientation::Vertical)
        .property("accessible-role", gtk::AccessibleRole::TabPanel)
        .build();
    panel.append(&scroll);
    panel
}

fn header(emit: &Emit) -> (adw::HeaderBar, gtk::Button, gtk::Label, gtk::Label) {
    let bar = crate::widgets::header_bar();
    bar.set_show_start_title_buttons(false);
    bar.set_title_widget(Some(&hbox(0)));
    let back = icon_button("go-previous-symbolic", &gettext("Back to Library"));
    let e = emit.clone();
    back.connect_clicked(move |_| e(DetailsAction::Back));
    let crumbs = hbox(8);
    crumbs.append(&back);
    let section = label("", &["ox-subtle", "ox-label"]);
    crumbs.append(&section);
    crumbs.append(&label("/", &["ox-subtle", "ox-label"]));
    let crumb = ellipsized("", &["ox-label", "ox-app-name"]);
    crumbs.append(&crumb);
    bar.pack_start(&crumbs);
    (bar, back, section, crumb)
}

/// Escape and Alt+Left return to the screen that opened the details.
fn install_shortcuts(root: &adw::ToolbarView, emit: &Emit) {
    let keys = gtk::EventControllerKey::new();
    let e = emit.clone();
    keys.connect_key_pressed(move |keys, key, _, state| {
        let typing = keys.widget().is_some_and(|w| crate::widgets::typing(&w));
        let back = (key == gdk::Key::Escape && !typing)
            || (key == gdk::Key::Left && state.contains(gdk::ModifierType::ALT_MASK));
        if back {
            e(DetailsAction::Back);
            return glib::Propagation::Stop;
        }
        glib::Propagation::Proceed
    });
    root.add_controller(keys);
}

/// Copies `text` to the clipboard.
fn copy(widget: &impl IsA<gtk::Widget>, text: &str) {
    widget.as_ref().clipboard().set_text(text);
}

/// Opens the folder containing `path`, with the file selected.
fn reveal(widget: &impl IsA<gtk::Widget>, path: &std::path::Path, emit: Emit) {
    let launcher = gtk::FileLauncher::new(Some(&gio::File::for_path(path)));
    let window = widget.as_ref().root().and_downcast::<gtk::Window>();
    launcher.open_containing_folder(window.as_ref(), gio::Cancellable::NONE, move |r| {
        let Err(e) = r else { return };
        if e.matches(gio::IOErrorEnum::Cancelled)
            || matches!(
                e.kind(),
                Some(gtk::DialogError::Cancelled | gtk::DialogError::Dismissed)
            )
        {
            return;
        }
        tracing::warn!("cannot open file manager: {e}");
        emit(DetailsAction::Toast(fill(
            "Couldn’t open the file manager: {}",
            &[e.message()],
        )));
    });
}

/// "18 Nov" for a Unix timestamp.
fn short_date(ts: u64) -> String {
    i64::try_from(ts)
        .ok()
        .and_then(|t| glib::DateTime::from_unix_local(t).ok())
        .and_then(|d| d.format("%e %b").ok())
        .map(|s| s.trim().to_owned())
        .unwrap_or_default()
}

/// What a newly shown entry shares with the one on screen.
struct Sameness {
    /// Only the running indicator may need to change.
    except_running: bool,
    settings: bool,
    launch: bool,
}

impl Sameness {
    fn of(old: Option<&Entry>, new: &Entry, record: &oxilift_core::library::AppRecord) -> Self {
        let Some((old, old_record)) = old.and_then(|o| Some((o, o.record.as_ref()?))) else {
            return Self {
                except_running: false,
                settings: false,
                launch: false,
            };
        };
        let same_app = old_record.id == record.id;
        Self {
            except_running: old_record == record
                && old.update == new.update
                && old.icon == new.icon
                && (&old.status, old.missing, old.size, &old.kept_sizes)
                    == (&new.status, new.missing, new.size, &new.kept_sizes),
            settings: same_app && integration_unchanged(old, new, old_record, record),
            launch: same_app && old_record.settings.launch == record.settings.launch,
        }
    }
}

fn integration_unchanged(
    old: &Entry,
    new: &Entry,
    old_record: &oxilift_core::library::AppRecord,
    record: &oxilift_core::library::AppRecord,
) -> bool {
    old_record.settings == record.settings
        && old_record.mime_types == record.mime_types
        && old_record.command_name() == record.command_name()
        && old.icon.is_some() == new.icon.is_some()
}
