//! Settings sections. Each change is written to the config at
//! once and reported to the window, which applies it.

use std::path::PathBuf;
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gio, glib};
use oxilift_core::config::{
    Accent, CheckInterval, Config, Density, NewAppBehavior, Theme, UpdatePolicy,
};

use super::controls::{choice, segmented, stepper, swatches, switch, theme_cards, Row};
use super::{Emit, Group, Section, SettingsAction};
use crate::backend::Backend;
use crate::i18n::{fill, gettext};
use crate::widgets::{hbox, icon_button, label};

mod background;

pub(super) struct Ctx {
    pub backend: Rc<Backend>,
    pub emit: Emit,
}

impl Ctx {
    /// Changes the config, saves it and tells the window what to apply.
    fn change(&self, f: impl FnOnce(&mut Config), then: SettingsAction) {
        f(&mut self.backend.config.borrow_mut());
        self.backend.save_config();
        (self.emit)(then);
    }

    fn cfg(&self) -> std::cell::Ref<'_, Config> {
        self.backend.config.borrow()
    }
}

/// A shared context, cloned into each control's handler.
type C = Rc<Ctx>;

fn button(text: &str) -> gtk::Button {
    let b = gtk::Button::with_label(text);
    b.add_css_class("ox-select");
    b
}

fn window_of(w: &impl IsA<gtk::Widget>) -> Option<gtk::Window> {
    w.as_ref().root().and_downcast::<gtk::Window>()
}

/// Storage. Also returns the versions row's description, which shows the
/// space kept versions use.
pub(super) fn storage(ctx: &C) -> (Section, gtk::Label) {
    let mut s = Section::new("storage", &gettext("Storage"), "drive-harddisk-symbolic");
    s.add(apps_folder(ctx));
    let c = ctx.clone();
    // At least one: an update keeps the version it replaces, for a launch
    // already under way (D37).
    let keep = stepper(ctx.cfg().storage.keep_versions.max(1), 1..=10, move |n| {
        c.change(|cfg| cfg.storage.keep_versions = n, SettingsAction::Updates);
    });
    let title = gettext("Previous versions to keep");
    let (row, desc) = Row::described(&title, &gettext("For rollback")).build(&keep);
    s.push(&title, row);
    let c = ctx.clone();
    let data = switch(ctx.cfg().storage.remove_app_data, move |on| {
        c.change(
            |cfg| cfg.storage.remove_app_data = on,
            SettingsAction::Saved,
        );
    });
    let title = gettext("Remove an app’s data when uninstalling");
    let desc_text = gettext("Pre-ticks its data folders in the Remove dialog");
    s.push(&title, Row::described(&title, &desc_text).build(&data).0);
    (s, desc.unwrap_or_else(|| label("", &[])))
}

fn apps_folder(ctx: &C) -> (String, gtk::Box) {
    let title = gettext("Default folder");
    let change = button(&gettext("Change…"));
    let shown = ctx.backend.display(&ctx.backend.apps_dir());
    let (row, desc) = Row {
        title: &title,
        description: Some(&shown),
        mono: true,
    }
    .build(&change);
    let (c, desc) = (ctx.clone(), desc.map(|d| d.downgrade()));
    change.connect_clicked(move |b| {
        let dialog = gtk::FileDialog::builder()
            .title(gettext("Folder for new apps"))
            .modal(true)
            .initial_folder(&gio::File::for_path(c.backend.apps_dir()))
            .build();
        let (c, desc) = (c.clone(), desc.clone());
        dialog.select_folder(window_of(b).as_ref(), gio::Cancellable::NONE, move |r| {
            let Some(dir) = r.ok().and_then(|f| f.path()) else {
                return;
            };
            glib::spawn_future_local(async move {
                match c.backend.set_apps_dir(Some(dir.clone())).await {
                    Ok(()) => {
                        if let Some(d) = desc.as_ref().and_then(|d| d.upgrade()) {
                            d.set_text(&c.backend.display(&dir));
                        }
                        (c.emit)(SettingsAction::Reload);
                    }
                    Err(e) => (c.emit)(SettingsAction::Toast(crate::widgets::error_text(&e))),
                }
            });
        });
    });
    (title, row)
}

