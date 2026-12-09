//! Import flow from file selection through inspection, review and installation.
//!
//! Every way in (Add, drop, open-with, Adopt) calls [`ImportPage::start`].
//! Files that arrive together queue up and are reviewed one at a time.
//! Inspection reads the file; it never runs it.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::path::PathBuf;
use std::rc::{Rc, Weak};

use adw::prelude::*;
use gtk::{gdk, glib, pango::WrapMode};
use oxilift_core::config::NewAppBehavior;
use oxilift_core::library::{InstallMode, Integration, LibraryError, Review, Seen};

use crate::backend::{Backend, Entry, Inspected};
use crate::i18n::{fill, gettext, n_};
use crate::widgets::{self, ellipsized, hbox, label, vbox, wrapped};

mod checks;
mod options;
mod review;

/// Steps as shown in the sidebar, 1-based.
pub const STEPS: [&str; 4] = [
    n_("Choose file"),
    n_("Inspect"),
    n_("Review & integrate"),
    n_("Install"),
];

#[derive(Debug, Clone)]
pub enum ImportAction {
    /// The step changed (1–4; 5 when the install finished).
    Step(usize),
    /// Asks the window for the file chooser; `replace` swaps the chosen
    /// files in for the current one (see [`ImportPage::replace`]).
    ChooseFiles {
        replace: bool,
    },
    /// Nothing left to import; go back to the library.
    Close,
    /// An app was installed; the library needs reloading.
    Installed,
    Launch(Entry),
    Details(Entry),
    OpenSettings,
    Toast(String),
    /// Files need the review screen: show the import page.
    Review,
}

type Emit = Rc<dyn Fn(ImportAction)>;

/// Retain the inputs for the visible step so a language change can redraw it
/// independently of the inspection or installation worker.
#[derive(Clone)]
enum Screen {
    Choose,
    Reading(PathBuf),
    Review,
    Installing(PathBuf),
    Done(Rc<Entry>),
    Error(PathBuf, Rc<anyhow::Error>),
}

struct ReviewState {
    path: PathBuf,
    inspected: Inspected,
    keep_both: bool,
    handlers: review::Handlers,
    view: review::View,
}

impl ReviewState {
    fn retranslate(&mut self, backend: &Backend) {
        let subject = review::Subject {
            path: &self.path,
            inspected: &self.inspected,
            keep_both: self.keep_both,
        };
        let view = review::view(backend, &subject, &self.handlers);
        view.restore_from(&self.view);
        self.view = view;
    }
}

pub struct ImportPage {
    root: adw::ToolbarView,
    heading: gtk::Label,
    file_counter: gtk::Label,
    drop_hint: RefCell<gtk::Label>,
    queue: RefCell<VecDeque<PathBuf>>,
    /// (files finished or skipped, files in this batch)
    progress: Cell<(usize, usize)>,
    /// Bumped whenever the active inspection changes so stale workers cannot overwrite the screen.
    inspect_generation: Cell<u64>,
    screen: RefCell<Screen>,
    /// The review on screen and its Install button, shown again when an
    /// install fails for a reason other than the file changing.
    review: RefCell<Option<ReviewState>>,
    /// "Next file" / "Close" style button whose label depends on the queue.
    next_button: RefCell<Option<(gtk::Button, String, String)>>,
    backend: Rc<Backend>,
    emit: Emit,
    weak: Weak<Self>,
}

impl ImportPage {
    pub fn new(backend: Rc<Backend>, emit: Emit) -> Rc<Self> {
        Rc::new_cyclic(|weak: &Weak<Self>| {
            let bar = crate::widgets::header_bar();
            bar.set_show_start_title_buttons(false);
            bar.set_title_widget(Some(&hbox(0)));
            let title = hbox(10);
            title.set_margin_start(8);
            let heading = label(&gettext("Import"), &["ox-title"]);
            heading.set_ellipsize(gtk::pango::EllipsizeMode::End);
            title.append(&heading);
            let file_counter = label("", &["ox-subtle", "ox-label"]);
            file_counter.set_ellipsize(gtk::pango::EllipsizeMode::End);
            title.append(&file_counter);
            bar.pack_start(&title);
            let root = adw::ToolbarView::new();
            root.add_css_class("ox-content");
            root.add_top_bar(&bar);
            let drop_hint = centered_label("", &["ox-muted"]);
            let page = Self {
                root,
                heading,
                file_counter,
                drop_hint: RefCell::new(drop_hint),
                queue: RefCell::new(VecDeque::new()),
                progress: Cell::new((0, 0)),
                inspect_generation: Cell::new(0),
                screen: RefCell::new(Screen::Choose),
                review: RefCell::default(),
                next_button: RefCell::default(),
                backend,
                emit,
                weak: weak.clone(),
            };
            page.install_shortcuts();
            page.render_screen();
            page
        })
    }

