//! Files & data: AppImage details, installed files, and removal.

use adw::prelude::*;
use gtk::glib;
use oxilift_core::integration;
use oxilift_core::library::user_data_sizes;

use super::parts::{kv_grid, mono, panel, Ctx};
use super::{fill_box, reveal, DetailsAction};
use crate::cards::{copy_value, CopyValue};
use crate::i18n::{fill, gettext};
use crate::widgets::{self, ellipsized, hbox, icon_button, label, vbox, wrapped};

pub(super) struct Tab {
    pub widget: gtk::Box,
    cards: gtk::Box,
    removal: gtk::Box,
}

impl Tab {
    pub(super) fn new() -> Self {
        let widget = vbox(14);
        let cards = vbox(14);
        let removal = vbox(0);
        widget.append(&cards);
        widget.append(&removal);
        Self {
            widget,
            cards,
            removal,
        }
    }

    pub(super) fn render(&self, ctx: &Ctx, full: bool) {
        let (file, data) = file(ctx);
        fill_user_data(ctx, data);
        fill_box(&self.cards, [file, installed_files(ctx)]);
        if full {
            fill_box(&self.removal, [remove(ctx)]);
        }
    }
}

fn file(ctx: &Ctx) -> (gtk::Widget, gtk::Label) {
    let r = &ctx.record;
    let reveal_button = icon_button("folder-open-symbolic", &gettext("Show in file manager"));
    reveal_button.set_sensitive(!ctx.entry.missing);
    let path = r.path.clone();
    let emit = ctx.emit.clone();
    reveal_button.connect_clicked(move |b| reveal(b, &path, emit.clone()));
    let (card, body) = panel(&gettext("File"), Some(&reveal_button.upcast()), false);
    let full_path = ctx.display(&r.path);
    let location = ellipsized(&full_path, &["ox-mono"]);
    location.set_ellipsize(gtk::pango::EllipsizeMode::Start);
    location.set_selectable(true);
    let path = copy_value(location.upcast(), CopyValue::Path(&r.path));

    let sha = gtk::Label::new(Some(&r.sha256));
    sha.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
    sha.set_max_width_chars(17);
    sha.add_css_class("ox-mono");
    sha.add_css_class("ox-muted");
    sha.set_xalign(0.0);
    sha.set_tooltip_text(Some(&r.sha256));
    sha.set_selectable(true);
    let data = label(&gettext("Looking…"), &["ox-muted"]);
    data.set_wrap(true);
    data.set_wrap_mode(gtk::pango::WrapMode::WordChar);
    body.append(&kv_grid(vec![
        (gettext("Location"), path),
        (
            "SHA-256".to_owned(),
            copy_value(sha.upcast(), CopyValue::Sha256(&r.sha256)),
        ),
        (gettext("App ID"), mono(&r.id)),
        (gettext("Data"), data.clone().upcast()),
    ]));
    (card.upcast(), data)
}

/// Looks up app data folders without making a removal plan.
fn fill_user_data(ctx: &Ctx, target: gtk::Label) {
    let ctx = ctx.clone();
    let paths = ctx
        .backend
        .paths
        .clone()
        .with_apps_dir(Some(ctx.backend.apps_dir()));
    let record = ctx.record.clone();
    glib::spawn_future_local(async move {
        let (text, has_paths) =
            match crate::backend::blocking(move || user_data_sizes(&paths, &record)).await {
                Ok(dirs) if dirs.is_empty() => (gettext("None found"), false),
                Ok(dirs) => (
                    dirs.iter()
                        .map(|(path, size)| {
                            fill(
                                "{} · {}",
                                &[&ctx.display(path), &widgets::human_size(*size)],
                            )
                        })
                        .collect::<Vec<_>>()
                        .join("\n"),
                    true,
                ),
                Err(e) => (format!("{e:#}"), false),
            };
        let classes: &[&str] = if has_paths {
            &["ox-muted", "ox-mono"]
        } else {
            &["ox-muted"]
        };
        target.set_css_classes(classes);
        target.set_text(&text);
        target.set_tooltip_text(Some(&text));
    });
}

fn installed_files(ctx: &Ctx) -> gtk::Widget {
    let (card, body) = panel(&gettext("Installed files"), None, true);
    body.set_spacing(4);
    let list = vbox(4);
    body.append(&list);
    fill_installed_files(ctx, &list);
    let note = label(
        &fill(
            "Everything Oxilift wrote for {}. Removing the app deletes these.",
            &[&ctx.record.name],
        ),
        &["ox-muted", "ox-label"],
    );
    note.set_wrap(true);
    note.set_margin_top(6);
    note.set_margin_bottom(8);
    body.append(&note);
    card.upcast()
}

/// Lists the app's files; the integration files are found on a worker.
fn fill_installed_files(ctx: &Ctx, list: &gtk::Box) {
    let (ctx, list) = (ctx.clone(), list.clone());
    glib::spawn_future_local(async move {
        let (paths, record) = (ctx.backend.paths.clone(), ctx.record.clone());
        let artifacts = crate::backend::blocking(move || integration::artifacts(&paths, &record))
            .await
            .unwrap_or_default();
        let mut files = vec![ctx.record.path.clone()];
        files.extend(ctx.record.versions.iter().map(|v| v.path.clone()));
        files.extend(artifacts);
        for f in files {
            let row = hbox(10);
            row.add_css_class("ox-file-row");
            let name = ellipsized(&ctx.display(&f), &["ox-mono-small"]);
            name.set_hexpand(true);
            row.append(&name);
            row.append(&label(&kind_of(&ctx, &f), &["ox-subtle", "ox-label"]));
            list.append(&row);
        }
    });
}

fn kind_of(ctx: &Ctx, path: &std::path::Path) -> String {
    let paths = &ctx.backend.paths;
    if path == ctx.record.path {
        gettext("AppImage")
    } else if ctx
        .record
        .versions
        .iter()
        .any(|version| version.path == path)
    {
        gettext("Kept version")
    } else if path.starts_with(paths.applications_dir()) {
        gettext("Menu entry")
    } else if path.starts_with(paths.hicolor_dir()) {
        gettext("Icon")
    } else if path.starts_with(&paths.bin_dir) {
        gettext("PATH link")
    } else {
        gettext("Oxilift data")
    }
}

fn remove(ctx: &Ctx) -> gtk::Widget {
    let card = hbox(12);
    card.add_css_class("ox-panel");
    card.add_css_class("ox-danger-panel");
    let text = vbox(3);
    text.set_hexpand(true);
    text.append(&wrapped(
        &fill("Remove {}", &[&ctx.record.name]),
        &["ox-section-title"],
    ));
    let note = label(
        &gettext("Moves the current AppImage to Trash. You choose which other files to delete."),
        &["ox-muted", "ox-label"],
    );
    note.set_wrap(true);
    text.append(&note);
    card.append(&text);
    let button = gtk::Button::with_label(&gettext("Remove…"));
    button.add_css_class("ox-danger-outline");
    button.set_valign(gtk::Align::Center);
    let (emit, entry) = (ctx.emit.clone(), ctx.entry.clone());
    button.connect_clicked(move |_| emit(DetailsAction::Remove(entry.clone())));
    card.append(&button);
    card.upcast()
}
