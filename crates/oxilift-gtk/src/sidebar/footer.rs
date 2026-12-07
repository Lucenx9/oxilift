use adw::prelude::*;

use super::{nav_row, release_notes, OnAction, Page, SidebarAction};
use crate::i18n::gettext;
use crate::self_update::RESTART_ACTION;
use crate::widgets::{self, hbox, icon_button, label, vbox};

/// Storage and application actions pinned to the bottom of the sidebar.
pub(super) fn build(
    on_action: &OnAction,
    window: &adw::ApplicationWindow,
) -> (gtk::Box, gtk::Label, (gtk::Box, gtk::Box)) {
    let footer = vbox(10);
    footer.add_css_class("ox-sidebar-footer");
    footer.set_valign(gtk::Align::End);
    let storage_row = hbox(8);
    let storage_title = widgets::ellipsized(&gettext("Storage"), &["ox-label", "ox-muted"]);
    storage_title.set_ellipsize(gtk::pango::EllipsizeMode::End);
    storage_title.set_hexpand(true);
    let storage_label = label("", &["ox-mono-small", "ox-muted"]);
    storage_row.append(&storage_title);
    storage_row.append(&storage_label);
    let (trough, storage_bar) = storage_meter();
    for w in [&storage_row, &trough] {
        w.set_margin_start(16);
        w.set_margin_end(16);
        footer.append(w);
    }

    let settings = gtk::ListBox::new();
    settings.add_css_class("ox-nav");
    settings.set_selection_mode(gtk::SelectionMode::None);
    settings.set_hexpand(true);
    settings.set_valign(gtk::Align::Center);
    settings.append(&nav_row(
        "emblem-system-symbolic",
        &gettext("Settings"),
        None,
    ));
    let act = on_action.clone();
    settings.connect_row_activated(move |l, _| {
        l.unselect_all();
        act(SidebarAction::Navigate(Page::Settings));
    });
    let actions = hbox(6);
    actions.set_margin_start(8);
    actions.set_margin_end(8);
    actions.append(&settings);
    actions.append(&restart_button(window));
    footer.append(&actions);
    (footer, storage_label, storage_bar)
}

/// The restart arrow, shown only while an update is ready. Its box also
/// parents the release-notes popover, which box layout leaves unallocated.
pub(super) fn restart_button(window: &adw::ApplicationWindow) -> gtk::Box {
    let button = icon_button("view-refresh-symbolic", &gettext("Restart to update"));
    button.add_css_class("ox-restart");
    button.set_halign(gtk::Align::Center);
    button.set_size_request(40, 40);
    button.set_action_name(Some(&format!("app.{RESTART_ACTION}")));
    button.set_tooltip_text(None);
    let anchor = hbox(0);
    anchor.set_halign(gtk::Align::Center);
    anchor.append(&button);
    anchor.set_visible(false);
    if let Some(action) = window
        .application()
        .and_then(|app| app.lookup_action(RESTART_ACTION))
    {
        action
            .bind_property("enabled", &anchor, "visible")
            .sync_create()
            .build();
        release_notes::attach(&anchor, &button, &action);
    }
    anchor
}

/// Two-segment meter: current versions (copper) and kept versions (grey).
fn storage_meter() -> (gtk::Box, (gtk::Box, gtk::Box)) {
    let trough = hbox(0);
    trough.add_css_class("ox-storage");
    trough.set_overflow(gtk::Overflow::Hidden);
    let current = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    current.add_css_class("current");
    let kept = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    kept.add_css_class("kept");
    trough.append(&current);
    trough.append(&kept);
    trough.set_accessible_role(gtk::AccessibleRole::Meter);
    let description = gettext("AppImage storage on the apps volume");
    trough.set_tooltip_text(Some(&description));
    trough.update_property(&[gtk::accessible::Property::Label(&description)]);
    (trough, (current, kept))
}