pub(super) fn updates(ctx: &C) -> Section {
    let mut s = Section::new("updates", &gettext("Updates"), "view-refresh-symbolic");
    let cfg = ctx.cfg().updates.clone();
    let c = ctx.clone();
    let check = choice(
        vec![
            (CheckInterval::Never, gettext("Never")),
            (CheckInterval::Hourly, gettext("Hourly")),
            (CheckInterval::Daily, gettext("Daily")),
            (CheckInterval::Weekly, gettext("Weekly")),
        ],
        cfg.check,
        move |v| c.change(|cfg| cfg.updates.check = v, SettingsAction::Updates),
    );
    let title = gettext("Check automatically");
    s.push(&title, Row::plain(&title).build(&check).0);
    s.add(background::row(ctx, &check));
    let c = ctx.clone();
    let policy = choice(
        vec![
            (UpdatePolicy::Notify, gettext("Only notify")),
            (
                UpdatePolicy::DownloadAndAsk,
                gettext("Download, ask to install"),
            ),
            (UpdatePolicy::Automatic, gettext("Install automatically")),
        ],
        cfg.policy,
        move |v| c.change(|cfg| cfg.updates.policy = v, SettingsAction::Updates),
    );
    let title = gettext("When updates are found");
    let desc = gettext("Running apps update after they quit");
    s.push(&title, Row::described(&title, &desc).build(&policy).0);
    let c = ctx.clone();
    let delta = switch(cfg.delta, move |on| {
        c.change(|cfg| cfg.updates.delta = on, SettingsAction::Updates);
    });
    let title = gettext("Delta updates (zsync)");
    let desc = gettext("Only download changed blocks");
    s.push(&title, Row::described(&title, &desc).build(&delta).0);
    let c = ctx.clone();
    let metered = switch(cfg.skip_metered, move |on| {
        c.change(|cfg| cfg.updates.skip_metered = on, SettingsAction::Updates);
    });
    let title = gettext("Skip on metered connections");
    s.push(&title, Row::plain(&title).build(&metered).0);
    if let Some(action) = gio::Application::default()
        .and_then(|app| app.lookup_action(crate::self_update::manual::ACTION))
    {
        s.add(oxilift_updates(ctx));
        s.add(manual_update(&action));
    }
    s
}

fn oxilift_updates(ctx: &C) -> (String, gtk::Box) {
    let c = ctx.clone();
    let automatic = switch(ctx.cfg().updates.auto_update_oxilift, move |on| {
        c.change(
            |cfg| cfg.updates.auto_update_oxilift = on,
            SettingsAction::Saved,
        );
    });
    let title = gettext("Update Oxilift automatically");
    let desc = gettext("Uses the check interval above. Updates take effect on the next launch.");
    let row = Row::described(&title, &desc).build(&automatic).0;
    (title, row)
}

fn manual_update(action: &gio::Action) -> (String, gtk::Box) {
    use crate::self_update::{manual, RESTART_ACTION};

    let title = gettext("Oxilift updates");
    let check = gtk::Button::new();
    check.add_css_class("ox-select");
    let content = adw::ButtonContent::builder()
        .icon_name("view-refresh-symbolic")
        .label(gettext("Check now"))
        .build();
    let (row, description) = Row::described(&title, "").build(&check);
    let sync = glib::clone!(
        #[weak]
        check,
        move |action: &gio::Action| {
            let Some(state) = action.state() else { return };
            let Some(message) = state.str() else { return };
            if let Some(label) = &description {
                label.set_text(&gettext(message));
            }
            let name = if message == manual::READY {
                check.set_label(&gettext("Restart"));
                RESTART_ACTION
            } else {
                check.set_child(Some(&content));
                manual::ACTION
            };
            check.set_action_name(Some(&format!("app.{name}")));
        }
    );
    sync(action);
    let handler = std::cell::Cell::new(Some(action.connect_state_notify(sync)));
    let action = action.downgrade();
    row.connect_destroy(move |_| {
        if let (Some(action), Some(handler)) = (action.upgrade(), handler.take()) {
            action.disconnect(handler);
        }
    });
    (title, row)
}

