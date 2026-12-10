use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs::File;
use std::io;
use std::path::Path;

use gtk::{gio, glib, prelude::*};
use oxilift_core::config::{CheckInterval, Config};
use oxilift_core::library::{AppRecord, Library};
use oxilift_core::paths::Paths;
use oxilift_core::updates::{self, Available, Client};
use serde::{Deserialize, Serialize};

use super::check::{check_all, Found};
use super::pending::notification_offer_changed;
use super::LastCheck;
use crate::i18n::plural;

#[derive(Debug, Deserialize, Serialize)]
pub(super) struct CheckResult {
    pub at: u64,
    pub found: Found,
    #[serde(default)]
    // Foreground checks can announce any new offer. A scheduled report
    // only hands over offers the service has not announced itself.
    pub notify_only: Option<Vec<String>>,
}

impl From<Found> for CheckResult {
    fn from(found: Found) -> Self {
        Self {
            at: crate::widgets::now(),
            found,
            notify_only: None,
        }
    }
}

#[derive(Deserialize, Serialize)]
pub(super) struct ScheduledCheck {
    #[serde(flatten)]
    pub result: CheckResult,
    // Keep the last known offer through a failed probe to avoid announcing it again.
    #[serde(default)]
    known: BTreeMap<String, Available>,
}

impl ScheduledCheck {
    pub(super) fn load(state: &Path) -> Option<Self> {
        let bytes = std::fs::read(state.join("scheduled-check.json")).ok()?;
        serde_json::from_slice(&bytes).ok()
    }

    pub(super) fn load_for_import(paths: &Paths) -> io::Result<Option<(Self, File)>> {
        let Some(lease) = updates::try_discovery_lock(paths)? else {
            return Ok(None);
        };
        Ok(Self::load(&paths.state_dir()).map(|report| (report, lease)))
    }

    fn pending_offers(&self, desktop_at: Option<u64>) -> &[String] {
        if Some(self.result.at) > desktop_at {
            self.result.notify_only.as_deref().unwrap_or_default()
        } else {
            &[]
        }
    }

    fn save(&self, state: &Path) -> anyhow::Result<()> {
        oxilift_core::fsutil::write_atomic(
            &state.join("scheduled-check.json"),
            &serde_json::to_vec(self)?,
        )?;
        Ok(())
    }

    fn publish(&mut self, state: &Path, deliver: impl FnOnce(usize) -> bool) -> anyhow::Result<()> {
        self.save(state)?;
        let count = self.result.notify_only.as_ref().map_or(0, Vec::len);
        if count > 0 && deliver(count) {
            self.result.notify_only = Some(Vec::new());
            self.save(state)?;
        }
        Ok(())
    }
}

pub(crate) fn run() -> anyhow::Result<()> {
    let paths = Paths::from_env();
    let config = Config::load(&paths.config_file())?;
    if config.updates.check.seconds().is_none() {
        return Ok(());
    }
    let bus = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE).ok();
    if bus.as_ref().is_some_and(app_is_open) {
        return Ok(());
    }
    crate::i18n::set_language(config.appearance.language.as_deref());
    let Some(_lease) = updates::try_discovery_lock(&paths)? else {
        return Ok(());
    };
    publish_report(&paths, &config, bus)
}

fn publish_report(
    paths: &Paths,
    config: &Config,
    bus: Option<gio::DBusConnection>,
) -> anyhow::Result<()> {
    let Some(mut report) = check_due(paths, config)? else {
        return Ok(());
    };
    if !config.notifications.updates_available {
        report.result.notify_only = Some(Vec::new());
    }
    report.publish(&paths.state_dir(), |count| {
        bus.filter(|bus| !app_is_open(bus))
            .is_some_and(|bus| announce(&bus, count))
    })
}

fn check_due(paths: &Paths, config: &Config) -> anyhow::Result<Option<ScheduledCheck>> {
    let state = paths.state_dir();
    let previous = ScheduledCheck::load(&state);
    let desktop = LastCheck::read(&state.join("last-check.json"));
    let last = desktop
        .at
        .max(previous.as_ref().map(|check| check.result.at));
    if !calendar_due(config.updates.check, last, crate::widgets::now()) {
        return Ok(None);
    }
    if config.updates.skip_metered && gio::NetworkMonitor::default().is_network_metered() {
        return Ok(None);
    }
    let client = Client::new(config.updates.github_token.clone())?;
    let (found, apps) = discover(paths, client)?;
    let pending = previous.as_ref().map_or_else(BTreeSet::new, |report| {
        report.pending_offers(desktop.at).iter().cloned().collect()
    });
    let known = previous_offers(desktop, previous);
    Ok(Some(make_report(found, &apps, known, pending)))
}

