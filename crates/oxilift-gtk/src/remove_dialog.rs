//! "Remove <app>?" confirmation (`States.dc.html`, Remove & clean up).
//!
//! Lists every path that will be deleted, grouped as in the design, and puts
//! the total freed in the destructive button. User data is opt-in.

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;
use oxilift_core::library::{RemovalKind, RemovalPlan};

use crate::i18n::{fill, gettext, plural};
use crate::widgets::{self, ellipsized, hbox, label, vbox};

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
                dialog.set_response_label(REMOVE, &fill("Remove · {}", &[&total]));
            }
        }
    };
    update_label();

    let body = vbox(12);
    for group in groups(&plan.borrow()) {
        body.append(&group_row(&group, &plan, update_label.clone()));
    }
    let note = label(
        &fill(
            "Files you made with {} outside these folders are never touched.",
            &[name],
        ),
        &["ox-muted"],
    );
    note.set_wrap(true);
    body.append(&note);
    dialog.set_extra_child(Some(&body));

    let response = dialog.choose_future(Some(parent)).await;
    (response == REMOVE).then(|| plan.borrow().clone())
}

struct Group {
    kinds: &'static [RemovalKind],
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
        .filter(|i| i.kind == RemovalKind::OldVersion && i.size > 0)
        .count();
    let specs: [(&'static [RemovalKind], String); 3] = [
        (
            &[RemovalKind::AppImage, RemovalKind::Integration],
            gettext("AppImage, menu entry and icon"),
        ),
        (
            &[RemovalKind::OldVersion],
            plural("Previous version ({n})", "Previous versions ({n})", kept),
        ),
        (&[RemovalKind::UserData], gettext("Settings & cache")),
    ];
    specs
        .into_iter()
        .filter_map(|(kinds, title)| {
            let items: Vec<_> = plan
                .items
                .iter()
                .filter(|i| kinds.contains(&i.kind))
                .collect();
            (!items.is_empty()).then(|| Group {
                kinds,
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
    let check = gtk::CheckButton::new();
    let title = hbox(8);
    title.append(&gtk::Label::new(Some(&group.title)));
    title.append(&label(
        &widgets::human_size(group.size),
        &["ox-mono-small", "ox-subtle"],
    ));
    check.set_child(Some(&title));
    check.set_active(group.selected);
    check.set_sensitive(!group.required);
    check.update_property(&[gtk::accessible::Property::Label(&group.title)]);
    let kinds = group.kinds;
    let plan = plan.clone();
    check.connect_toggled(move |c| {
        let mut plan = plan.borrow_mut();
        let paths: Vec<_> = plan
            .items
            .iter()
            .filter(|i| kinds.contains(&i.kind))
            .map(|i| i.path.clone())
            .collect();
        for p in paths {
            plan.set_selected(&p, c.is_active());
        }
        drop(plan);
        on_change();
    });
    row.append(&check);
    let list = vbox(2);
    list.set_margin_start(28);
    for p in &group.paths {
        list.append(&ellipsized(p, &["ox-mono-small", "ox-subtle"]));
    }
    row.append(&list);
    row.upcast()
}
