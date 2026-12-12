//! Library content views: list, grid and the empty/loading/error states.

use std::rc::Weak;

use gtk::prelude::*;

use super::{entry_of, rows, Action, Emit, Filter, LibraryPage, Query};
use crate::backend::{Entry, Status};
use crate::i18n::{fill, gettext};
use crate::widgets::{self, ellipsized, hbox, label, vbox};

/// The page's stack of content views and the widgets it updates later.
pub(super) struct States {
    pub stack: gtk::Stack,
    pub column_view: gtk::ColumnView,
    pub grid: gtk::GridView,
    pub columns: LibraryColumns,
    pub empty_icon: gtk::Image,
    pub empty_body: gtk::Label,
    pub adopt_button: gtk::Button,
    pub loading_label: gtk::Label,
    pub error_label: gtk::Label,
    pub no_results: NoResults,
}

pub(super) struct LibraryColumns {
    pub secondary: [gtk::ColumnViewColumn; 2],
    pub version: gtk::ColumnViewColumn,
    status: gtk::ColumnViewColumn,
    actions: [gtk::ColumnViewColumn; 2],
}

pub(super) fn states(
    selection: &gtk::SingleSelection,
    emit: &Emit,
    weak: Weak<LibraryPage>,
) -> States {
    let (column_view, columns) = build_column_view(selection, emit.clone());
    let grid = build_grid(selection, emit.clone());
    let (empty, empty_icon, empty_body, adopt_button) = build_empty(emit.clone(), weak.clone());
    let (loading, loading_label) = build_loading();
    let (error, error_label) = build_error(emit.clone());
    let no_results = NoResults::new(weak, emit.clone());

    let stack = gtk::Stack::new();
    stack.set_hhomogeneous(false);
    stack.set_vhomogeneous(false);
    stack.set_transition_duration(120);
    stack.add_named(&scrolled(&column_view), Some("list"));
    stack.add_named(&scrolled(&grid), Some("grid"));
    stack.add_named(&empty, Some("empty"));
    stack.add_named(&loading, Some("loading"));
    stack.add_named(&error, Some("error"));
    stack.add_named(&no_results.root, Some("noresults"));
    stack.set_visible_child_name("loading");
    States {
        stack,
        column_view,
        grid,
        columns,
        empty_icon,
        empty_body,
        adopt_button,
        loading_label,
        error_label,
        no_results,
    }
}

impl States {
    pub fn add_inline_status_setter(&self, breakpoint: &adw::Breakpoint) {
        breakpoint.add_setter(&self.columns.status, "visible", Some(&false.to_value()));
    }

    pub fn focus_item(&self, position: u32, previous: &gtk::Widget) -> bool {
        let flags = gtk::ListScrollFlags::FOCUS;
        let name = previous.widget_name();
        let action = match name.as_str() {
            rows::LAUNCH | rows::LOCATE => Some(0),
            rows::DETAILS | rows::ADOPT => Some(1),
            _ => None,
        };
        if self.stack.visible_child_name().as_deref() == Some("grid") {
            self.grid.scroll_to(position, flags, None);
            return action.is_none()
                || self
                    .grid
                    .focus_child()
                    .is_some_and(|item| focus_button(&item, &name));
        }
        self.column_view.scroll_to(
            position,
            action.map(|i| &self.columns.actions[i]),
            flags,
            None,
        );
        action.is_none()
            || self
                .column_view
                .root()
                .and_then(|root| root.focus())
                .is_some_and(|focus| focus.widget_name() == name)
    }
}

fn focus_button(widget: &gtk::Widget, name: &str) -> bool {
    if widget.widget_name() == name {
        return widget.grab_focus();
    }
    let mut child = widget.first_child();
    while let Some(w) = child {
        if focus_button(&w, name) {
            return true;
        }
        child = w.next_sibling();
    }
    false
}

fn scrolled(child: &impl IsA<gtk::Widget>) -> gtk::ScrolledWindow {
    let scroll = gtk::ScrolledWindow::new();
    scroll.set_child(Some(child));
    scroll.set_vexpand(true);
    scroll
}

