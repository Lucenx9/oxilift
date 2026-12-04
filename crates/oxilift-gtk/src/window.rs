//! Main window: sidebar/rail, page stack, drag-and-drop overlay, toasts.
//!
//! `Ui` is the coordinator: screens emit actions, `Ui` runs them through the
//! backend and refreshes the screens with the result.

use std::path::PathBuf;
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gdk, gio, glib};
use oxilift_core::library::InstallMode;

use crate::backend::{Backend, Entry};
use crate::details::{DetailsAction, DetailsPage};
use crate::i18n::{fill, gettext, plural};
use crate::library_page::{self, LibraryPage};
use crate::sidebar::{Page, Sidebar, SidebarAction};
use crate::theme::Styler;
use crate::widgets::{self, label, vbox};

pub struct Ui {
    pub window: adw::ApplicationWindow,
    pub backend: Rc<Backend>,
    #[allow(dead_code)] // Settings (Milestone 7) re-applies theme/accent through it
    pub styler: Rc<Styler>,
    toasts: adw::ToastOverlay,
    stack: gtk::Stack,
    sidebar: Rc<Sidebar>,
    library: Rc<LibraryPage>,
    details: Rc<DetailsPage>,
}

impl Ui {
    pub fn new(app: &adw::Application, backend: Rc<Backend>, styler: Rc<Styler>) -> Rc<Self> {
        Rc::new_cyclic(|weak: &std::rc::Weak<Ui>| {
            let w = weak.clone();
            let library = LibraryPage::new(Rc::new(move |a| {
                if let Some(ui) = w.upgrade() {
                    ui.on_library(a);
                }
            }));
            let w = weak.clone();
            let sidebar = Sidebar::new(Rc::new(move |a| {
                if let Some(ui) = w.upgrade() {
                    ui.on_sidebar(a);
                }
            }));
            let w = weak.clone();
            let details = DetailsPage::new(
                backend.clone(),
                Rc::new(move |a| {
                    if let Some(ui) = w.upgrade() {
                        ui.on_details(a);
                    }
                }),
            );
            let stack = gtk::Stack::new();
            stack.set_hexpand(true);
            stack.add_named(&library.widget(), Some("library"));
            stack.add_named(&details.widget(), Some("details"));
            for (name, title) in [
                ("updates", "Updates"),
                ("import", "Import"),
                ("settings", "Settings"),
            ] {
                stack.add_named(&placeholder(&gettext(title)), Some(name));
            }

            let window = adw::ApplicationWindow::new(app);
            window.add_css_class("oxilift");
            window.set_title(Some("Oxilift"));
            window.set_icon_name(Some(crate::APP_ID));
            window.set_default_size(1100, 750);
            window.set_size_request(640, 480);

            let split = gtk::Box::new(gtk::Orientation::Horizontal, 0);
            split.append(&sidebar.root);
            split.append(&sidebar.rail);
            split.append(&stack);
            let overlay = gtk::Overlay::new();
            overlay.set_child(Some(&split));
            let toasts = adw::ToastOverlay::new();
            toasts.set_child(Some(&overlay));
            window.set_content(Some(&toasts));

            add_breakpoints(&window, &sidebar, &library, &details);

            let ui = Self {
                window,
                backend,
                styler,
                toasts,
                stack,
                sidebar,
                library,
                details,
            };
            ui.install_drop(&overlay, weak.clone());
            ui.install_actions(weak.clone());
            let view = ui.backend.config.borrow().appearance.view;
            ui.library.set_view(view);
            ui
        })
    }

    pub fn present(self: &Rc<Self>) {
        self.window.present();
        self.reload();
    }

    pub fn toast(&self, text: &str) {
        let toast = adw::Toast::new(text);
        toast.set_timeout(4);
        self.toasts.add_toast(toast);
    }

    pub fn navigate(&self, page: Page) {
        let name = match page {
            Page::Library => "library",
            Page::Updates => "updates",
            Page::Import => "import",
            Page::Settings => "settings",
        };
        self.stack.set_visible_child_name(name);
        self.sidebar.select(page);
    }

