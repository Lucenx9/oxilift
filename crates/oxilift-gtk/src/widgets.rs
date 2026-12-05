//! Small reusable widgets and formatters shared by the screens.

use std::path::Path;

use gtk::prelude::*;

use crate::backend::{Entry, SourceKind, Status};
use crate::i18n::{fill, gettext, plural};

/// Icon-only button: always has a tooltip and an accessible name.
pub fn icon_button(icon: &str, label: &str) -> gtk::Button {
    let b = gtk::Button::from_icon_name(icon);
    b.add_css_class("flat");
    b.add_css_class("ox-icon");
    b.set_tooltip_text(Some(label));
    b.update_property(&[gtk::accessible::Property::Label(label)]);
    b.set_valign(gtk::Align::Center);
    b
}

/// A header bar whose title sits at the start (as in the mockups). Loose
/// centering keeps its minimum width the sum of its parts, not twice the
/// wider side.
pub fn header_bar() -> adw::HeaderBar {
    let bar = adw::HeaderBar::new();
    bar.set_centering_policy(adw::CenteringPolicy::Loose);
    bar
}

pub fn label(text: &str, classes: &[&str]) -> gtk::Label {
    let l = gtk::Label::new(Some(text));
    l.set_xalign(0.0);
    for c in classes {
        l.add_css_class(c);
    }
    l
}

/// Single-line label that ellipsizes (for paths and names).
/// A label cut in the middle when short of room. Its full text shows as a
/// tooltip only when it is actually cut; a tooltip set later wins.
pub fn ellipsized(text: &str, classes: &[&str]) -> gtk::Label {
    let l = label(text, classes);
    l.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
    l.set_has_tooltip(true);
    l.connect_query_tooltip(|l, _, _, _, tip| {
        if l.tooltip_text().is_some() || !l.layout().is_ellipsized() {
            return false;
        }
        tip.set_text(Some(&l.text()));
        true
    });
    l
}

pub fn wrapped(text: &str, classes: &[&str]) -> gtk::Label {
    let l = label(text, classes);
    l.set_wrap(true);
    l.set_wrap_mode(gtk::pango::WrapMode::WordChar);
    l
}

/// Whether keyboard focus in `widget`'s window is in a text field, where
/// Escape belongs to the field.
pub fn typing(widget: &impl IsA<gtk::Widget>) -> bool {
    widget
        .root()
        .and_then(|r| r.focus())
        .is_some_and(|f| f.is::<gtk::Text>() || f.is::<gtk::TextView>())
}

pub fn hbox(spacing: i32) -> gtk::Box {
    gtk::Box::new(gtk::Orientation::Horizontal, spacing)
}

pub fn vbox(spacing: i32) -> gtk::Box {
    gtk::Box::new(gtk::Orientation::Vertical, spacing)
}

/// Allow more room for text controls when the GTK font exceeds the 10 pt
/// token baseline. Sp handles DPI and the desktop's text-scale setting.
/// The UI font size relative to the 10 pt the layout is drawn for
/// (never below 1).
pub fn text_scale(settings: &gtk::Settings) -> f64 {
    let font = settings
        .gtk_font_name()
        .map(|name| gtk::pango::FontDescription::from_string(&name));
    let points = font.map_or(10.0, |font| {
        let size = f64::from(font.size()) / f64::from(gtk::pango::SCALE);
        if font.is_size_absolute() {
            size * 0.75
        } else {
            size
        }
    });
    (points / 10.0).max(1.0)
}

pub fn width_breakpoint(max_width: f64, settings: &gtk::Settings) -> adw::Breakpoint {
    let condition = move |settings: &gtk::Settings| {
        let allowance = (text_scale(settings) - 1.0) * 240.0;
        adw::BreakpointCondition::new_length(
            adw::BreakpointConditionLengthType::MaxWidth,
            max_width + allowance,
            adw::LengthUnit::Sp,
        )
    };
    let breakpoint = adw::Breakpoint::new(condition(settings));
    let weak = breakpoint.downgrade();
    settings.connect_gtk_font_name_notify(move |settings| {
        if let Some(breakpoint) = weak.upgrade() {
            breakpoint.set_condition(Some(&condition(settings)));
        }
    });
    breakpoint
}

