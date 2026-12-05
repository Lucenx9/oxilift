//! Library content views: list, grid and the empty/loading/error states.

use std::rc::Weak;

use gtk::prelude::*;

use super::{entry_of, Action, Emit, LibraryPage};
use crate::backend::{Entry, Status};
use crate::i18n::{fill, gettext};
use crate::widgets::{self, ellipsized, hbox, icon_button, label, vbox};

const LAUNCH: &str = "library-launch";
const DETAILS: &str = "library-details";
const ADOPT: &str = "library-adopt";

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
    pub no_results: gtk::Label,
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
    let (no_results_box, no_results) = build_no_results(weak, emit.clone());

    let stack = gtk::Stack::new();
    stack.set_hhomogeneous(false);
    stack.set_vhomogeneous(false);
    stack.set_transition_duration(120);
    stack.add_named(&scrolled(&column_view), Some("list"));
    stack.add_named(&scrolled(&grid), Some("grid"));
    stack.add_named(&empty, Some("empty"));
    stack.add_named(&loading, Some("loading"));
    stack.add_named(&error, Some("error"));
    stack.add_named(&no_results_box, Some("noresults"));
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
            LAUNCH => Some(0),
            DETAILS | ADOPT => Some(1),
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

fn build_no_results(weak: Weak<LibraryPage>, emit: Emit) -> (gtk::Box, gtk::Label) {
    let text = widgets::wrapped("", &["ox-muted"]);
    text.set_halign(gtk::Align::Center);
    text.set_justify(gtk::Justification::Center);
    text.set_max_width_chars(55);
    text.set_lines(2);
    text.set_ellipsize(gtk::pango::EllipsizeMode::End);
    let b = vbox(10);
    b.set_margin_start(20);
    b.set_margin_end(20);
    b.set_valign(gtk::Align::Center);
    b.append(&text);
    let reset = gtk::Button::with_label(&gettext("Clear search and filters"));
    reset.add_css_class("flat");
    reset.set_halign(gtk::Align::Center);
    reset.connect_clicked(move |_| {
        if let Some(page) = weak.upgrade() {
            page.reset_filters();
            emit(Action::FiltersReset);
        }
    });
    b.append(&reset);
    (b, text)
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

    let version = column(&gettext("Version"), Some(scaled(100)), |e| {
        ellipsized(e.version.as_deref().unwrap_or("—"), &["ox-mono"]).upcast()
    });
    let version_column = version.clone();
    let name = column(&gettext("Name"), None, move |entry| {
        app_identity_cell(entry, &version_column)
    });
    let size = column(&gettext("Size"), Some(scaled(84)), |e| {
        label(&widgets::human_size(e.size), &["ox-mono", "ox-muted"]).upcast()
    });
    let source = column(&gettext("Source"), Some(scaled(88)), |e| {
        ellipsized(&widgets::source_label(e.source), &["ox-muted", "ox-label"]).upcast()
    });
    let status = column(&gettext("Status"), None, widgets::status_chip);
    status.set_expand(false);
    let last = column(&gettext("Last used"), Some(scaled(84)), |e| {
        let text = if e.running {
            gettext("Running")
        } else if e.status == Status::Unmanaged {
            // Oxilift doesn't launch these, so it can't know.
            "—".to_owned()
        } else {
            widgets::relative_time(e.last_used, widgets::now())
        };
        ellipsized(&text, &["ox-subtle", "ox-label"]).upcast()
    });
    let launch_emit = emit.clone();
    let launch = column("", Some(34), move |e| {
        launch_button(e, &launch_emit).upcast()
    });
    let inspect_emit = emit.clone();
    let inspect = column("", None, move |e| inspect_button(e, &inspect_emit).upcast());
    inspect.set_expand(false);
    for c in [
        &name, &version, &size, &source, &status, &last, &launch, &inspect,
    ] {
        view.append_column(c);
    }
    let sel = selection.clone();
    view.connect_activate(move |_, pos| {
        if let Some(e) = sel.item(pos).and_then(|o| entry_of(&o)) {
            emit(Action::Launch(e));
        }
    });
    (view, vec![size, source, last], version, [launch, inspect])
}

