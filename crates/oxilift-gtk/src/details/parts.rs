//! Shared pieces for the details cards: the per-render context and the
//! card/row/key-value building blocks.

use std::rc::Weak;

use gtk::glib;
use oxilift_core::library::{AppRecord, AppSettings};

pub(super) use crate::cards::{caption, kv_grid, mono, panel, pref_row, small_button, status_line};

use super::{DetailsAction, DetailsPage, Emit};
use crate::backend::{Backend, Entry};
use crate::i18n::fill;

/// Everything a card needs: the app, the backend and the way back out.
#[derive(Clone)]
pub(super) struct Ctx {
    pub backend: std::rc::Rc<Backend>,
    pub entry: Entry,
    pub record: AppRecord,
    pub emit: Emit,
    pub page: Weak<DetailsPage>,
}

impl Ctx {
    pub fn toast(&self, text: String) {
        (self.emit)(DetailsAction::Toast(text));
    }

    pub fn fail(&self, what: &str, e: &anyhow::Error) {
        self.toast(fill("{}: {}", &[what, &crate::widgets::error_text(e)]));
    }

    pub fn display(&self, path: &std::path::Path) -> String {
        self.backend.display(path)
    }

    /// Saves a settings change and reports through `done(ok)`. `quiet` keeps
    /// the page as it is (the control already shows the new state);
    /// otherwise the page re-renders when the library reloads.
    pub fn save(
        &self,
        change: impl FnOnce(&mut AppSettings) + Send + 'static,
        quiet: bool,
        done: impl FnOnce(bool) + 'static,
    ) {
        let ctx = self.clone();
        glib::spawn_future_local(async move {
            match ctx.backend.update_settings(&ctx.record.id, change).await {
                Ok(record) => {
                    if let (true, Some(page)) = (quiet, ctx.page.upgrade()) {
                        page.remember(record);
                    }
                    done(true);
                    (ctx.emit)(DetailsAction::Changed(ctx.record.id));
                }
                Err(e) => {
                    done(false);
                    ctx.fail(&crate::i18n::gettext("Couldn’t save the change"), &e);
                }
            }
        });
    }
}
