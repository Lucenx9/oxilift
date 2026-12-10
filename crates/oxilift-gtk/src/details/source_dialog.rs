use std::future::Future;
use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;
use oxilift_core::{
    library::AppRecord,
    updates::{GithubRepository, Source, UpdateError},
};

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
    dialog: adw::Dialog,
    entry: gtk::Entry,
    error: gtk::Label,
    cancel: gtk::Button,
    save: gtk::Button,
}

impl SourceEditor {
    fn new(parent: &impl IsA<gtk::Widget>, record: &AppRecord) -> Self {
        let current = record.settings.update_source.as_deref();
        let embedded = record.update_info.as_deref();
        let dialog = adw::Dialog::new();
        dialog.set_title(&gettext("Update source"));
        dialog.add_css_class("ox-dialog");
        dialog.set_follows_content_size(true);

        let entry = gtk::Entry::new();
        entry.add_css_class("ox-mono");
        entry.add_css_class("ox-entry");
        entry.set_text(current.unwrap_or(""));
        entry.set_placeholder_text(embedded);
        entry.set_activates_default(true);
        entry.update_property(&[gtk::accessible::Property::Label(&gettext("Update string"))]);
        let error = wrapped("", &["ox-error-text"]);
        error.set_max_width_chars(32);
        error.set_visible(false);
        error.set_accessible_role(gtk::AccessibleRole::Alert);

        let cancel = gtk::Button::with_label(&gettext("Cancel"));
        let save = gtk::Button::with_label(&gettext("Save"));
        save.add_css_class("suggested-action");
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
        let editor = Self {
            dialog,
            entry,
            error,
            cancel,
            save,
        };
        let width = (360.0 * text_scale(&parent.settings())).min(540.0) as i32;
        let instructions = source_dialog_body(current, embedded);
        editor
            .dialog
            .set_child(Some(&editor.layout(&instructions, width)));
        editor.dialog.set_default_widget(Some(&editor.save));
        editor
    }

    fn layout(&self, instructions: &str, width: i32) -> adw::ToolbarView {
        let instructions = wrapped(instructions, &["ox-muted"]);
        instructions.set_selectable(true);
        let messages = vbox(8);
        messages.set_margin_top(8);
        messages.set_margin_start(18);
        messages.set_margin_end(18);
        messages.set_margin_bottom(8);
        messages.append(&self.error);
        messages.append(&instructions);
        let scroll = gtk::ScrolledWindow::new();
        scroll.set_hscrollbar_policy(gtk::PolicyType::Never);
        scroll.set_propagate_natural_height(true);
        scroll.set_max_content_height(220);
        scroll.set_child(Some(&messages));
        let position = scroll.vadjustment();
        self.error.connect_visible_notify(move |error| {
            if error.is_visible() {
                position.set_value(position.lower());
            }
        });

        let header = adw::HeaderBar::new();
        header.set_tooltip_text(Some(&self.dialog.title()));
        header.set_show_start_title_buttons(false);
        header.set_show_end_title_buttons(false);
        self.entry.set_margin_top(6);
        self.entry.set_margin_start(18);
        self.entry.set_margin_end(18);
        let actions = hbox(8);
        actions.set_halign(gtk::Align::End);
        actions.set_margin_top(8);
        actions.set_margin_start(18);
        actions.set_margin_end(18);
        actions.set_margin_bottom(12);
        actions.append(&self.cancel);
        actions.append(&self.save);

        let view = adw::ToolbarView::new();
        view.set_width_request(width);
        view.add_top_bar(&header);
        view.add_top_bar(&self.entry);
        view.set_content(Some(&scroll));
        view.add_bottom_bar(&actions);
        view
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
                        let message = match e.downcast_ref::<UpdateError>() {
                            Some(UpdateError::NoAsset(repo)) => {
                                fill("Couldn’t find a unique matching AppImage in {}.", &[repo])
                            }
                            Some(error) => {
                                crate::update_center::check_message::check_error_text(error)
                            }
                            _ => crate::widgets::error_text(&e),
                        };
                        error.set_text(&fill("Couldn’t set the source: {}", &[&message]));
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
    let instructions = gettext("Paste a GitHub repository or release link to follow its latest stable AppImage. You can also enter an update string such as github|owner|repo|App-*.AppImage.");
    let more = gettext("You can also use Codeberg, GitLab, or a direct HTTPS download.");
    let examples = "codeberg|owner|repo|App-*.AppImage\ngitlab|group/project|App-*.AppImage\nhttps|https://example.org/App.AppImage\nzsync|https://example.org/App.AppImage.zsync";
    let instructions = format!("{instructions}\n\n{more}\n{examples}");
    let empty = match (embedded, current) {
        (Some(_), _) => gettext("Leave it empty to use the source inside the AppImage."),
        (None, Some(_)) => gettext("Leave it empty to remove this source."),
        (None, None) => return instructions,
    };
    format!("{instructions}\n\n{empty}")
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
            let valid = text.is_empty()
                || Source::parse(text).is_ok()
                || GithubRepository::from_url(text).is_some();
            save.set_sensitive(valid && (empty_ok || !text.is_empty()));
            error.set_visible(!valid);
            if valid {
                entry.remove_css_class("error");
            } else {
                entry.add_css_class("error");
                error.set_text(&gettext("No supported update source."));
            }
        }
    );
    update(entry);
    entry.connect_changed(update);
}
