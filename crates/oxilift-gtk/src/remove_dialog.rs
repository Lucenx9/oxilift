//! "Remove <app>?" confirmation.
//!
//! Lists paths going to Trash or being deleted, with an estimate of bytes freed.

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;
use oxilift_core::library::{LibraryError, RemovalKind, RemovalPlan};

use crate::backend::Backend;

use crate::i18n::{fill, gettext, plural};
use crate::widgets::{self, vbox, wrapped};

const REMOVE: &str = "remove";

/// Keep the same reviewed selections across the separate irreversible confirmation.
pub async fn remove(
    parent: &impl IsA<gtk::Widget>,
    backend: &Backend,
    id: &str,
    name: &str,
) -> anyhow::Result<Option<String>> {
    let plan = backend.removal_plan(id).await?;
    let Some(plan) = choose(parent, name, plan).await else {
        return Ok(None);
    };
    let message = match backend.remove(plan.clone()).await {
        Ok(freed) => removal_message(name, plan.includes_image(), freed),
        Err(error) => {
            let Some(LibraryError::TrashUnavailable { path, source }) = error.downcast_ref() else {
                return Err(error);
            };
            let body = fill(
                "Trash is unavailable for {} ({}). You can cancel and enable Trash on this volume, or permanently delete the AppImage and continue the selected cleanup. Permanent deletion cannot be undone.",
                &[&crate::paths_display(path), &source.to_string()],
            );
            if !confirm_delete(parent, name, &body).await {
                return Ok(None);
            }
            backend.remove_permanently(plan).await?;
            fill("{} deleted permanently", &[name])
        }
    };
    Ok(Some(message))
}

async fn confirm_delete(parent: &impl IsA<gtk::Widget>, name: &str, body: &str) -> bool {
    let dialog = adw::AlertDialog::new(Some(&fill("Delete {} permanently?", &[name])), Some(body));
    dialog.add_response("cancel", &gettext("Cancel"));
    dialog.add_response("delete", &gettext("Delete permanently"));
    dialog.set_response_appearance("delete", adw::ResponseAppearance::Destructive);
    dialog.set_default_response(Some("cancel"));
    dialog.set_close_response("cancel");
    dialog.choose_future(Some(parent)).await == "delete"
}

fn removal_message(name: &str, trashed: bool, freed: u64) -> String {
    let message = if trashed {
        fill("{} moved to Trash", &[name])
    } else {
        fill("{} removed from the library", &[name])
    };
    if freed == 0 {
        message
    } else {
        fill(
            "{} · {} freed by cleanup",
            &[&message, &widgets::human_size(freed)],
        )
    }
}

fn action_label(plan: &RemovalPlan) -> String {
    if plan.includes_image() {
        gettext("Move to Trash")
    } else {
        gettext("Remove from library")
    }
}

