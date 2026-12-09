//! Rows of the updates list. A row shows the version change, where it comes
//! from and what its job is doing, with the one action that makes sense.

use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;
use oxilift_core::updates::{Available, FailureReason, GithubSuggestion, JobState};

use super::{Emit, SourceAction, UpdatesAction, UpdatesPage};
use crate::backend::Entry;
use crate::i18n::{fill, gettext};
use crate::update_center::{Pending, Progress, Unverified, UpdateCenter};
use crate::widgets::{self, ellipsized, hbox, icon_button, label, vbox};

/// Horizontal offset to align secondary row content with the title beside the 32 px tile.
const ROW_CONTENT_INDENT: i32 = 44;

/// The parts of a downloading row that change with progress.
pub(super) struct Live {
    row: gtk::Box,
    bar: gtk::ProgressBar,
    amount: gtk::Label,
    eta: gtk::Label,
}

impl Live {
    pub fn widget(&self) -> &gtk::Box {
        &self.row
    }

    pub fn restore_focus(&self, action: Option<&str>) {
        if action
            .and_then(|name| find_action(self.row.upcast_ref(), name))
            .is_some_and(|button| button.grab_focus())
        {
            return;
        }
        // Keep the app in focus when its old action has changed, without
        // making a different action the target of a repeated Space/Enter.
        self.row.set_focusable(true);
        if !self.row.grab_focus() {
            self.row.set_focusable(false);
        }
    }

    pub fn set_progress(&self, p: &Progress) {
        let (amount, eta, fraction) = describe(p);
        let amount = if p.delta_saved > 0 {
            fill(
                "{} · {} saved by delta",
                &[&amount, &widgets::human_size(p.delta_saved)],
            )
        } else {
            amount
        };
        self.amount.set_text(&amount);
        self.eta.set_text(&eta);
        self.bar.set_fraction(fraction);
    }
}

pub(super) fn action_name(widget: &gtk::Widget) -> Option<glib::GString> {
    let button = widget.downcast_ref::<gtk::Button>()?;
    button.label().or_else(|| button.tooltip_text())
}

fn find_action(widget: &gtk::Widget, name: &str) -> Option<gtk::Widget> {
    if action_name(widget).as_deref() == Some(name) {
        return Some(widget.clone());
    }
    let mut child = widget.first_child();
    while let Some(widget) = child {
        if let Some(action) = find_action(&widget, name) {
            return Some(action);
        }
        child = widget.next_sibling();
    }
    None
}

/// "77.4 MB / 121 MB · 8.2 MB/s", "5 s left", fraction done.
fn describe(p: &Progress) -> (String, String, f64) {
    let done = widgets::human_size(p.done());
    let speed = fill("{}/s", &[&widgets::human_size(p.bytes_per_sec)]);
    let Some(total) = p.total.filter(|t| *t > 0) else {
        return (format!("{done} · {speed}"), String::new(), 0.0);
    };
    let amount = format!("{done} / {} · {speed}", widgets::human_size(total));
    let left = total.saturating_sub(p.done());
    let eta = match left.checked_div(p.bytes_per_sec) {
        Some(0) | None => String::new(),
        Some(secs) if secs < 90 => fill("{} s left", &[&secs.to_string()]),
        Some(secs) => fill("{} min left", &[&secs.div_ceil(60).to_string()]),
    };
    (amount, eta, (p.done() as f64 / total as f64).min(1.0))
}

/// Tile, name and subtitle on the left of every row.
fn lead(entry: &Entry, subtitle: &gtk::Widget) -> gtk::Box {
    let lead = hbox(12);
    lead.set_hexpand(true);
    lead.append(&widgets::app_tile(&entry.name, entry.icon.as_deref(), 32));
    let text = vbox(2);
    text.set_hexpand(true);
    text.set_valign(gtk::Align::Center);
    text.append(&ellipsized(&entry.name, &["ox-row-title"]));
    text.append(subtitle);
    lead.append(&text);
    lead
}

fn row_box() -> gtk::Box {
    let row = vbox(8);
    row.add_css_class("ox-update-row");
    row.set_accessible_role(gtk::AccessibleRole::ListItem);
    row
}