pub(super) struct NoResults {
    root: gtk::ScrolledWindow,
    pub(super) icon: gtk::Image,
    text: gtk::Label,
    search: gtk::Button,
    filter: gtk::Button,
    location: gtk::Button,
}

impl NoResults {
    fn new(weak: Weak<LibraryPage>, emit: Emit) -> Self {
        let text = widgets::wrapped("", &["ox-row-title"]);
        text.set_halign(gtk::Align::Center);
        text.set_justify(gtk::Justification::Center);
        text.set_max_width_chars(55);
        text.set_lines(2);
        text.set_ellipsize(gtk::pango::EllipsizeMode::End);

        let search = reset_button(&gettext("Clear search"));
        let page = weak.clone();
        search.connect_clicked(move |_| {
            if let Some(page) = page.upgrade() {
                page.clear_search();
            }
        });
        let filter = reset_button(&gettext("Show all statuses"));
        filter.connect_clicked(move |_| {
            if let Some(page) = weak.upgrade() {
                page.focus_filter(Filter::All);
            }
        });
        let location = reset_button(&gettext("Show all locations"));
        super::chrome::connect_emit(&location, &emit, Action::ClearLocation);

        let actions = widgets::feedback_actions(&[&search, &filter, &location]);
        let icon = gtk::Image::from_icon_name("system-search-symbolic");
        icon.set_pixel_size(32);
        icon.add_css_class("ox-subtle");
        icon.set_accessible_role(gtk::AccessibleRole::Presentation);
        let content = vbox(12);
        content.set_margin_start(20);
        content.set_margin_end(20);
        content.set_margin_top(8);
        content.set_margin_bottom(8);
        content.set_valign(gtk::Align::Center);
        content.append(&icon);
        content.append(&text);
        content.append(&actions);
        let root = scrolled(&content);
        root.set_hscrollbar_policy(gtk::PolicyType::Never);
        Self {
            root,
            icon,
            text,
            search,
            filter,
            location,
        }
    }

    pub fn show(&self, query: &Query) {
        let search = &query.text.borrow().entered;
        let filter = query.filter.get();
        let has_search = !search.is_empty();
        let has_status = filter != Filter::All;
        let has_location = query.location.borrow().is_some();
        let text = if !has_search {
            gettext(filter.empty_message())
        } else if has_status || has_location {
            fill("No results for “{}” with the current filters.", &[search])
        } else {
            fill("No apps match “{}”.", &[search])
        };
        let mut changed = self.text.text() != text;
        self.text.set_text(&text);
        for (button, visible) in [
            (&self.search, has_search),
            (&self.filter, has_status),
            (&self.location, has_location),
        ] {
            if let Some(child) = button.parent() {
                changed |= child.get_visible() != visible;
                child.set_visible(visible);
            }
        }
        // Reveal the new message without losing the scroll position on a library refresh.
        if changed {
            self.root.vadjustment().set_value(0.0);
        }
    }
}

fn reset_button(title: &str) -> gtk::Button {
    let button = widgets::wrapping_button(title, gtk::pango::WrapMode::WordChar);
    button.add_css_class("ox-outline");
    button
}

fn entry_factory(
    bind: impl Fn(&Entry) -> gtk::Widget + Clone + 'static,
) -> gtk::SignalListItemFactory {
    let factory = gtk::SignalListItemFactory::new();
    factory.connect_setup(move |_, item| {
        let Some(item) = item.downcast_ref::<gtk::ListItem>() else {
            return;
        };
        // GTK 4.14 also emits bind on selection changes. Rebuilding the child
        // then would destroy the button while it is receiving keyboard focus.
        let bind = bind.clone();
        item.connect_item_notify(move |item| {
            let child = item.item().and_then(|o| entry_of(&o)).map(|e| bind(&e));
            if let Some(c) = &child {
                select_on_focus(c, item);
            }
            item.set_child(child.as_ref());
        });
    });
    factory
}

fn column(
    title: &str,
    bind: impl Fn(&Entry) -> gtk::Widget + Clone + 'static,
) -> gtk::ColumnViewColumn {
    gtk::ColumnViewColumn::new(Some(title), Some(entry_factory(bind)))
}

