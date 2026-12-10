//! Main window: sidebar/rail, page stack, drag-and-drop overlay, toasts.
//!
//! `Ui` is the coordinator: screens emit actions, `Ui` runs them through the
//! backend and refreshes the screens with the result.

mod locate;
mod pages;
mod running;
use pages::Pages;
use std::cell::{Ref, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path, PathBuf};
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gdk, gio, glib};

use crate::backend::{Backend, Entry};
use crate::details::{DetailsAction, DetailsPage};
use crate::i18n::{fill, gettext, plural};
use crate::import_page::{ImportAction, ImportPage};
use crate::library_page::{self, LibraryPage};
use crate::settings_page::{SettingsAction, SettingsPage};
use crate::sidebar::{Page, Sidebar, SidebarAction};
use crate::theme::Styler;
use crate::update_center::{Change, UpdateCenter};
use crate::updates_page::{UpdatesAction, UpdatesPage};
use crate::widgets::{self, label, vbox};
use oxilift_core::config::{Density, NewAppBehavior};

pub struct Ui {
    pub window: adw::ApplicationWindow,
    pub backend: Rc<Backend>,
    pub styler: Rc<Styler>,
    toasts: adw::ToastOverlay,
    overlay: gtk::Overlay,
    pages: RefCell<Pages>,
    details_origin: std::cell::Cell<Page>,
    settings_return_focus: glib::WeakRef<gtk::Widget>,
    /// Timers and monitors are set up once, on the first `present`.
    started: std::cell::Cell<bool>,
    import: Rc<ImportPage>,
    center: Rc<UpdateCenter>,
    last_snapshot: RefCell<Option<crate::backend::Snapshot>>,
    reload_error: RefCell<Option<anyhow::Error>>,
    reload_generation: std::cell::Cell<u64>,
    reload_in_progress: std::cell::Cell<bool>,
    locating_appimage: std::cell::Cell<bool>,
    folders: FolderWatch,
}

#[derive(Default)]
struct FolderWatch {
    monitors: RefCell<Vec<gio::FileMonitor>>,
    reload_pending: std::cell::Cell<Option<bool>>,
    managed_files: RefCell<BTreeSet<PathBuf>>,
}

/// A move higher in the tree can leave a content monitor attached to the
/// old directory. Watch each existing ancestor for its relevant child.
fn folder_ancestors(paths: &BTreeSet<PathBuf>) -> BTreeMap<PathBuf, BTreeSet<PathBuf>> {
    let mut parents: BTreeMap<PathBuf, BTreeSet<PathBuf>> = BTreeMap::new();
    for path in paths {
        for (child, parent) in path.ancestors().zip(path.ancestors().skip(1)) {
            parents
                .entry(parent.to_path_buf())
                .or_default()
                .insert(child.to_path_buf());
        }
    }
    parents.retain(|parent, _| parent.is_dir());
    parents
}

#[derive(Default)]
struct WatchResolver {
    links: BTreeSet<PathBuf>,
    read_links: BTreeMap<PathBuf, Option<PathBuf>>,
}

impl WatchResolver {
    /// Remember every symlink on the route, including links to missing paths.
    fn target(&mut self, path: &Path) -> PathBuf {
        let mut pending = path.to_path_buf();
        // Bound the walk like Linux pathname resolution when links cycle.
        for _ in 0..=40 {
            let mut prefix = PathBuf::new();
            let mut parts = pending.components();
            let next = parts.find_map(|part| self.next_link(&mut prefix, part));
            let Some(target) = next else {
                return prefix;
            };
            pending = prefix.join(target).join(parts.as_path());
        }
        path.to_path_buf()
    }

    fn next_link(&mut self, prefix: &mut PathBuf, part: Component<'_>) -> Option<PathBuf> {
        if part == Component::ParentDir && prefix.is_dir() {
            prefix.pop();
            return None;
        }
        prefix.push(part.as_os_str());
        if !matches!(part, Component::Normal(_)) {
            return None;
        }
        let target = self
            .read_links
            .entry(prefix.clone())
            .or_insert_with(|| prefix.read_link().ok())
            .clone()?;
        self.links.insert(prefix.clone());
        prefix.pop();
        Some(target)
    }
}