pub(super) fn integration(ctx: &C) -> Section {
    let mut s = Section::new(
        "integration",
        &gettext("Desktop integration"),
        "view-grid-symbolic",
    );
    let c = ctx.clone();
    let on_new = choice(
        vec![
            (NewAppBehavior::Ask, gettext("Ask every time")),
            (
                NewAppBehavior::Integrate,
                gettext("Integrate automatically"),
            ),
            (NewAppBehavior::RunOnce, gettext("Run once, don’t install")),
        ],
        ctx.cfg().integration.on_new,
        move |v| c.change(|cfg| cfg.integration.on_new = v, SettingsAction::Saved),
    );
    let title = gettext("New AppImages");
    let desc = gettext("When one is opened or dropped");
    s.push(&title, Row::described(&title, &desc).build(&on_new).0);
    s.add(watch_folders(ctx));
    let handle = file_handler_switch(ctx);
    let title = gettext("Open .AppImage files with Oxilift");
    s.push(&title, Row::plain(&title).build(&handle).0);
    s
}

/// The *Open .AppImage files with Oxilift* switch. It shows what the
/// system does, looked up on a worker each time Settings is shown and
/// after each change (which also runs on a worker); a failed change shows
/// a toast.
fn file_handler_switch(ctx: &C) -> gtk::Switch {
    let handle = gtk::Switch::new();
    handle.set_active(ctx.cfg().integration.handle_appimage_files);
    handle.set_sensitive(false);
    let guard = SwitchGuard::default();
    let sync = {
        let c = ctx.clone();
        move |s: gtk::Switch, guard: SwitchGuard| {
            let c = c.clone();
            async move {
                let now = crate::backend::blocking(super::system::is_file_handler).await;
                let now = now.unwrap_or_else(|_| s.is_active());
                if s.is_active() != now {
                    guard.syncing.set(true);
                    s.set_active(now);
                }
                if c.cfg().integration.handle_appimage_files != now {
                    c.change(
                        |cfg| cfg.integration.handle_appimage_files = now,
                        SettingsAction::Saved,
                    );
                }
                guard.busy.set(false);
                s.set_sensitive(true);
            }
        }
    };
    {
        let (guard, sync) = (guard.clone(), sync.clone());
        handle.connect_map(move |s| {
            if !guard.busy.replace(true) {
                s.set_sensitive(false);
                glib::spawn_future_local(sync(s.clone(), guard.clone()));
            }
        });
    }
    let c = ctx.clone();
    handle.connect_active_notify(move |s| {
        if guard.syncing.replace(false) {
            return;
        }
        guard.busy.set(true);
        let on = s.is_active();
        s.set_sensitive(false);
        let (c, s, guard, sync) = (c.clone(), s.clone(), guard.clone(), sync.clone());
        glib::spawn_future_local(async move {
            let done = crate::backend::blocking(move || super::system::set_file_handler(on));
            if let Err(why) = done.await.map_err(|e| format!("{e:#}")).and_then(|r| r) {
                (c.emit)(SettingsAction::Toast(why));
            }
            sync(s, guard).await;
        });
    });
    handle
}

/// State shared by the file-handler switch's handlers.
#[derive(Clone, Default)]
struct SwitchGuard {
    /// Set while the switch is moved to match the system, not by the user.
    syncing: Rc<std::cell::Cell<bool>>,
    /// A lookup or change is running.
    busy: Rc<std::cell::Cell<bool>>,
}

/// Watch folders as removable chips, plus *Add…*.
fn watch_folders(ctx: &C) -> (String, gtk::Box) {
    let title = gettext("Watch folders");
    let chips = gtk::FlowBox::new();
    chips.add_css_class("ox-watch-folders");
    chips.set_selection_mode(gtk::SelectionMode::None);
    chips.set_halign(gtk::Align::Start);
    chips.set_column_spacing(6);
    chips.set_row_spacing(6);
    chips.set_max_children_per_line(8);
    chips.set_margin_top(6);
    fill_chips(ctx, &chips);
    let add = button(&gettext("Add…"));
    let (c, weak) = (ctx.clone(), chips.downgrade());
    add.connect_clicked(move |b| {
        let dialog = gtk::FileDialog::builder()
            .title(gettext("Watch a folder"))
            .modal(true)
            .build();
        let (c, weak) = (c.clone(), weak.clone());
        dialog.select_folder(window_of(b).as_ref(), gio::Cancellable::NONE, move |r| {
            let Some(dir) = r.ok().and_then(|f| f.path()) else {
                return;
            };
            c.change(
                |cfg| {
                    let folders = &mut cfg.integration.watch_folders;
                    if !folders.contains(&dir) {
                        folders.push(dir);
                    }
                },
                SettingsAction::Reload,
            );
            if let Some(chips) = weak.upgrade() {
                fill_chips(&c, &chips);
            }
        });
    });
    let (row, _) = Row::plain(&title).build(&add);
    // The chips go under the title, inside the text column.
    if let Some(text) = row.first_child().and_downcast::<gtk::Box>() {
        text.append(&chips);
    }
    (title, row)
}

