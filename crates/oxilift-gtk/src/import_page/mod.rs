//! Import (`Import.dc.html`): Choose file → Inspect → Review & integrate →
//! Install.
//!
//! Every way in (Add, drop, open-with, Adopt) calls [`ImportPage::start`].
//! Files that arrive together queue up and are reviewed one at a time.
//! Inspection reads the file; it never runs it.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::path::PathBuf;
use std::rc::{Rc, Weak};

use adw::prelude::*;
use gtk::{gdk, glib};
use oxilift_core::library::AppRecord;

use crate::backend::{Backend, Entry, Inspected, ReviewedInstall};
use crate::i18n::{fill, gettext};
use crate::widgets::{self, hbox, label, vbox};

mod checks;
mod review;

/// Steps as shown in the sidebar, 1-based.
pub const STEPS: [&str; 4] = ["Choose file", "Inspect", "Review & integrate", "Install"];

#[derive(Debug, Clone)]
pub enum ImportAction {
    /// The step changed (1–4; 5 when the install finished).
    Step(usize),
    /// Asks the window for the file chooser.
    ChooseFiles,
    /// Nothing left to import; go back to the library.
    Close,
    /// An app was installed; the library needs reloading.
    Installed,
    Launch(Entry),
    Details(Entry),
    OpenSettings,
    Toast(String),
}

type Emit = Rc<dyn Fn(ImportAction)>;

pub struct ImportPage {
    root: adw::ToolbarView,
    step_label: gtk::Label,
    queue: RefCell<VecDeque<PathBuf>>,
    /// (files finished or skipped, files in this batch)
    progress: Cell<(usize, usize)>,
    step: Cell<usize>,
    backend: Rc<Backend>,
    emit: Emit,
    weak: Weak<Self>,
}

impl ImportPage {
    pub fn new(backend: Rc<Backend>, emit: Emit) -> Rc<Self> {
        Rc::new_cyclic(|weak: &Weak<Self>| {
            let bar = adw::HeaderBar::new();
            bar.set_show_start_title_buttons(false);
            bar.set_title_widget(Some(&hbox(0)));
            let title = hbox(10);
            title.set_margin_start(8);
            title.append(&label(&gettext("Import AppImage"), &["ox-title"]));
            let step_label = label("", &["ox-subtle", "ox-label"]);
            title.append(&step_label);
            bar.pack_start(&title);
            let root = adw::ToolbarView::new();
            root.add_css_class("ox-content");
            root.add_top_bar(&bar);
            let page = Self {
                root,
                step_label,
                queue: RefCell::new(VecDeque::new()),
                progress: Cell::new((0, 0)),
                step: Cell::new(1),
                backend,
                emit,
                weak: weak.clone(),
            };
            page.install_shortcuts();
            page.show_choose();
            page
        })
    }

    pub fn widget(&self) -> gtk::Widget {
        self.root.clone().upcast()
    }

    /// Current step (1–4; 5 when done), for the sidebar.
    pub fn step(&self) -> usize {
        self.step.get()
    }

    /// Queues `paths`. Starts on the first one unless a file is already
    /// being reviewed or installed.
    pub fn start(&self, paths: Vec<PathBuf>) {
        if paths.is_empty() {
            return;
        }
        let busy = matches!(self.step.get(), 2..=4);
        let (done, total) = if busy {
            self.progress.get()
        } else {
            (0, self.queue.borrow().len())
        };
        self.progress.set((done, total + paths.len()));
        self.queue.borrow_mut().extend(paths);
        if busy {
            self.update_header();
        } else {
            self.next();
        }
    }

    fn set_step(&self, step: usize) {
        self.step.set(step);
        self.update_header();
        (self.emit)(ImportAction::Step(step));
    }

    fn update_header(&self) {
        let step = self.step.get().min(STEPS.len()).to_string();
        let mut text = fill("Step {} of {}", &[&step, &STEPS.len().to_string()]);
        let (done, total) = self.progress.get();
        if total > 1 {
            let current = (done + 1).min(total).to_string();
            text.push_str(" · ");
            text.push_str(&fill("File {} of {}", &[&current, &total.to_string()]));
        }
        self.step_label.set_text(&text);
    }

    fn set_content(&self, child: &impl IsA<gtk::Widget>) {
        self.root.set_content(Some(child));
    }

