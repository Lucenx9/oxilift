//! "Remove <app>?" confirmation (`States.dc.html`, Remove & clean up).
//!
//! Lists paths going to Trash or being deleted. The button estimates bytes freed.

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;
use oxilift_core::library::{RemovalKind, RemovalPlan};

use crate::i18n::{fill, gettext, plural};
use crate::widgets::{self, hbox, label, vbox, wrapped};

const REMOVE: &str = "remove";

/// Asks for confirmation; returns the plan with the user's ticks, or `None`
/// when cancelled.
pub async fn choose(
    parent: &impl IsA<gtk::Widget>,
    name: &str,
    plan: RemovalPlan,
) -> Option<RemovalPlan> {
    let dialog = adw::AlertDialog::new(Some(&fill("Remove {}?", &[name])), None);
    dialog.add_css_class("ox-dialog");
    dialog.set_follows_content_size(false);
    let width = 360.0 * widgets::text_scale(&parent.settings());
    dialog.set_content_width(width.min(540.0) as i32);
    dialog.add_response("cancel", &gettext("Cancel"));
    dialog.add_response(REMOVE, "");
    dialog.set_response_appearance(REMOVE, adw::ResponseAppearance::Destructive);
    dialog.set_default_response(Some("cancel"));
    dialog.set_close_response("cancel");

    let plan = Rc::new(RefCell::new(plan));
    let update_label = {
        let dialog = dialog.downgrade();
        let plan = plan.clone();
        move || {
            let total = widgets::human_size(plan.borrow().total_selected());
            if let Some(dialog) = dialog.upgrade() {
                dialog.set_response_label(REMOVE, &fill("Remove · free {}", &[&total]));
            }
        }
    };
    update_label();

    let body = vbox(12);
    for group in groups(&plan.borrow()) {
        body.append(&group_row(&group, &plan, update_label.clone()));
    }
    let scroll = gtk::ScrolledWindow::new();
    scroll.set_hscrollbar_policy(gtk::PolicyType::Never);
    scroll.set_overlay_scrolling(false);
    scroll.set_max_content_height(300);
    scroll.set_propagate_natural_height(true);
    scroll.set_child(Some(&body));

    let content = vbox(12);
    content.append(&scroll);
    content.append(&wrapped(
        &fill(
            "Files you made with {} elsewhere are never touched.",
            &[name],
        ),
        &["ox-muted"],
    ));
    dialog.set_extra_child(Some(&content));

    let response = dialog.choose_future(Some(parent)).await;
    (response == REMOVE).then(|| plan.borrow().clone())
}

struct Group {
    kind: RemovalKind,
    title: String,
    required: bool,
    selected: bool,
    size: u64,
    paths: Vec<String>,
}

fn groups(plan: &RemovalPlan) -> Vec<Group> {
    let kept = plan
        .items
        .iter()
        .filter(|i| i.kind == RemovalKind::OldVersion && !i.folder)
        .count();
    let specs = [
        (RemovalKind::AppImage, gettext("Move AppImage to Trash")),
        (
            RemovalKind::Integration,
            gettext("Remove desktop integration"),
        ),
        (
            RemovalKind::OldVersion,
            plural(
                "Delete previous version ({n})",
                "Delete previous versions ({n})",
                kept,
            ),
        ),
        (
            RemovalKind::UserData,
            gettext("Delete app data, settings and cache"),
        ),
    ];
    specs
        .into_iter()
        .filter_map(|(kind, title)| {
            let items: Vec<_> = plan.items.iter().filter(|i| i.kind == kind).collect();
            (!items.is_empty()).then(|| Group {
                kind,
                title,
                required: items.iter().all(|i| i.required),
                selected: items.iter().all(|i| i.selected || i.required),
                size: items.iter().map(|i| i.size).sum(),
                paths: items
                    .iter()
                    .map(|i| crate::paths_display(&i.path))
                    .collect(),
            })
        })
        .collect()
}

fn group_row(
    group: &Group,
    plan: &Rc<RefCell<RemovalPlan>>,
    on_change: impl Fn() + 'static,
) -> gtk::Widget {
    let row = vbox(4);
    let title = hbox(8);
    let name = wrapped(&group.title, &[]);
    name.set_hexpand(true);
    title.append(&name);
    let amount = label(
        &widgets::human_size(group.size),
        &["ox-mono-small", "ox-subtle"],
    );
    if group.required {
        let included = vbox(2);
        let tag = label(&gettext("Included"), &["ox-subtle"]);
        // Right-aligned, like the amount column in the optional rows.
        tag.set_xalign(1.0);
        amount.set_xalign(1.0);
        included.append(&tag);
        included.append(&amount);
        title.append(&included);
        row.append(&title);
    } else {
        title.append(&amount);
        row.append(&group_toggle(group, plan, on_change, &title));
    }

    let disclosure = gtk::Expander::new(Some(&gettext("File paths")));
    disclosure.update_property(&[gtk::accessible::Property::Label(&fill(
        "File paths for {}",
        &[&group.title],
    ))]);
    disclosure.set_margin_start(10);
    let list = vbox(4);
    list.set_margin_top(5);
    for path in &group.paths {
        let text = wrapped(path, &["ox-mono-small", "ox-subtle"]);
        text.set_selectable(true);
        list.append(&text);
    }
    disclosure.set_child(Some(&list));
    row.append(&disclosure);
    row.upcast()
}

fn group_toggle(
    group: &Group,
    plan: &Rc<RefCell<RemovalPlan>>,
    on_change: impl Fn() + 'static,
    title: &gtk::Box,
) -> gtk::CheckButton {
    let check = gtk::CheckButton::new();
    check.set_child(Some(title));
    check.set_active(group.selected);
    check.update_property(&[gtk::accessible::Property::Label(&group.title)]);
    let kind = group.kind;
    let plan = plan.clone();
    check.connect_toggled(move |c| {
        let mut plan = plan.borrow_mut();
        let paths: Vec<_> = plan
            .items
            .iter()
            .filter(|i| i.kind == kind)
            .map(|i| i.path.clone())
            .collect();
        for p in paths {
            plan.set_selected(&p, c.is_active());
        }
        drop(plan);
        on_change();
    });
    check
}