impl Ui {
    fn pages(&self) -> Ref<'_, Pages> {
        self.pages.borrow()
    }

    pub fn flush_on_exit(&self) {
        self.backend.flush_config();
        self.center.flush_check();
    }

    pub fn new(
        app: &adw::Application,
        backend: Rc<Backend>,
        styler: Rc<Styler>,
        center: Rc<UpdateCenter>,
    ) -> Rc<Self> {
        Rc::new_cyclic(|weak: &std::rc::Weak<Ui>| {
            let window = build_window(app);
            let import = ImportPage::new(backend.clone(), forward(weak, |ui, a| ui.on_import(a)));
            center.set_listener(forward(weak, |ui, c| ui.on_update_change(c)));
            let pages = Pages::new(weak, &window, &backend, &center);
            pages.stack.add_named(&import.widget(), Some("import"));
            let overlay = gtk::Overlay::new();
            overlay.set_child(Some(&pages.root));
            let toasts = adw::ToastOverlay::new();
            toasts.set_child(Some(&overlay));
            window.set_content(Some(&toasts));

            let ui = Self {
                window,
                backend,
                styler,
                toasts,
                overlay: overlay.clone(),
                pages: RefCell::new(pages),
                details_origin: std::cell::Cell::new(Page::Library),
                settings_return_focus: glib::WeakRef::new(),
                started: std::cell::Cell::new(false),
                import,
                center,
                last_snapshot: RefCell::default(),
                reload_error: RefCell::default(),
                reload_generation: std::cell::Cell::new(0),
                reload_in_progress: std::cell::Cell::new(false),
                locating_appimage: std::cell::Cell::new(false),
                folders: FolderWatch::default(),
            };
            ui.report_save_failures(weak.clone());
            ui.install_drop(&overlay, weak.clone());
            ui.install_actions(weak.clone());
            let view = ui.backend.config.borrow().appearance.view;
            ui.pages().library.set_view(view);
            ui.apply_appearance();
            ui
        })
    }

    /// Toasts the first failed settings save of each run of failures:
    /// until a save works again, later changes fail the same way.
    fn report_save_failures(&self, weak: std::rc::Weak<Ui>) {
        let told = std::cell::Cell::new(false);
        let file = self.backend.display(&self.backend.paths.config_file());
        *self.backend.on_save.borrow_mut() = Some(Rc::new(move |error| {
            // A save that works again ends the run of failures.
            if error.is_none() {
                told.set(false);
                return;
            }
            if let Some(ui) = weak.upgrade().filter(|_| !told.replace(true)) {
                // The consequence first: a narrow toast may cut the path.
                ui.toast(&fill(
                    "Settings will last only until you quit. Couldn’t write {}.",
                    &[&file],
                ));
            }
        }));
    }

    pub fn present(self: &Rc<Self>) {
        self.window.present();
        if self.started.replace(true) {
            return;
        }
        self.reload();
        // GTK's own pick lands on the Settings row at the bottom.
        self.select_page(Page::Library);
        self.pages().sidebar.focus_current();
        self.watch_network();
        self.watch_folders();
        running::watch(self);
        self.schedule_checks();
    }

    fn watch_folders(self: &Rc<Self>) {
        let mut paths = self
            .backend
            .config
            .borrow()
            .integration
            .watch_folders
            .clone();
        paths.push(self.backend.apps_dir());
        let paths = paths
            .into_iter()
            .filter_map(|path| std::path::absolute(path).ok())
            .collect::<BTreeSet<_>>();
        let mut monitors = self.folders.monitors.borrow_mut();
        for monitor in monitors.drain(..) {
            monitor.cancel();
        }
        let mut resolver = WatchResolver::default();
        let targets: BTreeSet<_> = paths.iter().map(|path| resolver.target(path)).collect();
        let managed = self.folders.managed_files.borrow();
        let managed_targets: Vec<_> = managed.iter().map(|path| resolver.target(path)).collect();
        let watched_paths = paths
            .union(&targets)
            .cloned()
            .chain(managed.iter().cloned())
            .chain(managed_targets)
            .chain(resolver.links)
            .collect();
        let mut directories = folder_ancestors(&watched_paths);
        for path in targets.iter().filter(|path| path.is_dir()) {
            directories.entry(path.clone()).or_default();
        }
        for (path, children) in directories {
            monitors.extend(self.monitor_directory(&path, children, targets.contains(&path)));
        }
    }

    fn watch_managed_files(self: &Rc<Self>, entries: &[Entry]) {
        let paths = entries
            .iter()
            .filter_map(|entry| entry.record.as_ref())
            .flat_map(|app| {
                std::iter::once(&app.path)
                    .chain(app.versions.iter().map(|version| &version.path))
                    .filter_map(|path| std::path::absolute(path).ok())
                    .chain(std::path::absolute(self.backend.paths.desktop_file(&app.id)).ok())
            })
            .collect();
        if *self.folders.managed_files.borrow() != paths {
            self.folders.managed_files.replace(paths);
            self.watch_folders();
        }
    }

    fn monitor_directory(
        self: &Rc<Self>,
        path: &Path,
        children: BTreeSet<PathBuf>,
        watch_contents: bool,
    ) -> Option<gio::FileMonitor> {
        let monitor = gio::File::for_path(path)
            .monitor_directory(gio::FileMonitorFlags::WATCH_MOVES, gio::Cancellable::NONE)
            .ok()?;
        let directory = path.to_owned();
        let weak = Rc::downgrade(self);
        monitor.connect_changed(move |_, file, other, event| {
            if matches!(
                event,
                gio::FileMonitorEvent::Changed | gio::FileMonitorEvent::AttributeChanged
            ) {
                return;
            }
            let rewatch = !children.is_empty()
                && [Some(file), other]
                    .into_iter()
                    .flatten()
                    .filter_map(gio::File::path)
                    .any(|changed| changed == directory || children.contains(&changed));
            if !watch_contents && !rewatch {
                return;
            }
            if let Some(ui) = weak.upgrade() {
                ui.queue_folder_reload(rewatch);
            }
        });
        Some(monitor)
    }

    fn queue_folder_reload(self: &Rc<Self>, rewatch: bool) {
        let pending = self.folders.reload_pending.get();
        self.folders
            .reload_pending
            .set(Some(rewatch || pending.unwrap_or_default()));
        if pending.is_some() {
            return;
        }
        let weak = Rc::downgrade(self);
        glib::timeout_add_local_once(std::time::Duration::from_millis(250), move || {
            if let Some(ui) = weak.upgrade() {
                if ui.folders.reload_pending.take() == Some(true) {
                    ui.watch_folders();
                }
                ui.reload();
            }
        });
    }

    /// Downloads wait on metered connections when Settings says so.
    fn watch_network(&self) {
        let monitor = gio::NetworkMonitor::default();
        self.center.set_metered(monitor.is_network_metered());
        let center = Rc::downgrade(&self.center);
        monitor.connect_network_metered_notify(move |m| {
            if let Some(c) = center.upgrade() {
                c.set_metered(m.is_network_metered());
            }
        });
    }

    /// Checks shortly after start and then whenever the interval in
    /// Settings has passed (looked at once a minute).
    fn schedule_checks(self: &Rc<Self>) {
        // Show the saved result immediately. Keep the startup delay for network checks.
        self.center
            .periodic_check(oxilift_core::config::CheckInterval::Never);
        let tick = {
            let weak = Rc::downgrade(self);
            move || {
                let Some(ui) = weak.upgrade() else {
                    return glib::ControlFlow::Break;
                };
                ui.refresh_times();
                let interval = ui.backend.config.borrow().updates.check;
                ui.center.periodic_check(interval);
                glib::ControlFlow::Continue
            }
        };
        let first = tick.clone();
        glib::timeout_add_seconds_local_once(5, move || {
            first();
        });
        glib::timeout_add_seconds_local(60, tick);
    }

    pub fn toast(&self, text: &str) {
        let toast = adw::Toast::new(text);
        toast.set_use_markup(false);
        toast.set_timeout(4);
        self.toasts.add_toast(toast);
    }

    pub fn navigate(&self, page: Page) {
        let name = match page {
            Page::Library => "library",
            Page::Updates => "updates",
            Page::Import => "import",
            Page::Settings => {
                if self.pages().shell.visible_child_name().as_deref() != Some("settings") {
                    self.settings_return_focus
                        .set(gtk::prelude::RootExt::focus(&self.window).as_ref());
                }
                self.pages().shell.set_visible_child_name("settings");
                self.pages().settings.focus();
                return;
            }
        };
        self.settings_return_focus.set(None);
        self.pages().shell.set_visible_child_name("main");
        self.pages().stack.set_visible_child_name(name);
        self.pages().details.forget();
        self.select_page(page);
        self.pages()
            .sidebar
            .set_import_step((page == Page::Import).then(|| self.import.step()));
    }

    /// Re-reads the library and folders and refreshes every screen.
    /// Only the latest reload applies its result: an older, slower one
    /// would otherwise overwrite newer data.
    pub fn reload(self: &Rc<Self>) {
        let generation = self.reload_generation.get() + 1;
        self.reload_generation.set(generation);
        self.reload_in_progress.set(true);
        let ui = self.clone();
        glib::spawn_future_local(async move {
            let (tx, rx) = std::sync::mpsc::channel::<(usize, usize)>();
            let progress_ui = ui.clone();
            let ticker = glib::timeout_add_local(std::time::Duration::from_millis(80), move || {
                let latest = progress_ui.reload_generation.get() == generation;
                if let Some((done, total)) = rx.try_iter().last().filter(|_| latest) {
                    progress_ui.pages().library.set_loading(done, total);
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
            if ui.reload_generation.get() != generation {
                return;
            }
            ui.reload_in_progress.set(false);
            match result {
                Ok(snap) => {
                    ui.reload_error.borrow_mut().take();
                    ui.watch_managed_files(&snap.entries);
                    ui.center.reconcile(&snap.entries);
                    ui.apply_snapshot(&snap);
                    ui.refresh_details(&snap);
                    ui.refresh_update_summary();
                    ui.last_snapshot.replace(Some(snap));
                }
                Err(error) => {
                    ui.pages().library.set_error(&widgets::error_text(&error));
                    ui.reload_error.replace(Some(error));
                }
            }
        });
    }

    fn on_settings(self: &Rc<Self>, action: SettingsAction) {
        match action {
            SettingsAction::Back => {
                self.pages().shell.set_visible_child_name("main");
                if let Some(focus) = self
                    .settings_return_focus
                    .upgrade()
                    .filter(|w| w.is_mapped())
                {
                    focus.grab_focus();
                } else if self.pages().stack.visible_child_name().as_deref() == Some("details") {
                    self.pages().details.focus();
                } else {
                    self.pages().sidebar.focus_current();
                }
                self.settings_return_focus.set(None);
                self.pages().details.refresh();
            }
            SettingsAction::Saved => self.import.refresh_drop_hint(),
            SettingsAction::Reload => {
                self.pages().settings.refresh_search();
                self.watch_folders();
                self.import.refresh_location();
                self.reload();
                self.refresh_update_summary();
            }
            SettingsAction::Updates => self.center.set_config(&self.backend.config.borrow()),
            SettingsAction::Appearance => self.apply_appearance(),
            SettingsAction::Language => {
                let ui = self.clone();
                // Let GtkDropDown finish activating and dismiss its popup first.
                glib::idle_add_local_once(move || ui.change_language());
            }
            SettingsAction::Toast(text) => self.toast(&text),
        }
    }

    fn apply_appearance(&self) {
        let a = self.backend.config.borrow().appearance.clone();
        self.styler.apply(a.theme, a.accent);
        if a.density == Density::Compact {
            self.window.add_css_class("ox-dense");
        } else {
            self.window.remove_css_class("ox-dense");
        }
    }

    fn apply_snapshot(&self, snap: &crate::backend::Snapshot) {
        self.pages().settings.set_kept_size(snap.storage.1);
        widgets::set_icons(snap.icons.clone());
        self.pages().library.set_snapshot(snap);
        self.pages().updates.set_entries(&snap.entries);
        let backend = self.backend.clone();
        self.pages()
            .sidebar
            .set_snapshot(snap, move |p| backend.display(p));
        self.pages()
            .sidebar
            .set_storage(snap.storage, snap.apps_volume);
    }

    /// Keeps an open details page in step with the library; leaves it if
    /// the app is gone.
    fn refresh_details(&self, snap: &crate::backend::Snapshot) {
        let Some(id) = self.pages().details.app_id() else {
            return;
        };
        match snap.entries.iter().find(|e| e.id() == Some(id.as_str())) {
            Some(entry) => {
                let mut entry = entry.clone();
                entry.update = self.center.state().versions().remove(&id);
                self.pages().details.show(entry);
            }
            None if self.pages().stack.visible_child_name().as_deref() == Some("details") => {
                self.navigate(self.details_origin.get());
            }
            None => {}
        }
    }

    /// Selects `page` in the sidebar; on Library, the filtering folder's
    /// row stands in for it.
    fn select_page(&self, page: Page) {
        let location = (page == Page::Library)
            .then(|| self.pages().library.location())
            .flatten();
        self.pages().sidebar.select(page, location.as_deref());
    }

    fn show_details(&self, entry: Entry, origin: Page) {
        if entry.record.is_none() {
            return;
        }
        self.set_details_origin(origin);
        self.pages().details.show(entry);
        self.pages().stack.set_visible_child_name("details");
        self.select_page(origin);
        self.pages()
            .sidebar
            .set_import_step((origin == Page::Import).then(|| self.import.step()));
        self.pages().details.focus();
    }

    fn set_details_origin(&self, origin: Page) {
        self.details_origin.set(origin);
        let (section, action) = if origin == Page::Import {
            (gettext("Import"), gettext("Back to Import"))
        } else {
            (gettext("Library"), gettext("Back to Library"))
        };
        self.pages().details.set_back_target(&section, &action);
    }

    fn on_details(self: &Rc<Self>, action: DetailsAction) {
        match action {
            DetailsAction::Back => self.navigate(self.details_origin.get()),
            DetailsAction::Launch(entry) => self.launch(entry),
            DetailsAction::Locate(entry) => self.locate_appimage(entry),
            DetailsAction::Remove(entry) => self.confirm_remove(entry),
            DetailsAction::EditSource(entry) => self.edit_source(entry, false),
            DetailsAction::Update(id) => {
                self.center.update(&id);
                self.navigate(Page::Updates);
            }
            DetailsAction::Changed => self.reload(),
            DetailsAction::Toast(text) => self.toast(&text),
        }
    }

    /// Remove dialog → delete the ticked items → report what was freed.
    fn confirm_remove(self: &Rc<Self>, entry: Entry) {
        let Some(record) = entry.record else {
            self.toast(&fill(
                "{} isn’t managed by Oxilift. Delete its file in your file manager.",
                &[&entry.name],
            ));
            return;
        };
        let ui = self.clone();
        glib::spawn_future_local(async move {
            match crate::remove_dialog::remove(&ui.window, &ui.backend, &record.id, &record.name)
                .await
            {
                Ok(Some(message)) => ui.toast(&message),
                Ok(None) => return,
                Err(e) => ui.toast(&fill(
                    "Couldn’t remove {}: {}",
                    &[&record.name, &crate::widgets::error_text(&e)],
                )),
            }
            ui.reload();
        });
    }

    fn on_sidebar(self: &Rc<Self>, action: SidebarAction) {
        match action {
            SidebarAction::Navigate(page) => {
                if page == Page::Library {
                    self.pages().library.set_location(None, String::new());
                }
                self.navigate(page);
            }
            SidebarAction::Location(dir) => {
                let name = self.backend.display(&dir);
                self.pages().library.set_location(Some(dir.clone()), name);
                self.navigate(Page::Library);
            }
        }
    }

    fn on_library(self: &Rc<Self>, action: library_page::Action) {
        use library_page::Action;
        match action {
            Action::Launch(entry) => self.launch(entry),
            Action::Locate(entry) => self.locate_appimage(entry),
            Action::Add => self.choose_files(false),
            Action::Adopt(paths) => self.import(paths),
            Action::Reload => self.reload(),
            Action::ClearLocation => {
                self.pages().library.set_location(None, String::new());
                self.select_page(Page::Library);
                self.pages().library.focus_search();
            }
            Action::ViewChanged(view) => {
                self.backend.config.borrow_mut().appearance.view = view;
                self.backend.save_config();
            }
            Action::Details(entry) => self.show_details(entry, Page::Library),
            Action::Remove(entry) => self.confirm_remove(entry),
            Action::CheckUpdates => self.check_updates(),
        }
    }

    fn launch(self: &Rc<Self>, entry: Entry) {
        // Enter or a double click on a missing row uses its primary action.
        if entry.missing {
            self.locate_appimage(entry);
            return;
        }
        let ui = self.clone();
        glib::spawn_future_local(async move {
            match ui.backend.launch(&entry).await {
                Ok(()) => ui.toast(&fill("Launching {}…", &[&entry.name])),
                Err(e) => ui.toast(&fill(
                    "Couldn’t launch {}: {}",
                    &[&entry.name, &crate::widgets::error_text(&e)],
                )),
            }
            ui.reload();
        });
    }

    /// `replace`: the chosen files take the place of the one under review.
    pub fn choose_files(self: &Rc<Self>, replace: bool) {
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
                if replace {
                    ui.import.replace(paths);
                } else {
                    ui.import(paths);
                }
            }
        });
    }

    /// Files opened with Oxilift or dropped on it, handled as Settings →
    /// *New AppImages* says.
    pub fn open(self: &Rc<Self>, files: &[gio::File]) -> bool {
        let paths: Vec<_> = files.iter().filter_map(gio::File::path).collect();
        if paths.len() < files.len() {
            self.toast(&gettext("Choose an AppImage stored on this device."));
        }
        if paths.is_empty() {
            return false;
        }
        let on_new = self.backend.config.borrow().integration.on_new;
        match on_new {
            NewAppBehavior::Ask => self.import(paths),
            NewAppBehavior::Integrate => self.import.integrate(paths),
            NewAppBehavior::RunOnce => {
                let ui = self.clone();
                glib::spawn_future_local(async move {
                    let launches = crate::backend::blocking(move || {
                        let launches = paths
                            .into_iter()
                            .map(|path| {
                                let launched = oxilift_core::launcher::launch_unmanaged(&path);
                                (path, launched)
                            })
                            .collect::<Vec<_>>();
                        launches
                            .into_iter()
                            .map(|(path, launched)| {
                                let checked = launched.and_then(|launch| {
                                    launch.map(|l| l.check_startup()).transpose()
                                });
                                (path, checked)
                            })
                            .collect::<Vec<_>>()
                    })
                    .await;
                    match launches {
                        Ok(launches) => {
                            let mut others = Vec::new();
                            for (path, launched) in launches {
                                match launched {
                                    Ok(Some(())) => {}
                                    Ok(None) => others.push(path),
                                    Err(e) => {
                                        let name = path
                                            .file_name()
                                            .unwrap_or(path.as_os_str())
                                            .to_string_lossy();
                                        ui.toast(&fill(
                                            "Couldn’t launch {}: {}",
                                            &[&name, &e.to_string()],
                                        ));
                                    }
                                }
                            }
                            ui.import(others);
                        }
                        Err(e) => ui.toast(&format!("{e:#}")),
                    }
                });
            }
        }
        true
    }

    /// Every way in (Add, drop, open-with, Adopt) goes through the import
    /// steps; several files queue up there.
    pub fn import(&self, paths: Vec<PathBuf>) {
        if paths.is_empty() {
            return;
        }
        self.import.start(paths);
        self.navigate(Page::Import);
    }

    fn check_updates(&self) {
        self.navigate(Page::Updates);
        self.center.check();
    }

    fn on_updates(self: &Rc<Self>, action: UpdatesAction) {
        match action {
            UpdatesAction::ViewLog => self.open_update_log(),
            UpdatesAction::Toast(message) => self.toast(&message),
            UpdatesAction::EditSource(entry) => self.edit_source(*entry, true),
            UpdatesAction::UseSource(suggestion) => {
                let ui = self.clone();
                glib::spawn_future_local(async move {
                    let result = ui.backend.use_github_source(*suggestion).await;
                    match result {
                        Ok(()) => {
                            ui.reload();
                            ui.center.check_after_source_change();
                        }
                        Err(e) => {
                            ui.toast(&fill(
                                "Couldn’t set the source: {}",
                                &[&crate::widgets::error_text(&e)],
                            ));
                            ui.reload();
                        }
                    }
                });
            }
        }
    }

    fn edit_source(self: &Rc<Self>, entry: Entry, check_updates: bool) {
        let Some(record) = entry.record else { return };
        let (backend, id) = (self.backend.clone(), record.id.clone());
        let ui = self.clone();
        crate::details::source_dialog(
            &self.window,
            &record,
            move |source| {
                let (backend, id) = (backend.clone(), id.clone());
                async move { backend.set_update_source(&id, source).await }
            },
            move || {
                if !check_updates {
                    // The focused source card is about to be replaced.
                    ui.pages().details.focus();
                }
                ui.reload();
                if check_updates {
                    ui.center.check_after_source_change();
                }
            },
        );
    }

    fn open_update_log(self: &Rc<Self>) {
        let file = gio::File::for_path(self.backend.paths.history_file());
        let launcher = gtk::FileLauncher::new(Some(&file));
        let weak = Rc::downgrade(self);
        launcher.launch(Some(&self.window), gio::Cancellable::NONE, move |result| {
            if let (Err(error), Some(ui)) = (result, weak.upgrade()) {
                if !matches!(
                    error.kind(),
                    Some(gtk::DialogError::Cancelled | gtk::DialogError::Dismissed)
                ) {
                    ui.toast(&fill(
                        "Couldn’t open the update log: {}",
                        &[error.message()],
                    ));
                }
            }
        });
    }

    fn on_update_change(self: &Rc<Self>, change: Change) {
        self.pages().updates.on_change(&change);
        match &change {
            Change::Progress(_) => self.pages().sidebar.set_queue(self.center.queue()),
            Change::List => self.refresh_update_summary(),
            Change::Installed(id) => {
                let name = self.app_name(id);
                let wanted = self.backend.config.borrow().notifications.update_installed;
                self.announce(&fill("{} updated", &[&name]), None, wanted);
                self.refresh_update_summary();
                self.reload();
            }
            Change::Found(ids) => {
                let wanted = self.backend.config.borrow().notifications.updates_available;
                if wanted && !self.window.is_active() {
                    let names: Vec<String> = ids.iter().map(|id| self.app_name(id)).collect();
                    let title = plural("{n} update available", "{n} updates available", ids.len());
                    self.notify_desktop(&title, Some(&names.join(", ")));
                }
            }
            Change::Failed(id, why) => {
                // Errors are always announced (Settings → Notifications).
                self.announce(
                    &fill("Couldn’t update {}", &[&self.app_name(id)]),
                    Some(why),
                    true,
                );
            }
            Change::Compared { app_id, same_file } => {
                let name = self.app_name(app_id);
                let message = if *same_file {
                    fill("{} is already installed", &[&name])
                } else {
                    fill("New file found for {}", &[&name])
                };
                self.toast(&message);
            }
        }
    }

    fn app_name(&self, id: &str) -> String {
        self.pages()
            .updates
            .name_of(id)
            .unwrap_or_else(|| id.to_owned())
    }

    /// A toast while the window has focus; otherwise a desktop
    /// notification when `notify` (the user's setting) allows it.
    fn announce(&self, title: &str, body: Option<&str>, notify: bool) {
        if self.window.is_active() {
            match body {
                Some(b) => self.toast(&format!("{title}: {b}")),
                None => self.toast(title),
            }
        } else if notify {
            self.notify_desktop(title, body);
        }
    }

    /// Clicking it opens the Updates page.
    fn notify_desktop(&self, title: &str, body: Option<&str>) {
        let Some(app) = self.window.application() else {
            return;
        };
        let n = gio::Notification::new(title);
        if let Some(b) = body {
            n.set_body(Some(b));
        }
        n.set_default_action("app.show-updates");
        app.send_notification(Some("updates"), &n);
    }

    /// "Checked N min ago" in the library footer.
    fn checked_text(&self) -> String {
        let state = self.center.state();
        if state.checking {
            gettext("Checking for updates…")
        } else {
            state.last_checked.map_or_else(
                || gettext("Not checked yet"),
                |t| widgets::checked_ago(widgets::now().saturating_sub(t)),
            )
        }
    }

    /// Relative times age while the window stays open; the minute tick
    /// redraws them.
    fn refresh_times(&self) {
        self.pages().library.set_checked(&self.checked_text());
        self.pages().updates.refresh_times();
    }

    /// Badge, library chips, footer and queue card from the update state.
    fn refresh_update_summary(&self) {
        let checked = self.checked_text();
        let versions = self.center.state().versions();
        if let Some(id) = self.pages().details.app_id() {
            self.pages().details.set_update(versions.get(&id).cloned());
        }
        self.pages()
            .sidebar
            .set_updates(self.center.state().actionable().count());
        self.pages().sidebar.set_queue(self.center.queue());
        self.pages().library.set_updates(versions);
        self.pages()
            .library
            .set_footer(&checked, &self.backend.display(&self.backend.apps_dir()));
    }

    fn on_import(self: &Rc<Self>, action: ImportAction) {
        match action {
            ImportAction::Step(step) => {
                if self.pages().stack.visible_child_name().as_deref() == Some("import") {
                    self.pages().sidebar.set_import_step(Some(step));
                }
            }
            ImportAction::ChooseFiles { replace } => self.choose_files(replace),
            ImportAction::Close => self.navigate(Page::Library),
            ImportAction::Installed => self.reload(),
            ImportAction::Launch(entry) => self.launch(entry),
            ImportAction::Details(entry) => self.show_details(entry, Page::Import),
            ImportAction::OpenSettings => {
                self.navigate(Page::Settings);
                self.pages().settings.show_section("storage");
            }
            ImportAction::Review => self.navigate(Page::Import),
            ImportAction::Toast(text) => self.toast(&text),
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
            if ui.pages().shell.visible_child_name().as_deref() == Some("settings") {
                ui.pages().settings.focus_search();
                return;
            }
            ui.navigate(Page::Library);
            ui.pages().library.focus_search();
        });
        add("import", |ui| ui.choose_files(false));
        add("check-updates", |ui| ui.check_updates());
        add("settings", |ui| ui.navigate(Page::Settings));
        add("reload", |ui| ui.reload());
        // For notifications, which can only call app actions.
        let show = gio::SimpleAction::new("show-updates", None);
        let w = weak.clone();
        show.connect_activate(move |_, _| {
            if let Some(ui) = w.upgrade() {
                ui.window.present();
                ui.navigate(Page::Updates);
            }
        });
        if let Some(app) = self.window.application() {
            app.add_action(&show);
        }
    }

    /// Drop anywhere: full-content drop zone with file name and size.
    fn install_drop(&self, overlay: &gtk::Overlay, weak: std::rc::Weak<Ui>) {
        let zone = vbox(10);
        zone.add_css_class("ox-dropzone");
        zone.add_css_class("ox-fade");
        zone.set_can_target(false);
        zone.set_opacity(0.0);
        zone.set_visible(false);
        let (prompt, title, file) = drop_prompt();
        zone.append(&prompt);
        overlay.add_overlay(&zone);

        let target = gtk::DropTarget::new(gdk::FileList::static_type(), gdk::DragAction::COPY);
        target.set_preload(true);
        let show = {
            let zone = zone.clone();
            move |visible: bool| {
                zone.set_visible(visible);
                zone.set_opacity(if visible { 1.0 } else { 0.0 });
            }
        };
        {
            let (show, title, weak) = (show.clone(), title.clone(), weak.clone());
            target.connect_enter(move |_, _, _| {
                // Name what the drop will do: Settings → New AppImages decides.
                if let Some(ui) = weak.upgrade() {
                    title.set_label(&drop_title(ui.backend.config.borrow().integration.on_new));
                }
                show(true);
                gdk::DragAction::COPY
            });
        }
        {
            let file = file.clone();
            target.connect_value_notify(move |t| describe_drop(&file, t.value().as_ref()));
        }
        {
            let show = show.clone();
            target.connect_leave(move |_| show(false));
        }
        target.connect_drop(move |_, value, _, _| {
            show(false);
            let Ok(files) = value.get::<gdk::FileList>() else {
                return false;
            };
            weak.upgrade().is_some_and(|ui| ui.open(&files.files()))
        });
        self.window.add_controller(target);
    }
}