fn build_column_view(
    selection: &gtk::SingleSelection,
    emit: Emit,
) -> (gtk::ColumnView, LibraryColumns) {
    let view = gtk::ColumnView::new(Some(selection.clone()));
    view.add_css_class("ox-library");
    view.set_show_row_separators(false);
    view.set_reorderable(false);
    view.update_property(&[gtk::accessible::Property::Label(&gettext("AppImages"))]);

    let version = column(&gettext("Version"), |entry| {
        rows::version(entry, false).upcast()
    });
    let status = column(&gettext("Status"), |entry| rows::status(entry, false));
    let version_column = version.clone();
    let status_column = status.clone();
    let name = column(&gettext("Name"), move |entry| {
        app_identity_cell(entry, &version_column, &status_column)
    });
    let source = column(&gettext("Source and size"), |entry| {
        label(&source_and_size(entry), &["ox-muted", "ox-label"]).upcast()
    });
    let last = column(&gettext("Last used"), |e| {
        let text = if e.running {
            gettext("Running")
        } else if e.status == Status::Unmanaged {
            // Oxilift doesn't track the last launch for unmanaged apps.
            "—".to_owned()
        } else {
            widgets::relative_time(e.last_used, widgets::now())
        };
        label(&text, &["ox-subtle", "ox-label"]).upcast()
    });
    let launch_emit = emit.clone();
    let launch = column(&gettext("Actions"), move |entry| {
        rows::launch(entry, &launch_emit)
    });
    let inspect_emit = emit.clone();
    let inspect = column("", move |entry| rows::inspect(entry, &inspect_emit));
    for column in [&name, &version, &source, &status, &last] {
        column.set_expand(true);
    }
    for c in [&name, &version, &source, &status, &last, &launch, &inspect] {
        view.append_column(c);
    }
    let sel = selection.clone();
    view.connect_activate(move |_, pos| {
        if let Some(e) = sel.item(pos).and_then(|o| entry_of(&o)) {
            emit(Action::Launch(e));
        }
    });
    (
        view,
        LibraryColumns {
            secondary: [source, last],
            version,
            status,
            actions: [launch, inspect],
        },
    )
}

fn source_and_size(entry: &Entry) -> String {
    format!(
        "{} · {}",
        widgets::source_label(entry.source),
        widgets::human_size(entry.size)
    )
}

fn app_name(entry: &Entry) -> gtk::Label {
    let name = label(&entry.name, &["ox-app-name"]);
    name.set_ellipsize(gtk::pango::EllipsizeMode::End);
    let path = crate::paths_display(&entry.path);
    name.set_tooltip_text(Some(&format!("{}\n{path}", entry.name)));
    name
}

fn app_identity_cell(
    entry: &Entry,
    version_column: &gtk::ColumnViewColumn,
    status_column: &gtk::ColumnViewColumn,
) -> gtk::Widget {
    let row = gtk::Grid::new();
    row.add_css_class("ox-library-identity");
    row.set_valign(gtk::Align::Center);
    row.set_column_spacing(10);
    row.attach(
        &widgets::app_tile(&entry.name, entry.icon.as_deref(), 28),
        0,
        0,
        1,
        1,
    );
    let text = vbox(0);
    text.set_valign(gtk::Align::Center);
    text.set_hexpand(true);
    let name = app_name(entry);
    name.set_max_width_chars(32);
    version_column
        .bind_property("visible", &name, "width-chars")
        .transform_to(|_, visible: bool| Some(if visible { 8 } else { -1 }))
        .sync_create()
        .build();
    text.append(&name);
    let version = rows::version(entry, true);
    version_column
        .bind_property("visible", &version, "visible")
        .invert_boolean()
        .sync_create()
        .build();
    text.append(&version);
    let status = rows::status(entry, true);
    status.set_margin_top(3);
    status_column
        .bind_property("visible", &status, "visible")
        .invert_boolean()
        .sync_create()
        .build();
    text.append(&status);
    row.attach(&text, 1, 0, 1, 1);
    row.upcast()
}

