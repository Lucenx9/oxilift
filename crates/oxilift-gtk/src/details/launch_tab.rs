//! Launch options editor: arguments and environment, used by the menu
//! entry and by Launch in Oxilift.

use adw::prelude::*;
use oxilift_core::library::LaunchOptions;

use super::launch::{format_env, join_args, parse_args, parse_env};
use super::parts::{panel, Ctx};
use crate::i18n::gettext;
use crate::widgets::{hbox, label, vbox};

pub(super) fn editor(ctx: &Ctx) -> gtk::Widget {
    let (card, body) = panel(&gettext("Launch options"), None, true);
    body.set_spacing(8);
    body.add_css_class("ox-form");
    let opts = &ctx.record.settings.launch;

    let args = gtk::Entry::new();
    args.add_css_class("ox-mono");
    args.set_text(&join_args(&opts.args));
    args.set_placeholder_text(Some("--ozone-platform-hint=auto"));
    field(
        &body,
        &gettext("Arguments"),
        &args,
        &gettext("Added after the program. Quotes group words; nothing else is expanded."),
    );

    let env = gtk::TextView::new();
    env.add_css_class("ox-code-text");
    env.set_monospace(true);
    env.set_wrap_mode(gtk::WrapMode::WordChar);
    env.set_accepts_tab(false);
    env.update_property(&[gtk::accessible::Property::Label(&gettext("Environment"))]);
    // A wrapped TextView asks for its height at minimum width; a fixed-height
    // scroller keeps the form from growing with every line.
    let env_scroll = gtk::ScrolledWindow::new();
    env_scroll.add_css_class("ox-code-input");
    env_scroll.set_hscrollbar_policy(gtk::PolicyType::Never);
    env_scroll.set_min_content_height(96);
    env_scroll.set_max_content_height(200);
    env_scroll.set_propagate_natural_height(true);
    env_scroll.set_child(Some(&env));
    env.buffer().set_text(&format_env(&opts.env));
    field(
        &body,
        &gettext("Environment"),
        &env_scroll,
        &gettext("One KEY=value per line."),
    );

    let error = label("", &["ox-error-text"]);
    error.set_wrap(true);
    error.set_visible(false);
    error.set_accessible_role(gtk::AccessibleRole::Alert);
    body.append(&error);

    let buttons = hbox(8);
    buttons.set_halign(gtk::Align::End);
    let revert = gtk::Button::with_label(&gettext("Revert"));
    let save = gtk::Button::with_label(&gettext("Save"));
    save.add_css_class("suggested-action");
    buttons.append(&revert);
    buttons.append(&save);
    body.append(&buttons);

    let form = Form { args, env, error };
    let (f, original) = (form.clone(), opts.clone());
    revert.connect_clicked(move |_| f.reset(&original));
    connect_save(ctx, &save, form);
    card.upcast()
}

/// The editor's inputs and its error line.
#[derive(Clone)]
struct Form {
    args: gtk::Entry,
    env: gtk::TextView,
    error: gtk::Label,
}

impl Form {
    fn reset(&self, opts: &LaunchOptions) {
        self.args.set_text(&join_args(&opts.args));
        self.env.buffer().set_text(&format_env(&opts.env));
        self.error.set_visible(false);
    }

    /// Parsed arguments and environment, or the first problem (shown).
    fn values(&self) -> Option<LaunchOptions> {
        let buffer = self.env.buffer();
        let text = buffer.text(&buffer.start_iter(), &buffer.end_iter(), false);
        let parsed = parse_args(&self.args.text()).and_then(|args| {
            Ok(LaunchOptions {
                args,
                env: parse_env(&text)?,
            })
        });
        self.error.set_visible(parsed.is_err());
        match parsed {
            Ok(values) => Some(values),
            Err(msg) => {
                self.error.set_text(&msg);
                None
            }
        }
    }
}

/// Validates both fields; saves, or shows what is wrong.
fn connect_save(ctx: &Ctx, save: &gtk::Button, form: Form) {
    let ctx = ctx.clone();
    save.connect_clicked(move |b| {
        let Some(launch) = form.values() else {
            return;
        };
        b.set_sensitive(false);
        let (button, c) = (b.clone(), ctx.clone());
        ctx.save(
            move |s| s.launch = launch,
            false,
            move |ok| {
                button.set_sensitive(true);
                if ok {
                    c.toast(gettext("Launch options saved"));
                }
            },
        );
    });
}

fn field(body: &gtk::Box, title: &str, input: &impl IsA<gtk::Widget>, help: &str) {
    let group = vbox(4);
    group.append(&label(title, &["ox-label"]));
    input
        .as_ref()
        .update_property(&[gtk::accessible::Property::Label(title)]);
    group.append(input);
    let h = label(help, &["ox-subtle", "ox-label"]);
    h.set_wrap(true);
    group.append(&h);
    body.append(&group);
}
