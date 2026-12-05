//! Rows of the updates list. A row shows the version change, where it comes
//! from and what its job is doing, with the one action that makes sense.

use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;
use oxilift_core::updates::{FailureReason, JobState};

use super::{Emit, UpdatesAction, UpdatesPage};
use crate::backend::Entry;
use crate::i18n::{fill, gettext};
use crate::update_center::{github_source, Pending, Progress, UpdateCenter};
use crate::widgets::{self, ellipsized, hbox, icon_button, label, vbox};

/// The parts of a downloading row that change with progress.
pub(super) struct Live {
    bar: gtk::ProgressBar,
    amount: gtk::Label,
    eta: gtk::Label,
}

impl Live {
    pub fn set_progress(&self, pending: &Pending) {
        let Some(p) = pending.progress else {
            return;
        };
        let (amount, eta, fraction) = describe(&p);
        self.amount.set_text(&amount);
        self.eta.set_text(&eta);
        self.bar.set_fraction(fraction);
    }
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

/// Tile, name and a mono subtitle on the left of every row.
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
    row
}

fn row_heading(
    lead: &gtk::Box,
    controls: Vec<gtk::Widget>,
    adaptive: &adw::BreakpointBin,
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
    if controls.len() > 1 {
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

/// A single label lets versions and download size wrap together.
fn versions(pending: &Pending, entry: &Entry) -> gtk::Widget {
    let a = pending.available.as_ref();
    let from = a
        .and_then(|a| a.current_version.as_deref())
        .or(entry.version.as_deref())
        .unwrap_or("—");
    let mut markup = glib::markup_escape_text(from).to_string();
    if let Some(to) = a.and_then(|a| a.new_version.as_deref()) {
        markup.push_str(&format!(" → <b>{}</b>", glib::markup_escape_text(to)));
    }
    if let Some(size) = a.and_then(|a| a.size) {
        markup.push_str(&format!(
            " · {}",
            widgets::human_size(size).replace(' ', "\u{a0}")
        ));
    }
    let line = widgets::wrapped("", &["ox-mono-small", "ox-muted"]);
    line.set_markup(&markup);
    line.upcast()
}

pub(super) fn available(entry: &Entry, pending: &Pending, page: &UpdatesPage) -> (gtk::Box, Live) {
    let row = row_box();
    let subtitle = vbox(2);
    subtitle.append(&versions(pending, entry));
    if let Some(a) = &pending.available {
        let source = ellipsized(&a.source_label, &["ox-muted", "ox-label"]);
        source.set_wrap(true);
        source.set_wrap_mode(gtk::pango::WrapMode::WordChar);
        source.set_lines(2);
        subtitle.append(&source);
    }
    let id = entry.id().unwrap_or_default().to_owned();
    row.append(&row_heading(
        &lead(entry, &subtitle.upcast()),
        controls(&id, pending, &page.center),
        &page.adaptive,
    ));

    let bar = gtk::ProgressBar::new();
    bar.add_css_class("ox-progress");
    let amount = widgets::wrapped("", &["ox-mono-small", "ox-subtle"]);
    amount.set_hexpand(true);
    let eta = label("", &["ox-mono-small", "ox-subtle"]);
    let live = Live { bar, amount, eta };
    if matches!(pending.job, Some(JobState::Downloading | JobState::Paused)) {
        let progress = vbox(6);
        progress.set_margin_start(44);
        progress.append(&live.bar);
        let line = hbox(8);
        line.append(&live.amount);
        line.append(&live.eta);
        progress.append(&line);
        row.append(&progress);
        live.set_progress(pending);
    }
    match &pending.job {
        Some(JobState::Failed(failure)) if failure.reason == FailureReason::ChecksumMismatch => {
            row.append(&checksum_note(&failure.detail, &page.emit));
        }
        _ => {
            if let Some(note) = note(entry, pending) {
                row.append(&note);
            }
        }
    }
    (row, live)
}

fn checksum_note(detail: &str, emit: &Emit) -> gtk::Box {
    let panel = vbox(6);
    let note = widgets::wrapped(detail, &["ox-muted", "ox-label", "ox-update-note"]);
    note.set_margin_start(44);
    note.set_selectable(true);
    panel.append(&note);
    let log = gtk::Button::with_label(&gettext("View log"));
    log.add_css_class("ox-small");
    log.set_halign(gtk::Align::Start);
    let emit = emit.clone();
    log.connect_clicked(move |_| emit(UpdatesAction::ViewLog));
    panel.append(&log);
    panel
}

/// State label and action buttons for a job.
fn controls(id: &str, pending: &Pending, center: &Rc<UpdateCenter>) -> Vec<gtk::Widget> {
    let act = |icon: &str, name: &str, f: fn(&UpdateCenter, &str)| -> gtk::Widget {
        let b = icon_button(icon, name);
        let (c, id) = (center.clone(), id.to_owned());
        b.connect_clicked(move |_| f(&c, &id));
        b.upcast()
    };
    let text_button = |text: &str, f: fn(&UpdateCenter, &str)| -> gtk::Widget {
        let b = gtk::Button::with_label(text);
        b.add_css_class("ox-small");
        let (c, id) = (center.clone(), id.to_owned());
        b.connect_clicked(move |b| {
            b.set_sensitive(false);
            f(&c, &id);
        });
        b.upcast()
    };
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
        Some(JobState::Staged) => vec![checked(pending)],
        Some(JobState::Installed) => vec![state(&gettext("Installed"), "ox-ok")],
        Some(JobState::Failed(failure)) => vec![
            state(&gettext("Failed"), "ox-error-text"),
            text_button(&retry_label(failure.reason), UpdateCenter::update),
        ],
    }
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
        JobState::Failed(failure) => fill("Update failed: {}", &[&widgets::update_failure_text(failure.reason)]),
        _ => return None,
    };
    let l = widgets::wrapped(&text, &["ox-muted", "ox-label", "ox-update-note"]);
    l.set_margin_start(44);
    Some(l.upcast())
}