/// App icon clipped to the design's rounded square, or a tinted monogram.
pub fn app_tile(name: &str, icon: Option<&Path>, size: i32) -> gtk::Widget {
    tile(name, icon.and_then(cached_texture), size)
}

thread_local! {
    static TEXTURES: std::cell::RefCell<std::collections::HashMap<std::path::PathBuf, gtk::gdk::Texture>> =
        std::cell::RefCell::default();
}

/// Icons decoded off the GTK thread (library snapshot, install), so rows
/// never read files. A miss shows the monogram until the next snapshot.
fn cached_texture(path: &Path) -> Option<gtk::gdk::Texture> {
    TEXTURES.with(|c| c.borrow().get(path).cloned())
}

/// Adds one decoded icon (an app just installed) to the cache.
pub fn remember_icon(path: std::path::PathBuf, texture: gtk::gdk::Texture) {
    TEXTURES.with(|c| c.borrow_mut().insert(path, texture));
}

/// Replaces the icon cache with a snapshot's decoded icons.
pub fn set_icons(icons: Vec<(std::path::PathBuf, gtk::gdk::Texture)>) {
    TEXTURES.with(|c| *c.borrow_mut() = icons.into_iter().collect());
}

/// Same, from an already decoded icon.
pub fn app_tile_texture(name: &str, texture: Option<gtk::gdk::Texture>, size: i32) -> gtk::Widget {
    tile(name, texture, size)
}

fn tile(name: &str, texture: Option<gtk::gdk::Texture>, size: i32) -> gtk::Widget {
    let frame = gtk::Box::new(gtk::Orientation::Vertical, 0);
    frame.set_size_request(size, size);
    frame.set_overflow(gtk::Overflow::Hidden);
    frame.set_valign(gtk::Align::Center);
    frame.set_halign(gtk::Align::Center);
    frame.add_css_class("ox-app-tile");
    match size {
        s if s >= 56 => frame.add_css_class("hero"),
        s if s >= 40 => frame.add_css_class("large"),
        _ => {}
    }
    match texture {
        Some(texture) => {
            let pic = gtk::Picture::for_paintable(&texture);
            pic.set_content_fit(gtk::ContentFit::Contain);
            pic.set_size_request(size, size);
            pic.set_can_shrink(true);
            frame.append(&pic);
        }
        None => {
            frame.add_css_class(&format!("ox-tint-{}", tint_index(name)));
            let mono = gtk::Label::new(Some(&monogram(name)));
            mono.set_size_request(size, size);
            mono.set_xalign(0.5);
            mono.set_yalign(0.5);
            frame.append(&mono);
        }
    }
    frame.update_property(&[gtk::accessible::Property::Label(name)]);
    frame.upcast()
}

pub fn monogram(name: &str) -> String {
    let mut chars = name.chars().filter(|c| c.is_alphanumeric());
    let first: String = chars
        .next()
        .map(|c| c.to_uppercase().collect())
        .unwrap_or_default();
    first + &chars.next().map(String::from).unwrap_or_default()
}

fn tint_index(name: &str) -> usize {
    name.bytes().fold(0usize, |acc, b| {
        acc.wrapping_mul(31).wrapping_add(b as usize)
    }) % 8
}

/// Status chip; never color-only (always text, plus a dot or an arrow).
pub fn status_chip(entry: &Entry) -> gtk::Widget {
    if entry.missing {
        let chip = label(&gettext("File missing"), &["ox-chip", "failed"]);
        chip.set_tooltip_text(Some(&fill(
            "Not found at {}",
            &[&entry.path.display().to_string()],
        )));
        return valign_center(chip.upcast());
    }
    if let Some(next) = &entry.update {
        let chip = ellipsized(
            &format!("↑ {next}"),
            &["ox-chip", "update", "ox-mono-small"],
        );
        chip.set_max_width_chars(14);
        chip.set_tooltip_text(Some(&fill("Update to {} available", &[next])));
        return valign_center(chip.upcast());
    }
    match entry.status {
        Status::Integrated => {
            let b = hbox(6);
            b.add_css_class("ox-integrated");
            let dot = gtk::Box::new(gtk::Orientation::Horizontal, 0);
            dot.add_css_class("ox-dot");
            dot.set_valign(gtk::Align::Center);
            b.append(&dot);
            b.append(&gtk::Label::new(Some(&gettext("Integrated"))));
            valign_center(b.upcast())
        }
        Status::NotIntegrated => {
            valign_center(label(&gettext("Not integrated"), &["ox-chip", "neutral"]).upcast())
        }
        Status::Unmanaged => {
            valign_center(label(&gettext("Unmanaged"), &["ox-chip", "unmanaged"]).upcast())
        }
    }
}