    pub fn widget(&self) -> gtk::Widget {
        self.root.clone().upcast()
    }

    /// Current step (1–4; 5 when done), for the sidebar.
    pub fn step(&self) -> usize {
        match *self.screen.borrow() {
            Screen::Choose => 1,
            Screen::Reading(_) | Screen::Error(..) => 2,
            Screen::Review => 3,
            Screen::Installing(_) => 4,
            Screen::Done(_) => 5,
        }
    }

    pub fn refresh_location(&self) {
        let Some((view, path)) = self
            .review
            .borrow()
            .as_ref()
            .filter(|_| self.step() == 3)
            .map(|state| (state.view.clone(), state.path.clone()))
        else {
            return;
        };
        let backend = self.backend.clone();
        let folder = backend.apps_dir();
        let exact_match = path.parent() == Some(folder.as_path());
        if !view.set_destination(&backend, &folder, exact_match) {
            return;
        }
        let generation = self.inspect_generation.get();
        let weak = self.weak.clone();
        view.primary.set_sensitive(false);
        glib::spawn_future_local(async move {
            let target = folder.clone();
            let (in_place, free) = crate::backend::blocking(move || {
                (
                    crate::backend::in_apps_folder(&path, &target),
                    crate::backend::free_space(&target),
                )
            })
            .await
            .unwrap_or((exact_match, None));
            let still_current = weak
                .upgrade()
                .is_some_and(|page| page.inspect_generation.get() == generation);
            if still_current && backend.apps_dir() == folder {
                view.set_destination(&backend, &folder, in_place);
                view.set_free_space(free);
                view.primary.set_sensitive(true);
            }
        });
    }

    pub fn refresh_drop_hint(&self) {
        let text = match self.backend.config.borrow().integration.on_new {
            NewAppBehavior::Ask => n_("Drop one or more .AppImage files here to review them."),
            NewAppBehavior::Integrate => {
                n_("Drop .AppImage files here to install them automatically.")
            }
            NewAppBehavior::RunOnce => n_("Drop .AppImage files here to run them once."),
        };
        self.drop_hint.borrow().set_text(&gettext(text));
    }

    /// Queues `paths`. Starts on the first one unless a file is already
    /// being reviewed or installed.
    pub fn start(&self, paths: Vec<PathBuf>) {
        if paths.is_empty() {
            return;
        }
        // Busy: reviewing, installing, or showing a result with more files
        // queued. A finished batch's result screen just gets replaced.
        let busy = match self.step() {
            2..=4 => true,
            5 => !self.queue.borrow().is_empty(),
            _ => false,
        };
        let (done, total) = if busy {
            self.progress.get()
        } else {
            (0, self.queue.borrow().len())
        };
        self.progress.set((done, total + paths.len()));
        self.queue.borrow_mut().extend(paths);
        if busy {
            self.update_header();
            self.refresh_next();
        } else {
            self.next();
        }
    }

    /// Settings → *New AppImages: Integrate automatically*: installs each
    /// file with the default integration, without the review screen. A file
    /// that can't be installed as is (wrong architecture, already installed,
    /// unreadable, or the install fails) goes to the review screen instead.
    pub fn integrate(&self, paths: Vec<PathBuf>) {
        let Some(page) = self.weak.upgrade() else {
            return;
        };
        glib::spawn_future_local(async move {
            let mut review = Vec::new();
            for path in paths {
                match page.install_quietly(&path).await {
                    Some(name) => {
                        (page.emit)(ImportAction::Installed);
                        (page.emit)(ImportAction::Toast(fill("{} is installed", &[&name])));
                    }
                    None => review.push(path),
                }
            }
            if !review.is_empty() {
                (page.emit)(ImportAction::Review);
                page.start(review);
            }
        });
    }