/// An app whose check failed (network, rate limit, no matching asset…).
/// A muted row subtitle that wraps instead of widening the page.
fn wrapped(text: &str) -> gtk::Label {
    let l = label(text, &["ox-muted", "ox-label"]);
    l.set_wrap(true);
    l.set_wrap_mode(gtk::pango::WrapMode::WordChar);
    l
}

pub(super) fn check_failed(apps: &[&Entry], reason: &str, emit: &Emit) -> gtk::Widget {
    let row = hbox(12);
    row.add_css_class("ox-update-row");
    let icon = gtk::Image::from_icon_name("dialog-warning-symbolic");
    icon.add_css_class("ox-warn");
    icon.set_valign(gtk::Align::Start);
    icon.set_accessible_role(gtk::AccessibleRole::Presentation);
    row.append(&icon);
    let text = vbox(3);
    text.set_hexpand(true);
    let names = apps
        .iter()
        .map(|app| app.name.as_str())
        .collect::<Vec<_>>()
        .join(", ");
    text.append(&widgets::wrapped(&names, &["ox-row-title"]));
    text.append(&wrapped(reason));
    row.append(&text);
    if let [entry] = apps {
        row.append(&source_button(entry, emit, &gettext("Change source…")));
    }
    row.upcast()
}

pub(super) fn in_app(entry: &Entry) -> gtk::Widget {
    let row = row_box();
    let top = hbox(10);
    let sub = wrapped(&gettext("Updates itself from inside the app"));
    top.append(&lead(entry, &sub.upcast()));
    let chip = label(&gettext("In-app"), &["ox-chip", "unavailable"]);
    chip.set_valign(gtk::Align::Center);
    top.append(&chip);
    row.append(&top);
    row.upcast()
}

pub(super) fn unknown(
    entry: &Entry,
    suggestion: Option<&(String, String)>,
    page: &UpdatesPage,
) -> gtk::Widget {
    let row = row_box();
    let sub = vbox(1);
    match suggestion {
        Some((owner, repo)) => {
            sub.append(&wrapped(&gettext(
                "No update info embedded. Found a likely match:",
            )));
            sub.append(&widgets::wrapped(
                &format!("{owner}/{repo}"),
                &["ox-mono-small"],
            ));
        }
        None => sub.append(&wrapped(&gettext("No update info and no known source"))),
    }
    let chip = label(&gettext("Unknown"), &["ox-chip", "unknown"]);
    let button = match suggestion {
        Some((owner, repo)) => {
            let b = gtk::Button::with_label(&gettext("Use GitHub"));
            let action = UpdatesAction::UseSource {
                id: entry.id().unwrap_or_default().to_owned(),
                source: Some(github_source(owner, repo)),
            };
            let emit = page.emit.clone();
            b.connect_clicked(move |b| {
                b.set_sensitive(false);
                emit(action.clone());
            });
            b
        }
        None => source_button(entry, &page.emit, &gettext("Set source…")),
    };
    button.add_css_class("ox-small");
    row.append(&row_heading(
        &lead(entry, &sub.upcast()),
        vec![chip.upcast(), button.upcast()],
        &page.adaptive,
    ));
    row.upcast()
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