    /// Takes the next queued file, or goes back to the start.
    fn next(&self) {
        let Some(path) = self.queue.borrow_mut().pop_front() else {
            self.progress.set((0, 0));
            self.show_choose();
            return;
        };
        self.inspect(path);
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

    /// Drops the current file and opens the file chooser.
    fn change_file(&self) {
        self.advance();
        (self.emit)(ImportAction::ChooseFiles);
    }

    fn show_choose(&self) {
        let choose = gtk::Button::with_label(&gettext("Choose file…"));
        choose.add_css_class("suggested-action");
        choose.add_css_class("pill");
        choose.set_halign(gtk::Align::Center);
        let emit = self.emit.clone();
        choose.connect_clicked(move |_| emit(ImportAction::ChooseFiles));
        let page = adw::StatusPage::new();
        page.set_icon_name(Some("oxilift-import-symbolic"));
        page.set_title(&gettext("Choose an AppImage"));
        page.set_description(Some(&gettext(
            "Or drop one anywhere in this window. Oxilift reads the file to show you what it is; nothing is run.",
        )));
        page.set_child(Some(&choose));
        page.add_css_class("ox-import-status");
        page.add_css_class("compact");
        self.set_content(&page);
        self.set_step(1);
    }

    fn inspect(&self, path: PathBuf) {
        self.set_content(&busy(
            &fill("Reading {}…", &[&file_name(&path)]),
            &gettext("Checking the format, architecture and contents. Nothing is run."),
        ));
        self.set_step(2);
        let Some(page) = self.weak.upgrade() else {
            return;
        };
        glib::spawn_future_local(async move {
            match page.backend.inspect(path.clone()).await {
                Ok(inspected) => page.show_review(path, inspected),
                Err(e) => page.show_error(&path, &e),
            }
        });
    }

    fn show_review(&self, path: PathBuf, inspected: Inspected) {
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
        let (p, sha) = (path.clone(), inspected.info.sha256.clone());
        let handlers = review::Handlers {
            install: Rc::new(move |choice| {
                if let Some(page) = weak.upgrade() {
                    page.install(p.clone(), sha.clone(), choice);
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
        };
        self.set_content(&review::view(&self.backend, &subject, &handlers));
        self.set_step(3);
    }

    fn install(&self, path: PathBuf, sha256: String, choice: review::Reviewed) {
        let name = file_name(&path);
        self.set_content(&busy(
            &fill("Installing {}…", &[&name]),
            &gettext("Placing the file and adding it to your desktop."),
        ));
        self.set_step(4);
        let Some(page) = self.weak.upgrade() else {
            return;
        };
        glib::spawn_future_local(async move {
            let result = page
                .backend
                .install_reviewed(ReviewedInstall {
                    path: path.clone(),
                    sha256,
                    mode: choice.mode,
                    settings: choice.settings,
                })
                .await;
            match result {
                Ok(record) => {
                    (page.emit)(ImportAction::Installed);
                    page.show_done(&record);
                }
                Err(e) => {
                    (page.emit)(ImportAction::Toast(fill(
                        "Couldn’t install {}: {}",
                        &[&name, &format!("{e:#}")],
                    )));
                    // Back to a fresh review: the file may have changed.
                    page.inspect(path);
                }
            }
        });
    }

    fn show_done(&self, record: &AppRecord) {
        let entry = Entry::managed(&self.backend.paths, record);
        let card = vbox(12);
        card.add_css_class("ox-import-done");
        card.set_halign(gtk::Align::Center);
        card.set_valign(gtk::Align::Center);
        card.append(&widgets::app_tile(&record.name, entry.icon.as_deref(), 64));
        let title = label(&fill("{} is installed", &[&record.name]), &["ox-display"]);
        title.set_halign(gtk::Align::Center);
        card.append(&title);
        let where_ = label(
            &self.backend.display(&record.path),
            &["ox-mono-small", "ox-muted"],
        );
        where_.set_halign(gtk::Align::Center);
        where_.set_selectable(true);
        card.append(&where_);
        card.append(&self.done_buttons(entry));
        self.set_content(&card);
        self.set_step(5);
    }

    fn done_buttons(&self, entry: Entry) -> gtk::Box {
        let buttons = hbox(8);
        buttons.set_halign(gtk::Align::Center);
        buttons.set_margin_top(8);
        let more = self.queue.borrow().len();
        let next = gtk::Button::with_label(&if more > 0 {
            gettext("Next file")
        } else {
            gettext("Import another")
        });
        let weak = self.weak.clone();
        next.connect_clicked(move |_| {
            if let Some(page) = weak.upgrade() {
                page.advance();
            }
        });
        let details = gtk::Button::with_label(&gettext("Show details"));
        let (emit, e) = (self.emit.clone(), entry.clone());
        details.connect_clicked(move |_| emit(ImportAction::Details(e.clone())));
        let launch = gtk::Button::with_label(&gettext("Launch"));
        launch.add_css_class("suggested-action");
        let emit = self.emit.clone();
        launch.connect_clicked(move |_| emit(ImportAction::Launch(entry.clone())));
        buttons.append(&next);
        buttons.append(&details);
        buttons.append(&launch);
        buttons
    }

    fn show_error(&self, path: &std::path::Path, error: &anyhow::Error) {
        let page = adw::StatusPage::new();
        page.set_icon_name(Some("dialog-warning-symbolic"));
        page.set_title(&fill("Couldn’t read {}", &[&file_name(path)]));
        page.set_description(Some(&glib::markup_escape_text(&format!("{error:#}"))));
        page.add_css_class("ox-import-status");
        page.add_css_class("compact");
        let buttons = hbox(8);
        buttons.set_halign(gtk::Align::Center);
        let more = !self.queue.borrow().is_empty();
        let skip = gtk::Button::with_label(&if more {
            gettext("Skip to next file")
        } else {
            gettext("Close")
        });
        skip.add_css_class("pill");
        let weak = self.weak.clone();
        skip.connect_clicked(move |_| {
            if let Some(page) = weak.upgrade() {
                page.cancel();
            }
        });
        let choose = gtk::Button::with_label(&gettext("Choose another file…"));
        choose.add_css_class("pill");
        choose.add_css_class("suggested-action");
        let weak = self.weak.clone();
        choose.connect_clicked(move |_| {
            if let Some(page) = weak.upgrade() {
                page.change_file();
            }
        });
        buttons.append(&skip);
        buttons.append(&choose);
        page.set_child(Some(&buttons));
        self.set_content(&page);
    }

    /// Escape cancels the file under review.
    fn install_shortcuts(&self) {
        let keys = gtk::EventControllerKey::new();
        let weak = self.weak.clone();
        keys.connect_key_pressed(move |_, key, _, _| {
            let Some(page) = weak.upgrade() else {
                return glib::Propagation::Proceed;
            };
            if key == gdk::Key::Escape && page.step.get() == 3 {
                page.cancel();
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        self.root.add_controller(keys);
    }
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