    /// The app's name when installed; `None` when it needs a review.
    async fn install_quietly(&self, path: &std::path::Path) -> Option<String> {
        let inspected = self.backend.inspect(path.to_path_buf()).await.ok()?;
        let info = &inspected.info;
        let existing = inspected.existing.as_ref();
        if inspected.ambiguous || inspected.destination != self.backend.apps_dir() {
            return None;
        }
        if checks::checks(info, &inspected.host).blocker().is_some() || inspected.installed_copy {
            return None;
        }
        let (integration, menu_name) = match existing {
            Some(r) => (r.settings.integration, r.settings.menu_name.clone()),
            None => {
                let d = &self.backend.config.borrow().integration;
                let integration = Integration {
                    menu_entry: d.menu_entry,
                    icon: d.icon,
                    mime_handlers: d.mime_handlers,
                    add_to_path: d.add_to_path,
                };
                (integration, None)
            }
        };
        let mode = if inspected.in_place {
            InstallMode::InPlace
        } else if self.backend.config.borrow().storage.move_on_import {
            InstallMode::Move
        } else {
            InstallMode::Copy
        };
        let review = Review {
            sha256: info.sha256.clone(),
            installed: existing.map(|app| Seen::for_import(app, info, inspected.ambiguous)),
            keep_both: false,
            integration,
            menu_name,
            mode,
        };
        let entry = self
            .backend
            .install_reviewed(path.to_path_buf(), review)
            .await
            .map_err(|e| tracing::warn!("{e:#}"))
            .ok()?;
        Some(entry.name)
    }

    /// Reviews `paths` instead of the current file (Change file, after the
    /// chooser returned them).
    pub fn replace(&self, paths: Vec<PathBuf>) {
        if paths.is_empty() {
            return;
        }
        let (done, total) = self.progress.get();
        self.progress
            .set((done, total.saturating_sub(1) + paths.len()));
        let mut queue = self.queue.borrow_mut();
        for p in paths.into_iter().rev() {
            queue.push_front(p);
        }
        drop(queue);
        self.next();
    }

    /// Keeps a button's label in step with what is left in the queue.
    fn track_next(&self, button: &gtk::Button, more: String, last: String) {
        *self.next_button.borrow_mut() = Some((button.clone(), more, last));
        self.refresh_next();
    }

    fn refresh_next(&self) {
        if let Some((b, more, last)) = self.next_button.borrow().as_ref() {
            b.set_label(if self.queue.borrow().is_empty() {
                last
            } else {
                more
            });
        }
    }

    fn show(&self, screen: Screen) {
        self.screen.replace(screen);
        self.render_screen();
        (self.emit)(ImportAction::Step(self.step()));
    }

    pub fn retranslate(&self) {
        if let Some(review) = self.review.borrow_mut().as_mut() {
            review.retranslate(&self.backend);
        }
        self.render_screen();
        self.refresh_location();
    }

    fn render_screen(&self) {
        match self.screen.borrow().clone() {
            Screen::Choose => {
                let hint = centered_label("", &["ox-muted"]);
                self.set_content(&scroll_content(&choose_panel(&hint, &self.emit)));
                self.drop_hint.replace(hint);
                self.refresh_drop_hint();
            }
            Screen::Reading(path) => self.set_content(&busy(
                &fill("Reading {}…", &[&file_name(&path)]),
                &gettext("Checking the format, architecture and contents. Nothing is run."),
            )),
            Screen::Review => {
                if let Some(review) = self.review.borrow().as_ref() {
                    self.set_content(&review.view.widget);
                    self.track_next(&review.view.cancel, gettext("Skip file"), gettext("Cancel"));
                }
            }
            Screen::Installing(path) => self.set_content(&busy(
                &fill("Installing {}…", &[&file_name(&path)]),
                &gettext("Placing the file and adding it to your desktop."),
            )),
            Screen::Done(entry) => self.show_done((*entry).clone()),
            Screen::Error(path, error) => self.show_error(&path, &error),
        }
        self.update_header();
    }

    fn update_header(&self) {
        self.heading.set_text(&if self.step() == 3 {
            gettext("Review AppImage")
        } else {
            gettext("Import")
        });
        let (done, total) = self.progress.get();
        self.file_counter.set_visible(total > 1);
        if total > 1 {
            let current = (done + 1).min(total).to_string();
            let text = fill("File {} of {}", &[&current, &total.to_string()]);
            self.file_counter.set_text(&text);
            self.file_counter.set_tooltip_text(Some(&text));
        }
    }