fn fill_chips(ctx: &C, chips: &gtk::FlowBox) {
    chips.remove_all();
    let folders: Vec<PathBuf> = ctx.cfg().integration.watch_folders.clone();
    // FlowBox can consume Tab when it contains only the read-only placeholder.
    chips.set_can_focus(!folders.is_empty());
    if folders.is_empty() {
        chips.append(&label(&gettext("None"), &["ox-set-desc"]));
    }
    for dir in folders {
        let chip = hbox(4);
        chip.add_css_class("ox-folder-chip");
        chip.set_halign(gtk::Align::Start);
        let path = label(&ctx.backend.display(&dir), &["ox-mono-small"]);
        // A deep path must leave the remove button and Add… on screen.
        path.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
        path.set_max_width_chars(32);
        path.set_tooltip_text(Some(&ctx.backend.display(&dir)));
        chip.append(&path);
        let remove = icon_button(
            "window-close-symbolic",
            &fill("Stop watching {}", &[&ctx.backend.display(&dir)]),
        );
        let (c, weak) = (ctx.clone(), chips.downgrade());
        remove.connect_clicked(move |_| {
            c.change(
                |cfg| cfg.integration.watch_folders.retain(|d| *d != dir),
                SettingsAction::Reload,
            );
            if let Some(chips) = weak.upgrade() {
                fill_chips(&c, &chips);
            }
        });
        chip.append(&remove);
        chips.append(&chip);
    }
    let mut child = chips.first_child();
    while let Some(c) = child {
        c.set_focusable(false);
        child = c.next_sibling();
    }
}

pub(super) fn appearance(ctx: &C) -> (Section, gtk::DropDown) {
    let mut s = Section::new(
        "appearance",
        &gettext("Appearance"),
        "preferences-desktop-appearance-symbolic",
    );
    let cfg = ctx.cfg().appearance.clone();
    let c = ctx.clone();
    let options = crate::i18n::language_options();
    let current = options
        .iter()
        .find(|(code, _)| *code == cfg.language.as_deref())
        .and_then(|(code, _)| *code);
    let language = choice(options, current, move |code| {
        c.change(
            |cfg| cfg.appearance.language = code.map(str::to_owned),
            SettingsAction::Language,
        );
    });
    let title = gettext("Language");
    let description = gettext("Auto follows the system language");
    s.push(
        &title,
        Row::described(&title, &description).build(&language).0,
    );
    let c = ctx.clone();
    let theme = theme_cards(
        vec![
            (Theme::System, gettext("System"), "system"),
            (Theme::Light, gettext("Light"), "light"),
            (Theme::Dark, gettext("Dark"), "dark"),
        ],
        cfg.theme,
        move |v| c.change(|cfg| cfg.appearance.theme = v, SettingsAction::Appearance),
    );
    let title = gettext("Theme");
    s.push(&title, Row::plain(&title).build(&theme).0);
    let c = ctx.clone();
    let accent = swatches(
        vec![
            (Accent::Copper, gettext("Copper"), "copper"),
            (Accent::System, gettext("System"), "system"),
        ],
        cfg.accent,
        move |v| c.change(|cfg| cfg.appearance.accent = v, SettingsAction::Appearance),
    );
    let title = gettext("Accent");
    s.push(&title, Row::plain(&title).build(&accent).0);
    let c = ctx.clone();
    let density = segmented(
        vec![
            (Density::Comfortable, gettext("Comfortable")),
            (Density::Compact, gettext("Compact")),
        ],
        cfg.density,
        move |v| c.change(|cfg| cfg.appearance.density = v, SettingsAction::Appearance),
    );
    let title = gettext("Density");
    s.push(&title, Row::plain(&title).build(&density).0);
    (s, language)
}