    /// Re-reads the library and folders and refreshes every screen.
    pub fn reload(self: &Rc<Self>) {
        let ui = self.clone();
        glib::spawn_future_local(async move {
            let (tx, rx) = std::sync::mpsc::channel::<(usize, usize)>();
            let progress_ui = ui.clone();
            let ticker = glib::timeout_add_local(std::time::Duration::from_millis(80), move || {
                if let Some((done, total)) = rx.try_iter().last() {
                    progress_ui.library.set_loading(done, total);
                }
                glib::ControlFlow::Continue
            });
            let result = ui
                .backend
                .snapshot(move |done, total| {
                    let _ = tx.send((done, total));
                })
                .await;
            ticker.remove();
            match result {
                Ok(snap) => ui.apply_snapshot(&snap),
                Err(e) => ui.library.set_error(&format!("{e:#}")),
            }
        });
    }

    fn apply_snapshot(&self, snap: &crate::backend::Snapshot) {
        self.library.set_snapshot(snap);
        self.refresh_details(snap);
        let backend = self.backend.clone();
        self.sidebar.set_snapshot(snap, move |p| backend.display(p));
        let disk = gio::File::for_path(&self.backend.paths.home)
            .query_filesystem_info("filesystem::size", gio::Cancellable::NONE)
            .ok()
            .map(|i| i.attribute_uint64("filesystem::size"));
        self.sidebar
            .set_storage(snap.storage.0, snap.storage.1, disk);
        self.library.set_footer(
            &gettext("Not checked yet"),
            "",
            &self.backend.display(&self.backend.paths.apps_dir),
        );
    }

    /// Keeps an open details page in step with the library; leaves it if
    /// the app is gone.
    fn refresh_details(&self, snap: &crate::backend::Snapshot) {
        let Some(id) = self.details.app_id() else {
            return;
        };
        match snap.entries.iter().find(|e| e.id() == Some(id.as_str())) {
            Some(entry) => self.details.show(entry.clone()),
            None if self.stack.visible_child_name().as_deref() == Some("details") => {
                self.navigate(Page::Library);
            }
            None => {}
        }
    }

    fn show_details(&self, entry: Entry) {
        if entry.record.is_none() {
            return;
        }
        self.details.show(entry);
        self.stack.set_visible_child_name("details");
        self.sidebar.select(Page::Library);
    }

    fn on_details(self: &Rc<Self>, action: DetailsAction) {
        match action {
            DetailsAction::Back => self.navigate(Page::Library),
            DetailsAction::Launch(entry) => self.launch(entry),
            DetailsAction::Remove(entry) => self.confirm_remove(entry),
            DetailsAction::OpenUpdates => self.navigate(Page::Updates),
            DetailsAction::Changed => self.reload(),
            DetailsAction::Toast(text) => self.toast(&text),
        }
    }

    /// Remove dialog → delete the ticked items → report what was freed.
    fn confirm_remove(self: &Rc<Self>, entry: Entry) {
        let Some(record) = entry.record else {
            return;
        };
        let ui = self.clone();
        glib::spawn_future_local(async move {
            let plan = match ui.backend.removal_plan(&record.id).await {
                Ok(plan) => plan,
                Err(e) => return ui.toast(&format!("{e:#}")),
            };
            let Some(plan) = crate::remove_dialog::choose(&ui.window, &record.name, plan).await
            else {
                return;
            };
            match ui.backend.remove(plan).await {
                Ok(freed) => ui.toast(&fill(
                    "{} removed · {} freed",
                    &[&record.name, &widgets::human_size(freed)],
                )),
                Err(e) => ui.toast(&fill(
                    "Couldn’t remove {}: {}",
                    &[&record.name, &format!("{e:#}")],
                )),
            }
            ui.reload();
        });
    }

    fn on_sidebar(self: &Rc<Self>, action: SidebarAction) {
        match action {
            SidebarAction::Navigate(page) => {
                if page == Page::Library {
                    self.library.set_location(None);
                }
                self.navigate(page);
            }
            SidebarAction::Location(dir) => {
                self.library.set_location(Some(dir));
                self.navigate(Page::Library);
            }
        }
    }