fn drop_prompt() -> (gtk::Box, gtk::Label, gtk::Label) {
    let prompt = vbox(8);
    prompt.add_css_class("ox-dropzone-prompt");
    prompt.set_halign(gtk::Align::Center);
    prompt.set_valign(gtk::Align::Center);
    prompt.set_vexpand(true);

    let icon = gtk::Image::from_icon_name("document-send-symbolic");
    icon.set_pixel_size(40);
    icon.add_css_class("accent");
    prompt.append(&icon);

    let title = widgets::wrapped("", &["ox-title"]);
    title.set_xalign(0.5);
    title.set_justify(gtk::Justification::Center);
    prompt.append(&title);

    let file = label("", &["ox-dropzone-file"]);
    file.set_xalign(0.5);
    file.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
    file.set_max_width_chars(40);
    file.set_visible(false);
    file.connect_label_notify(|file| file.set_visible(!file.text().is_empty()));
    prompt.append(&file);
    (prompt, title, file)
}

fn drop_title(on_new: NewAppBehavior) -> String {
    match on_new {
        NewAppBehavior::Ask => gettext("Drop to review"),
        NewAppBehavior::Integrate => gettext("Drop to install"),
        NewAppBehavior::RunOnce => gettext("Drop to run once"),
    }
}

fn build_window(app: &adw::Application) -> adw::ApplicationWindow {
    let window = adw::ApplicationWindow::new(app);
    window.add_css_class("oxilift");
    window.set_title(Some("Oxilift"));
    window.set_icon_name(Some(crate::APP_ID));
    window.set_default_size(1100, 750);
    window.set_size_request(640, 480);
    window.set_help_overlay(Some(&crate::shortcuts::window()));
    dismiss_search_focus_on_click(&window);
    window
}

