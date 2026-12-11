//! The translated pages of one window. Background work stays with Ui.
use super::*;

pub(super) struct Pages {
    pub root: adw::BreakpointBin,
    pub shell: gtk::Stack,
    pub stack: gtk::Stack,
    pub settings: Rc<SettingsPage>,
    pub sidebar: Rc<Sidebar>,
    pub library: Rc<LibraryPage>,
    pub details: Rc<DetailsPage>,
    pub updates: Rc<UpdatesPage>,
}

impl Pages {
    pub fn new(
        weak: &std::rc::Weak<Ui>,
        window: &adw::ApplicationWindow,
        backend: &Rc<Backend>,
        center: &Rc<UpdateCenter>,
    ) -> Self {
        let library = LibraryPage::new(forward(weak, |ui, a| ui.on_library(a)));
        let sidebar = Sidebar::new(forward(weak, |ui, a| ui.on_sidebar(a)), window);
        let details = DetailsPage::new(backend.clone(), forward(weak, |ui, a| ui.on_details(a)));
        let updates = UpdatesPage::new(center.clone(), forward(weak, |ui, a| ui.on_updates(a)));
        let on_settings = forward(weak, |ui, a| ui.on_settings(a));
        let settings = SettingsPage::new(window, backend.clone(), on_settings);
        let stack = gtk::Stack::new();
        stack.set_hhomogeneous(false);
        stack.set_vhomogeneous(false);
        stack.set_hexpand(true);
        stack.add_named(&library.widget(), Some("library"));
        stack.add_named(&details.widget(), Some("details"));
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

        let root = adw::BreakpointBin::new();
        root.set_size_request(640, 480);
        // Blurs while a file is dragged over the window (see window/drop.rs).
        root.add_css_class("ox-drop-backdrop");
        root.set_child(Some(&shell));
        let pages = Self {
            root,
            shell,
            stack,
            library,
            sidebar,
            details,
            updates,
            settings,
        };
        pages.add_breakpoints();
        pages
    }
    /// The Library drops secondary columns below 980 sp. The icon rail
    /// starts below 900 sp, and details use one column below 820 sp.
    /// Only the last matching breakpoint applies, so narrower ones repeat
    /// the Library column and sidebar setters they still need.
    fn add_breakpoints(&self) {
        let fewer_columns = library_page::secondary_columns_breakpoint(&self.root);
        self.library.add_compact_setters(&fewer_columns);
        self.root.add_breakpoint(fewer_columns);
        let compact = widgets::width_breakpoint(900.0, &self.root);
        let narrow = widgets::width_breakpoint(820.0, &self.root);
        let tight = widgets::width_breakpoint(575.0, &self.root);
        // Move status inline before large action and status labels crowd out app names.
        let smallest = widgets::width_breakpoint_with_text_allowance(400.0, 320.0, &self.root);
        for bp in [&compact, &narrow, &tight, &smallest] {
            bp.add_setter(&self.sidebar.root, "visible", Some(&false.to_value()));
            self.settings.add_compact_setters(bp);
            bp.add_setter(&self.sidebar.rail, "visible", Some(&true.to_value()));
            self.library.add_compact_setters(bp);
        }
        for bp in [&narrow, &tight, &smallest] {
            self.details.add_narrow_setters(bp);
            self.library.add_narrow_setters(bp);
        }
        self.library.add_tight_setters(&tight);
        self.library.add_smallest_width_setters(&smallest);
        self.root.add_breakpoint(compact);
        self.root.add_breakpoint(narrow);
        self.root.add_breakpoint(tight);
        self.root.add_breakpoint(smallest);
    }
}

impl Ui {
    pub(super) fn change_language(self: &Rc<Self>) {
        if !crate::i18n::set_language(self.backend.config.borrow().appearance.language.as_deref()) {
            return;
        }
        let previous = self.pages();
        let settings_open = previous.shell.visible_child_name().as_deref() == Some("settings");
        let visible = previous.stack.visible_child_name();
        previous.stack.remove(&self.import.widget());
        let next = Pages::new(
            &Rc::downgrade(self),
            &self.window,
            &self.backend,
            &self.center,
        );
        next.stack.add_named(&self.import.widget(), Some("import"));
        next.library.restore_from(&previous.library);
        next.details.restore_from(&previous.details);
        next.updates.restore_from(&previous.updates);
        if let Some(name) = visible.as_ref() {
            next.stack.set_visible_child_name(name);
        }
        if settings_open {
            next.shell.set_visible_child_name("settings");
        }
        drop(previous);
        let old = self.pages.replace(next);
        self.overlay.set_child(Some(&self.pages().root));
        self.window
            .set_help_overlay(Some(&crate::shortcuts::window()));
        self.import.retranslate();
        self.settings_return_focus.set(None);
        let origin = match visible.as_deref() {
            Some("updates") => Page::Updates,
            Some("import") => Page::Import,
            Some("details") => self.details_origin.get(),
            _ => Page::Library,
        };
        self.pages()
            .sidebar
            .set_import_step((origin == Page::Import).then(|| self.import.step()));
        self.set_details_origin(self.details_origin.get());
        if let Some(snap) = self.last_snapshot.borrow().as_ref() {
            self.apply_snapshot(snap);
            self.pages().library.restore_selection(&old.library);
        }
        self.refresh_update_summary();
        if let Some(error) = self.reload_error.borrow().as_ref() {
            self.pages().library.set_error(&widgets::error_text(error));
        }
        self.select_page(origin);
        if settings_open {
            self.pages().settings.show_language();
        }
    }
}
