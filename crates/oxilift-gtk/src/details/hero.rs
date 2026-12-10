//! Hero: 56 px icon, name, meta chips, Launch / Update / overflow menu.

use adw::prelude::*;
use gtk::{gio, glib};

use super::parts::Ctx;
use super::{copy, reveal, DetailsAction};
use crate::backend::Status;
use crate::i18n::{fill, gettext};
use crate::widgets::{self, hbox, vbox};

pub(super) const PRIMARY_ACTION: &str = "details-primary-action";

pub(super) fn hero(ctx: &Ctx, layout: &gtk::Box) -> Vec<gtk::Widget> {
    let r = &ctx.record;
    let identity = hbox(16);
    identity.set_hexpand(true);
    identity.append(&widgets::app_tile(&r.name, ctx.entry.icon.as_deref(), 56));
    let info = vbox(7);
    info.set_hexpand(true);
    info.set_valign(gtk::Align::Center);
    let name = widgets::wrapped(&r.name, &["ox-display"]);
    name.set_lines(2);
    layout
        .bind_property("orientation", &name, "wrap")
        .transform_to(|_, orientation: gtk::Orientation| {
            Some(orientation == gtk::Orientation::Horizontal)
        })
        .sync_create()
        .build();
    name.set_ellipsize(gtk::pango::EllipsizeMode::End);
    name.set_tooltip_text(Some(&r.name));
    name.set_accessible_role(gtk::AccessibleRole::Heading);
    info.append(&name);
    info.append(&metadata(ctx));
    identity.append(&info);

    let actions = hbox(8);
    actions.add_css_class("ox-hero-actions");
    actions.set_halign(gtk::Align::End);
    actions.set_valign(gtk::Align::Center);
    actions.append(&primary_button(ctx));
    if let Some(next) = &ctx.entry.update {
        let update = gtk::Button::new();
        let title = fill("Update to {}", &[next]);
        let text = widgets::ellipsized(&title, &[]);
        text.set_max_width_chars(22);
        update.set_child(Some(&text));
        update.set_tooltip_text(Some(&title));
        update.update_property(&[gtk::accessible::Property::Label(&title)]);
        update.add_css_class(if ctx.entry.missing {
            "ox-outline"
        } else {
            "suggested-action"
        });
        update.add_css_class("text-button");
        let emit = ctx.emit.clone();
        let id = ctx.record.id.clone();
        update.connect_clicked(move |_| emit(DetailsAction::Update(id.clone())));
        actions.append(&update);
    }
    actions.append(&more_menu(ctx));
    vec![identity.upcast(), actions.upcast()]
}

fn metadata(ctx: &Ctx) -> gtk::Box {
    let r = &ctx.record;
    let metadata = hbox(6);
    let mut texts: Vec<String> = Vec::new();
    texts.extend(r.version.iter().cloned());
    texts.push(r.arch.to_string());
    texts.push(widgets::human_size(ctx.entry.size));
    texts.push(match &r.compression {
        Some(c) => format!("{} · {c}", r.kind),
        None => r.kind.to_string(),
    });
    let facts = widgets::ellipsized(&texts.join("  ·  "), &["ox-label", "ox-muted"]);
    facts.set_ellipsize(gtk::pango::EllipsizeMode::End);
    metadata.append(&facts);
    metadata.append(&state_chip(ctx));
    metadata
}

/// Shows the menu status unless the AppImage is missing.
fn state_chip(ctx: &Ctx) -> gtk::Widget {
    if ctx.entry.missing {
        let chip = widgets::ellipsized(&gettext("File missing"), &["ox-meta", "missing"]);
        chip.set_tooltip_text(Some(&fill(
            "Not found at {}",
            &[&ctx.record.path.display().to_string()],
        )));
        return chip.upcast();
    }
    let in_menu = ctx.entry.status == Status::Integrated;
    let state = hbox(5);
    state.add_css_class("ox-meta");
    state.add_css_class(if in_menu { "integrated" } else { "plain" });
    if in_menu {
        let dot = hbox(0);
        dot.add_css_class("ox-dot");
        dot.add_css_class("ok");
        dot.set_valign(gtk::Align::Center);
        state.append(&dot);
    }
    state.append(&gtk::Label::new(Some(&if in_menu {
        gettext("In app menu")
    } else {
        gettext("Outside app menu")
    })));
    state.upcast()
}

