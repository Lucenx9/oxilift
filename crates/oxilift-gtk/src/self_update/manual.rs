//! The Settings action wakes the same worker that performs scheduled checks.

use gtk::{gio, glib, prelude::*};
use tokio::sync::mpsc;

use crate::i18n::n_;

pub const ACTION: &str = "check-oxilift-update";
pub const READY: &str = n_("Restart Oxilift to use the update.");
const INITIAL: &str = n_("Downloads any available update for the next launch.");

pub struct Requests {
    action: gio::SimpleAction,
    receiver: mpsc::Receiver<()>,
}

impl Requests {
    pub fn register(app: &adw::Application) -> Self {
        let (sender, receiver) = mpsc::channel(1);
        let action = gio::SimpleAction::new_stateful(ACTION, None, &INITIAL.to_variant());
        action.connect_activate(move |action, _| {
            if sender.try_send(()).is_ok() {
                action.set_enabled(false);
            }
        });
        app.add_action(&action);
        Self { action, receiver }
    }

    pub async fn wait(&mut self, seconds: u32) -> bool {
        tokio::select! {
            biased;
            request = self.receiver.recv() => request.is_some(),
            _ = glib::timeout_future_seconds(seconds) => false,
        }
    }

    pub fn status(&self, message: &'static str, enabled: bool) {
        self.action.set_state(&message.to_variant());
        self.action.set_enabled(enabled);
    }
}