/// Asks for confirmation; returns the plan with the user's ticks, or `None`
/// when cancelled.
async fn choose(
    parent: &impl IsA<gtk::Widget>,
    name: &str,
    plan: RemovalPlan,
) -> Option<RemovalPlan> {
    let dialog = adw::AlertDialog::new(Some(&fill("Remove {}?", &[name])), None);
    dialog.add_css_class("ox-dialog");
    dialog.add_css_class("ox-removal-dialog");
    let scale = widgets::text_scale(&parent.settings());
    if scale > 2.0 {
        dialog.add_css_class("ox-compact-confirmation");
    }
    dialog.add_response("cancel", &gettext("Cancel"));
    dialog.add_response(REMOVE, &action_label(&plan));
    dialog.set_response_appearance(REMOVE, adw::ResponseAppearance::Destructive);
    dialog.set_default_response(Some("cancel"));
    dialog.set_close_response("cancel");

    let estimate = wrapped("", &["ox-muted", "ox-label", "ox-removal-estimate"]);
    estimate.set_xalign(0.5);
    let plan = Rc::new(RefCell::new(plan));
    let update_estimate = {
        let plan = plan.clone();
        let estimate = estimate.clone();
        move || {
            estimate.set_text(&fill(
                "Estimated space freed · {}",
                &[&widgets::human_size(plan.borrow().total_selected())],
            ));
        }
    };
    update_estimate();

    let rows = gtk::ListBox::new();
    rows.set_selection_mode(gtk::SelectionMode::None);
    rows.add_css_class("boxed-list");
    rows.add_css_class("ox-removal-groups");
    for group in groups(&plan.borrow()) {
        rows.append(&group_row(&group, &plan, update_estimate.clone()));
    }

    let checklist = vbox(12);
    checklist.append(&rows);
    checklist.append(&wrapped(
        &fill(
            "Files you made with {} elsewhere are never touched.",
            &[name],
        ),
        &["ox-muted", "ox-label"],
    ));
    let scroll = gtk::ScrolledWindow::new();
    scroll.set_hscrollbar_policy(gtk::PolicyType::Never);
    scroll.set_overlay_scrolling(false);
    // Leave room for the estimate, heading, and responses in short windows.
    let extra_height = f64::from((parent.as_ref().height() - 480).max(0));
    let checklist_height = (300.0 - 85.0 * (scale - 1.0) + extra_height).clamp(120.0, 300.0);
    scroll.set_max_content_height(checklist_height as i32);
    scroll.set_propagate_natural_height(true);
    scroll.set_child(Some(&checklist));
    scroll.add_tick_callback(|scroll, _| {
        let position = scroll.vadjustment();
        position.set_value(position.lower());
        gtk::glib::ControlFlow::Break
    });
    let content = vbox(12);
    content.append(&estimate);
    content.append(&scroll);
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
) -> adw::ExpanderRow {
    let size = widgets::human_size(group.size);
    let subtitle = if group.required {
        fill("Included · {}", &[&size])
    } else {
        size
    };
    let row = adw::ExpanderRow::builder()
        .title(&group.title)
        .subtitle(subtitle)
        .use_markup(false)
        .title_lines(0)
        .subtitle_lines(0)
        .build();
    let paths_label = fill("File paths for {}", &[&group.title]);
    row.set_tooltip_text(Some(&paths_label));
    row.upcast_ref::<gtk::Widget>()
        .update_property(&[gtk::accessible::Property::Description(&paths_label)]);
    let check = group_toggle(group, plan, on_change);
    row.add_prefix(&check);

    let list = vbox(6);
    list.set_margin_top(10);
    list.set_margin_bottom(10);
    list.set_margin_start(12);
    list.set_margin_end(12);
    for path in &group.paths {
        let text = wrapped(path, &["ox-mono-small", "ox-subtle"]);
        text.set_selectable(true);
        list.append(&text);
    }
    let paths = gtk::ListBoxRow::builder()
        .activatable(false)
        .selectable(false)
        .focusable(false)
        .child(&list)
        .build();
    row.add_row(&paths);
    row
}

fn group_toggle(
    group: &Group,
    plan: &Rc<RefCell<RemovalPlan>>,
    on_change: impl Fn() + 'static,
) -> gtk::CheckButton {
    let check = gtk::CheckButton::new();
    check.set_valign(gtk::Align::Center);
    check.set_active(group.selected);
    check.update_property(&[gtk::accessible::Property::Label(&group.title)]);
    if group.required {
        check.set_sensitive(false);
        return check;
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn success_names_the_image_action_and_only_reports_actual_cleanup() {
        assert_eq!(removal_message("Demo", true, 0), "Demo moved to Trash");
        assert_eq!(
            removal_message("Demo", false, 0),
            "Demo removed from the library"
        );
        let size = widgets::human_size(1024);
        assert_eq!(
            removal_message("Demo", false, 1024),
            format!("Demo removed from the library · {size} freed by cleanup")
        );
    }
}