fn primary_button(ctx: &Ctx) -> gtk::Widget {
    let b = gtk::Button::new();
    b.set_widget_name(PRIMARY_ACTION);
    if ctx.entry.missing {
        let title = gettext("Locate AppImage…");
        let text = widgets::ellipsized(&title, &[]);
        text.set_max_width_chars(22);
        b.set_child(Some(&text));
        b.set_tooltip_text(Some(&title));
        b.update_property(&[gtk::accessible::Property::Label(&title)]);
        b.add_css_class("suggested-action");
        let (emit, entry) = (ctx.emit.clone(), ctx.entry.clone());
        b.connect_clicked(move |_| emit(DetailsAction::Locate(entry.clone())));
        return b.upcast();
    }
    let content = hbox(7);
    content.append(&gtk::Image::from_icon_name("media-playback-start-symbolic"));
    content.append(&gtk::Label::new(Some(&gettext("Launch"))));
    b.set_child(Some(&content));
    b.add_css_class(if ctx.entry.update.is_some() {
        "ox-outline"
    } else {
        "suggested-action"
    });
    b.set_tooltip_text(Some(&fill("Launch {}", &[&ctx.record.name])));
    let (emit, entry) = (ctx.emit.clone(), ctx.entry.clone());
    b.connect_clicked(move |_| emit(DetailsAction::Launch(entry.clone())));
    b.upcast()
}

fn more_menu(ctx: &Ctx) -> gtk::Widget {
    let menu = gio::Menu::new();
    menu.append(
        Some(&gettext("Show in file manager")),
        Some("app-details.reveal"),
    );
    menu.append(Some(&gettext("Copy path")), Some("app-details.copy-path"));
    let danger = gio::Menu::new();
    danger.append(Some(&gettext("Remove…")), Some("app-details.remove"));
    menu.append_section(None, &danger);

    let button = gtk::MenuButton::new();
    button.set_icon_name("view-more-symbolic");
    button.set_menu_model(Some(&menu));
    if let Some(popover) = button.popover() {
        popover.set_halign(gtk::Align::End);
        popover.set_has_arrow(false);
        popover.set_offset(0, 4);
        popover.add_css_class("ox-more-menu");
    }
    button.add_css_class("ox-more");
    button.set_tooltip_text(Some(&gettext("More actions")));
    button.update_property(&[gtk::accessible::Property::Label(&gettext("More actions"))]);

    let group = gio::SimpleActionGroup::new();
    let path = ctx.record.path.clone();
    let w = button.downgrade();
    let emit = ctx.emit.clone();
    add_action(&group, "reveal", move || {
        if let Some(w) = w.upgrade() {
            reveal(&w, &path, emit.clone());
        }
    })
    .set_enabled(!ctx.entry.missing);
    let path = ctx.record.path.display().to_string();
    let (w, emit) = (button.downgrade(), ctx.emit.clone());
    add_action(&group, "copy-path", move || {
        if let Some(w) = w.upgrade() {
            copy(&w, &path);
            emit(DetailsAction::Toast(gettext("Path copied")));
        }
    });
    let (emit, entry) = (ctx.emit.clone(), ctx.entry.clone());
    add_action(&group, "remove", move || {
        emit(DetailsAction::Remove(entry.clone()));
    });
    button.insert_action_group("app-details", Some(&group));
    button.upcast()
}

fn add_action(
    group: &gio::SimpleActionGroup,
    name: &str,
    f: impl Fn() + 'static,
) -> gio::SimpleAction {
    let action = gio::SimpleAction::new(name, None::<&glib::VariantTy>);
    action.connect_activate(move |_, _| f());
    group.add_action(&action);
    action
}