fn previous_offers(mut desktop: LastCheck, previous: Option<ScheduledCheck>) -> Found {
    if let Some(ScheduledCheck { result, mut known }) = previous {
        let at = Some(result.at);
        if at < desktop.at {
            known.retain(|id, _| desktop.failures.contains_key(id));
            known.append(&mut desktop.available);
        } else if at > desktop.at {
            desktop.unverified = result.found.unverified;
        }
        desktop.available = known;
    }
    Found {
        available: desktop.available,
        unverified: desktop.unverified,
        ..Found::default()
    }
}

fn discover(paths: &Paths, client: Client) -> anyhow::Result<(Found, Vec<AppRecord>)> {
    let apps = Library::read_apps(paths)?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let mut found = runtime.block_on(async {
        tokio::time::timeout(std::time::Duration::from_secs(240), check_all(client, apps)).await
    })?;
    let apps = Library::read_apps(paths)?;
    found.reconcile(&apps);
    Ok((found, apps))
}

fn make_report(
    mut found: Found,
    apps: &[AppRecord],
    mut previous: Found,
    mut pending: BTreeSet<String>,
) -> ScheduledCheck {
    let current: HashMap<_, _> = apps.iter().map(|app| (&app.id, app)).collect();
    let applies = |id: &String, offer: &mut Available| {
        current.get(id).is_some_and(|app| offer.still_applies(app))
    };
    previous.available.retain(applies);
    previous.unverified.retain(applies);
    let new = found
        .available
        .iter()
        .filter(|(id, offer)| {
            previous
                .available
                .get(*id)
                .is_none_or(|old| notification_offer_changed(old, offer))
        })
        .map(|(id, _)| id.clone());
    pending.extend(new);
    previous
        .available
        .retain(|id, _| found.failures.contains_key(id));
    let mut known = previous.available.clone();
    found.keep_after_network_failure(previous);
    known.extend(found.available.clone());
    pending.retain(|id| found.available.contains_key(id));
    ScheduledCheck {
        result: CheckResult {
            notify_only: Some(pending.into_iter().collect()),
            ..found.into()
        },
        known,
    }
}

fn calendar_due(interval: CheckInterval, last: Option<u64>, now: u64) -> bool {
    // Keep this aligned with the timer's UTC calendar. Comparing elapsed
    // seconds would skip a full period when a previous run finished late.
    let offset = if interval == CheckInterval::Weekly {
        3 * 86_400
    } else {
        0
    };
    interval.seconds().is_some_and(|period| {
        last.is_none_or(|last| {
            let slot = |t: u64| t.saturating_add(offset) / period;
            slot(last) < slot(now)
        })
    })
}

fn app_is_open(bus: &gio::DBusConnection) -> bool {
    use glib::variant::ToVariant;

    bus.call_sync(
        Some("org.freedesktop.DBus"),
        "/org/freedesktop/DBus",
        "org.freedesktop.DBus",
        "NameHasOwner",
        Some(&(crate::APP_ID,).to_variant()),
        None,
        gio::DBusCallFlags::NONE,
        2_000,
        gio::Cancellable::NONE,
    )
    .ok()
    .and_then(|reply| reply.get::<(bool,)>())
        == Some((true,))
}