/// Tabbing to a row's buttons selects the row, so Delete and a reload act
/// on the app that has focus, not the one clicked earlier.
fn select_on_focus(child: &gtk::Widget, item: &gtk::ListItem) {
    let focus = gtk::EventControllerFocus::new();
    let item = item.downgrade();
    focus.connect_enter(move |c| {
        let (Some(item), Some(w)) = (item.upgrade(), c.widget()) else {
            return;
        };
        let model = w
            .ancestor(gtk::ColumnView::static_type())
            .and_downcast::<gtk::ColumnView>()
            .and_then(|v| v.model())
            .or_else(|| {
                w.ancestor(gtk::GridView::static_type())
                    .and_downcast::<gtk::GridView>()
                    .and_then(|g| g.model())
            });
        if let Some(sel) = model.and_downcast::<gtk::SingleSelection>() {
            if sel.selected() != item.position() {
                sel.set_selected(item.position());
            }
        }
    });
    child.add_controller(focus);
}

fn build_grid(selection: &gtk::SingleSelection, emit: Emit) -> gtk::GridView {
    let card_emit = emit.clone();
    let factory = entry_factory(move |entry| grid_card(entry, card_emit.clone()));
    let grid = gtk::GridView::new(Some(selection.clone()), Some(factory));
    let sel = selection.clone();
    grid.connect_activate(move |_, pos| {
        if let Some(e) = sel.item(pos).and_then(|o| entry_of(&o)) {
            emit(Action::Launch(e));
        }
    });
    grid.add_css_class("ox-grid");
    grid.set_max_columns(3);
    grid.set_min_columns(2);
    grid.update_property(&[gtk::accessible::Property::Label(&gettext("AppImages"))]);
    grid
}

fn grid_card(entry: &Entry, emit: Emit) -> gtk::Widget {
    let card = vbox(8);
    card.add_css_class("ox-card");

    let identity = hbox(10);
    identity.append(&widgets::app_tile(&entry.name, entry.icon.as_deref(), 40));
    let title = vbox(2);
    title.set_valign(gtk::Align::Center);
    title.append(&app_name(entry));
    title.append(&ellipsized(
        &source_and_size(entry),
        &["ox-muted", "ox-label"],
    ));
    identity.append(&title);
    card.append(&identity);
    card.append(&rows::version(entry, false));

    let footer = vbox(4);
    footer.set_vexpand(true);
    footer.append(&rows::status(entry, false));

    let actions = hbox(4);
    actions.add_css_class("ox-card-actions");
    actions.set_vexpand(true);
    actions.set_valign(gtk::Align::End);
    actions.append(&rows::launch(entry, &emit));
    actions.append(&rows::inspect(entry, &emit));
    footer.append(&actions);
    card.append(&footer);
    card.upcast()
}

fn build_empty(
    emit: Emit,
    weak: Weak<LibraryPage>,
) -> (gtk::ScrolledWindow, gtk::Image, gtk::Label, gtk::Button) {
    let b = vbox(12);
    let mark = gtk::Image::from_icon_name(crate::APP_ID_SYMBOLIC);
    mark.set_pixel_size(64);
    mark.add_css_class("ox-subtle");
    mark.set_accessible_role(gtk::AccessibleRole::Presentation);
    b.append(&mark);
    b.append(&empty_label(
        &gettext("No AppImages yet"),
        &["ox-empty-title"],
    ));
    let body = empty_label("", &["ox-empty-body"]);
    b.append(&body);
    let choose = widgets::wrapping_button(&gettext("Choose file…"), gtk::pango::WrapMode::WordChar);
    choose.add_css_class("suggested-action");
    let e = emit.clone();
    choose.connect_clicked(move |_| e(Action::Add));
    let adopt = widgets::wrapping_button("", gtk::pango::WrapMode::WordChar);
    // Shown, with its count, once a snapshot finds files in Downloads.
    adopt.set_visible(false);
    adopt.connect_clicked(move |_| {
        if let Some(p) = weak.upgrade() {
            let paths = p.adoptable.borrow().clone();
            emit(Action::Adopt(paths));
        }
    });
    let buttons = gtk::FlowBox::new();
    buttons.add_css_class("ox-empty-actions");
    buttons.set_selection_mode(gtk::SelectionMode::None);
    buttons.set_max_children_per_line(2);
    buttons.set_column_spacing(8);
    buttons.set_row_spacing(8);
    buttons.set_halign(gtk::Align::Center);
    buttons.set_margin_top(4);
    for button in [&choose, &adopt] {
        let child = gtk::FlowBoxChild::new();
        child.set_focusable(false);
        child.set_child(Some(button));
        button
            .bind_property("visible", &child, "visible")
            .sync_create()
            .build();
        buttons.append(&child);
    }
    b.append(&buttons);
    let note = empty_label(
        &gettext("No root needed. Everything stays in your home folder."),
        &["ox-label", "ox-subtle"],
    );
    b.append(&note);

    b.set_margin_start(20);
    b.set_margin_end(20);
    b.set_margin_top(16);
    b.set_margin_bottom(16);
    b.set_halign(gtk::Align::Center);
    b.set_valign(gtk::Align::Center);
    let scroll = scrolled(&b);
    scroll.set_hscrollbar_policy(gtk::PolicyType::Never);
    (scroll, mark, body, adopt)
}

