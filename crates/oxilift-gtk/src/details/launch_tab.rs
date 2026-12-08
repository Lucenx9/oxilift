//! Launch options editor: arguments and environment, used by the menu
//! entry and by Launch in Oxilift.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;
use oxilift_core::library::LaunchOptions;

use super::launch::{format_env, join_args, parse_args, parse_env};
use super::parts::{panel, Ctx};
use crate::i18n::gettext;
use crate::widgets::{hbox, label, vbox};

pub(super) fn editor(ctx: &Ctx) -> (gtk::Widget, Form) {
    let (card, body) = panel(&gettext("Launch options"), None, true);
    body.set_spacing(8);
    body.add_css_class("ox-form");
    let opts = &ctx.record.settings.launch;

    let args = gtk::Entry::new();
    args.add_css_class("ox-mono");
    args.add_css_class("ox-entry");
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
        &gettext("One <tt>KEY=value</tt> per line."),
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

    let form = Form {
        args,
        env,
        error,
        draft: Rc::new(Draft {
            saved: RefCell::new(format_options(opts)),
            saving: Cell::new(false),
        }),
    };
    let dirty = track_changes(&form, &revert, &save);
    let f = form.clone();
    revert.connect_clicked(move |_| {
        let saved = f.draft.saved.borrow().clone();
        f.reset(&saved);
    });
    connect_save(ctx, &save, form.clone(), dirty);
    (card.upcast(), form)
}

/// Revert and Save act only on a change; returns the check, rerun after a
/// save attempt.
fn track_changes(form: &Form, revert: &gtk::Button, save: &gtk::Button) -> Rc<dyn Fn()> {
    let draft = form.draft.clone();
    let check: Rc<dyn Fn()> = Rc::new(glib::clone!(
        #[weak(rename_to = args)]
        form.args,
        #[weak(rename_to = env)]
        form.env,
        #[weak]
        revert,
        #[weak]
        save,
        move || {
            let dirty = !draft.saving.get() && text(&args, &env) != *draft.saved.borrow();
            revert.set_sensitive(dirty);
            save.set_sensitive(dirty);
        }
    ));
    check();
    let edited = Rc::new(glib::clone!(
        #[weak(rename_to = error)]
        form.error,
        #[strong]
        check,
        move || {
            error.set_visible(false);
            check();
        }
    ));
    let on_edit = edited.clone();
    form.args.connect_changed(move |_| on_edit());
    form.env.buffer().connect_changed(move |_| edited());
    check
}

/// The editor's inputs and its error line.
#[derive(Clone)]
pub(super) struct Form {
    args: gtk::Entry,
    env: gtk::TextView,
    error: gtk::Label,
    draft: Rc<Draft>,
}

struct Draft {
    saved: RefCell<(String, String)>,
    saving: Cell<bool>,
}

impl Form {
    pub fn restore_from(&self, old: &Self) {
        self.reset(&text(&old.args, &old.env));
    }

    fn reset(&self, (args, env): &(String, String)) {
        self.args.set_text(args);
        self.env.buffer().set_text(env);
        self.error.set_visible(false);
    }

    /// Parsed arguments and environment, or the first problem (shown).
    fn values(&self, (args, env): &(String, String)) -> Option<LaunchOptions> {
        let parsed = parse_args(args).and_then(|args| {
            Ok(LaunchOptions {
                args,
                env: parse_env(env)?,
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

fn text(args: &gtk::Entry, env: &gtk::TextView) -> (String, String) {
    let buffer = env.buffer();
    let env = buffer.text(&buffer.start_iter(), &buffer.end_iter(), false);
    (args.text().into(), env.into())
}

fn format_options(options: &LaunchOptions) -> (String, String) {
    (join_args(&options.args), format_env(&options.env))
}

/// Validates both fields; saves, or shows what is wrong.
fn connect_save(ctx: &Ctx, save: &gtk::Button, form: Form, dirty: Rc<dyn Fn()>) {
    let ctx = ctx.clone();
    save.connect_clicked(move |_| {
        let submitted = text(&form.args, &form.env);
        let Some(launch) = form.values(&submitted) else {
            return;
        };
        let saved = format_options(&launch);
        form.draft.saving.set(true);
        dirty();
        let (form, dirty, c) = (form.clone(), dirty.clone(), ctx.clone());
        ctx.save(
            move |s| s.launch = launch,
            true,
            move |ok| {
                if ok {
                    if saved != submitted && text(&form.args, &form.env) == submitted {
                        form.reset(&saved);
                    }
                    *form.draft.saved.borrow_mut() = saved;
                    c.toast(gettext("Launch options saved"));
                }
                form.draft.saving.set(false);
                dirty();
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
    // Markup, so syntax can be set in monospace.
    let h = label("", &["ox-subtle", "ox-label"]);
    h.set_markup(help);
    h.set_wrap(true);
    group.append(&h);
    body.append(&group);
}
