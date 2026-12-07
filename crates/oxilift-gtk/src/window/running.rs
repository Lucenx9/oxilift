use std::{collections::BTreeSet, path::PathBuf, rc::Rc};

use adw::prelude::*;
use gtk::glib;
use oxilift_core::launcher::running_files;

use super::Ui;
use crate::backend::blocking;

/// Refreshes the foreground window when an AppImage it showed running exits.
pub(super) fn watch(ui: &Rc<Ui>) {
    let weak = Rc::downgrade(ui);
    glib::spawn_future_local(async move {
        loop {
            glib::timeout_future_seconds(3).await;
            let Some(ui) = weak.upgrade() else { break };
            if !ui.window.is_active() || ui.reload_in_progress.get() {
                continue;
            }
            let paths: BTreeSet<_> = ui
                .last_snapshot
                .borrow()
                .iter()
                .flat_map(|snap| &snap.entries)
                .filter(|entry| entry.running)
                .map(|entry| entry.path.clone())
                .collect();
            if paths.is_empty() {
                continue;
            }
            let generation = ui.reload_generation.get();
            let stopped = blocking(move || {
                running_files(paths.iter().map(PathBuf::as_path)).len() < paths.len()
            })
            .await;
            if stopped.is_ok_and(|stopped| stopped) && generation == ui.reload_generation.get() {
                ui.reload();
            }
        }
    });
}
