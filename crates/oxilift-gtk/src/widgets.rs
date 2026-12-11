//! Small reusable widgets and formatters shared by the screens.

use std::path::Path;

use gtk::{glib, prelude::*};

use crate::backend::SourceKind;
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

/// A header bar whose title sits at the start. Loose centering sets its
/// minimum width to the sum of its parts.
pub fn header_bar() -> adw::HeaderBar {
    let bar = adw::HeaderBar::new();
    bar.set_centering_policy(adw::CenteringPolicy::Loose);
    bar
}

pub fn wrapping_button(title: &str, wrap_mode: gtk::pango::WrapMode) -> gtk::Button {
    let button = gtk::Button::with_label(title);
    if let Some(caption) = button.child().and_downcast::<gtk::Label>() {
        caption.set_wrap(true);
        caption.set_wrap_mode(wrap_mode);
        // Prefer a full line when there is room, even in a taller container.
        caption.set_natural_wrap_mode(gtk::NaturalWrapMode::None);
        caption.set_justify(gtk::Justification::Center);
    }
    button
}

pub fn feedback_actions(buttons: &[&gtk::Button]) -> gtk::FlowBox {
    let actions = gtk::FlowBox::new();
    actions.set_selection_mode(gtk::SelectionMode::None);
    actions.set_max_children_per_line(3);
    actions.set_row_spacing(8);
    actions.set_column_spacing(8);
    actions.set_halign(gtk::Align::Center);
    for &button in buttons {
        let child = gtk::FlowBoxChild::new();
        child.set_focusable(false);
        child.set_child(Some(button));
        actions.append(&child);
    }
    actions
}

pub fn label(text: &str, classes: &[&str]) -> gtk::Label {
    let l = gtk::Label::new(Some(text));
    l.set_xalign(0.0);
    for c in classes {
        l.add_css_class(c);
    }
    l
}

