use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use adw::prelude::*;
use gtk::{gdk, gio, glib};

use crate::i18n::{fill, gettext};
use crate::widgets::{label, vbox, wrapped};

const OPEN_DELAY: Duration = Duration::from_millis(350);
const CLOSE_DELAY: Duration = Duration::from_millis(220);

pub(super) fn attach(anchor: &gtk::Box, button: &gtk::Button, action: &gio::Action) {
    let popover = gtk::Popover::builder()
        .position(gtk::PositionType::Top)
        .autohide(false)
        .build();
    let content = vbox(8);
    // A fixed width keeps the panel from resizing under the pointer.
    content.set_width_request(320);
    let heading = label("", &["heading"]);
    content.append(&heading);
    let notes = wrapped("", &[]);
    notes.set_margin_end(10); // room for the overlay scrollbar
    let scroll = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .max_content_height(244)
        .propagate_natural_height(true)
        .child(&notes)
        .build();
    scroll.set_focusable(false);
    scroll.set_visible(false);
    popover.connect_show(glib::clone!(
        #[weak]
        scroll,
        move |_| scroll.vadjustment().set_value(0.0)
    ));
    content.append(&scroll);
    content.append(&label(
        &gettext("Restart to update"),
        &["ox-label", "ox-muted"],
    ));
    popover.set_child(Some(&content));
    popover.set_parent(anchor);

    let sync = glib::clone!(
        #[weak]
        heading,
        #[weak]
        notes,
        #[weak]
        scroll,
        #[weak]
        button,
        move |action: &gio::Action| {
            let Some((version, body)) = action
                .state()
                .and_then(|state| state.get::<(String, String)>())
            else {
                return;
            };
            let title = fill("Oxilift {} is ready", &[&version]);
            heading.set_text(&title);
            notes.set_text(&body);
            scroll.set_visible(!body.is_empty());
            button.update_property(&[gtk::accessible::Property::Description(&title)]);
        }
    );
    sync(action);
    let handler = Cell::new(Some(action.connect_state_notify(sync)));
    let action = action.downgrade();
    anchor.connect_destroy(move |_| {
        if let (Some(action), Some(handler)) = (action.upgrade(), handler.take()) {
            action.disconnect(handler);
        }
    });
    connect_preview(anchor, button, &popover, &scroll);
}

fn connect_preview(
    anchor: &gtk::Box,
    button: &gtk::Button,
    popover: &gtk::Popover,
    scroll: &gtk::ScrolledWindow,
) {
    let trigger = gtk::EventControllerMotion::new();
    let surface = gtk::EventControllerMotion::new();
    let dismissed = connect_keys(anchor, button, popover, scroll);
    let preview = Hover {
        trigger: trigger.downgrade(),
        surface: surface.downgrade(),
        popover: popover.downgrade(),
        button: button.downgrade(),
        dismissed,
        pending: Rc::new(Cell::new(None)),
    };
    trigger.connect_enter({
        let preview = preview.clone();
        move |_, _, _| {
            preview.dismissed.set(false);
            preview.update_after(OPEN_DELAY);
        }
    });
    for controller in [&trigger, &surface] {
        let preview = preview.clone();
        controller.connect_leave(move |_| preview.update_after(CLOSE_DELAY));
    }
    button.add_controller(trigger);
    popover.add_controller(surface);
    button.connect_has_focus_notify(move |_| {
        preview.dismissed.set(false);
        preview.update_after(CLOSE_DELAY);
    });
}

fn connect_keys(
    anchor: &gtk::Box,
    button: &gtk::Button,
    popover: &gtk::Popover,
    scroll: &gtk::ScrolledWindow,
) -> Rc<Cell<bool>> {
    let dismissed = Rc::new(Cell::new(false));
    let keys = gtk::EventControllerKey::new();
    keys.set_propagation_phase(gtk::PropagationPhase::Capture);
    keys.connect_key_pressed(glib::clone!(
        #[weak]
        popover,
        #[weak]
        scroll,
        #[weak]
        button,
        #[strong]
        dismissed,
        #[upgrade_or]
        glib::Propagation::Proceed,
        move |_, key, _, _| {
            if !popover.is_visible() {
                return glib::Propagation::Proceed;
            }
            if key == gdk::Key::Escape {
                dismissed.set(true);
                popover.popdown();
                return glib::Propagation::Stop;
            }
            if !button.has_focus() {
                return glib::Propagation::Proceed;
            }
            match key {
                gdk::Key::Tab | gdk::Key::ISO_Left_Tab => {
                    popover.popdown();
                    glib::Propagation::Proceed
                }
                _ => scroll_notes(&scroll, key),
            }
        }
    ));
    anchor.connect_map(glib::clone!(
        #[strong]
        keys,
        move |anchor| {
            if let Some(window) = anchor.root().and_downcast::<gtk::Window>() {
                window.add_controller(keys.clone());
            }
        }
    ));
    anchor.connect_unmap(glib::clone!(
        #[weak]
        popover,
        move |_| {
            if let Some(window) = keys.widget() {
                window.remove_controller(&keys);
            }
            popover.popdown();
        }
    ));
    dismissed
}