    fn set_content(&self, child: &impl IsA<gtk::Widget>) {
        self.next_button.borrow_mut().take();
        self.root.set_content(Some(child));
    }

    /// Takes the next queued file, or goes back to the start.
    fn next(&self) {
        let Some(path) = self.queue.borrow_mut().pop_front() else {
            self.bump_inspect_generation();
            self.progress.set((0, 0));
            self.review.borrow_mut().take();
            self.show(Screen::Choose);
            return;
        };
        self.inspect(path);
    }

    fn bump_inspect_generation(&self) -> u64 {
        let next = self.inspect_generation.get().wrapping_add(1);
        self.inspect_generation.set(next);
        next
    }

    /// Counts the current file as finished and moves on.
    fn advance(&self) {
        let (done, total) = self.progress.get();
        self.progress.set((done + 1, total));
        self.next();
    }

    /// Drops the current file. Leaves the page when nothing else is queued.
    fn cancel(&self) {
        let last = self.queue.borrow().is_empty();
        self.advance();
        if last {
            (self.emit)(ImportAction::Close);
        }
    }

    /// Opens the file chooser; the current file stays until it returns
    /// something to review instead.
    fn change_file(&self) {
        (self.emit)(ImportAction::ChooseFiles { replace: true });
    }

    fn inspect(&self, path: PathBuf) {
        let generation = self.bump_inspect_generation();
        self.review.borrow_mut().take();
        self.show(Screen::Reading(path.clone()));
        let Some(page) = self.weak.upgrade() else {
            return;
        };
        glib::spawn_future_local(async move {
            let result = page.backend.inspect(path.clone()).await;
            if page.inspect_generation.get() != generation {
                return;
            }
            match result {
                Ok(inspected) => page.show_review(path, inspected, generation).await,
                Err(e) => page.show(Screen::Error(path, Rc::new(e))),
            }
        });
    }

    async fn show_review(&self, path: PathBuf, inspected: Inspected, generation: u64) {
        let Some(keep_both) = review::choose_conflict(&self.root, &inspected).await else {
            if self.inspect_generation.get() == generation {
                self.cancel();
            }
            return;
        };
        if self.inspect_generation.get() != generation {
            return;
        }
        let installed = inspected
            .existing
            .as_ref()
            .map(|app| Seen::for_import(app, &inspected.info, inspected.ambiguous));
        let weak = self.weak.clone();
        let call = move |f: fn(&Self)| {
            let weak = weak.clone();
            Rc::new(move || {
                if let Some(page) = weak.upgrade() {
                    f(&page);
                }
            })
        };
        let weak = self.weak.clone();
        let p = path.clone();
        let sha256 = inspected.info.sha256.clone();
        let handlers = review::Handlers {
            install: Rc::new(move |choice: review::Reviewed| {
                let review = Review {
                    sha256: sha256.clone(),
                    installed: installed.clone(),
                    keep_both,
                    integration: choice.integration,
                    menu_name: choice.menu_name,
                    mode: choice.mode,
                };
                if let Some(page) = weak.upgrade() {
                    page.install(p.clone(), review);
                }
            }),
            cancel: call(Self::cancel),
            change_file: call(Self::change_file),
            open_settings: {
                let emit = self.emit.clone();
                Rc::new(move || emit(ImportAction::OpenSettings))
            },
        };
        let subject = review::Subject {
            path: &path,
            inspected: &inspected,
            keep_both,
        };
        let view = review::view(&self.backend, &subject, &handlers);
        let refresh_location = self.backend.apps_dir() != inspected.destination;
        self.review.replace(Some(ReviewState {
            path,
            inspected,
            keep_both,
            handlers,
            view,
        }));
        self.show(Screen::Review);
        if refresh_location {
            self.refresh_location();
        }
    }

    fn show_review_again(&self) -> bool {
        let view = self
            .review
            .borrow()
            .as_ref()
            .map(|state| state.view.clone());
        let Some(view) = view else { return false };
        view.primary.set_sensitive(true);
        self.show(Screen::Review);
        true
    }

