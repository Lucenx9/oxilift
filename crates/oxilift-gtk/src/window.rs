//! Main window: sidebar/rail, page stack, drag-and-drop overlay, toasts.
//!
//! `Ui` is the coordinator: screens emit actions, `Ui` runs them through the
//! backend and refreshes the screens with the result.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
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
    /// The main split, or Settings with its own sidebar.
    shell: gtk::Stack,
    stack: gtk::Stack,
    details_origin: std::cell::Cell<Page>,
    settings_return_focus: glib::WeakRef<gtk::Widget>,
    /// Timers and monitors are set up once, on the first `present`.
    started: std::cell::Cell<bool>,
    settings: Rc<SettingsPage>,
    sidebar: Rc<Sidebar>,
    library: Rc<LibraryPage>,
    details: Rc<DetailsPage>,
    import: Rc<ImportPage>,
    center: Rc<UpdateCenter>,
    updates: Rc<UpdatesPage>,
    reload_generation: std::cell::Cell<u64>,
    folders: FolderWatch,
}

#[derive(Default)]
struct FolderWatch {
    monitors: std::cell::RefCell<Vec<gio::FileMonitor>>,
    reload_pending: std::cell::Cell<Option<bool>>,
}

/// A move higher in the tree can leave a content monitor attached to the
/// old directory. Watch each existing ancestor for its relevant child.
fn folder_ancestors(paths: &BTreeSet<PathBuf>) -> BTreeMap<PathBuf, BTreeSet<PathBuf>> {
    let mut parents: BTreeMap<PathBuf, BTreeSet<PathBuf>> = BTreeMap::new();
    for path in paths {
        for (child, parent) in path.ancestors().zip(path.ancestors().skip(1)) {
            if parent.is_dir() {
                parents
                    .entry(parent.to_path_buf())
                    .or_default()
                    .insert(child.to_path_buf());
            }
        }
    }
    parents
}

/// A watched path may contain a symlink whose target is temporarily gone.
fn folder_target(path: &Path) -> PathBuf {
    let mut unresolved = path.to_path_buf();
    // Bound the walk like Linux pathname resolution when links cycle.
    for _ in 0..40 {
        let found = unresolved.ancestors().find_map(|ancestor| {
            let suffix = unresolved.strip_prefix(ancestor).ok()?;
            if let Ok(resolved) = ancestor.canonicalize() {
                return Some((resolved.join(suffix), false));
            }
            let link = ancestor.read_link().ok()?;
            Some((ancestor.parent()?.join(link).join(suffix), true))
        });
        match found {
            Some((path, false)) => return path,
            Some((path, true)) => unresolved = path,
            None => break,
        }
    }
    path.to_path_buf()
}

impl Ui {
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
            let library = LibraryPage::new(forward(weak, |ui, a| ui.on_library(a)));
            let sidebar = Sidebar::new(forward(weak, |ui, a| ui.on_sidebar(a)), app);
            let details =
                DetailsPage::new(backend.clone(), forward(weak, |ui, a| ui.on_details(a)));
            let import = ImportPage::new(backend.clone(), forward(weak, |ui, a| ui.on_import(a)));
            let updates = UpdatesPage::new(center.clone(), forward(weak, |ui, a| ui.on_updates(a)));
            center.set_listener(forward(weak, |ui, c| ui.on_update_change(c)));
            let window = build_window(app);
            let on_settings = forward(weak, |ui, a| ui.on_settings(a));
            let settings = SettingsPage::new(&window, backend.clone(), on_settings);
            let stack = gtk::Stack::new();
            stack.set_hhomogeneous(false);
            stack.set_vhomogeneous(false);
            stack.set_hexpand(true);
            stack.add_named(&library.widget(), Some("library"));
            stack.add_named(&details.widget(), Some("details"));
            stack.add_named(&import.widget(), Some("import"));
            stack.add_named(&updates.widget(), Some("updates"));

            let split = gtk::Box::new(gtk::Orientation::Horizontal, 0);
            split.append(&sidebar.root);
            split.append(&sidebar.rail);
            split.append(&stack);
            let shell = gtk::Stack::new();
            shell.set_hhomogeneous(false);
            shell.set_vhomogeneous(false);
            shell.add_named(&split, Some("main"));
            shell.add_named(&settings.widget(), Some("settings"));
            let overlay = gtk::Overlay::new();
            overlay.set_child(Some(&shell));
            let toasts = adw::ToastOverlay::new();
            toasts.set_child(Some(&overlay));
            window.set_content(Some(&toasts));

