use adw::prelude::*;
use gtk::glib;
use oxilift_core::config::CheckInterval;

use super::{SettingsAction, C};
use crate::backend::blocking;
use crate::background_timer::BackgroundTimer;
use crate::i18n::{fill, gettext};
use crate::settings_page::controls::Row;

pub(super) fn row(ctx: &C, frequency: &gtk::DropDown) -> (String, gtk::Box) {
    let title = gettext("Check while Oxilift is closed");
    let help = gettext("Use a systemd user timer to check at the selected interval");
    let control = gtk::Switch::new();
    control.set_sensitive(false);
    let (row, label) = Row::described(&title, &help).build(&control);
    let Some(executable) = BackgroundTimer::launcher() else {
        if let Some(label) = label {
            label.set_text(&gettext("Requires a native installation"));
        }
        return (title, row);
    };
    let (ctx, frequency) = (ctx.clone(), frequency.clone());
    let paths = ctx.backend.paths.clone();
    frequency.set_sensitive(false);
    glib::spawn_future_local(async move {
        match blocking(move || BackgroundTimer::new(paths, executable)).await {
            Ok(Ok(timer)) => connect(&ctx, &control, &frequency, timer),
            _ => {
                if let Some(label) = label {
                    label.set_text(&gettext("The systemd user manager is unavailable"));
                }
            }
        }
        frequency.set_sensitive(true);
    });
    (title, row)
}

fn connect(ctx: &C, control: &gtk::Switch, frequency: &gtk::DropDown, timer: BackgroundTimer) {
    control.set_active(timer.configured());
    control.set_sensitive(true);
    control.connect_active_notify({
        let (ctx, frequency, timer) = (ctx.clone(), frequency.downgrade(), timer.clone());
        move |control| {
            if let Some(frequency) = frequency.upgrade().filter(|_| control.is_sensitive()) {
                apply(&ctx, control, &frequency, timer.clone());
            }
        }
    });
    frequency.connect_selected_notify({
        let (ctx, control, timer) = (ctx.clone(), control.downgrade(), timer.clone());
        move |frequency| {
            if let Some(control) = control
                .upgrade()
                .filter(|s| s.is_sensitive() && s.is_active())
            {
                apply(&ctx, &control, frequency, timer.clone());
            }
        }
    });
}

fn apply(ctx: &C, control: &gtk::Switch, frequency: &gtk::DropDown, timer: BackgroundTimer) {
    let enable = control.is_active();
    let interval = ctx.cfg().updates.check;
    control.set_sensitive(false);
    frequency.set_sensitive(false);
    let (ctx, control, frequency) = (ctx.clone(), control.clone(), frequency.clone());
    glib::spawn_future_local(async move {
        let result = blocking(move || configure(timer, interval, enable)).await;
        match result {
            Ok((configured, result)) => {
                control.set_active(configured);
                if let Err(error) = result {
                    (ctx.emit)(SettingsAction::Toast(fill(
                        "Couldn’t change background update checks: {}",
                        &[&error.to_string()],
                    )));
                }
            }
            Err(error) => {
                control.set_active(!enable);
                (ctx.emit)(SettingsAction::Toast(error.to_string()));
            }
        }
        control.set_sensitive(true);
        frequency.set_sensitive(true);
    });
}

fn configure(
    timer: BackgroundTimer,
    interval: CheckInterval,
    enable: bool,
) -> (bool, anyhow::Result<()>) {
    let was_configured = timer.configured();
    let result = if enable {
        timer.configure(interval)
    } else {
        timer.remove()
    };
    if result.is_err() && !was_configured {
        if let Err(error) = timer.undo_setup() {
            tracing::warn!(%error, "could not undo background timer setup");
        }
    }
    (timer.configured(), result)
}
