//! Pure UI-facing state for update discovery and transfer tracking.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::time::Instant;

use oxilift_core::library::AppRecord;
use oxilift_core::updates::{
    Available, Comparison, FailureReason, GithubSuggestion, InstalledIdentity, JobState,
    SuggestionIdentity, UpdateError,
};

use super::check::{installed_apps, CheckFailure, Found};
use super::check_message::CheckMessage;
use super::compare::{CompareState, ComparedRelease, Unverified};
use super::pending::{merge, newly_found, Pending};

#[derive(Debug, Default)]
pub struct State {
    /// By app id.
    pub pending: BTreeMap<String, Pending>,
    /// Releases needing an on-demand file comparison, by app id.
    pub unverified: BTreeMap<String, Unverified>,
    pub(super) compared: BTreeMap<String, ComparedRelease>,
    /// Unix seconds of the last finished check.
    pub last_checked: Option<u64>,
    /// Apps it checked (those with an update source).
    pub checked: usize,
    pub checking: bool,
    /// Check errors by app id.
    pub failures: BTreeMap<String, CheckFailure>,
    pub(super) suggestions: HashMap<String, GithubSuggestion>,
    /// App, filename, and source last looked up this session, matched or not.
    pub(super) searched: HashMap<String, SuggestionIdentity>,
    /// Apps that changed while a check ran.
    pub(super) changed_during_check: HashSet<String>,
    /// File presence from the latest library snapshot applied during a check.
    pub(super) present_during_check: HashMap<String, Instant>,
    pub(super) installed: HashMap<String, InstalledIdentity>,
    pub(super) examined: HashMap<String, InstalledIdentity>,
    pub(super) missing_images: HashSet<String>,
}

/// Downloads in flight, for the sidebar's queue card.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Queue {
    pub active: usize,
    pub total: usize,
    pub downloaded: u64,
    pub size: u64,
    pub bytes_per_sec: u64,
}

impl State {
    pub fn github_suggestion(&self, app: &AppRecord) -> Option<&GithubSuggestion> {
        self.suggestions
            .get(&app.id)
            .filter(|suggestion| suggestion.applies_to(app))
    }

    pub(super) fn allow_unverified(&mut self) {
        for pending in self.pending.values_mut() {
            if matches!(&pending.job, Some(JobState::Failed(failure)) if failure.reason == FailureReason::NoChecksum)
            {
                pending.job = None;
            }
        }
        self.discard_inactive_updates_for_missing_images();
    }