            let ui = Self {
                window,
                backend,
                styler,
                toasts,
                shell,
                stack,
                details_origin: std::cell::Cell::new(Page::Library),
                settings_return_focus: glib::WeakRef::new(),
                started: std::cell::Cell::new(false),
                settings,
                sidebar,
                library,
                details,
                import,
                center,
                updates,
                reload_generation: std::cell::Cell::new(0),
                folders: FolderWatch::default(),
            };
            ui.add_breakpoints();
            ui.report_save_failures(weak.clone());
            ui.install_drop(&overlay, weak.clone());
            ui.install_actions(weak.clone());
            let view = ui.backend.config.borrow().appearance.view;
            ui.library.set_view(view);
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
        self.sidebar.focus_current();
        self.watch_network();
        self.watch_folders();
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
        let targets: BTreeSet<_> = paths.iter().map(|path| folder_target(path)).collect();
        let watched_paths = paths.union(&targets).cloned().collect();
        for (parent, children) in folder_ancestors(&watched_paths) {
            monitors.extend(self.monitor_directory(&parent, children));
        }
        for path in targets.iter().filter(|path| path.is_dir()) {
            monitors.extend(self.monitor_directory(path, BTreeSet::new()));
        }
    }

    fn monitor_directory(
        self: &Rc<Self>,
        path: &Path,
        children: BTreeSet<PathBuf>,
    ) -> Option<gio::FileMonitor> {
        let monitor = gio::File::for_path(path)
            .monitor_directory(gio::FileMonitorFlags::WATCH_MOVES, gio::Cancellable::NONE)
            .ok()?;
        let directory = path.to_owned();
        let rewatch = !children.is_empty();
        let weak = Rc::downgrade(self);
        monitor.connect_changed(move |_, file, other, event| {
            if matches!(
                event,
                gio::FileMonitorEvent::Changed | gio::FileMonitorEvent::AttributeChanged
            ) {
                return;
            }
            if rewatch {
                let touched = [Some(file), other]
                    .into_iter()
                    .flatten()
                    .filter_map(gio::File::path)
                    .any(|changed| changed == directory || children.contains(&changed));
                if !touched {
                    return;
                }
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
        let tick = {
            let weak = Rc::downgrade(self);
            move || {
                let Some(ui) = weak.upgrade() else {
                    return glib::ControlFlow::Break;
                };
                ui.refresh_times();
                let interval = ui.backend.config.borrow().updates.check;
                if ui.center.due(interval, widgets::now()) {
                    ui.center.check();
                }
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
                if self.shell.visible_child_name().as_deref() != Some("settings") {
                    self.settings_return_focus
                        .set(gtk::prelude::RootExt::focus(&self.window).as_ref());
                }
                self.shell.set_visible_child_name("settings");
                self.settings.focus();
                return;
            }
        };
        self.settings_return_focus.set(None);
        self.shell.set_visible_child_name("main");
        self.stack.set_visible_child_name(name);
        self.details.forget();
        self.select_page(page);
        self.sidebar
            .set_import_step((page == Page::Import).then(|| self.import.step()));
    }

    /// Re-reads the library and folders and refreshes every screen.
    /// Only the latest reload applies its result: an older, slower one
    /// would otherwise overwrite newer data.
    pub fn reload(self: &Rc<Self>) {
        let generation = self.reload_generation.get() + 1;
        self.reload_generation.set(generation);
        let ui = self.clone();
        glib::spawn_future_local(async move {
            let (tx, rx) = std::sync::mpsc::channel::<(usize, usize)>();
            let progress_ui = ui.clone();
            let ticker = glib::timeout_add_local(std::time::Duration::from_millis(80), move || {
                let latest = progress_ui.reload_generation.get() == generation;
                if let Some((done, total)) = rx.try_iter().last().filter(|_| latest) {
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
            if ui.reload_generation.get() != generation {
                return;
            }
            match result {
                Ok(snap) => ui.apply_snapshot(&snap),
                Err(e) => ui.library.set_error(&crate::widgets::error_text(&e)),
            }
        });
    }

    /// The Library drops secondary columns below 980 sp. The icon rail
    /// starts below 900 sp, and details use one column below 820 sp.
    /// Only the last matching breakpoint applies, so narrower ones repeat
    /// the Library column and sidebar setters they still need.
    fn add_breakpoints(&self) {
        let settings = self.window.settings();
        let fewer_columns = library_page::secondary_columns_breakpoint(&settings);
        self.library.add_compact_setters(&fewer_columns);
        self.window.add_breakpoint(fewer_columns);
        let compact = widgets::width_breakpoint(900.0, &settings);
        let narrow = widgets::width_breakpoint(820.0, &settings);
        let tight = widgets::width_breakpoint(575.0, &settings);
        for bp in [&compact, &narrow, &tight] {
            bp.add_setter(&self.sidebar.root, "visible", Some(&false.to_value()));
            self.settings.add_compact_setters(bp);
            bp.add_setter(&self.sidebar.rail, "visible", Some(&true.to_value()));
            self.library.add_compact_setters(bp);
        }
        for bp in [&narrow, &tight] {
            self.details.add_narrow_setters(bp);
            self.library.add_narrow_setters(bp);
        }
        self.library.add_tight_setters(&tight);
        self.window.add_breakpoint(compact);
        self.window.add_breakpoint(narrow);
        self.window.add_breakpoint(tight);
    }

    fn on_settings(self: &Rc<Self>, action: SettingsAction) {
        match action {
            SettingsAction::Back => {
                self.shell.set_visible_child_name("main");
                if let Some(focus) = self
                    .settings_return_focus
                    .upgrade()
                    .filter(|w| w.is_mapped())
                {
                    focus.grab_focus();
                }
                self.settings_return_focus.set(None);
                self.details.refresh();
            }
            SettingsAction::Saved => self.import.refresh_drop_hint(),
            SettingsAction::Reload => {
                self.settings.refresh_search();
                self.watch_folders();
                self.import.refresh_location();
                self.reload();
                self.refresh_update_summary();
            }
            SettingsAction::Updates => self.center.set_config(&self.backend.config.borrow()),
            SettingsAction::Appearance => self.apply_appearance(),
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
        self.center.reconcile(&snap.entries);
        self.settings.set_kept_size(snap.storage.1);
        widgets::set_icons(snap.icons.clone());
        self.library.set_snapshot(snap);
        self.updates.set_entries(&snap.entries);
        self.refresh_details(snap);
        let backend = self.backend.clone();
        self.sidebar.set_snapshot(snap, move |p| backend.display(p));
        self.sidebar
            .set_storage(snap.storage.0, snap.storage.1, snap.disk);
        self.refresh_update_summary();
    }

    /// Keeps an open details page in step with the library; leaves it if
    /// the app is gone.
    fn refresh_details(&self, snap: &crate::backend::Snapshot) {
        let Some(id) = self.details.app_id() else {
            return;
        };
        match snap.entries.iter().find(|e| e.id() == Some(id.as_str())) {
            Some(entry) => {
                let mut entry = entry.clone();
                entry.update = self.center.state().versions().remove(&id);
                self.details.show(entry);
            }
            None if self.stack.visible_child_name().as_deref() == Some("details") => {
                self.navigate(self.details_origin.get());
            }
            None => {}
        }
    }

    /// Selects `page` in the sidebar; on Library, the filtering folder's
    /// row stands in for it.
    fn select_page(&self, page: Page) {
        let location = (page == Page::Library)
            .then(|| self.library.location())
            .flatten();
        self.sidebar.select(page, location.as_deref());
    }

    fn show_details(&self, entry: Entry, origin: Page) {
        if entry.record.is_none() {
            return;
        }
        self.details_origin.set(origin);
        let (section, action) = if origin == Page::Import {
            (gettext("Import"), gettext("Back to Import"))
        } else {
            (gettext("Library"), gettext("Back to Library"))
        };
        self.details.set_back_target(&section, &action);
        self.details.show(entry);
        self.stack.set_visible_child_name("details");
        self.select_page(origin);
        self.sidebar
            .set_import_step((origin == Page::Import).then(|| self.import.step()));
        self.details.focus();
    }

    fn on_details(self: &Rc<Self>, action: DetailsAction) {
        match action {
            DetailsAction::Back => self.navigate(self.details_origin.get()),
            DetailsAction::Launch(entry) => self.launch(entry),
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
                    self.library.set_location(None, String::new());
                }
                self.navigate(page);
            }
            SidebarAction::Location(dir) => {
                let name = self.backend.display(&dir);
                self.library.set_location(Some(dir.clone()), name);
                self.navigate(Page::Library);
            }
        }
    }

    fn on_library(self: &Rc<Self>, action: library_page::Action) {
        use library_page::Action;
        match action {
            Action::Launch(entry) => self.launch(entry),
            Action::Add => self.choose_files(false),
            Action::Adopt(paths) => self.import(paths),
            Action::Reload => self.reload(),
            Action::ClearLocation => {
                self.library.set_location(None, String::new());
                self.select_page(Page::Library);
                self.library.focus_search();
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
        // Enter on a row reaches here even though its Launch button is off.
        if entry.missing {
            self.toast(&fill(
                "{} isn’t at {}. Move it back, or remove it from Oxilift.",
                &[&entry.name, &self.backend.display(&entry.path)],
            ));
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
    pub fn open(self: &Rc<Self>, paths: Vec<PathBuf>) {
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
            UpdatesAction::UseSource { id, source } => {
                let ui = self.clone();
                glib::spawn_future_local(async move {
                    let result = ui
                        .backend
                        .update_settings(&id, move |s| s.update_source = source)
                        .await;
                    match result {
                        Ok(_) => {
                            ui.reload();
                            ui.center.check();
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
                async move {
                    backend
                        .update_settings(&id, move |s| s.update_source = source)
                        .await?;
                    Ok(())
                }
            },
            move || {
                if !check_updates {
                    // The focused source card is about to be replaced.
                    ui.details.focus();
                }
                ui.reload();
                if check_updates {
                    ui.center.check();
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
        self.updates.on_change(&change);
        match &change {
            Change::Progress(_) => self.sidebar.set_queue(self.center.queue()),
            Change::List => self.refresh_update_summary(),
            Change::Installed(id) => {
                let name = self.updates.name_of(id).unwrap_or_else(|| id.clone());
                let wanted = self.backend.config.borrow().notifications.update_installed;
                self.announce(&fill("{} updated", &[&name]), None, wanted);
                self.refresh_update_summary();
                self.reload();
            }
            Change::Found(ids) => {
                let wanted = self.backend.config.borrow().notifications.updates_available;
                if wanted && !self.window.is_active() {
                    let names: Vec<String> = ids
                        .iter()
                        .map(|id| self.updates.name_of(id).unwrap_or_else(|| id.clone()))
                        .collect();
                    let title = plural("{n} update available", "{n} updates available", ids.len());
                    self.notify_desktop(&title, Some(&names.join(", ")));
                }
            }
            Change::Failed(id, why) => {
                let name = self.updates.name_of(id).unwrap_or_else(|| id.clone());
                // Errors are always announced (Settings → Notifications).
                self.announce(&fill("Couldn’t update {}", &[&name]), Some(why), true);
            }
        }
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
        self.library.set_checked(&self.checked_text());
        self.updates.refresh_times();
    }

    /// Badge, library chips, footer and queue card from the update state.
    fn refresh_update_summary(&self) {
        let checked = self.checked_text();
        let versions = self.center.state().versions();
        if let Some(id) = self.details.app_id() {
            self.details.set_update(versions.get(&id).cloned());
        }
        self.sidebar
            .set_updates(self.center.state().actionable().count());
        self.sidebar.set_queue(self.center.queue());
        self.library.set_updates(versions);
        self.library
            .set_footer(&checked, &self.backend.display(&self.backend.apps_dir()));
    }

    fn on_import(self: &Rc<Self>, action: ImportAction) {
        match action {
            ImportAction::Step(step) => {
                if self.stack.visible_child_name().as_deref() == Some("import") {
                    self.sidebar.set_import_step(Some(step));
                }
            }
            ImportAction::ChooseFiles { replace } => self.choose_files(replace),
            ImportAction::Close => self.navigate(Page::Library),
            ImportAction::Installed => self.reload(),
            ImportAction::Launch(entry) => self.launch(entry),
            ImportAction::Details(entry) => self.show_details(entry, Page::Import),
            ImportAction::OpenSettings => {
                self.navigate(Page::Settings);
                self.settings.show_section("storage");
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
            if ui.shell.visible_child_name().as_deref() == Some("settings") {
                ui.settings.focus_search();
                return;
            }
            ui.navigate(Page::Library);
            ui.library.focus_search();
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
        let inner = vbox(8);
        inner.set_valign(gtk::Align::Center);
        inner.set_vexpand(true);
        let icon = gtk::Image::from_icon_name("document-send-symbolic");
        icon.set_pixel_size(40);
        icon.add_css_class("accent");
        inner.append(&icon);
        let title = label("", &["ox-title"]);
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
            let paths: Vec<PathBuf> = value
                .get::<gdk::FileList>()
                .map(|l| l.files().iter().filter_map(|f| f.path()).collect())
                .unwrap_or_default();
            if let Some(ui) = weak.upgrade() {
                ui.open(paths);
            }
            true
        });
        self.window.add_controller(target);
    }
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
