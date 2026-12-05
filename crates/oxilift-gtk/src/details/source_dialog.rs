use std::future::Future;
use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;
use oxilift_core::{library::AppRecord, updates::Source};

use crate::i18n::{fill, gettext};
use crate::widgets::{hbox, text_scale, vbox, wrapped};

pub(crate) fn source_dialog<F: Future<Output = anyhow::Result<()>> + 'static>(
    parent: &impl IsA<gtk::Widget>,
    record: &AppRecord,
    on_save: impl Fn(Option<String>) -> F + 'static,
    on_saved: impl Fn() + 'static,
) {
    let editor = SourceEditor::new(parent, record);
    editor.connect_save(on_save, on_saved);
    editor.dialog.present(Some(parent));
    editor.dialog.set_focus(Some(&editor.entry));
}

struct SourceEditor {
    dialog: adw::AlertDialog,
    entry: gtk::Entry,
    error: gtk::Label,
    cancel: gtk::Button,
    save: gtk::Button,
}

impl SourceEditor {
    fn new(parent: &impl IsA<gtk::Widget>, record: &AppRecord) -> Self {
        let current = record.settings.update_source.as_deref();
        let embedded = record.update_info.as_deref();
        let dialog = adw::AlertDialog::new(Some(&gettext("Update source")), None);
        dialog.add_css_class("ox-dialog");
        dialog.set_follows_content_size(true);

        let instructions = wrapped(&source_dialog_body(current, embedded), &[]);
        let scroll = gtk::ScrolledWindow::new();
        scroll.set_hscrollbar_policy(gtk::PolicyType::Never);
        scroll.set_overlay_scrolling(false);
        scroll.set_propagate_natural_height(true);
        scroll.set_max_content_height(112);
        scroll.set_child(Some(&instructions));

        let entry = gtk::Entry::new();
        entry.add_css_class("ox-mono");
        entry.set_text(current.unwrap_or(""));
        entry.set_placeholder_text(embedded);
        entry.set_activates_default(true);
        entry.update_property(&[gtk::accessible::Property::Label(&gettext("Update string"))]);
        let error = wrapped("", &["ox-error-text"]);
        error.set_max_width_chars(32);
        error.set_visible(false);
        error.set_accessible_role(gtk::AccessibleRole::Alert);

        // The form closes after the write succeeds. Alert responses close immediately.
        let cancel = gtk::Button::with_label(&gettext("Cancel"));
        let save = gtk::Button::with_label(&gettext("Save"));
        save.add_css_class("suggested-action");
        let actions = hbox(8);
        actions.set_halign(gtk::Align::End);
        actions.append(&cancel);
        actions.append(&save);
        let body = vbox(8);
        let width = (320.0 * text_scale(&parent.settings())).min(492.0) as i32;
        body.set_width_request(width);
        body.append(&scroll);
        body.append(&entry);
        body.append(&error);
        body.append(&actions);
        dialog.set_extra_child(Some(&body));
        dialog.set_default_widget(Some(&save));
        cancel.connect_clicked(glib::clone!(
            #[weak]
            dialog,
            move |_| {
                dialog.close();
            }
        ));
        validate_source(
            &entry,
            &error,
            &save,
            embedded.is_some() || current.is_some(),
        );
        Self {
            dialog,
            entry,
            error,
            cancel,
            save,
        }
    }

    fn connect_save<F: Future<Output = anyhow::Result<()>> + 'static>(
        &self,
        on_save: impl Fn(Option<String>) -> F + 'static,
        on_saved: impl Fn() + 'static,
    ) {
        let Self {
            dialog,
            entry,
            error,
            cancel,
            save,
        } = self;
        let on_saved = Rc::new(on_saved);
        save.connect_clicked(glib::clone!(
            #[weak]
            dialog,
            #[weak]
            entry,
            #[weak]
            error,
            #[weak]
            cancel,
            move |save| {
                let text = entry.text().trim().to_owned();
                let result = on_save((!text.is_empty()).then_some(text));
                dialog.set_can_close(false);
                cancel.set_sensitive(false);
                save.set_sensitive(false);
                entry.set_editable(false);
                error.set_visible(false);
                let (save, on_saved) = (save.clone(), on_saved.clone());
                glib::spawn_future_local(async move {
                    let result = result.await;
                    dialog.set_can_close(true);
                    if let Err(e) = result {
                        tracing::warn!("could not save update source: {e:#}");
                        error.set_text(&fill(
                            "Couldn’t set the source: {}",
                            &[&e.root_cause().to_string()],
                        ));
                        error.set_visible(true);
                        entry.set_editable(true);
                        save.set_sensitive(true);
                        cancel.set_sensitive(true);
                        entry.grab_focus();
                    } else {
                        dialog.connect_closed(move |_| {
                            let on_saved = on_saved.clone();
                            glib::idle_add_local_once(move || on_saved());
                        });
                        dialog.close();
                    }
                });
            }
        ));
    }
}

/// What leaving the field empty does: use the embedded source, remove the
/// custom one, or nothing (then it isn't mentioned).
fn source_dialog_body(current: Option<&str>, embedded: Option<&str>) -> String {
    match (embedded, current) {
        (Some(_), _) => gettext("Paste an AppImage update string, for example gh-releases-zsync|owner|repo|latest|App-*x86_64.AppImage.zsync. Leave it empty to use the one inside the AppImage."),
        (None, Some(_)) => gettext("Paste an AppImage update string, for example gh-releases-zsync|owner|repo|latest|App-*x86_64.AppImage.zsync. Leave it empty to remove this source."),
        (None, None) => gettext("Paste an AppImage update string, for example gh-releases-zsync|owner|repo|latest|App-*x86_64.AppImage.zsync."),
    }
}

fn validate_source(entry: &gtk::Entry, error: &gtk::Label, save: &gtk::Button, empty_ok: bool) {
    let update = glib::clone!(
        #[weak]
        error,
        #[weak]
        save,
        move |entry: &gtk::Entry| {
            let text = entry.text();
            let text = text.trim();
            let valid = text.is_empty() || Source::parse(text).is_ok();
            save.set_sensitive(valid && (empty_ok || !text.is_empty()));
            error.set_visible(!valid);
            if valid {
                entry.remove_css_class("error");
            } else {
                entry.add_css_class("error");
                error.set_text(&gettext("Not an update source Oxilift knows, e.g. github|owner|repo|*.AppImage or zsync|https://…"));
            }
        }
    );
    update(entry);
    entry.connect_changed(update);
}