fn scroll_notes(scroll: &gtk::ScrolledWindow, key: gdk::Key) -> glib::Propagation {
    let adjustment = scroll.vadjustment();
    if !scroll.is_visible() || adjustment.upper() - adjustment.lower() <= adjustment.page_size() {
        return glib::Propagation::Proceed;
    }
    // Keep key repeat at the ends of long notes from moving focus and closing the preview.
    let value = match key {
        gdk::Key::Up => adjustment.value() - adjustment.step_increment(),
        gdk::Key::Down => adjustment.value() + adjustment.step_increment(),
        gdk::Key::Page_Up => adjustment.value() - adjustment.page_increment(),
        gdk::Key::Page_Down => adjustment.value() + adjustment.page_increment(),
        gdk::Key::Home => adjustment.lower(),
        gdk::Key::End => adjustment.upper(),
        _ => return glib::Propagation::Proceed,
    };
    adjustment.set_value(value);
    glib::Propagation::Stop
}

#[derive(Clone)]
struct Hover {
    trigger: glib::WeakRef<gtk::EventControllerMotion>,
    surface: glib::WeakRef<gtk::EventControllerMotion>,
    popover: glib::WeakRef<gtk::Popover>,
    button: glib::WeakRef<gtk::Button>,
    dismissed: Rc<Cell<bool>>,
    pending: Rc<Cell<Option<glib::SourceId>>>,
}

impl Hover {
    fn update_after(&self, delay: Duration) {
        if let Some(pending) = self.pending.take() {
            pending.remove();
        }
        let hover = self.clone();
        let pending = glib::timeout_add_local_once(delay, move || {
            hover.pending.take();
            hover.update();
        });
        self.pending.set(Some(pending));
    }

    fn update(&self) {
        if self.dismissed.get() {
            return;
        }
        let (Some(popover), Some(button)) = (self.popover.upgrade(), self.button.upgrade()) else {
            return;
        };
        let pointer_inside = [&self.trigger, &self.surface]
            .iter()
            .any(|controller| controller.upgrade().is_some_and(|c| c.contains_pointer()));
        let wanted = pointer_inside || button.has_visible_focus();
        if wanted && button.is_mapped() {
            popover.popup();
        } else if popover.is_mapped() && pointer_over_popover(&popover) {
            // A crossing can clear the motion controller while the pointer is
            // still on the popup. Recheck until motion resumes or it leaves.
            self.update_after(CLOSE_DELAY);
        } else {
            popover.popdown();
        }
    }
}

fn pointer_over_popover(popover: &gtk::Popover) -> bool {
    let Some(surface) = popover.surface() else {
        return false;
    };
    surface
        .display()
        .default_seat()
        .and_then(|seat| seat.pointer())
        .is_some_and(|pointer| pointer.surface_at_position().0.as_ref() == Some(&surface))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[gtk::test]
    #[ignore = "requires a GTK display"]
    fn arrows_only_scroll_overflowing_release_notes() {
        let scroll = gtk::ScrolledWindow::new();
        let adjustment = scroll.vadjustment();
        adjustment.configure(0.0, 0.0, 100.0, 10.0, 50.0, 100.0);
        assert_eq!(
            scroll_notes(&scroll, gdk::Key::Down),
            glib::Propagation::Proceed
        );
        adjustment.set_upper(300.0);
        assert_eq!(
            scroll_notes(&scroll, gdk::Key::Down),
            glib::Propagation::Stop
        );
        assert_eq!(adjustment.value(), 10.0);
        scroll.set_visible(false);
        assert_eq!(
            scroll_notes(&scroll, gdk::Key::Down),
            glib::Propagation::Proceed
        );
    }
}
