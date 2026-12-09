//! The UI's view of updates: what was found, what each download is doing,
//! and when we last checked. Wraps `oxilift_core::updates` (the checker
//! `Client` and the download/verify/apply `Updater`) and turns its events
//! into [`Change`]s on the GTK thread.

use std::cell::{Cell, Ref, RefCell};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::rc::{Rc, Weak};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use anyhow::{anyhow, Result};
use gtk::glib;
use oxilift_core::config::{CheckInterval, Config, UpdatePolicy};
use oxilift_core::library::{AppRecord, Library};
use oxilift_core::paths::Paths;
use oxilift_core::updates::{
    Available, Checksum, Client, Comparison, FailureReason, GithubSuggestion, HistoryEntry,
    InstalledIdentity, JobState, SuggestionIdentity, UpdateError, UpdateEvent, Updater,
    UpdaterConfig,
};
use tokio::sync::{mpsc, watch};

use crate::backend::{blocking, lock, runtime, Entry, SourceKind};

mod cache;
mod check;
pub(crate) mod check_message;
mod compare;

use cache::LastCheck;
use check::{check_all, installed_apps, is_due, CheckFailure, Found};
use check_message::CheckMessage;
pub use compare::Unverified;
use compare::{
    run_comparison, ActiveComparison, CompareMessage, CompareRequest, CompareState, ComparedRelease,
};

/// What changed, so screens can refresh just enough.
#[derive(Debug, Clone)]
pub enum Change {
    /// The list of updates or a job's state changed.
    List,
    /// Download progress for one app.
    Progress(String),
    /// An update was installed; the library needs reloading.
    Installed(String),
    /// A check found updates for these apps that weren't known before.
    Found(Vec<String>),
    /// An update failed: app id and why.
    Failed(String, String),
    /// An on-demand file comparison finished for an unverified release.
    Compared { app_id: String, same_file: bool },
}

pub use oxilift_core::updates::DownloadProgress as Progress;

/// One app with an update: what was found and what its job is doing.
#[derive(Debug, Clone, Default)]
pub struct Pending {
    /// `None` for a job recovered at startup (staged before a restart).
    pub available: Option<Available>,
    pub job: Option<JobState>,
    pub progress: Option<Progress>,
    /// Once downloaded: whether it was checked against a published checksum.
    pub verified: Option<bool>,
}

impl Pending {
    fn permanently_failed(&self) -> bool {
        matches!(&self.job, Some(JobState::Failed(failure)) if failure.reason.is_permanent())
    }

    /// Downloading or verifying: not yet waiting for approval.
    fn downloading(&self) -> bool {
        matches!(
            self.job,
            Some(JobState::Queued | JobState::Downloading | JobState::Paused | JobState::Verifying)
        )
    }

    fn is_idle(&self) -> bool {
        self.available.is_some()
            && match &self.job {
                None | Some(JobState::Cancelled) => true,
                Some(JobState::Failed(failure)) => !failure.reason.is_permanent(),
                Some(_) => false,
            }
    }

    pub(crate) fn is_actionable(&self) -> bool {
        self.is_idle() || self.job == Some(JobState::AwaitingApproval)
    }

    pub(crate) fn is_ready_to_download(&self) -> bool {
        self.available.is_some() && matches!(self.job, None | Some(JobState::Cancelled))
    }

    /// Takes a check's find; a release that failed for good gets another
    /// try only once the publisher changes it.
    fn found(&mut self, available: Available) {
        let changed = self.available.as_ref() != Some(&available);
        if changed && self.permanently_failed() {
            self.job = None;
        }
        self.available = Some(available);
    }

    fn can_start_without_check(&mut self) -> bool {
        if let Some(JobState::Failed(failure)) = &self.job {
            if !failure.reason.is_permanent() {
                self.available = None;
            }
            return false;
        }
        self.available.is_some()
    }
}

