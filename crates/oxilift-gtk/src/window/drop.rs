//! Drop anywhere in the window to open AppImages.
use std::path::PathBuf;

use adw::prelude::*;
use gtk::{gdk, gio, glib};
use oxilift_core::config::NewAppBehavior;

use super::Ui;
use crate::i18n::{gettext, plural};
use crate::widgets::{self, label, vbox};

impl Ui {
    /// Drop anywhere: full-content drop zone with file name and size.
    pub(super) fn install_drop(&self, overlay: &gtk::Overlay, weak: std::rc::Weak<Ui>) {
        let zone = vbox(10);
        zone.add_css_class("ox-dropzone");
        zone.add_css_class("ox-fade");
        zone.set_can_target(false);
        zone.set_opacity(0.0);
        zone.set_visible(false);
        let (prompt, title, file) = drop_prompt();
        zone.append(&prompt);
        overlay.add_overlay(&zone);

        let target = gtk::DropTarget::new(gdk::FileList::static_type(), gdk::DragAction::COPY);
        target.set_preload(true);
        let show = {
            let zone = zone.clone();
            // Changing the language replaces the page under the overlay.
            let overlay = overlay.downgrade();
            move |visible: bool| {
                zone.set_visible(visible);
                zone.set_opacity(if visible { 1.0 } else { 0.0 });
                if let Some(page) = overlay.upgrade().and_then(|o| o.child()) {
                    if visible {
                        page.add_css_class("ox-drop-active");
                    } else {
                        page.remove_css_class("ox-drop-active");
                    }
                }
            }
        };
        {
            let (show, title, weak) = (show.clone(), title.clone(), weak.clone());
            target.connect_enter(move |_, _, _| {
                // Name what the drop will do: Settings → New AppImages decides.
                if let Some(ui) = weak.upgrade() {
                    title.set_label(&drop_title(ui.backend.config.borrow().integration.on_new));
                }
                show(true);
                gdk::DragAction::COPY
            });
        }
        {
            let file = file.clone();
            target.connect_value_notify(move |t| describe_drop(&file, t.value().as_ref()));
        }
        {
            let show = show.clone();
            target.connect_leave(move |_| show(false));
        }
        target.connect_drop(move |_, value, _, _| {
            show(false);
            let Ok(files) = value.get::<gdk::FileList>() else {
                return false;
            };
            weak.upgrade().is_some_and(|ui| ui.open(&files.files()))
        });
        self.window.add_controller(target);
    }
}

fn drop_prompt() -> (gtk::Box, gtk::Label, gtk::Label) {
    let prompt = vbox(8);
    prompt.add_css_class("ox-dropzone-prompt");
    prompt.set_halign(gtk::Align::Center);
    prompt.set_valign(gtk::Align::Center);
    prompt.set_vexpand(true);

    let icon = gtk::Image::from_icon_name("document-send-symbolic");
    icon.set_pixel_size(40);
    icon.add_css_class("accent");
    prompt.append(&icon);

    let title = widgets::wrapped("", &["ox-title"]);
    title.set_xalign(0.5);
    title.set_justify(gtk::Justification::Center);
    prompt.append(&title);

    let file = label("", &["ox-dropzone-file"]);
    file.set_xalign(0.5);
    file.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
    file.set_max_width_chars(40);
    file.set_visible(false);
    file.connect_label_notify(|file| file.set_visible(!file.text().is_empty()));
    prompt.append(&file);
    (prompt, title, file)
}

fn drop_title(on_new: NewAppBehavior) -> String {
    match on_new {
        NewAppBehavior::Ask => gettext("Drop to review"),
        NewAppBehavior::Integrate => gettext("Drop to install"),
        NewAppBehavior::RunOnce => gettext("Drop to run once"),
    }
}

/// Shows what is being dragged; one file's size follows without blocking
/// the UI on a slow mount.
fn describe_drop(label: &gtk::Label, value: Option<&glib::Value>) {
    let files: Vec<PathBuf> = value
        .and_then(|v| v.get::<gdk::FileList>().ok())
        .map(|l| l.files().iter().filter_map(|f| f.path()).collect())
        .unwrap_or_default();
    let [one] = files.as_slice() else {
        label.set_text(&match files.len() {
            0 => String::new(),
            n => plural("{n} file", "{n} files", n),
        });
        return;
    };
    let name = one
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    label.set_text(&name);
    let label = label.clone();
    gio::File::for_path(one).query_info_async(
        gio::FILE_ATTRIBUTE_STANDARD_SIZE,
        gio::FileQueryInfoFlags::NONE,
        glib::Priority::DEFAULT,
        gio::Cancellable::NONE,
        move |info| {
            if let (Ok(info), true) = (info, label.text() == name) {
                let size = widgets::human_size(u64::try_from(info.size()).unwrap_or(0));
                label.set_text(&format!("{name} · {size}"));
            }
        },
    );
}