    fn install(&self, path: PathBuf, review: Review) {
        let name = file_name(&path);
        self.show(Screen::Installing(path.clone()));
        let Some(page) = self.weak.upgrade() else {
            return;
        };
        glib::spawn_future_local(async move {
            let result = page.backend.install_reviewed(path.clone(), review).await;
            match result {
                Ok(entry) => {
                    (page.emit)(ImportAction::Installed);
                    page.review.borrow_mut().take();
                    page.show(Screen::Done(Rc::new(entry)));
                }
                Err(e) => {
                    let changed = matches!(
                        e.downcast_ref::<LibraryError>(),
                        Some(LibraryError::Changed(_))
                    );
                    let why = if changed {
                        gettext("it changed since you reviewed it. Review it again.")
                    } else {
                        crate::widgets::error_text(&e)
                    };
                    (page.emit)(ImportAction::Toast(fill(
                        "Couldn’t install {}: {}",
                        &[&name, &why],
                    )));
                    // A changed file (or app) needs a fresh review; anything
                    // else keeps the choices made.
                    if changed || !page.show_review_again() {
                        page.inspect(path);
                    }
                }
            }
        });
    }

    fn show_done(&self, entry: Entry) {
        self.review.borrow_mut().take();
        let card = vbox(12);
        card.add_css_class("ox-import-done");
        card.set_valign(gtk::Align::Center);
        card.append(&widgets::app_tile(&entry.name, entry.icon.as_deref(), 64));
        let title = wrapped(&fill("{} is installed", &[&entry.name]), &["ox-display"]);
        title.set_justify(gtk::Justification::Center);
        title.set_xalign(0.5);
        card.append(&title);
        let where_ = ellipsized(
            &self.backend.display(&entry.path),
            &["ox-mono-small", "ox-muted"],
        );
        where_.set_xalign(0.5);
        where_.set_selectable(true);
        card.append(&where_);
        let (buttons, next) = self.done_buttons(entry);
        card.append(&buttons);
        self.set_content(&scroll_content(&card));
        self.track_next(&next, gettext("Next file"), gettext("Import another"));

        if next.is_mapped() {
            next.grab_focus();
        }
    }

    fn done_buttons(&self, entry: Entry) -> (gtk::FlowBox, gtk::Button) {
        let next = wrapping_button("", WrapMode::WordChar);
        let weak = self.weak.clone();
        next.connect_clicked(move |_| {
            if let Some(page) = weak.upgrade() {
                page.advance();
            }
        });
        let details = wrapping_button(&gettext("Show details"), WrapMode::WordChar);
        let (emit, e) = (self.emit.clone(), entry.clone());
        details.connect_clicked(move |_| emit(ImportAction::Details(e.clone())));
        let launch = wrapping_button(&gettext("Launch"), WrapMode::WordChar);
        launch.add_css_class("suggested-action");
        let emit = self.emit.clone();
        launch.connect_clicked(move |_| emit(ImportAction::Launch(entry.clone())));
        let buttons = feedback_actions(&[&next, &details, &launch]);
        buttons.set_margin_top(8);
        (buttons, next)
    }

    fn show_error(&self, path: &std::path::Path, error: &anyhow::Error) {
        let page = adw::StatusPage::new();
        page.set_icon_name(Some("dialog-warning-symbolic"));
        page.set_title(&fill("Couldn’t read {}", &[&file_name(path)]));
        page.set_description(Some(&glib::markup_escape_text(&widgets::error_text(error))));
        page.add_css_class("ox-import-status");
        page.add_css_class("compact");
        let skip = wrapping_button("", WrapMode::WordChar);
        skip.add_css_class("pill");
        let weak = self.weak.clone();
        skip.connect_clicked(move |_| {
            if let Some(page) = weak.upgrade() {
                page.cancel();
            }
        });
        let choose = wrapping_button(&gettext("Choose another file…"), WrapMode::WordChar);
        choose.add_css_class("pill");
        choose.add_css_class("suggested-action");
        let weak = self.weak.clone();
        choose.connect_clicked(move |_| {
            if let Some(page) = weak.upgrade() {
                page.change_file();
            }
        });
        page.set_child(Some(&feedback_actions(&[&skip, &choose])));
        self.set_content(&page);
        self.track_next(&skip, gettext("Skip to next file"), gettext("Close"));
        let next = if self.queue.borrow().is_empty() {
            &choose
        } else {
            &skip
        };
        if next.is_mapped() {
            next.grab_focus();
        }
    }