#[derive(Debug, Default)]
pub struct State {
    /// By app id.
    pub pending: BTreeMap<String, Pending>,
    /// Releases needing an on-demand file comparison, by app id.
    pub unverified: BTreeMap<String, Unverified>,
    /// Previous on-demand comparisons, keyed by app id.
    compared: BTreeMap<String, ComparedRelease>,
    /// Unix seconds of the last finished check.
    pub last_checked: Option<u64>,
    /// Apps it checked (those with an update source).
    pub checked: usize,
    pub checking: bool,
    /// Check errors by app id.
    pub failures: BTreeMap<String, CheckFailure>,
    suggestions: HashMap<String, GithubSuggestion>,
    /// App, filename, and source last looked up this session, matched or not.
    searched: HashMap<String, SuggestionIdentity>,
    /// Apps that changed while a check ran.
    changed_during_check: HashSet<String>,
    /// File presence from the latest library snapshot applied during a check.
    present_during_check: HashMap<String, Instant>,
    installed: HashMap<String, InstalledIdentity>,
    examined: HashMap<String, InstalledIdentity>,
    missing_images: HashSet<String>,
}

impl State {
    pub fn github_suggestion(&self, app: &AppRecord) -> Option<&GithubSuggestion> {
        self.suggestions
            .get(&app.id)
            .filter(|suggestion| suggestion.applies_to(app))
    }

    fn allow_unverified(&mut self) {
        for pending in self.pending.values_mut() {
            if matches!(&pending.job, Some(JobState::Failed(failure)) if failure.reason == FailureReason::NoChecksum)
            {
                pending.job = None;
            }
        }
        self.discard_inactive_updates_for_missing_images();
    }