pub fn count_badge() -> gtk::Label {
    let badge = label("", &["ox-badge"]);
    badge.set_xalign(0.5);
    badge.set_valign(gtk::Align::Center);
    badge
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

pub fn horizontal_strip(child: &impl IsA<gtk::Widget>) -> gtk::ScrolledWindow {
    let scroll = gtk::ScrolledWindow::new();
    scroll.set_policy(gtk::PolicyType::External, gtk::PolicyType::Never);
    scroll.set_overlay_scrolling(false);
    scroll.set_propagate_natural_height(true);
    scroll.set_child(Some(child));
    let weak_scroll = scroll.downgrade();
    scroll.hadjustment().connect_changed(move |_| {
        let weak_scroll = weak_scroll.clone();
        // The viewport can emit changed during allocation, when GTK drops resize requests.
        glib::idle_add_local_once(move || {
            let Some(scroll) = weak_scroll.upgrade() else {
                return;
            };
            let adjustment = scroll.hadjustment();
            // GTK reserves height for the scrollbar only with Always.
            let policy = if adjustment.upper() - adjustment.lower() > adjustment.page_size() {
                gtk::PolicyType::Always
            } else {
                gtk::PolicyType::External
            };
            scroll.set_policy(policy, gtk::PolicyType::Never);
        });
    });
    scroll
}

/// Whether keyboard focus in `widget`'s window is in a text field, where
/// Escape belongs to the field.
pub fn typing(widget: &impl IsA<gtk::Widget>) -> bool {
    widget
        .root()
        .and_then(|r| r.focus())
        .is_some_and(|f| f.is::<gtk::Text>() || f.is::<gtk::TextView>())
}

/// A libadwaita breakpoint can hide its content for a frame when it changes layout.
pub fn hidden_by_breakpoint(widget: &impl IsA<gtk::Widget>) -> bool {
    std::iter::successors(widget.parent(), |parent| parent.parent()).any(|parent| {
        !parent.is_child_visible()
            && parent
                .parent()
                .is_some_and(|bin| bin.is::<adw::BreakpointBin>())
    })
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

pub fn width_breakpoint(max_width: f64, owner: &impl IsA<gtk::Widget>) -> adw::Breakpoint {
    width_breakpoint_with_text_allowance(max_width, 240.0, owner)
}

pub fn width_breakpoint_with_text_allowance(
    max_width: f64,
    text_allowance: f64,
    owner: &impl IsA<gtk::Widget>,
) -> adw::Breakpoint {
    let owner = owner.as_ref();
    let settings = owner.settings();
    let condition = move |settings: &gtk::Settings| {
        let allowance = (text_scale(settings) - 1.0) * text_allowance;
        adw::BreakpointCondition::new_length(
            adw::BreakpointConditionLengthType::MaxWidth,
            max_width + allowance,
            adw::LengthUnit::Sp,
        )
    };
    let breakpoint = adw::Breakpoint::new(condition(&settings));
    let weak = breakpoint.downgrade();
    let weak_owner = owner.downgrade();
    let handler = settings.connect_gtk_font_name_notify(move |settings| {
        if let Some((_owner, breakpoint)) = weak_owner.upgrade().zip(weak.upgrade()) {
            breakpoint.set_condition(Some(&condition(settings)));
        }
    });
    let settings = settings.downgrade();
    // A breakpoint can outlive the widget whose layout it controls.
    owner.add_weak_ref_notify_local(move || {
        if let Some(settings) = settings.upgrade() {
            settings.disconnect(handler);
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
    let frame = gtk::Overlay::new();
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
            pic.set_can_shrink(true);
            // The image fills the square without contributing its natural width.
            frame.add_overlay(&pic);
        }
        None => {
            frame.add_css_class(&format!("ox-tint-{}", tint_index(name)));
            let initials = monogram(name);
            if initials.is_empty() {
                let icon = gtk::Image::from_icon_name("application-x-executable-symbolic");
                icon.set_pixel_size(size / 2);
                frame.set_child(Some(&icon));
            } else {
                let mono = gtk::Label::new(Some(&initials));
                mono.set_xalign(0.5);
                mono.set_yalign(0.5);
                frame.set_child(Some(&mono));
            }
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

pub fn source_label(kind: SourceKind) -> String {
    match kind {
        SourceKind::GitHub => "GitHub".into(),
        SourceKind::Codeberg => "Codeberg".into(),
        SourceKind::GitLab => "GitLab".into(),
        SourceKind::Https => "HTTPS".into(),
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
    // Compare the rounded number so 999.96 kB reads 1.0 MB, not 1000 kB.
    while value.round() >= 1000.0 && unit < UNITS.len() - 1 {
        value /= 1000.0;
        unit += 1;
    }
    if unit == 0 || (value * 10.0).round() >= 1000.0 {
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
    let Some(secs) = now.checked_sub(then) else {
        return gettext("Unknown");
    };
    let n = |v: u64| usize::try_from(v).unwrap_or(usize::MAX);
    if secs < 60 {
        return gettext("Just now");
    }
    if secs < 3_600 {
        return plural("{n} min ago", "{n} min ago", n(secs / 60));
    }
    let days = local_calendar_days(then, now, &glib::TimeZone::local()).unwrap_or(secs / 86_400);
    match days {
        0 => gettext("Today"),
        1 => gettext("Yesterday"),
        2..=6 => plural("{n} day ago", "{n} days ago", n(days)),
        7..=13 => gettext("Last week"),
        14..=29 => plural("{n} week ago", "{n} weeks ago", n(days / 7)),
        30..=364 => plural("{n} month ago", "{n} months ago", n(days / 30)),
        _ => plural("{n} year ago", "{n} years ago", n(days / 365)),
    }
}

fn local_calendar_days(then: u64, now: u64, zone: &glib::TimeZone) -> Option<u64> {
    let day = |unix: u64| {
        let unix = i64::try_from(unix).ok()?;
        let interval = zone.find_interval(glib::TimeType::Universal, unix);
        // Use the UTC offset at each event so a clock change cannot shift its date.
        let local = unix.checked_add(i64::from(zone.offset(interval)))?;
        Some(local.div_euclid(86_400))
    };
    u64::try_from(day(now)? - day(then)?).ok()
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

pub fn dialog_cancelled(error: &gtk::glib::Error) -> bool {
    error.matches(gtk::gio::IOErrorEnum::Cancelled)
        || matches!(
            error.kind(),
            Some(gtk::DialogError::Cancelled | gtk::DialogError::Dismissed)
        )
}

/// An error for a toast: library errors the user can act on in their
/// language, anything else as its chain.
pub fn error_text(e: &anyhow::Error) -> String {
    use oxilift_core::library::LibraryError;
    use oxilift_core::updates::{FailureReason, UpdateError};
    if let Some(text) = e.downcast_ref().map(inspect_error_text) {
        return text;
    }
    match e.downcast_ref::<UpdateError>() {
        Some(UpdateError::AppChanged(_) | UpdateError::SourceChanged(_)) => {
            return update_failure_text(FailureReason::AppChanged);
        }
        Some(UpdateError::SelfUpdating) => return gettext("This app updates itself."),
        _ => {}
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

    #[gtk::test]
    #[ignore = "requires a GTK display"]
    async fn horizontal_strip_scrollbar_tracks_content_width() {
        let label = gtk::Label::new(None);
        let strip = horizontal_strip(&label);
        let layout = vbox(0);
        layout.append(&strip);
        let window = gtk::Window::builder()
            .default_width(360)
            .default_height(180)
            .child(&layout)
            .build();
        window.present();

        let adjustment = strip.hadjustment();
        let scrollbar = strip.hscrollbar();
        let state = || {
            (
                adjustment.upper() > adjustment.page_size(),
                scrollbar.is_mapped(),
            )
        };
        for (text, overflow) in [
            ("First filter".to_owned(), false),
            ("Filter ".repeat(20), true),
            ("First filter".to_owned(), false),
        ] {
            label.set_text(&text);
            for _ in 0..100 {
                if adjustment.page_size() > 0.0 && state() == (overflow, overflow) {
                    break;
                }
                glib::timeout_future(std::time::Duration::from_millis(10)).await;
            }
            assert!(adjustment.page_size() > 0.0);
            assert_eq!(state(), (overflow, overflow));
        }
        window.close();
    }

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
    fn stale_source_suggestion_errors_tell_the_user_to_check_again() {
        use oxilift_core::updates::UpdateError;
        for error in [
            UpdateError::AppChanged("demo".into()),
            UpdateError::SourceChanged("demo".into()),
        ] {
            assert_eq!(
                error_text(&error.into()),
                update_failure_text(oxilift_core::updates::FailureReason::AppChanged)
            );
        }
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
        assert_eq!(relative_time(Some(10), 9), "Unknown");
        assert_eq!(relative_time(Some(10), 10), "Just now");
        assert_eq!(relative_time(Some(100), 220), "2 min ago");
        assert_eq!(relative_time(Some(0), 86_400 * 3), "3 days ago");
        assert_eq!(relative_time(Some(0), 86_400 * 8), "Last week");
    }

    #[test]
    fn sizes_that_round_up_use_the_next_unit_or_precision() {
        assert_eq!(human_size(1_000), "1.0 kB");
        assert_eq!(human_size(99_949), "99.9 kB");
        assert_eq!(human_size(99_950), "100 kB");
        assert_eq!(human_size(999_499), "999 kB");
        assert_eq!(human_size(999_500), "1.0 MB");
        assert_eq!(human_size(99_960), "100 kB");
        assert_eq!(human_size(999_960), "1.0 MB");
        assert_eq!(human_size(999_999_999), "1.0 GB");
    }

    #[test]
    fn relative_time_distinguishes_yesterday_after_local_midnight() {
        let zone = glib::TimeZone::local();
        let timestamp = |day, hour| {
            glib::DateTime::new(&zone, 2026, 2, day, hour, 15, 0.0)
                .unwrap()
                .to_unix() as u64
        };
        assert_eq!(
            relative_time(Some(timestamp(10, 23)), timestamp(11, 1)),
            "Yesterday"
        );
    }

    #[test]
    fn local_calendar_day_stays_the_same_when_the_clock_falls_back() {
        let zone = glib::TimeZone::new(Some("EST5EDT,M3.2.0,M11.1.0"));
        let timestamp = |hour| {
            glib::DateTime::new(&zone, 2026, 11, 1, hour, 15, 0.0)
                .unwrap()
                .to_unix() as u64
        };
        let (then, now) = (timestamp(0), timestamp(23));
        assert_eq!(now - then, 86_400);
        assert_eq!(local_calendar_days(then, now, &zone), Some(0));
    }
}
