//! Overview controls and links to app settings that need attention.

use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::{Rc, Weak};

use adw::prelude::*;
use gtk::glib;
use oxilift_core::library::{AppSettings, KeptVersion};
use oxilift_core::updates::{self, Source, Support, Tag};

use super::parts::{kv_grid, mono, panel, pref_row, small_button, status_line, Ctx};
use super::{DetailsAction, DetailsPage};
use crate::cards::handler_title;
use crate::i18n::{fill, gettext, pgettext};
use crate::widgets::{hbox, icon_button, label, wrapped};

pub(super) fn integration(ctx: &Ctx) -> gtk::Widget {
    let (card, body) = panel(&gettext("Desktop integration"), None, true);
    let r = &ctx.record;
    let s = &r.settings.integration;
    let paths = &ctx.backend.paths;

    let menu = setting_switch(ctx, &gettext("App menu entry"), s.menu_entry, |s, on| {
        s.integration.menu_entry = on;
    });
    let menu_row = pref_row(&plain(&gettext("App menu entry")), None, &menu);
    menu_row.set_tooltip_text(Some(&ctx.display(&paths.desktop_file(&r.id))));
    body.append(&menu_row);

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
    let path_row = pref_row(&path_title.upcast(), None, &path);
    path_row.set_tooltip_text(Some(&ctx.display(&paths.bin_dir.join(&cmd))));
    body.append(&path_row);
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

pub(super) struct Summaries {
    pub list: gtk::ListBox,
    versions: adw::ActionRow,
    launch: adw::ActionRow,
}

impl Summaries {
    pub(super) fn new(page: &Weak<DetailsPage>) -> Self {
        let list = gtk::ListBox::new();
        list.add_css_class("boxed-list");
        list.add_css_class("ox-overview-summaries");
        list.set_selection_mode(gtk::SelectionMode::None);
        let versions = summary_row(&gettext("Versions & rollback"), page, |page| {
            page.select_tab("versions");
            page.focus();
        });
        let launch = summary_row(
            &gettext("Launch options"),
            page,
            DetailsPage::edit_launch_options,
        );
        list.append(&versions);
        list.append(&launch);
        Self {
            list,
            versions,
            launch,
        }
    }

    pub(super) fn update(&self, ctx: &Ctx) {
        let previous = restore_summary(&ctx.record.versions, &ctx.entry.kept_sizes);
        let launch = launch_summary(ctx);
        let focused = self.list.root().and_then(|root| root.focus());
        let mut focus_lost = false;
        for (row, subtitle) in [(&self.versions, &previous), (&self.launch, &launch)] {
            focus_lost |= subtitle.is_none()
                && focused
                    .as_ref()
                    .is_some_and(|widget| widget.is_ancestor(row));
            row.set_subtitle(subtitle.as_deref().unwrap_or_default());
            row.set_visible(subtitle.is_some());
        }
        self.list
            .set_visible(previous.is_some() || launch.is_some());
        if let (true, Some(page)) = (focus_lost, ctx.page.upgrade()) {
            page.focus();
        }
    }
}

fn summary_row(title: &str, page: &Weak<DetailsPage>, open: fn(&DetailsPage)) -> adw::ActionRow {
    let row = adw::ActionRow::builder()
        .title(title)
        .use_markup(false)
        .focusable(false)
        .build();
    let arrow = icon_button("go-next-symbolic", title);
    // GTK scrolls the focused button into view. Include the subtitle's height.
    arrow.set_valign(gtk::Align::Fill);
    row.add_suffix(&arrow);
    row.set_activatable_widget(Some(&arrow));
    let page = page.clone();
    arrow.connect_clicked(move |_| {
        if let Some(page) = page.upgrade() {
            open(&page);
        }
    });
    row
}

fn restore_summary(versions: &[KeptVersion], kept_sizes: &HashMap<PathBuf, u64>) -> Option<String> {
    let version = versions
        .iter()
        .filter(|version| kept_sizes.contains_key(&version.path))
        // Match the Versions tab's stable order when installs share a second.
        .min_by_key(|version| std::cmp::Reverse(version.installed_at))?;
    Some(
        match version.version.as_deref().filter(|name| !name.is_empty()) {
            Some(name) => fill("Version {} is available to restore", &[name]),
            None => gettext("A previous version is available to restore"),
        },
    )
}

fn launch_summary(ctx: &Ctx) -> Option<String> {
    let opts = &ctx.record.settings.launch;
    match (opts.args.is_empty(), opts.env.is_empty()) {
        (true, true) => None,
        (false, true) => Some(gettext("Arguments")),
        (true, false) => Some(gettext("Environment")),
        (false, false) => Some(gettext("Launch arguments & environment")),
    }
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
    set.add_css_class("ox-source-action");
    let (emit, entry) = (ctx.emit.clone(), ctx.entry.clone());
    set.connect_clicked(move |_| emit(DetailsAction::EditSource(entry.clone())));
    body.append(&set);
    card.upcast()
}

fn source_rows(support: &Support) -> Vec<(String, gtk::Widget)> {
    let text = |t: &str| -> gtk::Widget { wrapped(t, &[]).upcast() };
    match support {
        Support::Supported(Source::GithubAsset {
            owner,
            repo,
            template,
        }) => github_rows(owner, repo, &oxilift_core::updates::Tag::Latest, template),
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
        Support::Supported(Source::Codeberg {
            owner,
            repo,
            pattern,
        }) => release_rows("Codeberg", &format!("{owner}/{repo}"), pattern),
        Support::Supported(Source::GitLab { project, pattern }) => {
            release_rows("GitLab", project, pattern)
        }
        Support::Supported(Source::Https { url, .. }) => vec![
            (gettext("Provider"), text("HTTPS")),
            (gettext("URL"), mono(url.as_str())),
        ],
        Support::Supported(Source::Zsync { url }) => vec![
            (gettext("Provider"), text("zsync")),
            (gettext("URL"), mono(url)),
        ],
        Support::Unavailable => vec![(gettext("Provider"), text(&gettext("In-app updater")))],
        Support::Unknown => vec![(gettext("Provider"), text(&pgettext("provider", "Unknown")))],
    }
}

fn github_rows(owner: &str, repo: &str, tag: &Tag, pattern: &str) -> Vec<(String, gtk::Widget)> {
    let mut rows = release_rows("GitHub Releases", &format!("{owner}/{repo}"), pattern);
    let channel = match tag {
        Tag::Latest => gettext("Stable"),
        Tag::LatestPre => gettext("Pre-release"),
        Tag::LatestAll => format!("{} · {}", gettext("Stable"), gettext("Pre-release")),
        Tag::Named(t) => t.clone(),
    };
    rows.insert(1, (gettext("Channel"), wrapped(&channel, &[]).upcast()));
    rows
}

fn release_rows(provider: &str, project: &str, pattern: &str) -> Vec<(String, gtk::Widget)> {
    let row = hbox(4);
    let source = wrapped(&format!("{provider} ·"), &[]);
    source.set_valign(gtk::Align::BaselineCenter);
    let slug = mono(project);
    slug.set_valign(gtk::Align::BaselineCenter);
    row.append(&source);
    row.append(&slug);
    vec![
        (gettext("Provider"), row.upcast()),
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

#[cfg(test)]
mod tests {
    use super::*;

    #[gtk::test]
    #[ignore = "requires a GTK display"]
    fn summary_focus_target_grows_with_the_subtitle() {
        adw::init().unwrap();
        let row = summary_row("Versions", &Weak::new(), |_| {});
        let arrow = row.activatable_widget().unwrap();
        let target_height = |subtitle| {
            row.set_subtitle(subtitle);
            let (_, height, ..) = row.measure(gtk::Orientation::Vertical, 360);
            row.allocate(360, height, -1, None);
            arrow.height()
        };
        let single = target_height("Previous version");
        assert!(target_height("Previous version\navailable to restore") > single);
    }

    #[test]
    fn restore_summary_keeps_rollback_order_for_equal_install_times() {
        let versions: [KeptVersion; 2] = ["2.0", "1.0"].map(|version| {
            serde_json::from_value(serde_json::json!({
                "version": version, "path": format!("Demo-{version}.AppImage"),
                "sha256": "", "size": 1, "installed_at": 42,
            }))
            .unwrap()
        });
        let mut sizes = versions.iter().map(|v| (v.path.clone(), v.size)).collect();
        let summary = |version| Some(fill("Version {} is available to restore", &[version]));
        assert_eq!(restore_summary(&versions, &sizes), summary("2.0"));
        sizes.remove(&versions[0].path);
        assert_eq!(restore_summary(&versions, &sizes), summary("1.0"));
    }
}