    pub(super) fn reconcile<'a>(&mut self, apps: impl Iterator<Item = &'a AppRecord>) {
        let apps: HashMap<_, _> = apps.map(|app| (app.id.as_str(), app)).collect();
        let current = installed_apps(apps.values().copied());
        let previous = std::mem::replace(&mut self.installed, current);
        let changed = previous != self.installed;
        if self.checking && changed {
            let changed_ids = previous
                .keys()
                .chain(self.installed.keys())
                .filter(|id| previous.get(*id) != self.installed.get(*id));
            self.changed_during_check.extend(changed_ids.cloned());
        }
        self.pending.retain(|id, pending| {
            apps.get(id.as_str()).is_some_and(|app| {
                pending.in_flight()
                    || pending
                        .available
                        .as_ref()
                        .is_none_or(|a| a.still_applies(app))
            })
        });
        self.unverified.retain(|id, entry| {
            apps.get(id.as_str())
                .is_some_and(|app| entry.available.still_applies(app))
        });
        self.compared.retain(|id, entry| {
            apps.get(id.as_str())
                .is_some_and(|app| entry.release.still_applies(app))
        });
        let failures_before = self.failures.len();
        self.failures.retain(|id, failure| {
            apps.get(id.as_str())
                .is_some_and(|app| failure.still_applies(app))
        });
        self.suggestions
            .retain(|id, _| apps.contains_key(id.as_str()));
        self.searched.retain(|id, _| apps.contains_key(id.as_str()));
        if changed || self.failures.len() != failures_before {
            self.checked = 0;
        }
    }

    pub(super) fn observe_present_images<'a>(
        &mut self,
        present: impl Iterator<Item = (&'a str, Instant)>,
    ) {
        self.present_during_check.clear();
        for (id, probed_at) in present {
            if self.checking {
                self.present_during_check.insert(id.to_owned(), probed_at);
            }
            if self
                .failures
                .get(id)
                .is_some_and(|failure| failure.was_missing_before(probed_at))
            {
                self.failures.remove(id);
                self.checked = 0;
            }
        }
    }

    pub(super) fn reconcile_missing_images(&mut self, missing_images: HashSet<String>) {
        if self.missing_images != missing_images {
            self.missing_images = missing_images;
            self.checked = 0;
        }
        self.discard_inactive_updates_for_missing_images();
    }

    pub(super) fn set_job_state(&mut self, app_id: String, state: JobState) {
        let comparison = self.unverified.remove(&app_id);
        let pending = self.pending.entry(app_id).or_default();
        if pending.available.is_none() {
            pending.available = comparison.map(|entry| entry.available);
        }
        if state == JobState::Queued {
            // A new download: drop the previous attempt's results.
            pending.verified = None;
            pending.progress = None;
        }
        pending.job = Some(state);
        self.discard_inactive_updates_for_missing_images();
    }

    pub(super) fn discard_inactive_updates_for_missing_images(&mut self) {
        if !self.missing_images.is_empty() {
            self.pending
                .retain(|id, pending| pending.in_flight() || !self.missing_images.contains(id));
            self.unverified
                .retain(|id, entry| entry.is_comparing() || !self.missing_images.contains(id));
        }
    }

    /// New versions by app id, for the library's update chips; "new
    /// version" when the source doesn't name one.
    pub fn versions(&self) -> HashMap<String, String> {
        self.pending
            .iter()
            .filter_map(|(id, p)| {
                let v = p.available.as_ref()?.new_version.clone();
                Some((
                    id.clone(),
                    v.unwrap_or_else(|| crate::i18n::gettext("new version")),
                ))
            })
            .collect()
    }

    /// Records a finished check and returns apps with new update offers.
    pub(super) fn record(
        &mut self,
        mut found: Found,
        now: u64,
        waiting_retries: &HashSet<String>,
    ) -> Vec<String> {
        let stale = self.stale_during_check(&found);
        self.filter_found(&mut found, &stale, waiting_retries);
        let discarded_failures = self.discard_stale_failures(&mut found, &stale);
        self.apply_cached_comparisons(&mut found, waiting_retries);
        self.last_checked = Some(now);
        self.checked = if stale.is_empty() && !discarded_failures {
            found.checked
        } else {
            0
        };
        self.examined = found.examined;
        self.failures = found.failures;
        let new = newly_found(&self.pending, &found.available);
        merge(&mut self.pending, found.available, |id| {
            !stale.contains(id) && (waiting_retries.contains(id) || self.failures.contains_key(id))
        });
        self.merge_unverified(found.unverified);
        new
    }

    fn merge_unverified(&mut self, found: BTreeMap<String, Available>) {
        self.unverified.retain(|id, entry| {
            !self.pending.contains_key(id)
                && (found.contains_key(id) || (entry.is_active() && self.failures.contains_key(id)))
        });
        for (id, available) in found {
            self.upsert_unverified(id, available);
        }
    }

    fn upsert_unverified(&mut self, id: String, available: Available) {
        if self.pending.contains_key(&id) {
            return;
        }
        match self.unverified.get_mut(&id) {
            Some(existing) if existing.available == available => existing.clear_error(),
            _ => {
                self.unverified.insert(id, Unverified::new(available));
            }
        }
    }

    fn stale_during_check(&mut self, found: &Found) -> HashSet<String> {
        std::mem::take(&mut self.changed_during_check)
            .into_iter()
            .filter(|id| self.installed.get(id) != found.examined.get(id))
            .collect()
    }

    fn filter_found(
        &self,
        found: &mut Found,
        stale: &HashSet<String>,
        waiting_retries: &HashSet<String>,
    ) {
        let keep = |id: &String| {
            !stale.contains(id)
                && !waiting_retries.contains(id)
                && !self.missing_images.contains(id)
        };
        found.available.retain(|id, _| keep(id));
        found.unverified.retain(|id, _| keep(id));
    }

    fn apply_cached_comparisons(&mut self, found: &mut Found, waiting_retries: &HashSet<String>) {
        for (id, candidate) in std::mem::take(&mut found.unverified) {
            let matched = candidate
                .asset_id
                .and_then(|_| self.compared.get(&id).filter(|c| c.release == candidate));
            match matched {
                Some(compared) if compared.same_file => {}
                Some(_) => {
                    found.available.insert(id, candidate);
                }
                None => {
                    self.compared.remove(&id);
                    found.unverified.insert(id, candidate);
                }
            }
        }
        self.compared
            .retain(|id, compared| compared.stays_relevant(id, found, waiting_retries));
    }

    pub(super) fn apply_comparison(
        &mut self,
        app_id: &str,
        candidate: Available,
        result: Result<Comparison, UpdateError>,
    ) -> Option<bool> {
        let active = self
            .unverified
            .get(app_id)
            .is_some_and(|entry| entry.is_comparing() && entry.available == candidate);
        if !active {
            return None;
        }
        if self.missing_images.contains(app_id) {
            self.unverified.remove(app_id);
            return None;
        }
        match result {
            Ok(Comparison::SameFile) => {
                self.unverified.remove(app_id);
                self.remember_comparison(app_id, candidate, true);
                Some(true)
            }
            Ok(Comparison::DifferentFile) => {
                self.unverified.remove(app_id);
                self.remember_comparison(app_id, candidate.clone(), false);
                let pending = self.pending.entry(app_id.to_owned()).or_default();
                if !pending.in_flight() {
                    pending.found(candidate);
                }
                Some(false)
            }
            Err(error) => {
                if let Some(entry) = self.unverified.get_mut(app_id) {
                    entry.state = CompareState::Failed(CheckMessage::from(&error));
                    entry.progress = None;
                }
                None
            }
        }
    }

    fn remember_comparison(&mut self, app_id: &str, release: Available, same_file: bool) {
        if release.asset_id.is_some() {
            self.compared
                .insert(app_id.to_owned(), ComparedRelease { release, same_file });
        } else {
            self.compared.remove(app_id);
        }
    }

    fn discard_stale_failures(&mut self, found: &mut Found, stale: &HashSet<String>) -> bool {
        let present = std::mem::take(&mut self.present_during_check);
        let failures_before = found.failures.len();
        found.failures.retain(|id, failure| {
            !stale.contains(id)
                && !present
                    .get(id)
                    .is_some_and(|probed_at| failure.was_missing_before(*probed_at))
        });
        found.failures.len() != failures_before
    }

    /// Whether the last check reached every app it could (some, and no
    /// failures).
    pub fn all_checked(&self) -> bool {
        self.last_checked.is_some()
            && self.checked > 0
            && self.failures.is_empty()
            && self.missing_images.is_empty()
    }

    /// Apps with an update that isn't downloading or installed yet.
    pub fn idle(&self) -> Vec<String> {
        self.pending
            .iter()
            .filter(|(_, p)| p.is_idle())
            .map(|(id, _)| id.clone())
            .collect()
    }

    /// Downloads to start or retry, and verified updates that can be approved.
    pub fn actionable(&self) -> impl Iterator<Item = &str> {
        self.pending
            .iter()
            .filter(|(_, p)| p.is_actionable())
            .map(|(id, _)| id.as_str())
    }

    pub fn queue(&self) -> Option<Queue> {
        let jobs: Vec<&Pending> = self
            .pending
            .values()
            .filter(|p| {
                matches!(
                    p.job,
                    Some(
                        JobState::Queued
                            | JobState::Downloading
                            | JobState::Paused
                            | JobState::Verifying
                    )
                )
            })
            .collect();
        if jobs.is_empty() {
            return None;
        }
        let progress = |p: &&Pending| p.progress.unwrap_or_default();
        Some(Queue {
            active: jobs
                .iter()
                .filter(|p| p.job == Some(JobState::Downloading))
                .count(),
            total: jobs.len(),
            downloaded: jobs.iter().map(|p| progress(p).done()).sum(),
            size: jobs
                .iter()
                .map(|p| {
                    progress(p)
                        .total
                        .or_else(|| p.available.as_ref().and_then(|a| a.size))
                        .unwrap_or(0)
                })
                .sum(),
            bytes_per_sec: jobs
                .iter()
                .filter(|p| p.job == Some(JobState::Downloading))
                .map(|p| progress(p).bytes_per_sec)
                .sum(),
        })
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use oxilift_core::library::{AppRecord, Library};
    use oxilift_core::paths::Paths;
    use oxilift_core::updates::{self, Available, FailureReason, UpdateFailure};

    use super::*;
    use crate::update_center::cache::{CheckSaver, LastCheck};
    use crate::update_center::Progress;

    fn failed(detail: &str) -> JobState {
        JobState::Failed(UpdateFailure {
            reason: FailureReason::Other,
            detail: detail.into(),
        })
    }

    fn example_update() -> Available {
        serde_json::from_value(serde_json::json!({
            "app_id": "example",
            "url": "https://example.org/app.AppImage",
            "source_label": "Example",
            "installed": { "sha256": "old", "source": "zsync|https://example.org/old.zsync" }
        }))
        .unwrap()
    }

    fn example_app() -> AppRecord {
        serde_json::from_value(serde_json::json!({
            "id": "example", "name": "Example", "path": "/tmp/example.AppImage",
            "size": 1, "sha256": "old", "kind": "Type2", "arch": "X86_64",
            "categories": [], "mime_types": [],
            "signature": { "signed": false, "has_key": false },
            "self_updating": false, "settings": {}, "versions": [], "installed_at": 1
        }))
        .unwrap()
    }

    #[test]
    fn a_new_download_does_not_show_the_previous_attempts_progress() {
        let mut state = State::default();
        state.pending.insert(
            "example".into(),
            Pending {
                available: Some(example_update()),
                job: Some(failed("connection reset")),
                progress: Some(Progress {
                    downloaded: 60,
                    total: Some(100),
                    bytes_per_sec: 8,
                    delta_saved: 0,
                }),
                ..Pending::default()
            },
        );

        state.set_job_state("example".into(), JobState::Queued);

        assert_eq!(state.pending["example"].progress, None);
        assert_eq!(state.queue().map(|queue| queue.downloaded), Some(0));
    }

    #[test]
    fn update_all_includes_verified_downloads_and_recovered_jobs() {
        let mut state = State::default();
        for (id, available, job) in [
            ("available", Some(example_update()), None),
            (
                "downloading",
                Some(example_update()),
                Some(JobState::Downloading),
            ),
            (
                "ready",
                Some(example_update()),
                Some(JobState::AwaitingApproval),
            ),
            ("recovered", None, Some(JobState::AwaitingApproval)),
            ("running", None, Some(JobState::Staged)),
        ] {
            state.pending.insert(
                id.into(),
                Pending {
                    available,
                    job,
                    ..Pending::default()
                },
            );
        }

        assert_eq!(state.idle(), ["available"]);
        assert_eq!(
            state.actionable().collect::<Vec<_>>(),
            ["available", "ready", "recovered"]
        );
    }

    #[test]
    fn library_changes_remove_stale_updates_and_orphaned_errors() {
        let mut state = State::default();
        let mut app = example_app();
        app.update_info = Some("zsync|https://example.org/new.zsync".into());
        state.pending.insert(
            "example".into(),
            Pending {
                available: Some(example_update()),
                ..Pending::default()
            },
        );
        state
            .failures
            .insert("removed".into(), CheckFailure::fixture(&app, "an error"));

        assert_eq!(state.idle(), ["example"]);
        state.reconcile(std::iter::once(&app));
        assert!(state.idle().is_empty());
        assert!(state.failures.is_empty());
    }

    #[test]
    fn restoring_a_file_clears_its_missing_check_failure() {
        let app = example_app();
        let missing: CheckFailure = serde_json::from_value(serde_json::json!({
            "installed": InstalledIdentity::from_record(&app),
            "message": { "kind": "missing_image" },
        }))
        .unwrap();
        let mut state = State {
            last_checked: Some(1),
            checked: 1,
            failures: BTreeMap::from([
                ("restored".into(), missing.clone()),
                ("still-missing".into(), missing),
                (
                    "network-error".into(),
                    CheckFailure::fixture(&app, "network error"),
                ),
            ]),
            ..State::default()
        };

        let probed_at = Instant::now();
        state.observe_present_images(
            [("restored", probed_at), ("network-error", probed_at)].into_iter(),
        );

        assert!(!state.failures.contains_key("restored"));
        assert!(state.failures.contains_key("still-missing"));
        assert!(state.failures.contains_key("network-error"));
        assert_eq!(state.checked, 0);
    }

    #[test]
    fn a_late_missing_file_failure_yields_only_to_a_later_file_probe() {
        let app = example_app();
        let reload_started = Instant::now();
        let observed_at = reload_started + std::time::Duration::from_secs(1);
        let failure = CheckFailure::new(&app, &updates::UpdateError::MissingImage { observed_at });
        let restored_at = observed_at + std::time::Duration::from_secs(1);
        for (probed_at, still_missing) in [(reload_started, true), (restored_at, false)] {
            let mut state = State {
                checking: true,
                ..State::default()
            };
            state.observe_present_images(std::iter::once((app.id.as_str(), probed_at)));
            state.record(
                Found {
                    checked: 1,
                    failures: BTreeMap::from([(app.id.clone(), failure.clone())]),
                    ..Found::default()
                },
                1,
                &HashSet::new(),
            );

            assert_eq!(state.failures.contains_key(&app.id), still_missing);
            assert_eq!(state.checked, usize::from(still_missing));
        }
    }

    #[test]
    fn a_missing_image_loses_its_cached_update_and_ignores_late_results() {
        let mut app = example_app();
        app.settings.update_source = Some("zsync|https://example.org/old.zsync".into());
        let mut state = State::default();
        state.reconcile(std::iter::once(&app));
        let result = || Found {
            checked: 1,
            available: BTreeMap::from([(app.id.clone(), example_update())]),
            examined: installed_apps(std::iter::once(&app)),
            ..Found::default()
        };

        state.record(result(), 1, &HashSet::new());
        assert_eq!(state.idle(), [app.id.clone()]);
        state.reconcile_missing_images(HashSet::from([app.id.clone()]));
        assert!(state.pending.is_empty());

        assert!(state.record(result(), 2, &HashSet::new()).is_empty());
        assert!(state.pending.is_empty());
        assert!(!state.all_checked());

        state.reconcile_missing_images(HashSet::new());
        assert_eq!(state.record(result(), 3, &HashSet::new()), [app.id]);
    }

    #[test]
    fn a_job_that_stops_while_its_image_is_missing_cannot_offer_an_update() {
        let app = example_app();
        let missing = HashSet::from([app.id.clone()]);
        for terminal in [
            JobState::Cancelled,
            JobState::Failed(UpdateFailure {
                reason: FailureReason::NoChecksum,
                detail: String::new(),
            }),
        ] {
            let mut state = State::default();
            state.pending.entry(app.id.clone()).or_default().available = Some(example_update());
            state.set_job_state(app.id.clone(), JobState::Paused);
            state.reconcile_missing_images(missing.clone());
            assert_eq!(state.pending[&app.id].job, Some(JobState::Paused));

            state.set_job_state(app.id.clone(), terminal);
            assert!(state.pending.is_empty());
            assert!(state.actionable().next().is_none());
        }
    }

    #[test]
    fn a_changed_update_source_clears_its_old_check_failure() {
        let mut app = example_app();
        app.settings.update_source = Some("zsync|https://example.org/old.zsync".into());
        let mut state = State {
            last_checked: Some(1),
            checked: 1,
            installed: installed_apps(std::iter::once(&app)),
            examined: installed_apps(std::iter::once(&app)),
            ..State::default()
        };
        state
            .failures
            .insert(app.id.clone(), CheckFailure::fixture(&app, "an error"));
        let last = CheckSaver::default().snapshot(&state);

        app.settings.update_source = None;
        state.reconcile(std::iter::once(&app));

        assert!(state.failures.is_empty());
        assert!(!state.all_checked());

        let root = tempfile::tempdir().unwrap();
        let paths = Paths::under(root.path());
        let cache = root.path().join("last-check.json");
        std::fs::write(&cache, serde_json::to_vec(&last).unwrap()).unwrap();
        oxilift_core::fsutil::write_atomic(
            &paths.library_file(),
            &serde_json::to_vec(&[app]).unwrap(),
        )
        .unwrap();
        let library = Mutex::new(Library::open(paths).unwrap());
        let last = LastCheck::load(&cache, &library);
        assert!(last.failures.is_empty());
        assert_eq!(last.checked, 0);
    }

    #[test]
    fn a_cached_success_does_not_cover_a_new_update_source() {
        let root = tempfile::tempdir().unwrap();
        let paths = Paths::under(root.path());
        let cache = root.path().join("last-check.json");
        let mut app = example_app();
        app.settings.update_source = Some("zsync|https://example.org/old.zsync".into());
        let state = State {
            last_checked: Some(1),
            checked: 1,
            installed: installed_apps(std::iter::once(&app)),
            examined: installed_apps(std::iter::once(&app)),
            ..State::default()
        };
        let check = CheckSaver::default().snapshot(&state);
        std::fs::write(&cache, serde_json::to_vec(&check).unwrap()).unwrap();
        let load = |app: &AppRecord| {
            oxilift_core::fsutil::write_atomic(
                &paths.library_file(),
                &serde_json::to_vec(&[app]).unwrap(),
            )
            .unwrap();
            LastCheck::load(&cache, &Mutex::new(Library::open(paths.clone()).unwrap()))
        };
        assert_eq!(load(&app).checked, 1);

        app.settings.update_source = Some("zsync|https://example.org/new.zsync".into());

        assert_eq!(load(&app).checked, 0);
    }

    #[test]
    fn checks_announce_a_new_release_only_when_it_can_replace_the_current_offer() {
        let mut state = State::default();
        let found = |version: &str| {
            let mut update = example_update();
            update.new_version = Some(version.into());
            Found {
                available: BTreeMap::from([("example".into(), update)]),
                ..Found::default()
            }
        };
        let retries = HashSet::new();
        assert_eq!(state.record(found("2.0"), 1, &retries), ["example"]);
        state.set_job_state("example".into(), JobState::AwaitingApproval);

        assert!(state.record(found("3.0"), 2, &retries).is_empty());
        assert!(state.record(found("3.0"), 3, &retries).is_empty());
        assert_eq!(state.versions()["example"], "2.0");

        state.set_job_state("example".into(), JobState::Cancelled);
        assert_eq!(state.record(found("3.0"), 4, &retries), ["example"]);
        assert_eq!(state.versions()["example"], "3.0");
        assert!(state.record(found("3.0"), 5, &retries).is_empty());
    }

    #[test]
    fn checks_retry_a_permanent_failure_only_when_the_release_changes() {
        let mut state = State::default();
        let found = |update: Available| Found {
            available: BTreeMap::from([("example".into(), update)]),
            ..Found::default()
        };
        state.record(found(example_update()), 1, &HashSet::new());
        state.pending.get_mut("example").unwrap().job = Some(JobState::Failed(UpdateFailure {
            reason: FailureReason::NoChecksum,
            detail: String::new(),
        }));
        assert!(state.idle().is_empty());
        assert_eq!(state.actionable().count(), 0);

        state.record(found(example_update()), 2, &HashSet::new());
        assert!(state.idle().is_empty(), "same release: still fails");

        let mut newer = example_update();
        newer.new_version = Some("2.0".into());
        state.record(found(newer), 3, &HashSet::new());
        assert_eq!(state.idle(), ["example"]);
    }

    #[test]
    fn a_cached_permanent_failure_blocks_the_same_release_after_restart() {
        let root = tempfile::tempdir().unwrap();
        let paths = Paths::under(root.path());
        let mut app = example_app();
        app.settings.update_source = Some("zsync|https://example.org/old.zsync".into());
        let installed = installed_apps(std::iter::once(&app));
        let found = || Found {
            checked: 1,
            available: BTreeMap::from([(app.id.clone(), example_update())]),
            examined: installed.clone(),
            ..Found::default()
        };
        let mut state = State::default();
        state.record(found(), 1, &HashSet::new());
        state.pending.get_mut(&app.id).unwrap().job = Some(JobState::Failed(UpdateFailure {
            reason: FailureReason::WrongArchitecture,
            detail: String::new(),
        }));
        let cache = root.path().join("last-check.json");
        std::fs::write(
            &cache,
            serde_json::to_vec(&CheckSaver::default().snapshot(&state)).unwrap(),
        )
        .unwrap();
        oxilift_core::fsutil::write_atomic(
            &paths.library_file(),
            &serde_json::to_vec(&[&app]).unwrap(),
        )
        .unwrap();
        let library = Mutex::new(Library::open(paths).unwrap());

        let mut reopened = LastCheck::load(&cache, &library).restore(installed.clone());
        reopened.record(found(), 2, &HashSet::new());

        assert!(reopened.idle().is_empty());
        assert!(reopened.pending[&app.id].permanently_failed());
    }

    #[test]
    fn a_check_drops_results_for_retries_requested_after_it_started() {
        let mut state = State::default();
        let found = || Found {
            available: BTreeMap::from([("example".into(), example_update())]),
            ..Found::default()
        };
        state.record(found(), 1, &HashSet::from(["example".into()]));
        assert!(state.idle().is_empty());
        state.record(found(), 2, &HashSet::new());
        assert_eq!(state.idle(), ["example"]);
    }

    #[test]
    fn a_check_cannot_restore_an_error_for_an_app_removed_during_it() {
        let app = example_app();
        let mut state = State {
            checking: true,
            installed: HashMap::from([(app.id.clone(), InstalledIdentity::from_record(&app))]),
            ..State::default()
        };
        state.reconcile(std::iter::empty());
        let found = Found {
            examined: installed_apps(std::iter::once(&app)),
            failures: BTreeMap::from([(app.id.clone(), CheckFailure::fixture(&app, "an error"))]),
            ..Found::default()
        };
        state.record(found, 1, &HashSet::new());
        assert!(state.failures.is_empty());
    }

    #[test]
    fn a_check_does_not_cover_an_app_added_during_it() {
        let app = example_app();
        let mut added = app.clone();
        added.id = "another-app".into();
        let mut state = State {
            checking: true,
            installed: HashMap::from([(app.id.clone(), InstalledIdentity::from_record(&app))]),
            ..State::default()
        };

        state.reconcile([&app, &added].into_iter());
        state.record(
            Found {
                checked: 1,
                examined: installed_apps(std::iter::once(&app)),
                ..Found::default()
            },
            1,
            &HashSet::new(),
        );

        assert!(!state.all_checked());
    }

    #[test]
    fn a_delayed_source_refresh_keeps_the_result_for_the_source_checked() {
        let mut app = example_app();
        let mut state = State {
            checking: true,
            installed: installed_apps(std::iter::once(&app)),
            ..State::default()
        };
        app.settings.update_source = Some("zsync|https://example.org/old.zsync".into());

        state.reconcile(std::iter::once(&app));
        state.record(
            Found {
                checked: 1,
                examined: installed_apps(std::iter::once(&app)),
                available: BTreeMap::from([(app.id.clone(), example_update())]),
                ..Found::default()
            },
            1,
            &HashSet::new(),
        );

        assert_eq!(state.pending[&app.id].available, Some(example_update()));
        assert_eq!(state.checked, 1);
    }

    #[test]
    fn up_to_date_needs_something_checked() {
        let mut state = State {
            last_checked: Some(1),
            ..State::default()
        };
        assert!(!state.all_checked(), "no app has a source");
        state.checked = 2;
        assert!(state.all_checked());
    }
}