fn dismiss_search_focus_on_click(window: &adw::ApplicationWindow) {
    let click = gtk::GestureClick::new();
    // See clicks even when a child handles them, without claiming the gesture.
    click.set_propagation_phase(gtk::PropagationPhase::Capture);
    let weak = window.downgrade();
    click.connect_pressed(move |_, _, x, y| {
        let Some(window) = weak.upgrade() else {
            return;
        };
        let Some(search) = GtkWindowExt::focus(&window)
            .and_then(|focus| focus.ancestor(gtk::SearchEntry::static_type()))
        else {
            return;
        };
        // The Library shortcut badge sits inside the visible search box.
        let search_area = search
            .parent()
            .filter(|parent| parent.has_css_class("ox-search-box"))
            .unwrap_or(search);
        let clicked_inside = window
            .pick(x, y, gtk::PickFlags::DEFAULT)
            .is_some_and(|target| target == search_area || target.is_ancestor(&search_area));
        if !clicked_inside {
            GtkWindowExt::set_focus(&window, None::<&gtk::Widget>);
        }
    });
    window.add_controller(click);
}

/// A screen's action callback that reaches the window without keeping it
/// alive.
fn forward<A: 'static>(weak: &std::rc::Weak<Ui>, f: fn(&Rc<Ui>, A)) -> Rc<dyn Fn(A)> {
    let weak = weak.clone();
    Rc::new(move |a| {
        if let Some(ui) = weak.upgrade() {
            f(&ui, a);
        }
    })
}

