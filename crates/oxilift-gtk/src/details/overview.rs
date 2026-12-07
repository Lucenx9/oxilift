//! Overview cards: desktop integration, launch summary, update source, remove.

use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;
use oxilift_core::library::AppSettings;
use oxilift_core::updates::{self, Source, Support, Tag};

use super::parts::{caption, kv_grid, mono, panel, pref_row, small_button, status_line, Ctx};
use super::{launch, DetailsAction};
use crate::cards::handler_title;
use crate::i18n::{fill, gettext, pgettext};
use crate::widgets::{hbox, label, vbox, wrapped};

pub(super) fn integration(ctx: &Ctx) -> gtk::Widget {
    let (card, body) = panel(
        &gettext("Desktop integration"),
        Some(&caption(&gettext("Managed by Oxilift"))),
        true,
    );
    let r = &ctx.record;
    let s = &r.settings.integration;
    let paths = &ctx.backend.paths;

    let menu = setting_switch(ctx, &gettext("App menu entry"), s.menu_entry, |s, on| {
        s.integration.menu_entry = on;
    });
    body.append(&pref_row(
        &plain(&gettext("App menu entry")),
        Some(&ctx.display(&paths.desktop_file(&r.id))),
        &menu,
    ));

    let has_icon = ctx.entry.icon.is_some();
    let icon = setting_switch(
        ctx,
        &gettext("Install icon"),
        s.icon && has_icon,
        |s, on| {
            s.integration.icon = on;
        },
    );
    icon.set_sensitive(has_icon);
    let icon_title = if has_icon {
        gettext("Icon")
    } else {
        gettext("Icon · none in this AppImage")
    };
    body.append(&pref_row(&plain(&icon_title), None, &icon));

    let (handler_title, handles) = handler_title(&r.mime_types);
    let handler = setting_switch(ctx, &handler_title, s.mime_handlers && handles, |s, on| {
        s.integration.mime_handlers = on
    });
    // The menu entry's .desktop file is what registers the handlers.
    handler.set_sensitive(handles && s.menu_entry);
    {
        let handler = handler.clone();
        menu.connect_active_notify(move |m| handler.set_sensitive(handles && m.is_active()));
    }
    body.append(&pref_row(&plain(&handler_title), None, &handler));

    let cmd = r.command_name();
    let path_title = label("", &[]);
    path_title.set_markup(&fill(
        "Add to PATH as <tt>{}</tt>",
        &[&glib::markup_escape_text(&cmd)],
    ));
    let path = setting_switch(ctx, &gettext("Add to PATH"), s.add_to_path, |s, on| {
        s.integration.add_to_path = on;
    });
    body.append(&pref_row(
        &path_title.upcast(),
        Some(&ctx.display(&paths.bin_dir.join(&cmd))),
        &path,
    ));
    card.upcast()
}

fn plain(text: &str) -> gtk::Widget {
    label(text, &[]).upcast()
}

/// Switch that saves on toggle and snaps back if saving fails.
fn setting_switch(
    ctx: &Ctx,
    name: &str,
    active: bool,
    apply: fn(&mut AppSettings, bool),
) -> gtk::Switch {
    let sw = gtk::Switch::new();
    sw.set_active(active);
    sw.update_property(&[gtk::accessible::Property::Label(name)]);
    let ctx = ctx.clone();
    // While a save runs, further toggles are ignored; the switch stays
    // sensitive so keyboard focus stays on it.
    let busy = Rc::new(std::cell::Cell::new(false));
    sw.connect_state_set(move |sw, on| {
        if busy.get() {
            return glib::Propagation::Stop;
        }
        busy.set(true);
        let (weak, busy) = (sw.downgrade(), busy.clone());
        ctx.save(
            move |s| apply(s, on),
            true,
            move |ok| {
                if let Some(sw) = weak.upgrade() {
                    sw.set_state(if ok { on } else { !on });
                    sw.set_active(sw.state());
                }
                busy.set(false);
            },
        );
        glib::Propagation::Stop
    });
    sw
}

pub(super) fn launch_summary(ctx: &Ctx) -> gtk::Widget {
    let edit = gtk::Button::with_label(&gettext("Edit"));
    edit.add_css_class("flat");
    edit.add_css_class("ox-link");
    let page = ctx.page.clone();
    edit.connect_clicked(move |_| {
        if let Some(p) = page.upgrade() {
            p.edit_launch_options();
        }
    });
    let (card, body) = panel(
        &gettext("Launch arguments & environment"),
        Some(&edit.upcast()),
        false,
    );
    body.set_spacing(10);
    let opts = &ctx.record.settings.launch;
    if opts.args.is_empty() && opts.env.is_empty() {
        body.append(&wrapped(
            &gettext("Runs with no extra arguments or environment."),
            &["ox-subtle"],
        ));
    }
    if !opts.args.is_empty() {
        let args = label(&launch::join_args(&opts.args), &["ox-code"]);
        args.set_wrap(true);
        args.set_wrap_mode(gtk::pango::WrapMode::WordChar);
        args.set_selectable(true);
        body.append(&args);
    }
    if !opts.env.is_empty() {
        let grid = gtk::Grid::new();
        grid.set_column_spacing(14);
        grid.set_row_spacing(6);
        for (i, (k, v)) in opts.env.iter().enumerate() {
            let row = i32::try_from(i).unwrap_or(i32::MAX);
            grid.attach(&wrapped(k, &["ox-mono", "ox-env-key"]), 0, row, 1, 1);
            grid.attach(&wrapped(v, &["ox-mono"]), 1, row, 1, 1);
        }
        body.append(&grid);
    }
    card.upcast()
}