pub(super) fn notifications(ctx: &C) -> Section {
    let mut s = Section::new(
        "notify",
        &gettext("Notifications"),
        "preferences-system-notifications-symbolic",
    );
    let cfg = ctx.cfg().notifications.clone();
    let c = ctx.clone();
    let available = switch(cfg.updates_available, move |on| {
        c.change(
            |cfg| cfg.notifications.updates_available = on,
            SettingsAction::Saved,
        );
    });
    let title = gettext("Updates available");
    s.push(&title, Row::plain(&title).build(&available).0);
    let c = ctx.clone();
    let installed = switch(cfg.update_installed, move |on| {
        c.change(
            |cfg| cfg.notifications.update_installed = on,
            SettingsAction::Saved,
        );
    });
    let title = gettext("Update installed");
    s.push(&title, Row::plain(&title).build(&installed).0);
    let always = label(&gettext("Always on"), &["ox-set-desc"]);
    let title = gettext("Errors and failed checksums");
    s.push(&title, Row::plain(&title).build(&always).0);
    s
}

pub(super) fn advanced(ctx: &C) -> Section {
    let mut s = Section::new(
        "advanced",
        &gettext("Advanced & diagnostics"),
        "utilities-terminal-symbolic",
    );
    let file = ctx.backend.paths.config_file();
    let open = button(&gettext("Open"));
    let title = gettext("Config file");
    let shown = ctx.backend.display(&file);
    let row = Row {
        title: &title,
        description: Some(&shown),
        mono: true,
    }
    .build(&open)
    .0;
    let c = ctx.clone();
    open.connect_clicked(move |b| {
        let (c, file, window) = (c.clone(), file.clone(), window_of(b));
        glib::spawn_future_local(async move {
            c.backend.config_file_ready().await;
            let launcher = gtk::FileLauncher::new(Some(&gio::File::for_path(&file)));
            let emit = c.emit.clone();
            launcher.launch(window.as_ref(), gio::Cancellable::NONE, move |r| {
                if let Err(e) = r {
                    if !crate::widgets::dialog_cancelled(&e) {
                        emit(SettingsAction::Toast(crate::i18n::fill(
                            "Couldn’t open the config file: {}",
                            &[e.message()],
                        )));
                    }
                }
            });
        });
    });
    s.push(&title, row);
    let c = ctx.clone();
    let level = ctx.cfg().advanced.log_level.clone();
    let levels = ["error", "warn", "info", "debug", "trace"];
    let current = levels.iter().position(|l| *l == level).unwrap_or(2);
    let log = choice(
        vec![
            (0, gettext("Errors")),
            (1, gettext("Warnings")),
            (2, gettext("Info")),
            (3, gettext("Debug")),
            (4, gettext("Trace")),
        ],
        current,
        move |i| {
            let level = levels.get(i).copied().unwrap_or("info");
            c.change(
                |cfg| cfg.advanced.log_level = level.to_owned(),
                SettingsAction::Saved,
            );
            crate::logging::set_level(level);
        },
    );
    let title = gettext("Log level");
    s.push(&title, Row::plain(&title).build(&log).0);
    s.add(super::system::check_row(ctx));
    s
}