fn valign_center(w: gtk::Widget) -> gtk::Widget {
    w.set_valign(gtk::Align::Center);
    w.set_halign(gtk::Align::Start);
    w
}

pub fn source_label(kind: SourceKind) -> String {
    match kind {
        SourceKind::GitHub => "GitHub".into(),
        SourceKind::Zsync => "zsync".into(),
        SourceKind::InApp => gettext("In-app"),
        SourceKind::Unknown => gettext("Unknown"),
    }
}

/// `118 MB`, `2.9 GB` (decimal units, like GNOME Files).
pub fn human_size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "kB", "MB", "GB", "TB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1000.0 && unit < UNITS.len() - 1 {
        value /= 1000.0;
        unit += 1;
    }
    if unit == 0 || value >= 100.0 {
        format!("{value:.0} {}", UNITS[unit])
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

/// `2 min ago`, `Today`, `Yesterday`, `3 days ago`, `Last week`…
pub fn relative_time(then: Option<u64>, now: u64) -> String {
    let Some(then) = then else {
        return gettext("Never");
    };
    let secs = now.saturating_sub(then);
    let days = secs / 86_400;
    let n = |v: u64| usize::try_from(v).unwrap_or(usize::MAX);
    match secs {
        0..=59 => gettext("Just now"),
        60..=3_599 => plural("{n} min ago", "{n} min ago", n(secs / 60)),
        3_600..=86_399 => gettext("Today"),
        _ => match days {
            1 => gettext("Yesterday"),
            2..=6 => plural("{n} day ago", "{n} days ago", n(days)),
            7..=13 => gettext("Last week"),
            14..=29 => plural("{n} week ago", "{n} weeks ago", n(days / 7)),
            30..=364 => plural("{n} month ago", "{n} months ago", n(days / 30)),
            _ => plural("{n} year ago", "{n} years ago", n(days / 365)),
        },
    }
}

/// "Checked just now", "Checked 5 min ago"… as whole phrases, so they
/// translate.
pub fn checked_ago(secs: u64) -> String {
    let n = |v: u64| usize::try_from(v).unwrap_or(usize::MAX);
    match secs {
        0..=59 => gettext("Checked just now"),
        60..=3_599 => plural("Checked {n} min ago", "Checked {n} min ago", n(secs / 60)),
        3_600..=86_399 => plural(
            "Checked {n} hour ago",
            "Checked {n} hours ago",
            n(secs / 3_600),
        ),
        _ => plural(
            "Checked {n} day ago",
            "Checked {n} days ago",
            n(secs / 86_400),
        ),
    }
}

pub fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// An error for a toast: library errors the user can act on in their
/// language, anything else as its chain.
pub fn error_text(e: &anyhow::Error) -> String {
    use oxilift_core::library::LibraryError;
    if let Some(text) = e.downcast_ref().map(inspect_error_text) {
        return text;
    }
    match e.downcast_ref::<LibraryError>() {
        Some(LibraryError::Running(name)) => fill("Quit {} first, then try again.", &[name]),
        Some(LibraryError::Changed(name)) => fill(
            "{} changed since you looked at it. Have a look again.",
            &[name],
        ),
        _ => format!("{e:#}"),
    }
}

/// Why a file couldn't be inspected, in the user's language. The
/// technical detail stays in the log.
fn inspect_error_text(e: &oxilift_core::appimage::InspectError) -> String {
    use oxilift_core::appimage::InspectError as E;
    tracing::info!("inspect: {e}");
    match e {
        E::Io(io) if io.kind() == std::io::ErrorKind::PermissionDenied => {
            gettext("You don’t have permission to read this file.")
        }
        E::Io(_) => gettext("Oxilift couldn’t read this file."),
        E::NotAppImage(_) => gettext("This file isn’t an AppImage."),
        E::Payload(_) => gettext(
            "This AppImage’s contents can’t be read. The file may be damaged or incomplete.",
        ),
    }
}

/// A check error in the user's language, for the *Couldn’t check* list.
pub fn update_error_text(e: &oxilift_core::updates::UpdateError) -> String {
    use oxilift_core::updates::UpdateError as E;
    let host = |r: &reqwest::Error| r.url().and_then(|u| u.host_str()).map(str::to_owned);
    match e {
        E::SelfUpdating => gettext("This app updates itself."),
        E::UnknownSource => gettext("No supported update source."),
        E::NoAsset(pattern) => fill("The latest release has no file matching {}.", &[pattern]),
        E::NoChecksum => {
            gettext("The publisher lists no SHA-256 checksum, so the download can’t be verified.")
        }
        E::ChecksumMismatch { .. } => {
            gettext("The download doesn’t match the publisher’s checksum; it was discarded.")
        }
        E::SizeMismatch { .. } => gettext("The download has the wrong size; it was discarded."),
        E::HttpTimeout(r) => match host(r) {
            Some(h) => fill("{} didn’t answer in time.", &[&h]),
            None => gettext("The server didn’t answer in time."),
        },
        E::Http(r) => match (r.status(), host(r)) {
            // Unauthenticated API calls are limited to 60 an hour.
            (Some(status), Some(h))
                if h == "api.github.com" && matches!(status.as_u16(), 403 | 429) =>
            {
                gettext("GitHub’s hourly request limit was reached. Try again later.")
            }
            (Some(status), Some(h)) if matches!(status.as_u16(), 404 | 410) => fill(
                "{} doesn’t have the update file. The app’s update source may be out of date.",
                &[&h],
            ),
            (Some(status), Some(h)) if status.is_server_error() => {
                fill("{} had a server error. Try again later.", &[&h])
            }
            (Some(status), Some(h)) => fill("{} answered {}.", &[&h, status.as_str()]),
            (None, Some(h)) => fill("Couldn’t reach {}.", &[&h]),
            _ => gettext("Couldn’t reach the server."),
        },
        E::AppChanged(_) | E::SourceChanged(_) => {
            gettext("The app changed since the check; check again.")
        }
        E::Cancelled => gettext("Cancelled."),
        other => other.to_string(),
    }
}

pub fn update_failure_text(reason: oxilift_core::updates::FailureReason) -> String {
    use oxilift_core::updates::FailureReason as F;
    match reason {
        F::NoChecksum => {
            gettext("The publisher lists no SHA-256 checksum, so the download can’t be verified.")
        }
        F::ChecksumMismatch => {
            gettext("The download doesn’t match the publisher’s checksum; it was discarded.")
        }
        F::SizeMismatch => gettext("The download has the wrong size; it was discarded."),
        F::ImageTooLarge => gettext("The AppImage is too large to download."),
        F::WrongApp => gettext("The download is for a different app."),
        F::WrongArchitecture => gettext("The download is for a different architecture."),
        F::AppChanged => gettext("The app changed since the check; check again."),
        F::Network => gettext("Couldn’t reach the server."),
        F::Timeout => gettext("The server didn’t answer in time."),
        F::InvalidDownload => gettext("The publisher’s update file could not be read."),
        F::Other => gettext("See the log for details."),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Inspection failures reach the import screen as plain sentences,
    /// even through added context.
    #[test]
    fn inspect_errors_are_sentences() {
        use oxilift_core::appimage::InspectError;
        let e = anyhow::Error::from(InspectError::NotAppImage("file is too small".into()))
            .context("reading x.AppImage");
        assert_eq!(error_text(&e), "This file isn’t an AppImage.");
    }

    #[test]
    fn formats() {
        assert_eq!(human_size(118_000_000), "118 MB");
        assert_eq!(human_size(2_900_000_000), "2.9 GB");
        assert_eq!(human_size(999), "999 B");
        assert_eq!(monogram("Obsidian"), "Ob");
        assert_eq!(monogram("LM Studio"), "LM");
        assert_eq!(monogram("balenaEtcher"), "Ba");
        assert_eq!(relative_time(None, 10), "Never");
        assert_eq!(relative_time(Some(100), 220), "2 min ago");
        assert_eq!(relative_time(Some(0), 86_400 * 3), "3 days ago");
        assert_eq!(relative_time(Some(0), 86_400 * 8), "Last week");
    }
}