    fn on_library(self: &Rc<Self>, action: library_page::Action) {
        use library_page::Action;
        match action {
            Action::Launch(entry) => self.launch(entry),
            Action::Add => self.choose_files(),
            Action::Adopt(paths) => self.import(paths, true),
            Action::Reload => self.reload(),
            Action::ViewChanged(view) => {
                self.backend.config.borrow_mut().appearance.view = view;
                self.backend.save_config();
            }
            Action::Details(entry) => self.show_details(entry),
            Action::Remove(entry) => self.confirm_remove(entry),
            Action::CheckUpdates => self.navigate(Page::Updates),
        }
    }

    fn launch(self: &Rc<Self>, entry: Entry) {
        let ui = self.clone();
        glib::spawn_future_local(async move {
            match ui.backend.launch(&entry).await {
                Ok(()) => ui.toast(&fill("Launching {}…", &[&entry.name])),
                Err(e) => ui.toast(&fill(
                    "Couldn’t launch {}: {}",
                    &[&entry.name, &format!("{e:#}")],
                )),
            }
            ui.reload();
        });
    }

    pub fn choose_files(self: &Rc<Self>) {
        let filter = gtk::FileFilter::new();
        filter.set_name(Some(&gettext("AppImages")));
        filter.add_mime_type("application/vnd.appimage");
        filter.add_mime_type("application/x-iso9660-appimage");
        filter.add_suffix("AppImage");
        filter.add_suffix("appimage");
        let filters = gio::ListStore::new::<gtk::FileFilter>();
        filters.append(&filter);
        let dialog = gtk::FileDialog::builder()
            .title(gettext("Choose an AppImage"))
            .modal(true)
            .filters(&filters)
            .default_filter(&filter)
            .build();
        let ui = self.clone();
        dialog.open_multiple(Some(&self.window), gio::Cancellable::NONE, move |result| {
            if let Ok(files) = result {
                let paths: Vec<PathBuf> = (0..files.n_items())
                    .filter_map(|i| files.item(i))
                    .filter_map(|o| o.downcast::<gio::File>().ok())
                    .filter_map(|f| f.path())
                    .collect();
                ui.import(paths, false);
            }
        });
    }

    /// Installs dropped/chosen files with the configured defaults.
    /// `adopt`: files found by a scan (managed in place when they are
    /// already in the apps folder).
    pub fn import(self: &Rc<Self>, paths: Vec<PathBuf>, adopt: bool) {
        if paths.is_empty() {
            return;
        }
        let ui = self.clone();
        glib::spawn_future_local(async move {
            let mut installed = Vec::new();
            for path in paths {
                let mode = ui.install_mode(&path, adopt);
                match ui.backend.install(path.clone(), mode).await {
                    Ok(record) => installed.push(record.name),
                    Err(e) => ui.toast(&fill(
                        "Couldn’t install {}: {}",
                        &[&ui.backend.display(&path), &format!("{e:#}")],
                    )),
                }
            }
            match installed.as_slice() {
                [] => {}
                [one] => ui.toast(&fill("{} installed", &[one])),
                many => ui.toast(&plural(
                    "{n} app installed",
                    "{n} apps installed",
                    many.len(),
                )),
            }
            ui.reload();
        });
    }

    /// Adopted files already in the apps folder stay put; everything else
    /// is moved or copied there per settings.
    fn install_mode(&self, path: &std::path::Path, adopt: bool) -> InstallMode {
        let in_apps = path.parent() == Some(self.backend.paths.apps_dir.as_path());
        if adopt && in_apps {
            InstallMode::InPlace
        } else if self.backend.config.borrow().storage.move_on_import {
            InstallMode::Move
        } else {
            InstallMode::Copy
        }
    }

    fn install_actions(&self, weak: std::rc::Weak<Ui>) {
        let add = |name: &str, f: fn(&Rc<Ui>)| {
            let action = gio::SimpleAction::new(name, None);
            let w = weak.clone();
            action.connect_activate(move |_, _| {
                if let Some(ui) = w.upgrade() {
                    f(&ui);
                }
            });
            self.window.add_action(&action);
        };
        add("search", |ui| {
            ui.navigate(Page::Library);
            ui.library.focus_search();
        });
        add("import", |ui| ui.choose_files());
        add("check-updates", |ui| ui.navigate(Page::Updates));
        add("settings", |ui| ui.navigate(Page::Settings));
        add("reload", |ui| ui.reload());
    }