/// Shows what is being dragged; one file's size follows without blocking
/// the UI on a slow mount.
fn describe_drop(label: &gtk::Label, value: Option<&glib::Value>) {
    let files: Vec<PathBuf> = value
        .and_then(|v| v.get::<gdk::FileList>().ok())
        .map(|l| l.files().iter().filter_map(|f| f.path()).collect())
        .unwrap_or_default();
    let [one] = files.as_slice() else {
        label.set_text(&match files.len() {
            0 => String::new(),
            n => plural("{n} file", "{n} files", n),
        });
        return;
    };
    let name = one
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    label.set_text(&name);
    let label = label.clone();
    gio::File::for_path(one).query_info_async(
        gio::FILE_ATTRIBUTE_STANDARD_SIZE,
        gio::FileQueryInfoFlags::NONE,
        glib::Priority::DEFAULT,
        gio::Cancellable::NONE,
        move |info| {
            if let (Ok(info), true) = (info, label.text() == name) {
                let size = widgets::human_size(u64::try_from(info.size()).unwrap_or(0));
                label.set_text(&format!("{name} · {size}"));
            }
        },
    );
}

#[cfg(test)]
mod folder_watch_tests {
    use super::*;
    use std::os::unix::fs::symlink;

    #[test]
    fn watches_the_links_between_the_installed_path_and_its_target() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path().canonicalize().unwrap();
        for dir in ["adopted", "channel", "released"] {
            std::fs::create_dir(root.join(dir)).unwrap();
        }
        let adopted = root.join("adopted/App.AppImage");
        let current = root.join("channel/Current.AppImage");
        let released = root.join("released/Release.AppImage");
        symlink("../channel/Current.AppImage", &adopted).unwrap();
        symlink("../released/Release.AppImage", &current).unwrap();

        let mut resolver = WatchResolver::default();
        assert_eq!(resolver.target(&adopted), released);
        assert_eq!(resolver.links, BTreeSet::from([adopted, current]));
    }
}