    fn reconcile<'a>(&mut self, apps: impl Iterator<Item = &'a AppRecord>) {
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
                in_flight(pending)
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
        if changed || self.failures.len() != failures_before {
            self.checked = 0;
        }
    }

    fn observe_present_images<'a>(&mut self, present: impl Iterator<Item = (&'a str, Instant)>) {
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

    fn reconcile_missing_images(&mut self, missing_images: HashSet<String>) {
        if self.missing_images != missing_images {
            self.missing_images = missing_images;
            self.checked = 0;
        }
        self.discard_inactive_updates_for_missing_images();
    }

    fn set_job_state(&mut self, app_id: String, state: JobState) {
        let pending = self.pending.entry(app_id).or_default();
        if state == JobState::Queued {
            // A new download: drop the previous attempt's results.
            pending.verified = None;
            pending.progress = None;
        }
        pending.job = Some(state);
        self.discard_inactive_updates_for_missing_images();
    }

    fn discard_inactive_updates_for_missing_images(&mut self) {
        if !self.missing_images.is_empty() {
            self.pending
                .retain(|id, pending| in_flight(pending) || !self.missing_images.contains(id));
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
    fn record(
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

    fn apply_comparison(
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
                if !in_flight(pending) {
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

type Listener = Rc<dyn Fn(Change)>;

pub struct UpdateCenter {
    me: Weak<Self>,
    client: Client,
    updater: Updater,
    library: Arc<Mutex<Library>>,
    last_check_file: std::path::PathBuf,
    state: RefCell<State>,
    /// Jobs the user started by hand; they don't wait for a second "yes".
    requested: RefCell<HashSet<String>>,
    /// Active on-demand file comparisons, by app id.
    comparisons: RefCell<HashMap<String, ActiveComparison>>,
    compare_generation: Cell<u64>,
    /// The policy downloads what checks find.
    auto_download: Cell<bool>,
    require_checksum: Cell<bool>,
    skip_metered: Cell<bool>,
    metered: Cell<bool>,
    /// Retried updates that wait for a check to find them again.
    retry: RefCell<HashSet<String>>,
    /// A check was asked for while one ran; it may predate the request.
    check_again: Cell<bool>,
    pause_suggestions: watch::Sender<bool>,
    suggesting: Cell<bool>,
    suggest_again: Cell<bool>,
    listener: RefCell<Option<Listener>>,
}

impl UpdateCenter {
    pub fn new(config: &Config, paths: &Paths, library: Arc<Mutex<Library>>) -> Result<Rc<Self>> {
        let client = Client::new(config.updates.github_token.clone())
            .map_err(|e| anyhow!("cannot start the update checker: {e}"))?;
        // Before the updater starts recovery jobs, so nothing else holds
        // the library lock yet.
        let last_check_file = paths.state_dir().join("last-check.json");
        let last = LastCheck::load(&last_check_file, &library);
        let installed = installed_apps(lock(&library).apps().iter());
        let mut state = last.restore(installed);
        if !config.updates.require_checksum {
            state.allow_unverified();
        }
        let (updater, mut events) = Updater::new(
            client.clone(),
            library.clone(),
            UpdaterConfig::from(config),
            runtime().handle().clone(),
        );
        let center = Rc::new_cyclic(|me| Self {
            me: me.clone(),
            client,
            updater,
            library,
            last_check_file,
            state: RefCell::new(state),
            requested: RefCell::default(),
            comparisons: RefCell::default(),
            compare_generation: Cell::default(),
            auto_download: Cell::new(downloads(config)),
            require_checksum: Cell::new(config.updates.require_checksum),
            skip_metered: Cell::new(config.updates.skip_metered),
            metered: Cell::new(false),
            retry: RefCell::default(),
            check_again: Cell::default(),
            pause_suggestions: watch::channel(false).0,
            suggesting: Cell::default(),
            suggest_again: Cell::default(),
            listener: RefCell::default(),
        });
        // tokio's channel doesn't need the tokio runtime to be awaited.
        let weak = Rc::downgrade(&center);
        glib::spawn_future_local(async move {
            while let Some(event) = events.recv().await {
                match weak.upgrade() {
                    Some(center) => center.on_event(event),
                    None => break,
                }
            }
        });
        Ok(center)
    }

    pub fn set_listener(&self, listener: Listener) {
        *self.listener.borrow_mut() = Some(listener);
    }

    pub fn state(&self) -> Ref<'_, State> {
        self.state.borrow()
    }

    pub fn queue(&self) -> Option<Queue> {
        self.state.borrow().queue()
    }

    pub fn history(&self) -> Vec<HistoryEntry> {
        self.updater.history()
    }

    pub async fn clear_history(&self) -> Result<()> {
        let updater = self.updater.clone();
        blocking(move || updater.clear_history()).await??;
        Ok(())
    }

    pub fn reconcile(&self, entries: &[Entry]) {
        let missing_images = entries
            .iter()
            .filter(|entry| {
                entry.missing && matches!(entry.source, SourceKind::GitHub | SourceKind::Zsync)
            })
            .filter_map(Entry::id)
            .map(str::to_owned)
            .collect();
        let mut state = self.state.borrow_mut();
        state.reconcile(entries.iter().filter_map(|entry| entry.record.as_ref()));
        state.reconcile_missing_images(missing_images);
        if state.checking || !state.failures.is_empty() {
            state.observe_present_images(
                entries
                    .iter()
                    .filter_map(|entry| Some((entry.id()?, entry.present_at?))),
            );
        }
        drop(state);
        self.cancel_orphaned_comparisons();
    }

    /// Settings changed (policy, delta, concurrency, …).
    pub fn set_config(&self, config: &Config) {
        self.auto_download.set(downloads(config));
        self.require_checksum.set(config.updates.require_checksum);
        self.skip_metered.set(config.updates.skip_metered);
        self.updater.set_config(UpdaterConfig::from(config));
        if !config.updates.require_checksum {
            self.state.borrow_mut().allow_unverified();
            self.notify(Change::List);
        }
        self.start_queued_comparisons();
    }

    pub fn set_metered(&self, metered: bool) {
        self.metered.set(metered);
        self.updater.set_metered(metered);
        self.start_queued_comparisons();
    }

    fn comparisons_blocked_by_metered(&self) -> bool {
        self.skip_metered.get() && self.metered.get()
    }

    fn start_queued_comparisons(&self) {
        if self.comparisons_blocked_by_metered() {
            return;
        }
        let queued: Vec<String> = self
            .state
            .borrow()
            .unverified
            .iter()
            .filter(|(_, entry)| entry.is_queued())
            .map(|(id, _)| id.clone())
            .collect();
        for id in queued {
            self.compare(&id);
        }
    }

    fn notify(&self, change: Change) {
        let listener = self.listener.borrow().clone();
        if let Some(l) = listener {
            l(change);
        }
    }

    /// Whether a periodic check is due.
    pub fn due(&self, interval: CheckInterval, now: u64) -> bool {
        let state = self.state.borrow();
        !state.checking && is_due(interval, state.last_checked, now)
    }

    /// Checks every app that has an update source; looks for a GitHub match
    /// for apps without one. Under the *Download and ask* and *Automatic*
    /// policies, queues what was found.
    pub fn check(&self) {
        if self.state.borrow().checking {
            self.check_again.set(true);
            return;
        }
        {
            let mut state = self.state.borrow_mut();
            state.checking = true;
            state.changed_during_check.clear();
            state.present_during_check.clear();
        }
        self.pause_suggestions.send_replace(true);
        let retries = std::mem::take(&mut *self.retry.borrow_mut());
        self.notify(Change::List);
        let weak = self.me.clone();
        let (client, library) = (self.client.clone(), self.library.clone());
        glib::spawn_future_local(async move {
            let found = runtime()
                .spawn(check_all(client, library))
                .await
                .map_err(|e| anyhow!("update check failed: {e}"));
            if let Some(center) = weak.upgrade() {
                center.finish_check(found, retries);
            }
        });
    }

    fn suggest_sources(&self) {
        if self.state.borrow().checking {
            return;
        }
        if self.suggesting.replace(true) {
            self.suggest_again.set(true);
            return;
        }
        let weak = self.me.clone();
        let client = self
            .client
            .clone()
            .with_suggestion_pause(self.pause_suggestions.subscribe());
        let library = self.library.clone();
        let searched = self.state.borrow().searched.clone();
        glib::spawn_future_local(async move {
            let found = runtime()
                .spawn(check::suggest(client, library, searched))
                .await;
            let Some(center) = weak.upgrade() else { return };
            center.suggesting.set(false);
            match found {
                Ok((suggestions, answered)) => {
                    let changed = !suggestions.is_empty();
                    {
                        let mut state = center.state.borrow_mut();
                        state.searched.extend(answered);
                        state.suggestions.extend(suggestions);
                    }
                    if changed {
                        center.notify(Change::List);
                    }
                }
                Err(error) => tracing::warn!(%error, "GitHub suggestion lookup failed"),
            }
            if center.suggest_again.take() {
                center.suggest_sources();
            }
        });
    }

    fn finish_check(&self, found: Result<Found>, retries: HashSet<String>) {
        let new = match found {
            Ok(found) => {
                let new = self.state.borrow_mut().record(
                    found,
                    crate::widgets::now(),
                    &self.retry.borrow(),
                );
                self.save_check();
                new
            }
            Err(e) => {
                tracing::warn!("{e:#}");
                Vec::new()
            }
        };
        self.state.borrow_mut().checking = false;
        self.cancel_orphaned_comparisons();
        // Retries first: they were asked for, so they install without a
        // second confirmation.
        self.resume_retries(retries);
        if self.auto_download.get() {
            let idle = self.state.borrow().idle();
            for id in idle {
                self.enqueue(&id);
            }
        }
        self.notify(Change::List);
        if !new.is_empty() {
            self.notify(Change::Found(new));
        }
        if self.check_again.take() {
            self.check();
        } else {
            self.check_for_retries();
        }
        // Keep suggestions paused across queued checks using the same GitHub quota.
        if !self.state.borrow().checking {
            self.pause_suggestions.send_replace(false);
            self.suggest_sources();
        }
    }

    fn save_check(&self) {
        let last = LastCheck::from_state(&self.state.borrow());
        let file = self.last_check_file.clone();
        runtime().spawn_blocking(move || last.save(&file));
    }

    pub fn flush_check(&self) {
        let state = self.state.borrow();
        if state.last_checked.is_some() {
            LastCheck::from_state(&state).save(&self.last_check_file);
        }
    }

    /// Starts downloading what was found for `id`; false if nothing was
    /// found or a job is already running.
    fn enqueue(&self, id: &str) -> bool {
        let available = self
            .state
            .borrow()
            .pending
            .get(id)
            .and_then(|p| p.available.clone());
        let started = available.is_some_and(|a| self.updater.enqueue(a));
        if started {
            // Before its event arrives, so a check finishing meanwhile
            // doesn't replace what it downloads.
            self.state
                .borrow_mut()
                .set_job_state(id.to_owned(), JobState::Queued);
        }
        started
    }

    /// Downloads and installs one update now (the user asked: no second
    /// confirmation). Retrying a failed or recovered job checks again first.
    pub fn update(&self, id: &str) {
        self.request_update(id);
        self.check_for_retries();
    }

    fn request_update(&self, id: &str) {
        if self.updater.approve(id) {
            return;
        }
        let downloading = self
            .state
            .borrow()
            .pending
            .get(id)
            .is_some_and(Pending::downloading);
        if downloading {
            // Approved once verified, in `on_state`.
            self.requested.borrow_mut().insert(id.to_owned());
            self.updater.resume(id);
            return;
        }
        let fresh = self
            .state
            .borrow_mut()
            .pending
            .get_mut(id)
            .is_some_and(Pending::can_start_without_check);
        if fresh {
            self.enqueue_requested(id);
        } else {
            self.retry.borrow_mut().insert(id.to_owned());
        }
    }

    fn check_for_retries(&self) {
        let pending = !self.retry.borrow().is_empty();
        if pending {
            self.check();
        }
    }

    fn enqueue_requested(&self, id: &str) {
        if self.enqueue(id) {
            self.requested.borrow_mut().insert(id.to_owned());
        }
    }

    pub fn update_all(&self) {
        let ids: Vec<_> = self
            .state
            .borrow()
            .actionable()
            .map(str::to_owned)
            .collect();
        for id in ids {
            self.request_update(&id);
        }
        self.check_for_retries();
    }

    pub fn pause(&self, id: &str) {
        self.updater.pause(id);
    }

    pub fn resume(&self, id: &str) {
        self.updater.resume(id);
    }

    pub fn cancel(&self, id: &str) {
        self.requested.borrow_mut().remove(id);
        self.updater.cancel(id);
    }

    /// Downloads an unverified release asset on demand and compares its
    /// SHA-256 against the installed AppImage.
    pub fn compare(&self, id: &str) {
        if self.comparisons.borrow().contains_key(id) {
            return;
        }
        if self.comparisons_blocked_by_metered() {
            if self.queue_compare(id) {
                self.notify(Change::List);
            }
            return;
        }
        let Some(candidate) = self.begin_compare(id) else {
            return;
        };
        let generation = self.compare_generation.get().wrapping_add(1);
        self.compare_generation.set(generation);
        let request = CompareRequest {
            app_id: id.to_owned(),
            generation,
            candidate,
        };
        let (tx, rx) = mpsc::unbounded_channel();
        let task = self.spawn_compare_task(request.clone(), tx);
        self.comparisons
            .borrow_mut()
            .insert(id.to_owned(), ActiveComparison { generation, task });
        self.notify(Change::List);
        self.watch_compare_events(request, rx);
    }

    fn queue_compare(&self, id: &str) -> bool {
        let mut state = self.state.borrow_mut();
        let Some(entry) = state.unverified.get_mut(id) else {
            return false;
        };
        entry.state = CompareState::Queued;
        entry.progress = None;
        true
    }

    fn begin_compare(&self, id: &str) -> Option<Available> {
        let mut state = self.state.borrow_mut();
        let entry = state.unverified.get_mut(id)?;
        entry.state = CompareState::Comparing;
        entry.progress = None;
        Some(entry.available.clone())
    }

    fn spawn_compare_task(
        &self,
        request: CompareRequest,
        tx: mpsc::UnboundedSender<CompareMessage>,
    ) -> tokio::task::JoinHandle<()> {
        let client = self.client.clone();
        let library = self.library.clone();
        runtime().spawn(async move {
            let result = run_comparison(client, library, request, tx.clone()).await;
            let _ = tx.send(CompareMessage::Done(result));
        })
    }

    fn watch_compare_events(
        &self,
        request: CompareRequest,
        mut rx: mpsc::UnboundedReceiver<CompareMessage>,
    ) {
        let weak = self.me.clone();
        glib::spawn_future_local(async move {
            while let Some(message) = rx.recv().await {
                let Some(center) = weak.upgrade() else { break };
                if !center.is_current_comparison(&request.app_id, request.generation) {
                    break;
                }
                match message {
                    CompareMessage::Progress(progress) => {
                        center.set_compare_progress(&request.app_id, progress);
                    }
                    CompareMessage::Done(result) => {
                        center.finish_compare(request, result);
                        break;
                    }
                }
            }
        });
    }

    fn set_compare_progress(&self, app_id: &str, progress: Progress) {
        if let Some(entry) = self.state.borrow_mut().unverified.get_mut(app_id) {
            entry.progress = Some(progress);
        }
        self.notify(Change::Progress(app_id.to_owned()));
    }

    pub fn cancel_compare(&self, id: &str) {
        if let Some(active) = self.comparisons.borrow_mut().remove(id) {
            active.task.abort();
        }
        {
            let mut state = self.state.borrow_mut();
            if let Some(entry) = state.unverified.get_mut(id) {
                entry.state = CompareState::Idle;
                entry.progress = None;
            }
            state.discard_inactive_updates_for_missing_images();
        }
        self.notify(Change::List);
    }

    fn is_current_comparison(&self, app_id: &str, generation: u64) -> bool {
        self.comparisons
            .borrow()
            .get(app_id)
            .is_some_and(|active| active.generation == generation)
    }

    fn finish_compare(&self, request: CompareRequest, result: Result<Comparison, UpdateError>) {
        if !self.is_current_comparison(&request.app_id, request.generation) {
            return;
        }
        self.comparisons.borrow_mut().remove(&request.app_id);
        let outcome =
            self.state
                .borrow_mut()
                .apply_comparison(&request.app_id, request.candidate, result);
        if outcome.is_some() {
            self.save_check();
        }
        self.notify(Change::List);
        if let Some(same_file) = outcome {
            self.notify(Change::Compared {
                app_id: request.app_id,
                same_file,
            });
        }
    }

    fn cancel_orphaned_comparisons(&self) {
        let state = self.state.borrow();
        let mut comparisons = self.comparisons.borrow_mut();
        comparisons.retain(|id, active| {
            let keep = state
                .unverified
                .get(id)
                .is_some_and(Unverified::is_comparing);
            if !keep {
                active.task.abort();
            }
            keep
        });
    }

    fn on_event(&self, event: UpdateEvent) {
        match event {
            UpdateEvent::Progress { app_id, progress } => {
                if let Some(p) = self.state.borrow_mut().pending.get_mut(&app_id) {
                    p.progress = Some(progress);
                }
                self.notify(Change::Progress(app_id));
            }
            UpdateEvent::State { app_id, state } => self.on_state(app_id, state),
            UpdateEvent::Downloaded { app_id, checksum } => {
                self.state
                    .borrow_mut()
                    .pending
                    .entry(app_id)
                    .or_default()
                    .verified = Some(checksum);
            }
        }
    }

    /// Starts the retried updates a check found again.
    fn resume_retries(&self, retry: HashSet<String>) {
        let ready: Vec<String> = {
            let state = self.state.borrow();
            retry
                .into_iter()
                .filter(|id| state.pending.get(id).is_some_and(Pending::is_idle))
                .collect()
        };
        for id in ready {
            self.enqueue_requested(&id);
        }
    }

    fn on_installed(&self, app_id: String) {
        {
            let mut s = self.state.borrow_mut();
            s.pending.remove(&app_id);
            s.unverified.remove(&app_id);
            s.compared.remove(&app_id);
            if s.checking {
                s.installed.remove(&app_id);
                s.changed_during_check.insert(app_id.clone());
            }
        }
        self.cancel_orphaned_comparisons();
        self.requested.borrow_mut().remove(&app_id);
        self.notify(Change::Installed(app_id));
    }

    fn on_state(&self, app_id: String, state: JobState) {
        let state = self.current_job_state(state);
        if state == JobState::AwaitingApproval && self.requested.borrow().contains(&app_id) {
            self.updater.approve(&app_id);
        }
        if state == JobState::Installed {
            return self.on_installed(app_id);
        }
        if matches!(state, JobState::Cancelled | JobState::Failed(_)) {
            self.requested.borrow_mut().remove(&app_id);
        }
        let failed = match &state {
            JobState::Failed(failure) => Some((app_id.clone(), failure.reason)),
            _ => None,
        };
        self.state.borrow_mut().set_job_state(app_id, state);
        self.notify(Change::List);
        if let Some((id, reason)) = failed {
            self.report_failure(id, reason);
        }
    }

    fn current_job_state(&self, state: JobState) -> JobState {
        match state {
            JobState::Failed(ref failure)
                if failure.reason == FailureReason::NoChecksum && !self.require_checksum.get() =>
            {
                JobState::Cancelled
            }
            _ => state,
        }
    }

    fn report_failure(&self, id: String, reason: FailureReason) {
        if reason.is_permanent() {
            self.save_check();
        }
        self.notify(Change::Failed(
            id,
            crate::widgets::update_failure_text(reason),
        ));
    }
}

impl Drop for UpdateCenter {
    fn drop(&mut self) {
        for active in self.comparisons.borrow_mut().values() {
            active.task.abort();
        }
    }
}

/// Apps in `found` whose update wasn't already known.
fn newly_found(
    pending: &BTreeMap<String, Pending>,
    found: &BTreeMap<String, Available>,
) -> Vec<String> {
    found
        .iter()
        .filter(|(id, a)| {
            pending.get(*id).is_none_or(|p| {
                !in_flight(p)
                    && p.available
                        .as_ref()
                        .is_none_or(|known| notification_offer_changed(known, a))
            })
        })
        .map(|(id, _)| id.clone())
        .collect()
}

fn notification_offer_changed(known: &Available, found: &Available) -> bool {
    if known.new_version != found.new_version {
        return true;
    }
    match (&known.checksum, &found.checksum) {
        (Some(Checksum::Sha256(known)), Some(Checksum::Sha256(found)))
        | (Some(Checksum::Sha1(known)), Some(Checksum::Sha1(found))) => {
            !known.eq_ignore_ascii_case(found)
        }
        _ => false,
    }
}

fn in_flight(p: &Pending) -> bool {
    matches!(
        p.job,
        Some(
            JobState::Queued
                | JobState::Downloading
                | JobState::Paused
                | JobState::Verifying
                | JobState::AwaitingApproval
                | JobState::Staged
        )
    )
}

/// Keeps in-flight jobs and remembers a permanent failure until a check
/// can actually tell whether the release changed.
fn merge(
    pending: &mut BTreeMap<String, Pending>,
    found: BTreeMap<String, Available>,
    check_incomplete: impl Fn(&str) -> bool,
) {
    pending.retain(|id, p| {
        found.contains_key(id) || in_flight(p) || (p.permanently_failed() && check_incomplete(id))
    });
    for (id, a) in found {
        let p = pending.entry(id).or_default();
        if !in_flight(p) {
            p.found(a);
        }
    }
}

/// Whether the policy downloads what checks find.
fn downloads(config: &Config) -> bool {
    config.updates.policy != UpdatePolicy::Notify
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxilift_core::updates::{self, FailureReason, UpdateFailure};

    fn with_update_center(test: impl FnOnce(&UpdateCenter)) {
        glib::MainContext::new()
            .with_thread_default(|| {
                let root = tempfile::tempdir().unwrap();
                let paths = Paths::under(root.path());
                let library = Arc::new(Mutex::new(Library::open(paths.clone()).unwrap()));
                let center = UpdateCenter::new(&Config::default(), &paths, library).unwrap();
                test(&center);
            })
            .unwrap();
    }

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

    #[test]
    fn retry_discards_the_candidate_before_checking() {
        let mut pending = Pending {
            available: Some(example_update()),
            ..Pending::default()
        };
        assert!(pending.can_start_without_check());
        pending.job = Some(failed("the source changed"));
        assert!(!pending.can_start_without_check());
        assert!(pending.available.is_none());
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
        let last = LastCheck::from_state(&state);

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
        let check = LastCheck::from_state(&state);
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
    fn checks_announce_changed_content_with_the_same_version() {
        with_update_center(|center| {
            let mut config = Config::default();
            config.updates.policy = UpdatePolicy::Notify;
            center.set_config(&config);
            let notified = Rc::new(RefCell::new(Vec::new()));
            let received = Rc::clone(&notified);
            center.set_listener(Rc::new(move |change| {
                if let Change::Found(apps) = change {
                    received.borrow_mut().extend(apps);
                }
            }));
            let check = |version: Option<&str>, checksum| {
                let mut update = example_update();
                update.new_version = version.map(str::to_owned);
                update.checksum = checksum;
                let found = Found {
                    available: BTreeMap::from([("example".into(), update)]),
                    ..Found::default()
                };
                center.finish_check(Ok(found), HashSet::new());
                notified.take()
            };

            let sha1 = |digit: &str| Some(updates::Checksum::Sha1(digit.repeat(40)));
            let sha256 = |digit: &str| Some(updates::Checksum::Sha256(digit.repeat(64)));
            let checks = [
                (None, None, true),
                (None, None, false),
                (None, sha1("a"), false),
                (None, sha1("a"), false),
                (None, sha1("b"), true),
                (None, sha1("B"), false),
                (None, sha256("b"), false),
                (Some("2.0"), sha256("b"), true),
                (Some("2.0"), sha256("c"), true),
                (Some("2.0"), sha256("c"), false),
                (Some("2.0"), None, false),
            ];
            for (index, (version, checksum, announce)) in checks.into_iter().enumerate() {
                let expected: &[&str] = if announce { &["example"] } else { &[] };
                assert_eq!(check(version, checksum), expected, "check {}", index + 1);
            }
        });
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
            serde_json::to_vec(&LastCheck::from_state(&state)).unwrap(),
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
    fn a_late_checksum_failure_does_not_block_a_release_after_opt_out() {
        with_update_center(|center| {
            center.state.borrow_mut().pending.insert(
                "example".into(),
                Pending {
                    available: Some(example_update()),
                    job: Some(JobState::Queued),
                    ..Pending::default()
                },
            );
            let mut config = Config::default();
            config.updates.require_checksum = false;
            center.set_config(&config);

            center.on_state(
                "example".into(),
                JobState::Failed(UpdateFailure {
                    reason: FailureReason::NoChecksum,
                    detail: String::new(),
                }),
            );

            assert_eq!(center.state().idle(), ["example"]);
        });
    }

    #[test]
    fn checking_again_keeps_an_unchanged_release_failed() {
        with_update_center(|center| {
            let job = JobState::Failed(UpdateFailure {
                reason: FailureReason::WrongArchitecture,
                detail: String::new(),
            });
            center.state.borrow_mut().pending.insert(
                "example".into(),
                Pending {
                    available: Some(example_update()),
                    job: Some(job.clone()),
                    ..Pending::default()
                },
            );

            center.state.borrow_mut().checking = true;
            center.update("example");
            let found = || Found {
                available: BTreeMap::from([("example".into(), example_update())]),
                ..Found::default()
            };
            center
                .state
                .borrow_mut()
                .record(found(), 1, &center.retry.borrow());
            assert_eq!(
                center
                    .state()
                    .pending
                    .get("example")
                    .and_then(|pending| pending.job.as_ref()),
                Some(&job)
            );
            let retry = std::mem::take(&mut *center.retry.borrow_mut());
            let app = example_app();
            center.state.borrow_mut().record(
                Found {
                    failures: BTreeMap::from([(
                        app.id.clone(),
                        CheckFailure::fixture(&app, "network error"),
                    )]),
                    ..Found::default()
                },
                2,
                &HashSet::new(),
            );
            center
                .state
                .borrow_mut()
                .record(found(), 3, &HashSet::new());
            center.resume_retries(retry);

            assert_eq!(center.state().pending["example"].job, Some(job));
        });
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
    fn update_all_collects_failed_jobs_before_starting_the_check() {
        with_update_center(|center| {
            for id in ["first", "second"] {
                center.state.borrow_mut().pending.insert(
                    id.into(),
                    Pending {
                        available: Some(example_update()),
                        job: Some(failed("download failed")),
                        ..Pending::default()
                    },
                );
            }

            center.update_all();

            assert!(center.state.borrow().checking);
            assert!(
                center.retry.borrow().is_empty(),
                "both requests joined the current check"
            );
        });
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
    fn periodic_checks() {
        assert!(!is_due(CheckInterval::Never, None, 10));
        assert!(is_due(CheckInterval::Daily, None, 10));
        assert!(!is_due(CheckInterval::Hourly, Some(1000), 1000 + 3599));
        assert!(is_due(CheckInterval::Hourly, Some(1000), 1000 + 3600));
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

    #[test]
    fn merge_keeps_jobs_in_flight_and_drops_stale_finds() {
        let mut pending = BTreeMap::new();
        let job = |state| Pending {
            job: Some(state),
            ..Pending::default()
        };
        pending.insert("busy".to_owned(), job(JobState::Downloading));
        pending.insert("stale".to_owned(), Pending::default());
        pending.insert("failed".to_owned(), job(failed("x")));
        merge(&mut pending, BTreeMap::new(), |_| false);
        assert_eq!(pending.keys().collect::<Vec<_>>(), ["busy"]);
    }

    #[test]
    fn suggestions_wait_until_configured_checks_finish() {
        with_update_center(|center| {
            center.check();
            center.check();

            assert!(center.state().checking);
            assert!(*center.pause_suggestions.borrow());
            assert!(
                !center.suggesting.get(),
                "suggestions started during configured checks"
            );
            center.finish_check(Ok(Found::default()), HashSet::new());
            assert!(center.state().checking);
            assert!(*center.pause_suggestions.borrow());
            assert!(
                !center.suggesting.get(),
                "suggestions skipped the queued check"
            );

            center.finish_check(Ok(Found::default()), HashSet::new());
            assert!(!center.state().checking);
            assert!(!*center.pause_suggestions.borrow());
            assert!(center.suggesting.get());
        });
    }
}