fn row_heading(
    lead: &gtk::Box,
    controls: Vec<gtk::Widget>,
    stack_in_compact_layout: Option<&adw::BreakpointBin>,
) -> gtk::Box {
    let heading = hbox(10);
    heading.append(lead);
    let actions = hbox(10);
    actions.set_halign(gtk::Align::End);
    actions.set_valign(gtk::Align::Center);
    for control in &controls {
        control.set_valign(gtk::Align::Center);
        actions.append(control);
    }
    heading.append(&actions);
    if let Some(adaptive) = stack_in_compact_layout {
        adaptive
            .bind_property("current-breakpoint", &heading, "orientation")
            .transform_to(|_, narrow: Option<adw::Breakpoint>| {
                Some(if narrow.is_some() {
                    gtk::Orientation::Vertical
                } else {
                    gtk::Orientation::Horizontal
                })
            })
            .sync_create()
            .build();
    }
    heading
}

/// Version, size, and source share a line when there is room.
fn versions(available: Option<&Available>, entry: &Entry) -> gtk::Widget {
    let from = available
        .and_then(|a| a.current_version.as_deref())
        .or(entry.version.as_deref())
        .unwrap_or("—");
    let mut markup = glib::markup_escape_text(from).to_string();
    if let Some(to) = available.and_then(|a| a.new_version.as_deref()) {
        markup.push_str(&format!(" → <b>{}</b>", glib::markup_escape_text(to)));
    }
    if let Some(size) = available.and_then(|a| a.size) {
        markup.push_str(&format!(
            " · {}",
            widgets::human_size(size).replace(' ', "\u{a0}")
        ));
    }
    if let Some(a) = available {
        markup.push_str(&format!(" · {}", glib::markup_escape_text(&a.source_label)));
    }
    let line = widgets::wrapped("", &["ox-label", "ox-muted"]);
    line.set_markup(&markup);
    line.upcast()
}

fn live_row(
    entry: &Entry,
    available: Option<&Available>,
    controls: Vec<gtk::Widget>,
    page: &UpdatesPage,
) -> Live {
    let row = row_box();
    row.update_property(&[gtk::accessible::Property::Label(&entry.name)]);
    row.connect_has_focus_notify(|row| {
        if !row.is_focus() {
            row.set_focusable(false);
        }
    });
    let lead = lead(entry, &versions(available, entry));
    let stack = (controls.len() > 1).then_some(&page.adaptive);
    row.append(&row_heading(&lead, controls, stack));
    let bar = gtk::ProgressBar::new();
    bar.add_css_class("ox-progress");
    let amount = widgets::wrapped("", &["ox-mono-small", "ox-subtle"]);
    amount.set_hexpand(true);
    let eta = label("", &["ox-mono-small", "ox-subtle"]);
    Live {
        row,
        bar,
        amount,
        eta,
    }
}

impl Live {
    fn attach_progress(&self, accessible_label: &str) {
        self.bar
            .update_property(&[gtk::accessible::Property::Label(accessible_label)]);
        let progress = vbox(6);
        progress.set_margin_start(ROW_CONTENT_INDENT);
        progress.append(&self.bar);
        let line = hbox(8);
        line.append(&self.amount);
        line.append(&self.eta);
        progress.append(&line);
        self.row.append(&progress);
    }
}

pub(super) fn available(
    entry: &Entry,
    pending: &Pending,
    checking: bool,
    page: &UpdatesPage,
) -> Live {
    let id = entry.id().unwrap_or_default();
    let controls = controls(id, pending, checking, &page.center);
    let live = live_row(entry, pending.available.as_ref(), controls, page);
    if matches!(pending.job, Some(JobState::Downloading | JobState::Paused)) {
        live.attach_progress(&fill("Download progress for {}", &[&entry.name]));
    }
    match &pending.job {
        Some(JobState::Failed(failure)) if failure.reason == FailureReason::ChecksumMismatch => {
            live.row.append(&checksum_note(&failure.detail, &page.emit));
        }
        _ => {
            if let Some(note) = note(entry, pending) {
                live.row.append(&note);
            }
        }
    }
    if let Some(progress) = pending.progress.as_ref() {
        live.set_progress(progress);
    }
    live
}