pub(super) fn about(emit: &Emit) -> Section {
    let title = gettext("About Oxilift");
    let mut section = Section::new("about", &title, "help-about-symbolic");

    let version = env!("CARGO_PKG_VERSION");
    let copy = button(&gettext("Copy version"));
    let emit = emit.clone();
    copy.connect_clicked(move |button| {
        button.clipboard().set_text(version);
        emit(SettingsAction::Toast(gettext("Version copied")));
    });
    let version_line = fill("Version {}", &[version]);
    let details = format!("{version_line}\n{}", super::system::toolkit_line());
    let row = Row::described("Oxilift", &details).build(&copy).0;
    let icon = gtk::Image::from_icon_name(crate::APP_ID);
    icon.set_pixel_size(40);
    icon.set_accessible_role(gtk::AccessibleRole::Presentation);
    row.prepend(&icon);
    section.push("Oxilift", row);

    let title = gettext("Project website");
    let website = link_button("https://oxilift.github.io/", &gettext("Open website"));
    section.push(&title, Row::plain(&title).build(&website).0);

    let title = gettext("GitHub repository");
    let star = link_button(env!("CARGO_PKG_REPOSITORY"), &gettext("Star on GitHub"));
    section.push(&title, Row::plain(&title).build(&star).0);

    let mut legal = Group::new(Some(&gettext("Legal")));
    let title = gettext("Oxilift license");
    let license = gettext("GNU GPL version 3 or later");
    let open = button(&gettext("View license"));
    open.connect_clicked(show_license);
    legal.push(&title, Row::described(&title, &license).build(&open).0);

    let title = gettext("Privacy notice");
    let privacy = link_button(
        "https://oxilift.github.io/privacy/",
        &gettext("Read notice"),
    );
    legal.push(&title, Row::plain(&title).build(&privacy).0);
    section.add_group(legal);
    section
}

fn link_button(uri: &str, text: &str) -> gtk::LinkButton {
    let button = gtk::LinkButton::with_label(uri, text);
    button.set_has_frame(true);
    button.add_css_class("ox-select");
    button
}

fn show_license(button: &gtk::Button) {
    let title = gettext("Oxilift license");
    let text = gtk::TextView::builder()
        .editable(false)
        .cursor_visible(false)
        .accepts_tab(false)
        .wrap_mode(gtk::WrapMode::WordChar)
        .left_margin(28)
        .right_margin(28)
        .top_margin(24)
        .bottom_margin(24)
        .pixels_inside_wrap(4)
        .build();
    text.add_css_class("ox-license-text");
    text.update_property(&[gtk::accessible::Property::Label(&title)]);
    format_license(&text.buffer());

    let scroll = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .overlay_scrolling(false)
        .child(&text)
        .build();
    let view = adw::ToolbarView::new();
    view.add_top_bar(&adw::HeaderBar::new());
    view.set_content(Some(&scroll));
    adw::Dialog::builder()
        .title(title)
        .content_width(576)
        .content_height(560)
        .child(&view)
        .build()
        .present(Some(button));
    text.grab_focus();
}

fn format_license(buffer: &gtk::TextBuffer) {
    let license = include_str!("../../../../LICENSE");
    let (title, body) = license.split_once('\n').unwrap_or((license, ""));
    let title_style = gtk::TextTag::builder().weight(700).scale(1.38).build();
    let heading_style = gtk::TextTag::builder()
        .weight(700)
        .pixels_above_lines(8)
        .build();
    let indented = gtk::TextTag::builder()
        .accumulative_margin(true)
        .left_margin(16)
        .build();
    for tag in [&title_style, &heading_style, &indented] {
        buffer.tag_table().add(tag);
    }

    let end = &mut buffer.end_iter();
    buffer.insert_with_tags(end, title.trim(), &[&title_style]);
    buffer.insert(end, "\n");
    // Keep headings, clauses, and sample notices distinct while letting GTK wrap prose.
    for paragraph in body.trim_matches('\n').trim_end().split("\n\n") {
        let trimmed = paragraph.trim();
        let is_heading = paragraph.starts_with("        ") || is_numbered_heading(trimmed);
        let has_indent = paragraph.starts_with("    ");
        let tags: &[&gtk::TextTag] = match (is_heading, has_indent) {
            (true, _) => &[&heading_style],
            (false, true) => &[&indented],
            (false, false) => &[],
        };
        let is_sample = has_indent && !is_heading && trimmed.as_bytes().get(1) != Some(&b')');
        let content = if is_sample {
            trimmed
                .lines()
                .map(str::trim)
                .collect::<Vec<_>>()
                .join("\n")
        } else {
            trimmed.split_whitespace().collect::<Vec<_>>().join(" ")
        };
        buffer.insert_with_tags(end, &content, tags);
        buffer.insert(end, "\n\n");
    }
    buffer.place_cursor(&buffer.start_iter());
}

fn is_numbered_heading(paragraph: &str) -> bool {
    !paragraph.contains('\n')
        && paragraph
            .split_once(". ")
            .is_some_and(|(number, _)| number.parse::<u8>().is_ok())
}