pub(super) fn update_source(ctx: &Ctx) -> gtk::Widget {
    let (card, body) = panel(&gettext("Update source"), None, false);
    body.set_spacing(10);
    let support = updates::classify(&ctx.record);
    let mut rows = source_rows(&support);
    rows.push((gettext("Verification"), verification(ctx)));
    body.append(&kv_grid(rows));

    if let Some(note) = match support {
        Support::Unavailable => Some(gettext(
            "This app updates itself. Oxilift leaves it alone and won’t check for updates.",
        )),
        Support::Unknown => Some(gettext(
            "This AppImage has no update information. Set a source to get updates.",
        )),
        Support::Supported(_) => None,
    } {
        let l = label(&note, &["ox-muted"]);
        l.set_wrap(true);
        body.append(&l);
    }
    // A self-updating app ignores any source; offering one would mislead.
    if support == Support::Unavailable {
        return card.upcast();
    }
    let set = small_button(&if support == Support::Unknown {
        gettext("Set source…")
    } else {
        gettext("Change source…")
    });
    set.set_halign(gtk::Align::Start);
    let (emit, entry) = (ctx.emit.clone(), ctx.entry.clone());
    set.connect_clicked(move |_| emit(DetailsAction::EditSource(entry.clone())));
    body.append(&set);
    card.upcast()
}

fn source_rows(support: &Support) -> Vec<(String, gtk::Widget)> {
    let text = |t: &str| -> gtk::Widget { wrapped(t, &[]).upcast() };
    match support {
        Support::Supported(Source::GithubReleases {
            owner,
            repo,
            tag,
            pattern,
            zsync,
        }) => {
            let mut rows = github_rows(owner, repo, tag, pattern);
            if *zsync {
                rows.push((
                    gettext("Delta"),
                    text(&gettext("zsync (downloads only changes)")),
                ));
            }
            rows
        }
        Support::Supported(Source::GithubDirect {
            owner,
            repo,
            tag,
            pattern,
        }) => github_rows(owner, repo, tag, pattern),
        Support::Supported(Source::Zsync { url }) => vec![
            (gettext("Provider"), text("zsync")),
            (gettext("URL"), mono(url)),
        ],
        Support::Unavailable => vec![(gettext("Provider"), text(&gettext("In-app updater")))],
        Support::Unknown => vec![(gettext("Provider"), text(&pgettext("provider", "Unknown")))],
    }
}

fn github_rows(owner: &str, repo: &str, tag: &Tag, pattern: &str) -> Vec<(String, gtk::Widget)> {
    let provider = hbox(4);
    let source = wrapped("GitHub Releases ·", &[]);
    source.set_valign(gtk::Align::BaselineCenter);
    let slug = mono(&format!("{owner}/{repo}"));
    slug.set_valign(gtk::Align::BaselineCenter);
    provider.append(&source);
    provider.append(&slug);
    let channel = match tag {
        Tag::Latest => gettext("Stable"),
        Tag::LatestPre => gettext("Pre-release"),
        Tag::Named(t) => t.clone(),
    };
    vec![
        (gettext("Provider"), provider.upcast()),
        (gettext("Channel"), wrapped(&channel, &[]).upcast()),
        (gettext("Asset"), mono(pattern)),
    ]
}

fn verification(ctx: &Ctx) -> gtk::Widget {
    let b = gtk::FlowBox::new();
    b.add_css_class("ox-verification");
    b.set_selection_mode(gtk::SelectionMode::None);
    // FlowBox can consume Tab even when none of its children can take focus.
    b.set_can_focus(false);
    b.set_max_children_per_line(2);
    b.set_column_spacing(10);
    b.set_row_spacing(4);
    b.set_halign(gtk::Align::Start);
    let required = ctx.backend.config.borrow().updates.require_checksum;
    b.append(&if required {
        status_line(
            "security-medium-symbolic",
            &gettext("SHA-256 required"),
            "ox-muted",
        )
    } else {
        status_line(
            "security-medium-symbolic",
            &gettext("SHA-256 when published"),
            "ox-subtle",
        )
    });
    let sig = if ctx.record.signature.signed {
        status_line(
            "channel-secure-symbolic",
            &gettext("Signed (not verified)"),
            "ox-muted",
        )
    } else {
        status_line(
            "dialog-warning-symbolic",
            &gettext("No signature"),
            "ox-warn",
        )
    };
    b.append(&sig);
    b.upcast()
}

pub(super) fn remove(ctx: &Ctx) -> gtk::Widget {
    let card = hbox(12);
    card.add_css_class("ox-panel");
    card.add_css_class("ox-danger-panel");
    let text = vbox(3);
    text.set_hexpand(true);
    text.append(&wrapped(
        &fill("Remove {}", &[&ctx.record.name]),
        &["ox-section-title"],
    ));
    let note = label(
        &gettext("Moves the current AppImage to Trash. You choose which other files to delete."),
        &["ox-muted", "ox-label"],
    );
    note.set_wrap(true);
    text.append(&note);
    card.append(&text);
    let button = gtk::Button::with_label(&gettext("Remove…"));
    button.add_css_class("ox-danger-outline");
    button.set_valign(gtk::Align::Center);
    let (emit, entry) = (ctx.emit.clone(), ctx.entry.clone());
    button.connect_clicked(move |_| emit(DetailsAction::Remove(entry.clone())));
    card.append(&button);
    card.upcast()
}