pub(super) fn unverified(entry: &Entry, item: &Unverified, page: &UpdatesPage) -> Live {
    let id = entry.id().unwrap_or_default();
    let controls = unverified_controls(id, item, &page.center);
    let live = live_row(entry, Some(&item.available), controls, page);
    if item.is_comparing() {
        live.attach_progress(&fill("Comparing {}", &[&entry.name]));
    } else {
        let text = unverified_note(item);
        live.row.append(&indented_note(&text));
    }
    if let Some(progress) = item.progress.as_ref() {
        live.set_progress(progress);
    }
    live
}

fn unverified_note(item: &Unverified) -> String {
    if item.is_queued() {
        return gettext("Waiting for an unmetered connection.");
    }
    match item.error_text() {
        Some(error) => fill("Couldn’t compare file: {}", &[&error]),
        None => gettext(
            "No published checksum. Compare the file to see if this release is already installed.",
        ),
    }
}

fn unverified_controls(id: &str, item: &Unverified, center: &Rc<UpdateCenter>) -> Vec<gtk::Widget> {
    if item.is_queued() || item.is_comparing() {
        let (text, class) = if item.is_queued() {
            (gettext("Queued"), "ox-muted")
        } else {
            (gettext("Comparing"), "ox-row-state")
        };
        return vec![
            label(&text, &[class, "ox-label"]).upcast(),
            job_button(
                icon_button("window-close-symbolic", &gettext("Cancel")),
                center,
                id,
                UpdateCenter::cancel_compare,
            ),
        ];
    }
    let compare = job_button(
        crate::cards::small_button(&gettext("Compare file")),
        center,
        id,
        UpdateCenter::compare,
    );
    if item.has_error() {
        vec![
            label(&gettext("Failed"), &["ox-error-text", "ox-label"]).upcast(),
            compare,
        ]
    } else {
        vec![compare]
    }
}

fn checksum_note(detail: &str, emit: &Emit) -> gtk::Box {
    let panel = vbox(6);
    let note = widgets::wrapped(detail, &["ox-muted", "ox-label", "ox-update-note"]);
    note.set_margin_start(ROW_CONTENT_INDENT);
    note.set_selectable(true);
    panel.append(&note);
    let log = gtk::Button::with_label(&gettext("View log"));
    log.add_css_class("ox-small");
    log.set_halign(gtk::Align::Start);
    log.set_margin_start(ROW_CONTENT_INDENT);
    let emit = emit.clone();
    log.connect_clicked(move |_| emit(UpdatesAction::ViewLog));
    panel.append(&log);
    panel
}

/// State label and action buttons for a job.
fn controls(
    id: &str,
    pending: &Pending,
    checking: bool,
    center: &Rc<UpdateCenter>,
) -> Vec<gtk::Widget> {
    let act = |icon: &str, name: &str, f| job_button(icon_button(icon, name), center, id, f);
    let text_button = |text: &str, f| job_button(crate::cards::small_button(text), center, id, f);
    let state =
        |text: &str, class: &str| -> gtk::Widget { label(text, &[class, "ox-label"]).upcast() };
    match pending.job.as_ref() {
        None | Some(JobState::Cancelled) => {
            vec![text_button(&gettext("Update"), UpdateCenter::update)]
        }
        Some(JobState::Queued) => vec![
            state(&gettext("Queued"), "ox-muted"),
            act(
                "window-close-symbolic",
                &gettext("Cancel"),
                UpdateCenter::cancel,
            ),
        ],
        Some(JobState::Downloading) => vec![
            state(&gettext("Downloading"), "ox-row-state"),
            act(
                "media-playback-pause-symbolic",
                &gettext("Pause"),
                UpdateCenter::pause,
            ),
        ],
        Some(JobState::Paused) => vec![
            state(&gettext("Paused"), "ox-muted"),
            act(
                "media-playback-start-symbolic",
                &gettext("Resume"),
                UpdateCenter::resume,
            ),
            act(
                "window-close-symbolic",
                &gettext("Cancel"),
                UpdateCenter::cancel,
            ),
        ],
        Some(JobState::Verifying) => {
            let spinner = gtk::Spinner::new();
            spinner.set_spinning(true);
            vec![spinner.upcast(), state(&gettext("Verifying"), "ox-muted")]
        }
        Some(JobState::AwaitingApproval) => vec![
            checked(pending),
            text_button(&gettext("Install"), UpdateCenter::update),
        ],
        Some(JobState::Staged) => vec![
            state(&gettext("Waiting for app to quit"), "ox-row-state"),
            checked(pending),
        ],
        Some(JobState::Installed) => vec![state(&gettext("Installed"), "ox-ok")],
        Some(JobState::Failed(_)) if checking && pending.available.is_none() => {
            vec![state(&gettext("Checking again…"), "ox-muted")]
        }
        Some(JobState::Failed(failure)) => failed_controls(id, pending, failure.reason, center),
    }
}