fn announce(bus: &gio::DBusConnection, count: usize) -> bool {
    use glib::variant::ToVariant;

    let summary = plural("{n} update available", "{n} updates available", count);
    let hints = HashMap::from([("desktop-entry", crate::APP_ID.to_variant())]);
    let arguments = (
        "Oxilift",
        0u32,
        crate::APP_ID,
        summary,
        "",
        Vec::<&str>::new(),
        hints,
        -1i32,
    );
    match bus.call_sync(
        Some("org.freedesktop.Notifications"),
        "/org/freedesktop/Notifications",
        "org.freedesktop.Notifications",
        "Notify",
        Some(&arguments.to_variant()),
        None,
        gio::DBusCallFlags::NONE,
        2_000,
        gio::Cancellable::NONE,
    ) {
        Ok(_) => true,
        Err(error) => {
            tracing::debug!(%error, "could not show background update notification");
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_late_hourly_run_does_not_skip_the_next_hour() {
        assert!(calendar_due(CheckInterval::Hourly, Some(3600 + 92), 7200));
        assert!(calendar_due(CheckInterval::Hourly, Some(7200 - 30), 7200));
        assert!(!calendar_due(CheckInterval::Hourly, Some(7300), 7500));
    }

    #[test]
    fn weekly_windows_begin_on_monday() {
        let monday = 4 * 86_400;
        assert!(!calendar_due(
            CheckInterval::Weekly,
            Some(86_400),
            monday - 1
        ));
        assert!(calendar_due(CheckInterval::Weekly, Some(86_400), monday));
        assert!(!calendar_due(CheckInterval::Never, None, monday));
    }

    #[test]
    fn a_foreground_error_preserves_the_background_offer() {
        let report: ScheduledCheck = serde_json::from_value(serde_json::json!({
            "at": 1,
            "found": { "available": {}, "unverified": {}, "failures": {}, "checked": 0, "examined": {} },
            "known": {
                "editor": {
                    "app_id": "editor",
                    "new_version": "2",
                    "url": "https://example.org/editor.AppImage",
                    "source_label": "Example",
                    "installed": { "sha256": "old", "source": "https://example.org/editor.AppImage" }
                }
            }
        })).unwrap();
        let desktop = serde_json::from_value(serde_json::json!({
            "at": 2, "available": {},
            "check_failures": {
                "editor": {
                    "installed": { "sha256": "old", "source": "https://example.org/editor.AppImage" },
                    "message": "Offline"
                }
            }
        })).unwrap();
        assert_eq!(
            previous_offers(desktop, Some(report)).available["editor"]
                .new_version
                .as_deref(),
            Some("2")
        );
    }

    fn editor_offer() -> (AppRecord, Available) {
        let app = serde_json::from_value(serde_json::json!({
            "id": "editor", "name": "Editor", "path": "/tmp/editor.AppImage",
            "size": 1, "sha256": "old", "kind": "Type2", "arch": "X86_64",
            "update_info": "https://example.org/editor.AppImage",
            "categories": [], "mime_types": [],
            "signature": { "signed": false, "has_key": false },
            "self_updating": false, "settings": {}, "versions": [], "installed_at": 1
        }))
        .unwrap();
        let identity = updates::InstalledIdentity::from_record(&app);
        let offer = serde_json::from_value(serde_json::json!({
            "app_id": "editor", "new_version": "2",
            "url": "https://example.org/editor.AppImage",
            "source_label": "Example", "installed": identity,
        }))
        .unwrap();
        (app, offer)
    }

    #[test]
    fn a_later_scheduled_network_failure_keeps_the_offer_without_announcing_it_again() {
        let (app, offer) = editor_offer();
        let identity = updates::InstalledIdentity::from_record(&app);
        let apps = [app];
        let mut first = make_report(
            Found {
                available: BTreeMap::from([("editor".into(), offer)]),
                ..Found::default()
            },
            &apps,
            Found::default(),
            BTreeSet::new(),
        );
        let state = tempfile::tempdir().unwrap();
        first
            .publish(state.path(), |count| {
                assert_eq!(count, 1);
                true
            })
            .unwrap();
        let failure = serde_json::from_value(serde_json::json!({
            "installed": identity,
            "message": { "kind": "http", "value": { "host": "example.org", "status": 503 } }
        }))
        .unwrap();
        let later = make_report(
            Found {
                failures: BTreeMap::from([("editor".into(), failure)]),
                ..Found::default()
            },
            &apps,
            previous_offers(LastCheck::default(), Some(first)),
            BTreeSet::new(),
        );
        assert!(later.pending_offers(None).is_empty());
        assert_eq!(
            later.result.found.available["editor"]
                .new_version
                .as_deref(),
            Some("2")
        );
        assert!(later.result.found.failures.contains_key("editor"));
    }

    #[test]
    fn an_undelivered_alert_survives_an_unchanged_check_until_gtk_imports_it() {
        let (app, offer) = editor_offer();
        let apps = [app];
        let found = || Found {
            available: BTreeMap::from([("editor".into(), offer.clone())]),
            ..Found::default()
        };
        let state = tempfile::tempdir().unwrap();
        let mut first = make_report(found(), &apps, Found::default(), BTreeSet::new());
        first
            .publish(state.path(), |count| {
                assert_eq!(count, 1);
                false
            })
            .unwrap();
        let first = ScheduledCheck::load(state.path()).unwrap();
        assert_eq!(first.pending_offers(None), ["editor"]);

        let pending = first.pending_offers(None).iter().cloned().collect();
        let previous = previous_offers(LastCheck::default(), Some(first));
        let second = make_report(found(), &apps, previous, pending);
        assert_eq!(second.pending_offers(None), ["editor"]);

        let pending = second
            .pending_offers(Some(second.result.at))
            .iter()
            .cloned()
            .collect();
        let previous = previous_offers(LastCheck::default(), Some(second));
        let third = make_report(found(), &apps, previous, pending);
        assert!(third.pending_offers(None).is_empty());
    }
}
