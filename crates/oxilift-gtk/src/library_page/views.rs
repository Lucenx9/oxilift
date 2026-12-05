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
    pub compact_columns: Vec<gtk::ColumnViewColumn>,
    pub version_column: gtk::ColumnViewColumn,
    action_columns: [gtk::ColumnViewColumn; 2],
    pub empty_body: gtk::Label,
    pub adopt_button: gtk::Button,
    pub loading_label: gtk::Label,
    pub error_label: gtk::Label,
    pub no_results: NoResults,
}

pub(super) fn states(
    selection: &gtk::SingleSelection,
    emit: &Emit,
    weak: Weak<LibraryPage>,
) -> States {
    let (column_view, compact_columns, version_column, action_columns) =
        build_column_view(selection, emit.clone());
    let grid = build_grid(selection, emit.clone());
    let (empty, empty_body, adopt_button) = build_empty(emit.clone(), weak.clone());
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
        compact_columns,
        version_column,
        action_columns,
        empty_body,
        adopt_button,
        loading_label,
        error_label,
        no_results,
    }
}

impl States {
    pub fn focus_item(&self, position: u32, previous: &gtk::Widget) -> bool {
        let flags = gtk::ListScrollFlags::FOCUS;
        let name = previous.widget_name();
        let action = match name.as_str() {
            rows::LAUNCH => Some(0),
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
            action.map(|i| &self.action_columns[i]),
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
    root: gtk::Box,
    text: gtk::Label,
    search: gtk::Button,
    filter: gtk::Button,
    location: gtk::Button,
}

impl NoResults {
    fn new(weak: Weak<LibraryPage>, emit: Emit) -> Self {
        let text = widgets::wrapped("", &["ox-muted"]);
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

        let actions = gtk::FlowBox::new();
        actions.set_selection_mode(gtk::SelectionMode::None);
        actions.set_max_children_per_line(3);
        actions.set_halign(gtk::Align::Center);
        actions.set_column_spacing(6);
        for button in [&search, &filter, &location] {
            let child = gtk::FlowBoxChild::new();
            child.set_focusable(false);
            child.set_child(Some(button));
            actions.append(&child);
        }
        let root = vbox(8);
        root.set_margin_start(20);
        root.set_margin_end(20);
        root.set_valign(gtk::Align::Center);
        root.append(&text);
        root.append(&actions);
        Self {
            root,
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
        self.text.set_text(&text);
        for (button, visible) in [
            (&self.search, has_search),
            (&self.filter, has_status),
            (&self.location, has_location),
        ] {
            if let Some(child) = button.parent() {
                child.set_visible(visible);
            }
        }
    }
}

fn reset_button(title: &str) -> gtk::Button {
    let button = gtk::Button::with_label(title);
    button.add_css_class("flat");
    button
}

fn column(
    title: &str,
    width: Option<i32>,
    bind: impl Fn(&Entry) -> gtk::Widget + 'static,
) -> gtk::ColumnViewColumn {
    let factory = gtk::SignalListItemFactory::new();
    factory.connect_bind(move |_, item| {
        let Some(item) = item.downcast_ref::<gtk::ListItem>() else {
            return;
        };
        let child = item.item().and_then(|o| entry_of(&o)).map(|e| bind(&e));
        if let Some(c) = &child {
            select_on_focus(c, item);
        }
        item.set_child(child.as_ref());
    });
    let col = gtk::ColumnViewColumn::new(Some(title), Some(factory));
    match width {
        Some(w) => col.set_fixed_width(w),
        None => col.set_expand(true),
    }
    col
}

fn scaled(px: i32) -> i32 {
    let scale = gtk::Settings::default().map_or(1.0, |s| widgets::text_scale(&s));
    (f64::from(px) * scale).round() as i32
}

fn build_column_view(
    selection: &gtk::SingleSelection,
    emit: Emit,
) -> (
    gtk::ColumnView,
    Vec<gtk::ColumnViewColumn>,
    gtk::ColumnViewColumn,
    [gtk::ColumnViewColumn; 2],
) {
    let view = gtk::ColumnView::new(Some(selection.clone()));
    view.add_css_class("ox-library");
    view.set_show_row_separators(false);
    view.set_reorderable(false);
    view.update_property(&[gtk::accessible::Property::Label(&gettext("AppImages"))]);

    let version = column(&gettext("Version"), Some(scaled(125)), |entry| {
        rows::version(entry, false).upcast()
    });
    let version_column = version.clone();
    let name = column(&gettext("Name"), None, move |entry| {
        app_identity_cell(entry, &version_column)
    });
    let source = column(
        &gettext("Source and size"),
        Some(scaled(137)),
        source_and_size,
    );
    let status = column(&gettext("Status"), Some(scaled(128)), rows::status);
    let last = column(&gettext("Last used"), Some(scaled(79)), |e| {
        let text = if e.running {
            gettext("Running")
        } else if e.status == Status::Unmanaged {
            // Oxilift doesn't track the last launch for unmanaged apps.
            "—".to_owned()
        } else {
            widgets::relative_time(e.last_used, widgets::now())
        };
        ellipsized(&text, &["ox-subtle", "ox-label"]).upcast()
    });
    let launch_emit = emit.clone();
    let launch = column(&gettext("Actions"), Some(scaled(79)), move |entry| {
        rows::launch(entry, &launch_emit)
    });
    let inspect_emit = emit.clone();
    let inspect = column("", Some(scaled(76)), move |entry| {
        rows::inspect(entry, &inspect_emit)
    });
    for c in [&name, &version, &source, &status, &last, &launch, &inspect] {
        view.append_column(c);
    }
    let sel = selection.clone();
    view.connect_activate(move |_, pos| {
        if let Some(e) = sel.item(pos).and_then(|o| entry_of(&o)) {
            emit(Action::Launch(e));
        }
    });
    (view, vec![source, last], version, [launch, inspect])
}

fn source_and_size(entry: &Entry) -> gtk::Widget {
    ellipsized(
        &format!(
            "{} · {}",
            widgets::source_label(entry.source),
            widgets::human_size(entry.size)
        ),
        &["ox-muted", "ox-label"],
    )
    .upcast()
}

fn app_name(entry: &Entry) -> gtk::Label {
    let name = ellipsized(&entry.name, &["ox-app-name"]);
    name.set_ellipsize(gtk::pango::EllipsizeMode::End);
    name.set_tooltip_text(Some(&crate::paths_display(&entry.path)));
    name
}

fn app_identity_cell(entry: &Entry, version_column: &gtk::ColumnViewColumn) -> gtk::Widget {
    let row = hbox(10);
    row.append(&widgets::app_tile(&entry.name, entry.icon.as_deref(), 28));
    let text = vbox(0);
    text.set_valign(gtk::Align::Center);
    text.append(&app_name(entry));
    let version = rows::version(entry, true);
    version_column
        .bind_property("visible", &version, "visible")
        .invert_boolean()
        .sync_create()
        .build();
    text.append(&version);
    row.append(&text);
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
    let factory = gtk::SignalListItemFactory::new();
    factory.connect_bind(move |_, item| {
        let Some(item) = item.downcast_ref::<gtk::ListItem>() else {
            return;
        };
        let card = item
            .item()
            .and_then(|o| entry_of(&o))
            .map(|e| grid_card(&e, card_emit.clone()));
        if let Some(c) = &card {
            select_on_focus(c, item);
        }
        item.set_child(card.as_ref());
    });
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
    title.append(&source_and_size(entry));
    identity.append(&title);
    card.append(&identity);
    card.append(&rows::version(entry, false));
    card.append(&rows::status(entry));

    let actions = hbox(4);
    actions.set_vexpand(true);
    actions.set_valign(gtk::Align::End);
    actions.append(&rows::launch(entry, &emit));
    actions.append(&rows::inspect(entry, &emit));
    card.append(&actions);
    card.upcast()
}

fn build_empty(emit: Emit, weak: Weak<LibraryPage>) -> (gtk::Box, gtk::Label, gtk::Button) {
    let b = vbox(12);
    b.set_valign(gtk::Align::Center);
    b.set_halign(gtk::Align::Center);
    let mark = gtk::Image::from_icon_name(crate::APP_ID_SYMBOLIC);
    mark.set_pixel_size(64);
    mark.add_css_class("ox-subtle");
    mark.set_accessible_role(gtk::AccessibleRole::Presentation);
    b.append(&mark);
    let title = label(&gettext("No AppImages yet"), &["ox-empty-title"]);
    title.set_halign(gtk::Align::Center);
    b.append(&title);
    let body = label("", &["ox-empty-body"]);
    body.set_wrap(true);
    body.set_max_width_chars(48);
    body.set_justify(gtk::Justification::Center);
    body.set_halign(gtk::Align::Center);
    b.append(&body);
    let buttons = hbox(8);
    buttons.set_halign(gtk::Align::Center);
    buttons.set_margin_top(4);
    let choose = gtk::Button::with_label(&gettext("Choose file…"));
    choose.add_css_class("suggested-action");
    let e = emit.clone();
    choose.connect_clicked(move |_| e(Action::Add));
    let adopt = gtk::Button::with_label("");
    // Shown, with its count, once a snapshot finds files in Downloads.
    adopt.set_visible(false);
    adopt.connect_clicked(move |_| {
        if let Some(p) = weak.upgrade() {
            let paths = p.adoptable.borrow().clone();
            emit(Action::Adopt(paths));
        }
    });
    buttons.append(&choose);
    buttons.append(&adopt);
    b.append(&buttons);
    let note = widgets::wrapped(
        &gettext("No root needed. Everything stays in your home folder."),
        &["ox-mono-small", "ox-subtle"],
    );
    note.set_justify(gtk::Justification::Center);
    note.set_max_width_chars(48);
    note.set_halign(gtk::Align::Center);
    note.set_margin_top(6);
    b.append(&note);
    (b, body, adopt)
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