fn failed_controls(
    id: &str,
    pending: &Pending,
    reason: FailureReason,
    center: &Rc<UpdateCenter>,
) -> Vec<gtk::Widget> {
    let (status, class) = if reason == FailureReason::NoChecksum {
        (gettext("Update blocked"), "ox-row-state")
    } else {
        (gettext("Failed"), "ox-error-text")
    };
    let release = pending
        .available
        .as_ref()
        .and_then(|a| a.github_release_page());
    let action = match (reason, release) {
        (FailureReason::NoChecksum, Some(url)) => {
            let link = gtk::LinkButton::with_label(url.as_str(), &gettext("Open release"));
            link.add_css_class("ox-small");
            link.upcast()
        }
        _ => job_button(
            crate::cards::small_button(&retry_label(reason)),
            center,
            id,
            UpdateCenter::update,
        ),
    };
    vec![label(&status, &[class, "ox-label"]).upcast(), action]
}

fn job_button(
    button: gtk::Button,
    center: &Rc<UpdateCenter>,
    id: &str,
    action: fn(&UpdateCenter, &str),
) -> gtk::Widget {
    let (center, id) = (center.clone(), id.to_owned());
    button.connect_clicked(move |_| action(&center, &id));
    button.upcast()
}

/// Both look for the release again first; a failure that would repeat
/// says so.
fn retry_label(reason: FailureReason) -> String {
    if reason.is_permanent() {
        gettext("Check again")
    } else {
        gettext("Retry")
    }
}

/// "Verified" only when the engine checked the download against a
/// published checksum.
fn checked(pending: &Pending) -> gtk::Widget {
    match pending.verified {
        Some(true) => {}
        Some(false) => return label(&gettext("Not verified"), &["ox-muted", "ox-label"]).upcast(),
        None => return label(&gettext("Downloaded"), &["ox-muted", "ox-label"]).upcast(),
    }
    let b = hbox(4);
    b.add_css_class("ox-ok");
    b.append(&gtk::Image::from_icon_name("object-select-symbolic"));
    b.append(&label(&gettext("Verified"), &["ox-label"]));
    b.upcast()
}

/// Explains a waiting or failed job under the row.
fn note(entry: &Entry, pending: &Pending) -> Option<gtk::Widget> {
    let text = match pending.job.as_ref()? {
        JobState::Staged => fill(
            "{} is running. The new version is staged and will replace the old one when you quit it.",
            &[&entry.name],
        ),
        JobState::AwaitingApproval if pending.verified == Some(true) => {
            gettext("Downloaded and verified. Install when you’re ready.")
        }
        JobState::AwaitingApproval => gettext("Downloaded. Install when you’re ready."),
        JobState::Failed(failure) if failure.reason == FailureReason::NoChecksum => {
            gettext("SHA-256 unavailable. The installed version stays in use.")
        }
        JobState::Failed(failure) => fill("Update failed: {}", &[&widgets::update_failure_text(failure.reason)]),
        _ => return None,
    };
    Some(indented_note(&text))
}

fn indented_note(text: &str) -> gtk::Widget {
    let l = widgets::wrapped(text, &["ox-muted", "ox-label", "ox-update-note"]);
    l.set_margin_start(ROW_CONTENT_INDENT);
    l.upcast()
}

/// An app whose check failed (network, rate limit, no matching asset…).
/// A muted row subtitle that wraps instead of widening the page.
fn wrapped(text: &str) -> gtk::Label {
    let l = label(text, &["ox-muted", "ox-label"]);
    l.set_wrap(true);
    l.set_wrap_mode(gtk::pango::WrapMode::WordChar);
    l
}