fn empty_label(text: &str, classes: &[&str]) -> gtk::Label {
    let label = widgets::wrapped(text, classes);
    label.set_justify(gtk::Justification::Center);
    label.set_xalign(0.5);
    label.set_max_width_chars(55);
    label
}

fn build_loading() -> (gtk::Box, gtk::Label) {
    let b = vbox(0);
    b.set_margin_start(36);
    b.set_margin_end(36);
    let status = hbox(10);
    status.set_size_request(-1, 44);
    let spinner = gtk::Spinner::new();
    spinner.start();
    status.append(&spinner);
    let text = label("", &["ox-muted", "ox-label"]);
    status.append(&text);
    b.append(&status);
    for (i, width) in [62, 48, 70, 54, 40].iter().enumerate() {
        let row = hbox(12);
        row.set_size_request(-1, 44);
        row.set_opacity(1.0 - i as f64 * 0.18);
        let tile = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        tile.set_size_request(28, 28);
        tile.add_css_class("ox-skeleton");
        tile.set_valign(gtk::Align::Center);
        row.append(&tile);
        let lines = vbox(6);
        lines.set_valign(gtk::Align::Center);
        lines.set_hexpand(true);
        for (w, h) in [(*width * 4, 9), (230, 7)] {
            let bar = gtk::Box::new(gtk::Orientation::Horizontal, 0);
            bar.set_size_request(w, h);
            bar.set_halign(gtk::Align::Start);
            bar.add_css_class("ox-skeleton");
            lines.append(&bar);
        }
        row.append(&lines);
        b.append(&row);
    }
    b.set_accessible_role(gtk::AccessibleRole::Status);
    (b, text)
}

