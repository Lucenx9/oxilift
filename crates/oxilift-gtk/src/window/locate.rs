use std::rc::Rc;

use adw::prelude::*;
use gtk::{gio, glib};
use oxilift_core::library::{AppRecord, LibraryError};

use super::Ui;
use crate::backend::Entry;
use crate::i18n::{fill, gettext};
use crate::widgets;

impl Ui {
    pub(super) fn locate_appimage(self: &Rc<Self>, entry: Entry) {
        let Some(record) = entry.record else {
            return;
        };
        if self.locating_appimage.replace(true) {
            return;
        }
        let ui = self.clone();
        glib::spawn_future_local(async move {
            let dialog = gtk::FileDialog::builder()
                .title(fill("Locate AppImage for {}", &[&record.name]))
                .modal(true)
                .build();
            match dialog.open_future(Some(&ui.window)).await {
                Ok(file) => ui.reconnect_appimage(record, &file).await,
                Err(error) if widgets::dialog_cancelled(&error) => {}
                Err(error) => ui.toast(&fill(
                    "Couldn’t open the file chooser: {}",
                    &[error.message()],
                )),
            }
            ui.locating_appimage.set(false);
        });
    }

    async fn reconnect_appimage(self: &Rc<Self>, record: AppRecord, file: &gio::File) {
        let Some(path) = file.path() else {
            self.toast(&gettext("Choose an AppImage stored on this device."));
            return;
        };
        let name = record.name.clone();
        let id = record.id.clone();
        let progress = adw::Toast::new(&gettext("Checking AppImage…"));
        progress.set_use_markup(false);
        progress.set_timeout(0);
        self.toasts.add_toast(progress.clone());
        let result = self.backend.locate_appimage(record, path).await;
        progress.dismiss();
        match result {
            Ok(()) => {
                self.toast(&fill("Reconnected {}.", &[&name]));
                self.reload_changed(&id);
            }
            Err(error) => {
                self.toast(&locate_error(&error));
                if matches!(
                    error.downcast_ref::<LibraryError>(),
                    Some(
                        LibraryError::Changed(_)
                            | LibraryError::ImagePresent
                            | LibraryError::NotFound(_)
                    )
                ) {
                    self.reload();
                }
            }
        }
    }
}

fn locate_error(error: &anyhow::Error) -> String {
    match error.downcast_ref::<LibraryError>() {
        Some(LibraryError::ImageMismatch) => {
            gettext("This file is different. Choose the original AppImage.")
        }
        Some(LibraryError::ImagePresent) => {
            gettext("The AppImage is already at its recorded location.")
        }
        Some(LibraryError::ImageManaged) => {
            gettext("Oxilift already manages this file. Choose the original AppImage.")
        }
        _ => fill(
            "Couldn’t reconnect the AppImage: {}",
            &[&widgets::error_text(error)],
        ),
    }
}