    /// Escape skips the current file from review and read errors.
    fn install_shortcuts(&self) {
        let keys = gtk::EventControllerKey::new();
        let weak = self.weak.clone();
        keys.connect_key_pressed(move |_, key, _, _| {
            let Some(page) = weak.upgrade() else {
                return glib::Propagation::Proceed;
            };
            if crate::widgets::typing(&page.root) {
                return glib::Propagation::Proceed;
            }
            // A read error stays on step 2 but has a Skip or Close button.
            let can_cancel =
                page.step() == 3 || (page.step() == 2 && page.next_button.borrow().is_some());
            if key == gdk::Key::Escape && can_cancel {
                page.cancel();
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        self.root.add_controller(keys);
    }
}

fn scroll_content(child: &impl IsA<gtk::Widget>) -> gtk::ScrolledWindow {
    let scroll = gtk::ScrolledWindow::new();
    scroll.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
    scroll.set_child(Some(child));
    scroll
}

fn wrapping_button(title: &str, wrap_mode: WrapMode) -> gtk::Button {
    let button = gtk::Button::with_label(title);
    if let Some(caption) = button.child().and_downcast::<gtk::Label>() {
        caption.set_wrap(true);
        caption.set_wrap_mode(wrap_mode);
        // Prefer a full line when there is room, even in a taller footer.
        caption.set_natural_wrap_mode(gtk::NaturalWrapMode::None);
        caption.set_justify(gtk::Justification::Center);
    }
    button
}

fn feedback_actions(buttons: &[&gtk::Button]) -> gtk::FlowBox {
    let actions = gtk::FlowBox::new();
    actions.set_selection_mode(gtk::SelectionMode::None);
    actions.set_max_children_per_line(3);
    actions.set_row_spacing(8);
    actions.set_column_spacing(8);
    actions.set_halign(gtk::Align::Center);
    for &button in buttons {
        let child = gtk::FlowBoxChild::new();
        child.set_focusable(false);
        child.set_child(Some(button));
        actions.append(&child);
    }
    actions
}

fn choose_panel(drop_hint: &gtk::Label, emit: &Emit) -> adw::Clamp {
    let panel = vbox(10);
    panel.add_css_class("ox-import-chooser");
    let icon = gtk::Image::from_icon_name("oxilift-import-symbolic");
    icon.set_accessible_role(gtk::AccessibleRole::Presentation);
    panel.append(&icon);
    panel.append(&centered_label(&gettext("Add AppImages"), &["ox-display"]));
    panel.append(drop_hint);

    let choose = wrapping_button(&gettext("Choose file…"), WrapMode::WordChar);
    choose.add_css_class("suggested-action");
    choose.set_halign(gtk::Align::Center);
    let emit = emit.clone();
    choose.connect_clicked(move |_| emit(ImportAction::ChooseFiles { replace: false }));
    panel.append(&choose);
    panel.append(&centered_label(
        &gettext("Choosing a file opens it for review without running it."),
        &["ox-muted", "ox-label"],
    ));

    let clamp = adw::Clamp::new();
    clamp.set_maximum_size(460);
    clamp.set_tightening_threshold(360);
    clamp.set_margin_start(20);
    clamp.set_margin_end(20);
    clamp.set_valign(gtk::Align::Center);
    clamp.set_child(Some(&panel));
    clamp
}

fn centered_label(text: &str, classes: &[&str]) -> gtk::Label {
    let label = wrapped(text, classes);
    label.set_justify(gtk::Justification::Center);
    label.set_xalign(0.5);
    label
}

/// Spinner with a title and a note, for the inspect and install steps.
fn busy(title: &str, note: &str) -> gtk::Widget {
    let b = vbox(10);
    b.set_valign(gtk::Align::Center);
    b.set_halign(gtk::Align::Center);
    let spinner = gtk::Spinner::new();
    spinner.set_spinning(true);
    spinner.set_size_request(32, 32);
    spinner.set_halign(gtk::Align::Center);
    b.append(&spinner);
    let t = label(title, &["ox-title"]);
    t.set_halign(gtk::Align::Center);
    b.append(&t);
    let n = label(note, &["ox-muted"]);
    n.set_halign(gtk::Align::Center);
    n.set_wrap(true);
    n.set_justify(gtk::Justification::Center);
    b.append(&n);
    b.update_property(&[gtk::accessible::Property::Label(title)]);
    b.upcast()
}

fn file_name(path: &std::path::Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}