    /// Drop anywhere: full-content drop zone with file name and size.
    fn install_drop(&self, overlay: &gtk::Overlay, weak: std::rc::Weak<Ui>) {
        let zone = vbox(10);
        zone.add_css_class("ox-dropzone");
        zone.add_css_class("ox-fade");
        zone.set_can_target(false);
        zone.set_opacity(0.0);
        zone.set_visible(false);
        let inner = vbox(8);
        inner.set_valign(gtk::Align::Center);
        inner.set_vexpand(true);
        let icon = gtk::Image::from_icon_name("document-send-symbolic");
        icon.set_pixel_size(40);
        icon.add_css_class("accent");
        inner.append(&icon);
        let title = label(&gettext("Drop to install"), &["ox-title"]);
        title.set_halign(gtk::Align::Center);
        inner.append(&title);
        let file = label("", &["ox-dropzone-file"]);
        file.set_halign(gtk::Align::Center);
        inner.append(&file);
        zone.append(&inner);
        overlay.add_overlay(&zone);

        let target = gtk::DropTarget::new(gdk::FileList::static_type(), gdk::DragAction::COPY);
        target.set_preload(true);
        let show = {
            let zone = zone.clone();
            move |visible: bool| {
                if visible {
                    zone.set_visible(true);
                }
                zone.set_opacity(if visible { 1.0 } else { 0.0 });
                if !visible {
                    zone.set_visible(false);
                }
            }
        };
        {
            let show = show.clone();
            target.connect_enter(move |_, _, _| {
                show(true);
                gdk::DragAction::COPY
            });
        }
        {
            let file = file.clone();
            target.connect_value_notify(move |t| {
                file.set_text(&describe_drop(t.value().as_ref()));
            });
        }
        {
            let show = show.clone();
            target.connect_leave(move |_| show(false));
        }
        target.connect_drop(move |_, value, _, _| {
            show(false);
            let paths: Vec<PathBuf> = value
                .get::<gdk::FileList>()
                .map(|l| l.files().iter().filter_map(|f| f.path()).collect())
                .unwrap_or_default();
            if let Some(ui) = weak.upgrade() {
                ui.import(paths, false);
            }
            true
        });
        self.window.add_controller(target);
    }
}

fn describe_drop(value: Option<&glib::Value>) -> String {
    let files: Vec<PathBuf> = value
        .and_then(|v| v.get::<gdk::FileList>().ok())
        .map(|l| l.files().iter().filter_map(|f| f.path()).collect())
        .unwrap_or_default();
    match files.as_slice() {
        [] => String::new(),
        [one] => {
            let size = std::fs::metadata(one).map(|m| m.len()).unwrap_or(0);
            let name = one
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            format!("{name} · {}", widgets::human_size(size))
        }
        many => plural("{n} file", "{n} files", many.len()),
    }
}

/// Below 900 px: icon rail and compact library. Below 820 px: also a single
/// details column. Only one breakpoint applies at a time (the last matching
/// one), so the narrow one repeats the compact setters.
fn add_breakpoints(
    window: &adw::ApplicationWindow,
    sidebar: &Sidebar,
    library: &LibraryPage,
    details: &DetailsPage,
) {
    let compact = breakpoint(900.0);
    let narrow = breakpoint(820.0);
    for bp in [&compact, &narrow] {
        bp.add_setter(&sidebar.root, "visible", Some(&false.to_value()));
        bp.add_setter(&sidebar.rail, "visible", Some(&true.to_value()));
        library.add_compact_setters(bp);
    }
    details.add_narrow_setters(&narrow);
    window.add_breakpoint(compact);
    window.add_breakpoint(narrow);
}

fn breakpoint(max_width: f64) -> adw::Breakpoint {
    adw::Breakpoint::new(adw::BreakpointCondition::new_length(
        adw::BreakpointConditionLengthType::MaxWidth,
        max_width,
        adw::LengthUnit::Sp,
    ))
}

fn placeholder(title: &str) -> gtk::Widget {
    let view = adw::ToolbarView::new();
    view.add_css_class("ox-content");
    let header = adw::HeaderBar::new();
    header.set_show_start_title_buttons(false);
    header.set_title_widget(Some(&label(title, &["ox-title"])));
    view.add_top_bar(&header);
    let status = adw::StatusPage::new();
    status.set_title(title);
    view.set_content(Some(&status));
    view.upcast()
}
