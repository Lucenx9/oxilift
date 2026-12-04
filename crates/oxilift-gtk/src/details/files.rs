//! File card (location, SHA-256, App ID, data) and the installed-files list.

use adw::prelude::*;
use gtk::glib;
use oxilift_core::integration;
use oxilift_core::library::RemovalKind;

use super::parts::{kv_grid, mono, panel, Ctx};
use super::{copy, reveal};
use crate::i18n::{fill, gettext};
use crate::widgets::{self, ellipsized, hbox, icon_button, label, vbox};

pub(super) fn file(ctx: &Ctx) -> gtk::Widget {
    let r = &ctx.record;
    let tools = hbox(2);
    let copy_button = icon_button("edit-copy-symbolic", &gettext("Copy path"));
    let path = r.path.display().to_string();
    copy_button.connect_clicked(move |b| copy(b, &path));
    let reveal_button = icon_button("folder-open-symbolic", &gettext("Show in file manager"));
    let path = r.path.clone();
    reveal_button.connect_clicked(move |b| reveal(b, &path));
    tools.append(&copy_button);
    tools.append(&reveal_button);
    let (card, body) = panel(&gettext("File"), Some(&tools.upcast()), false);

    let sha = gtk::Label::new(Some(&short_hash(&r.sha256)));
    sha.add_css_class("ox-mono");
    sha.add_css_class("ox-muted");
    sha.set_xalign(0.0);
    sha.set_tooltip_text(Some(&r.sha256));
    sha.set_selectable(true);
    let data = label(&gettext("Looking…"), &["ox-mono", "ox-muted"]);
    data.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
    fill_user_data(ctx, &data);
    body.append(&kv_grid(vec![
        (gettext("Location"), mono(&ctx.display(&r.path))),
        ("SHA-256".to_owned(), sha.upcast()),
        (gettext("App ID"), mono(&r.id)),
        (gettext("Data"), data.upcast()),
    ]));
    card.upcast()
}

/// `3f9c0b42…a71e0b42` with the full hash in the tooltip.
fn short_hash(sha: &str) -> String {
    match (sha.get(..8), sha.get(sha.len().saturating_sub(8)..)) {
        (Some(head), Some(tail)) if sha.len() > 16 => format!("{head}…{tail}"),
        _ => sha.to_owned(),
    }
}

/// Fills `label` with the app's data folders (from the removal plan).
fn fill_user_data(ctx: &Ctx, target: &gtk::Label) {
    let (ctx, target) = (ctx.clone(), target.clone());
    glib::spawn_future_local(async move {
        let text = match ctx.backend.removal_plan(&ctx.record.id).await {
            Ok(plan) => {
                let dirs: Vec<String> = plan
                    .items
                    .iter()
                    .filter(|i| i.kind == RemovalKind::UserData)
                    .map(|i| {
                        fill(
                            "{} · {}",
                            &[&ctx.display(&i.path), &widgets::human_size(i.size)],
                        )
                    })
                    .collect();
                if dirs.is_empty() {
                    gettext("None found")
                } else {
                    dirs.join("\n")
                }
            }
            Err(e) => format!("{e:#}"),
        };
        target.set_text(&text);
        target.set_tooltip_text(Some(&text));
    });
}

pub(super) fn installed_files(ctx: &Ctx) -> gtk::Widget {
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

#[cfg(test)]
mod tests {
    #[test]
    fn short_hash() {
        let sha = "3f9c0b42aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa71e0b42";
        assert_eq!(super::short_hash(sha), "3f9c0b42…a71e0b42");
        assert_eq!(super::short_hash("abc"), "abc");
    }
}