fn app_identity_cell(entry: &Entry, version_column: &gtk::ColumnViewColumn) -> gtk::Widget {
    let row = hbox(12);
    row.append(&widgets::app_tile(&entry.name, entry.icon.as_deref(), 28));
    let text = vbox(0);
    text.set_valign(gtk::Align::Center);
    text.append(&ellipsized(&entry.name, &["ox-app-name"]));
    let secondary = hbox(8);
    if let Some(version) = &entry.version {
        let inline = ellipsized(version, &["ox-mono-small", "ox-muted"]);
        inline.set_max_width_chars(14);
        version_column
            .bind_property("visible", &inline, "visible")
            .invert_boolean()
            .sync_create()
            .build();
        secondary.append(&inline);
    }
    let full_path = crate::paths_display(&entry.path);
    let filename = entry
        .path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(&full_path);
    let path = ellipsized(filename, &["ox-mono-small", "ox-subtle"]);
    path.set_ellipsize(gtk::pango::EllipsizeMode::End);
    path.set_tooltip_text(Some(&full_path));
    secondary.append(&path);
    text.append(&secondary);
    row.append(&text);
    row.upcast()
}

fn launch_button(e: &Entry, emit: &Emit) -> gtk::Button {
    let launch = icon_button(
        "media-playback-start-symbolic",
        &fill("Launch {}", &[&e.name]),
    );
    let entry = e.clone();
    let em = emit.clone();
    launch.connect_clicked(move |_| em(Action::Launch(entry.clone())));
    launch.set_sensitive(!e.missing);
    launch.set_widget_name(LAUNCH);
    launch
}

fn inspect_button(e: &Entry, emit: &Emit) -> gtk::Button {
    let emit = emit.clone();
    if e.record.is_some() {
        let details = icon_button("go-next-symbolic", &fill("Details for {}", &[&e.name]));
        let entry = e.clone();
        details.connect_clicked(move |_| emit(Action::Details(entry.clone())));
        details.set_widget_name(DETAILS);
        details
    } else {
        let adopt = gtk::Button::with_label(&gettext("Adopt"));
        adopt.add_css_class("ox-small");
        adopt.set_valign(gtk::Align::Center);
        let description = fill("Adopt {}", &[&e.name]);
        adopt.set_tooltip_text(Some(&description));
        adopt.update_property(&[gtk::accessible::Property::Label(&description)]);
        let path = e.path.clone();
        adopt.connect_clicked(move |_| emit(Action::Adopt(vec![path.clone()])));
        adopt.set_widget_name(ADOPT);
        adopt
    }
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
    grid.set_max_columns(4);
    grid.set_min_columns(2);
    grid.update_property(&[gtk::accessible::Property::Label(&gettext("AppImages"))]);
    grid
}

fn grid_card(e: &Entry, emit: Emit) -> gtk::Widget {
    let card = vbox(12);
    card.add_css_class("ox-card");
    let top = hbox(8);
    let tile = widgets::app_tile(&e.name, e.icon.as_deref(), 40);
    top.append(&tile);
    let actions = hbox(4);
    actions.set_halign(gtk::Align::End);
    actions.set_valign(gtk::Align::Center);
    actions.set_hexpand(true);
    actions.append(&launch_button(e, &emit));
    actions.append(&inspect_button(e, &emit));
    top.append(&actions);
    card.append(&top);
    let text = vbox(2);
    text.add_css_class("ox-card-text");
    text.append(&ellipsized(&e.name, &["ox-app-name"]));
    let meta = hbox(6);
    let style = &["ox-mono-small", "ox-subtle"];
    let version = ellipsized(e.version.as_deref().unwrap_or("—"), style);
    version.set_max_width_chars(18);
    meta.append(&version);
    meta.append(&label("·", style));
    meta.append(&label(&widgets::human_size(e.size), style));
    text.append(&meta);
    card.append(&text);
    let status = widgets::status_chip(e);
    status.set_size_request(-1, 22);
    card.append(&status);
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