fn build_error(emit: Emit) -> (gtk::Box, gtk::Label) {
    let outer = vbox(0);
    outer.set_valign(gtk::Align::Center);
    outer.set_halign(gtk::Align::Center);
    let card = hbox(12);
    card.add_css_class("ox-error-card");
    card.set_size_request(440, -1);
    let icon = gtk::Image::from_icon_name("dialog-error-symbolic");
    icon.set_valign(gtk::Align::Start);
    card.append(&icon);
    let text = vbox(8);
    text.append(&label(
        &gettext("The library couldn’t be read"),
        &["ox-section-title"],
    ));
    let message = label("", &["ox-muted"]);
    message.set_wrap(true);
    message.set_selectable(true);
    text.append(&message);
    text.append(&label(
        &gettext("Nothing was changed on disk."),
        &["ox-muted"],
    ));
    let retry = gtk::Button::with_label(&gettext("Retry"));
    retry.add_css_class("suggested-action");
    retry.set_halign(gtk::Align::Start);
    retry.connect_clicked(move |_| emit(Action::Reload));
    text.append(&retry);
    card.append(&text);
    outer.append(&card);
    (outer, message)
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use adw::prelude::{AdwApplicationWindowExt, AdwWindowExt};
    use gtk::{gio, glib};

    use super::*;
    use crate::backend::SourceKind;

    #[gtk::test]
    #[ignore = "requires a GTK display"]
    fn empty_states_fit_below_the_compact_toolbar_with_large_text() {
        assert!(adw::init().is_ok());
        let settings = gtk::Settings::default().expect("GTK display settings");
        let font = settings.gtk_font_name();
        settings.set_gtk_font_name(Some("Sans 32"));
        let _styler = crate::theme::Styler::install();
        let results = NoResults::new(Weak::new(), Rc::new(|_| {}));
        let query = Query::default();
        query.set_text("Blender");
        query.filter.set(Filter::Integrated);
        query.location.replace(Some("/apps".into()));
        results.location.set_label("Afficher tous les emplacements");
        results.show(&query);

        // At 640 × 480 the rail takes 52 px and the bars leave about 160 px.
        let width = results.root.measure(gtk::Orientation::Horizontal, -1).0;
        let height = results.root.measure(gtk::Orientation::Vertical, 640 - 52).0;
        let (empty, _, _, adopt) = build_empty(Rc::new(|_| {}), Weak::new());
        adopt.set_label("Intégrer 12 depuis Téléchargements");
        adopt.set_visible(true);
        let empty_width = empty.measure(gtk::Orientation::Horizontal, -1).0;
        settings.set_gtk_font_name(font.as_deref());
        assert!(
            empty_width <= 640 - 52,
            "Empty Library requires {empty_width} px of width"
        );
        assert!(
            width <= 640 - 52,
            "Empty results require {width} px of width"
        );
        assert!(height <= 160, "Empty results require {height} px");
    }

    #[gtk::test]
    #[ignore = "requires a GTK display"]
    fn library_counts_share_their_labels_baseline() {
        assert!(adw::init().is_ok());
        crate::i18n::set_language(None);
        let settings = gtk::Settings::default().expect("GTK display settings");
        let _styler = crate::theme::Styler::install();
        let window = adw::ApplicationWindow::builder()
            .default_width(1300)
            .default_height(500)
            .build();
        window.add_css_class("oxilift");

        let sidebar = crate::sidebar::Sidebar::new(Rc::new(|_| {}), &window);
        let snapshot = crate::backend::Snapshot {
            locations: vec![("/apps".into(), 12)],
            ..Default::default()
        };
        sidebar.set_snapshot(&snapshot, |_| "~/Applications".into());
        sidebar.select(crate::sidebar::Page::Library, None);
        let page = LibraryPage::new(Rc::new(|_| {}));
        page.toolbar.set_has_apps(true);
        let content = hbox(0);
        content.append(&sidebar.root);
        content.append(&page.widget());
        window.set_content(Some(&content));

        for font in ["Sans 10", "Sans 18"] {
            settings.set_gtk_font_name(Some(font));
            present_and_wait_for_layout(window.upcast_ref());
            assert_count_baseline(sidebar.root.upcast_ref(), "~/Applications");
            assert_count_baseline(sidebar.root.upcast_ref(), &gettext("Library"));
            assert_count_baseline(&page.widget(), &gettext("All"));
        }
        window.close();
    }

    fn assert_count_baseline(root: &gtk::Widget, caption: &str) {
        let name = find_label(root, caption).expect("The count caption is visible");
        let count = name
            .next_sibling()
            .and_downcast::<gtk::Label>()
            .expect("The count follows the caption");
        let baseline = |label: &gtk::Label| {
            let bounds = label.compute_bounds(root).expect("The label is laid out");
            let (_, layout_y) = label.layout_offsets();
            let baseline_y = label.layout().baseline() / gtk::pango::SCALE;
            bounds.y() + (layout_y + baseline_y) as f32
        };
        let offset = baseline(&count) - baseline(&name);
        assert!(
            offset.abs() < 1.0,
            "{caption} count is {offset} px off baseline"
        );
    }

    #[gtk::test]
    #[ignore = "requires a GTK display"]
    fn library_column_labels_fit_with_large_text() {
        assert!(adw::init().is_ok());
        crate::i18n::set_language(None);
        let Some(settings) = gtk::Settings::default() else {
            panic!("Expected GTK display settings");
        };
        settings.set_gtk_font_name(Some("Sans 10"));
        settings.set_gtk_xft_dpi(180 * 1024);
        let _styler = crate::theme::Styler::install();

        let entry = Entry {
            record: None,
            name: "Example".into(),
            version: Some("1.1.1".into()),
            path: "/apps/Example.AppImage".into(),
            size: 39_700_000,
            status: Status::Unmanaged,
            source: SourceKind::Zsync,
            running: true,
            icon: None,
            last_used: None,
            installed_at: 0,
            update: None,
            missing: false,
            present_at: None,
            kept_sizes: Default::default(),
        };
        let store = gio::ListStore::new::<glib::BoxedAnyObject>();
        store.append(&glib::BoxedAnyObject::new(entry.clone()));
        let selection = gtk::SingleSelection::new(Some(store.clone()));
        assert_scaled_columns_fit(&selection);

        settings.set_gtk_xft_dpi(96 * 1024);
        assert_wide_columns_share_space(&selection);
        store.append(&glib::BoxedAnyObject::new(Entry {
            name: "AppImage with an exceptionally long name "
                .repeat(4)
                .trim_end()
                .into(),
            path: "/apps/LongName.AppImage".into(),
            status: Status::NotIntegrated,
            missing: true,
            ..entry
        }));
        assert_wide_columns_share_space(&selection);
        settings.set_gtk_font_name(Some("Sans 18"));
        assert_library_fits_at_the_compact_breakpoint();
        settings.set_gtk_font_name(Some("Sans 24"));
        assert_smallest_rows_fit(
            &selection,
            &[
                "Example",
                "1.1.1",
                "Ready to import",
                "File missing",
                "Locate…",
                "Launch",
                "Import",
            ],
        );
        settings.set_gtk_font_name(Some("Sans 32"));
        assert_smallest_rows_fit(
            &selection,
            &["1.1.1", "File missing", "Locate…", "Launch", "Import"],
        );
    }

    fn assert_scaled_columns_fit(selection: &gtk::SingleSelection) {
        let (view, ..) = build_column_view(selection, Rc::new(|_| {}));
        let scroll = scrolled(&view);
        let window = gtk::Window::builder()
            .default_width(1100)
            .default_height(300)
            .child(&scroll)
            .build();
        window.add_css_class("oxilift");

        present_and_wait_for_layout(&window);
        assert_fits_horizontally(&scroll);

        for text in [
            "Example".to_owned(),
            "1.1.1".to_owned(),
            gettext("Source and size"),
            "zsync · 39.7 MB".to_owned(),
            gettext("Ready to import"),
            gettext("Running"),
            gettext("Launch"),
            gettext("Import"),
        ] {
            assert_label_fits(&view, &text);
        }
        window.close();
    }

    fn assert_wide_columns_share_space(selection: &gtk::SingleSelection) {
        let (view, ..) = build_column_view(selection, Rc::new(|_| {}));
        let scroll = scrolled(&view);
        let window = gtk::Window::builder()
            .default_width(1900)
            .default_height(300)
            .child(&scroll)
            .build();
        window.add_css_class("oxilift");
        present_and_wait_for_layout(&window);
        assert_fits_horizontally(&scroll);

        let label_center = |text| {
            let bounds = find_label(view.upcast_ref(), text)
                .and_then(|label| label.compute_bounds(&view))
                .expect("Expected bounds for the Library label");
            bounds.y() + bounds.height() / 2.0
        };
        let offset = label_center("Example") - label_center(&gettext("Running"));
        assert!(offset.abs() <= 1.0, "App name is {offset} px off-center");

        let Some(version) = find_label(view.upcast_ref(), &gettext("Version")) else {
            panic!("Missing Version column heading");
        };
        let Some(bounds) = version.compute_bounds(&view) else {
            panic!("Expected bounds for the Version column heading");
        };
        assert!(
            bounds.x() < view.width() as f32 * 0.4,
            "Version heading starts at {} px in a {} px table",
            bounds.x(),
            view.width(),
        );
        window.close();
    }

    fn assert_library_fits_at_the_compact_breakpoint() {
        let store = gio::ListStore::new::<glib::BoxedAnyObject>();
        store.append(&glib::BoxedAnyObject::new(Entry {
            record: None,
            name: "Local app".into(),
            version: Some("1.1.1".into()),
            path: "/apps/Local.AppImage".into(),
            size: 39_700_000,
            status: Status::NotIntegrated,
            source: SourceKind::Unknown,
            running: false,
            icon: None,
            last_used: Some(widgets::now() - 8 * 86_400),
            installed_at: 0,
            update: Some("2026.02.0".into()),
            missing: false,
            present_at: None,
            kept_sizes: Default::default(),
        }));
        let selection = gtk::SingleSelection::new(Some(store));
        let (view, columns) = build_column_view(&selection, Rc::new(|_| {}));
        let scroll = scrolled(&view);
        scroll.set_hexpand(true);
        let sidebar = hbox(0);
        sidebar.set_width_request(216);
        let content = hbox(0);
        content.append(&sidebar);
        content.append(&scroll);

        let window = adw::Window::builder()
            .default_width(1240)
            .default_height(300)
            .content(&content)
            .build();
        window.add_css_class("oxilift");
        let breakpoint = super::super::secondary_columns_breakpoint(&window);
        for column in &columns.secondary {
            breakpoint.add_setter(column, "visible", Some(&false.to_value()));
        }
        window.add_breakpoint(breakpoint);

        present_and_wait_for_layout(window.upcast_ref());
        assert_fits_horizontally(&scroll);
        assert_label_fits(&view, &fill("Available {}", &["2026.02.0"]));
        for column in &columns.secondary {
            assert!(
                !column.is_visible(),
                "Expected the compact Library layout at {} px",
                window.width()
            );
        }
        window.close();
    }

    fn assert_fits_horizontally(scroll: &gtk::ScrolledWindow) {
        let adjustment = scroll.hadjustment();
        assert!(
            adjustment.upper() <= adjustment.page_size(),
            "Library columns need {} px in a {} px viewport",
            adjustment.upper(),
            adjustment.page_size(),
        );
    }

    fn assert_smallest_rows_fit(selection: &gtk::SingleSelection, full_labels: &[&str]) {
        let (view, columns) = build_column_view(selection, Rc::new(|_| {}));
        for column in columns
            .secondary
            .iter()
            .chain([&columns.version, &columns.status])
        {
            column.set_visible(false);
        }
        let scroll = scrolled(&view);
        let window = gtk::Window::builder()
            .default_width(640 - 52)
            .default_height(760)
            .child(&scroll)
            .build();
        window.add_css_class("oxilift");
        present_and_wait_for_layout(&window);
        assert_fits_horizontally(&scroll);
        for text in full_labels {
            assert_label_fits(&view, &gettext(text));
        }
        let status = find_label(view.upcast_ref(), &gettext("Outside app menu"))
            .expect("Expected the inline status for the missing AppImage");
        let warning = find_label(view.upcast_ref(), &gettext("File missing"))
            .expect("Expected a visible missing-file warning");
        assert_eq!(
            status.tooltip_text().as_deref(),
            Some(gettext("Outside app menu").as_str())
        );
        assert!(warning.tooltip_text().is_some());
        assert!(find_label(view.upcast_ref(), &gettext("Status")).is_none());
        window.close();
    }

    fn present_and_wait_for_layout(window: &gtk::Window) {
        window.present();
        let Some(clock) = window.frame_clock() else {
            panic!("Expected a frame clock for the Library window");
        };
        let main = glib::MainLoop::new(None, false);
        let quit = main.clone();
        let after_paint = clock.connect_after_paint(move |_| quit.quit());
        main.run();
        clock.disconnect(after_paint);
    }

    fn assert_label_fits(view: &gtk::ColumnView, text: &str) {
        let Some(label) = find_label(view.upcast_ref(), text) else {
            panic!("Missing Library label {text:?}");
        };
        let layout = label.layout();
        let (width, height) = layout.pixel_size();
        assert!(!layout.is_ellipsized(), "Ellipsized Library label {text:?}");
        assert!(
            label.width() >= width,
            "Library label {text:?} is too narrow"
        );
        assert!(
            label.height() >= height,
            "Library label {text:?} is too short"
        );
    }

    fn find_label(widget: &gtk::Widget, text: &str) -> Option<gtk::Label> {
        if !widget.is_mapped() {
            return None;
        }
        if let Some(label) = widget.downcast_ref::<gtk::Label>() {
            return (label.text() == text).then(|| label.clone());
        }
        std::iter::successors(widget.first_child(), gtk::Widget::next_sibling)
            .find_map(|child| find_label(&child, text))
    }
}