pub(super) fn check_failed(
    apps: &[&Entry],
    reason: &str,
    change_source: Option<&UpdatesPage>,
) -> (gtk::Widget, Option<gtk::Button>) {
    let text = vbox(3);
    text.set_hexpand(true);
    let names = apps
        .iter()
        .map(|app| app.name.as_str())
        .collect::<Vec<_>>()
        .join(", ");
    text.append(&widgets::wrapped(&names, &["ox-row-title"]));
    text.append(&wrapped(reason));
    let row = row_box();
    let action = match (apps, change_source) {
        ([app], Some(page)) => {
            let action = source_button(app, &page.emit, &gettext("Change source…"));
            row.append(&row_heading(
                &text,
                vec![action.clone().upcast()],
                Some(&page.adaptive),
            ));
            Some(action)
        }
        _ => {
            row.append(&text);
            None
        }
    };
    (row.upcast(), action)
}

pub(super) fn in_app(entry: &Entry) -> gtk::Widget {
    let row = row_box();
    let sub = wrapped(&gettext("Updates itself from inside the app"));
    row.append(&lead(entry, &sub.upcast()));
    row.upcast()
}

pub(super) fn unknown(
    entry: &Entry,
    suggestion: Option<&GithubSuggestion>,
    page: &UpdatesPage,
) -> (gtk::Widget, Vec<(SourceAction, gtk::Button)>) {
    let row = row_box();
    let sub = vbox(1);
    let edit = source_button(entry, &page.emit, &gettext("Set source…"));
    let mut actions = vec![(SourceAction::Edit, edit)];
    let unsupported = entry
        .record
        .as_ref()
        .is_some_and(|app| app.update_source().is_some());
    if unsupported {
        sub.append(&wrapped(&gettext("Unsupported update source")));
    }
    if let Some(suggestion) = suggestion {
        let repo = format!("{}/{}", suggestion.owner, suggestion.repo);
        sub.append(&widgets::wrapped(&repo, &["ox-mono-small"]));
        sub.append(&widgets::wrapped(
            &suggestion.filename,
            &["ox-muted", "ox-label"],
        ));
        let button = crate::cards::small_button(&gettext("Use GitHub"));
        let description = format!("{repo}\n{}", suggestion.filename);
        button.update_property(&[gtk::accessible::Property::Description(&description)]);
        let action = UpdatesAction::UseSource(Box::new(suggestion.clone()));
        let emit = page.emit.clone();
        button.connect_clicked(move |button| {
            button.set_sensitive(false);
            emit(action.clone());
        });
        actions.push((SourceAction::UseGithub, button));
    } else if !unsupported {
        sub.append(&wrapped(&gettext("No update source")));
    }
    let lead = lead(entry, &sub.upcast());
    row.append(&row_heading(
        &lead,
        actions
            .iter()
            .map(|(_, button)| button.clone().upcast())
            .collect(),
        Some(&page.adaptive),
    ));
    (row.upcast(), actions)
}

fn source_button(entry: &Entry, emit: &Emit, title: &str) -> gtk::Button {
    let b = crate::cards::small_button(title);
    let (emit, entry) = (emit.clone(), entry.clone());
    b.connect_clicked(move |_| emit(UpdatesAction::EditSource(Box::new(entry.clone()))));
    b
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn progress_text() {
        let p = Progress {
            downloaded: 50_000_000,
            total: Some(100_000_000),
            bytes_per_sec: 10_000_000,
            delta_saved: 0,
        };
        let (amount, eta, fraction) = describe(&p);
        assert!(amount.contains('/'));
        assert_eq!(eta, "5 s left");
        assert!((fraction - 0.5).abs() < f64::EPSILON);
        // Bytes reused by a delta update count as done.
        let delta = describe(&Progress {
            delta_saved: 30_000_000,
            ..p
        });
        assert_eq!(delta.1, "2 s left");
        assert!((delta.2 - 0.8).abs() < 1e-9);
        let unknown = describe(&Progress { total: None, ..p });
        assert_eq!(unknown.1, "");
    }
}
