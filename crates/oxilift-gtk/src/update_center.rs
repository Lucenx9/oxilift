//! The UI's view of updates: what was found, what each download is doing,
//! and when we last checked. Wraps `oxilift_core::updates` (the checker
//! `Client` and the download/verify/apply `Updater`) and turns its events
//! into [`Change`]s on the GTK thread.

use std::cell::{Cell, Ref, RefCell};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::rc::{Rc, Weak};
use std::sync::{Arc, Mutex};

use anyhow::{anyhow, Result};
use gtk::glib;
use oxilift_core::config::{CheckInterval, Config, UpdatePolicy};
use oxilift_core::library::{AppRecord, Library};
use oxilift_core::paths::Paths;
use oxilift_core::updates::{
    self, Available, CheckOutcome, Client, HistoryEntry, JobState, Support, UpdateEvent, Updater,
    UpdaterConfig,
};

use serde::{Deserialize, Serialize};

use crate::backend::{lock, runtime};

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
}

#[derive(Debug, Clone, Copy, Default)]
pub struct Progress {
    pub downloaded: u64,
    pub total: Option<u64>,
    pub bytes_per_sec: u64,
    pub delta_saved: u64,
}

impl Progress {
    /// Bytes in hand: downloaded plus reused from the old version (zsync).
    /// `total` is the whole new file.
    pub fn done(&self) -> u64 {
        self.downloaded + self.delta_saved
    }
}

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
    fn is_idle(&self) -> bool {
        self.available.is_some()
            && matches!(
                self.job,
                None | Some(JobState::Cancelled | JobState::Failed(_))
            )
    }

    fn can_start_without_check(&mut self) -> bool {
        if matches!(self.job, Some(JobState::Failed(_))) {
            self.available = None;
        }
        self.available.is_some()
    }
}

#[derive(Debug, Default)]
pub struct State {
    /// By app id.
    pub pending: BTreeMap<String, Pending>,
    /// Unix seconds of the last finished check.
    pub last_checked: Option<u64>,
    /// Apps it checked (those with an update source).
    pub checked: usize,
    pub checking: bool,
    /// Check errors by app id.
    pub failures: BTreeMap<String, String>,
    /// Likely GitHub repos (owner, repo) for apps with no update info.
    pub suggestions: HashMap<String, (String, String)>,
    /// Apps already looked up on GitHub this session, matched or not.
    searched: HashSet<String>,
    /// Apps that changed while a check ran.
    changed_during_check: HashSet<String>,
    library_ids: HashSet<String>,
}

impl State {
    fn reconcile<'a>(&mut self, apps: impl Iterator<Item = &'a AppRecord>) {
        let apps: HashMap<_, _> = apps.map(|app| (app.id.as_str(), app)).collect();
        let current_ids: HashSet<_> = apps.keys().map(|&id| id.to_owned()).collect();
        if self.checking {
            self.changed_during_check
                .extend(self.library_ids.difference(&current_ids).cloned());
        }
        self.library_ids = current_ids;
        self.pending.retain(|id, pending| {
            apps.get(id.as_str()).is_some_and(|app| {
                in_flight(pending)
                    || pending
                        .available
                        .as_ref()
                        .is_none_or(|a| a.still_applies(app))
            })
        });
        self.failures.retain(|id, _| apps.contains_key(id.as_str()));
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

    /// Takes in a finished check; returns apps with newly found versions.
    fn record(
        &mut self,
        mut found: Found,
        now: u64,
        waiting_retries: &HashSet<String>,
    ) -> Vec<String> {
        let stale = std::mem::take(&mut self.changed_during_check);
        found
            .available
            .retain(|id, _| !stale.contains(id) && !waiting_retries.contains(id));
        found.failures.retain(|id, _| !stale.contains(id));
        self.last_checked = Some(now);
        self.checked = found.checked;
        self.failures = found.failures;
        self.searched.extend(found.searched);
        self.suggestions.extend(found.suggestions);
        let new = newly_found(&self.pending, &found.available);
        merge(&mut self.pending, found.available);
        new
    }

    /// Whether the last check reached every app it could (some, and no
    /// failures).
    pub fn all_checked(&self) -> bool {
        self.last_checked.is_some() && self.checked > 0 && self.failures.is_empty()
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
            .filter(|(_, p)| p.is_idle() || p.job == Some(JobState::AwaitingApproval))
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
    /// The policy downloads what checks find.
    auto_download: Cell<bool>,
    /// Retried updates that wait for a check to find them again.
    retry: RefCell<HashSet<String>>,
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
        let (updater, mut events) = Updater::new(
            client.clone(),
            library.clone(),
            paths.clone(),
            UpdaterConfig::from(config),
            runtime().handle().clone(),
        );
        let mut pending = BTreeMap::new();
        merge(&mut pending, last.available);
        let center = Rc::new_cyclic(|me| Self {
            me: me.clone(),
            client,
            updater,
            library,
            last_check_file,
            state: RefCell::new(State {
                last_checked: last.at,
                checked: last.checked,
                failures: last.failures,
                pending,
                ..State::default()
            }),
            requested: RefCell::default(),
            auto_download: Cell::new(downloads(config)),
            retry: RefCell::default(),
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

    pub fn reconcile(&self, entries: &[crate::backend::Entry]) {
        self.state
            .borrow_mut()
            .reconcile(entries.iter().filter_map(|entry| entry.record.as_ref()));
    }

    /// Settings changed (policy, delta, concurrency, …).
    pub fn set_config(&self, config: &Config) {
        self.auto_download.set(downloads(config));
        self.updater.set_config(UpdaterConfig::from(config));
    }

    pub fn set_metered(&self, metered: bool) {
        self.updater.set_metered(metered);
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
            return;
        }
        let searched = {
            let mut state = self.state.borrow_mut();
            state.checking = true;
            state.changed_during_check.clear();
            state.searched.clone()
        };
        let retries = std::mem::take(&mut *self.retry.borrow_mut());
        self.notify(Change::List);
        let weak = self.me.clone();
        let (client, library) = (self.client.clone(), self.library.clone());
        glib::spawn_future_local(async move {
            let found = runtime()
                .spawn(check_all(client, library, searched))
                .await
                .map_err(|e| anyhow!("update check failed: {e}"));
            if let Some(center) = weak.upgrade() {
                center.finish_check(found, retries);
            }
        });
    }

    fn finish_check(&self, found: Result<Found>, retries: HashSet<String>) {
        let new = match found {
            Ok(found) => {
                self.state
                    .borrow_mut()
                    .record(found, crate::widgets::now(), &self.retry.borrow())
            }
            Err(e) => {
                tracing::warn!("{e:#}");
                Vec::new()
            }
        };
        self.state.borrow_mut().checking = false;
        let last = LastCheck::from_state(&self.state.borrow());
        let file = self.last_check_file.clone();
        runtime().spawn_blocking(move || last.save(&file));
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
        self.check_for_retries();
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
            if let Some(p) = self.state.borrow_mut().pending.get_mut(id) {
                p.job = Some(JobState::Queued);
            }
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

    fn on_event(&self, event: UpdateEvent) {
        match event {
            UpdateEvent::Progress {
                app_id,
                downloaded,
                total,
                bytes_per_sec,
                delta_saved,
            } => {
                if let Some(p) = self.state.borrow_mut().pending.get_mut(&app_id) {
                    p.progress = Some(Progress {
                        downloaded,
                        total,
                        bytes_per_sec,
                        delta_saved,
                    });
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
                .filter(|id| state.pending.get(id).is_some_and(|p| p.available.is_some()))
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
            if s.checking {
                s.changed_during_check.insert(app_id.clone());
            }
        }
        self.requested.borrow_mut().remove(&app_id);
        self.notify(Change::Installed(app_id));
    }

    fn on_state(&self, app_id: String, state: JobState) {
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
            JobState::Failed(failure) => Some(Change::Failed(
                app_id.clone(),
                crate::widgets::update_failure_text(failure.reason),
            )),
            _ => None,
        };
        {
            let mut s = self.state.borrow_mut();
            let p = s.pending.entry(app_id).or_default();
            if state == JobState::Queued {
                p.verified = None; // a new download
            }
            p.job = Some(state);
        }
        self.notify(Change::List);
        if let Some(change) = failed {
            self.notify(change);
        }
    }
}

/// What the last check found, kept across restarts: a restart shouldn't
/// look "up to date", and re-checking just to redraw would spend GitHub's
/// 60 anonymous requests an hour.
#[derive(Debug, Default, Serialize, Deserialize)]
struct LastCheck {
    at: Option<u64>,
    /// Order the saves were made in (two checks can end the same second).
    #[serde(skip)]
    seq: u64,
    #[serde(default)]
    checked: usize,
    available: BTreeMap<String, Available>,
    failures: BTreeMap<String, String>,
}

impl LastCheck {
    fn from_state(state: &State) -> Self {
        static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        Self {
            at: state.last_checked,
            seq: SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            checked: state.checked,
            available: state
                .pending
                .iter()
                .filter_map(|(id, p)| Some((id.clone(), p.available.clone()?)))
                .collect(),
            failures: state.failures.clone(),
        }
    }

    /// Reads the file, dropping finds for apps that changed since.
    fn load(file: &std::path::Path, library: &Mutex<Library>) -> Self {
        let mut last: Self = std::fs::read(file)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        let library = lock(library);
        last.available
            .retain(|id, a| library.get(id).is_some_and(|r| a.still_applies(r)));
        last.failures.retain(|id, _| library.get(id).is_some());
        last
    }

    /// Saves unless a newer check was saved already (writers run on
    /// separate workers).
    fn save(&self, file: &std::path::Path) {
        static SAVED: Mutex<u64> = Mutex::new(0);
        let mut saved = SAVED.lock().unwrap_or_else(|e| e.into_inner());
        if *saved > self.seq {
            return;
        }
        let write = || -> std::io::Result<()> {
            oxilift_core::fsutil::write_atomic(file, &serde_json::to_vec(self)?)
        };
        match write() {
            Ok(()) => *saved = self.seq,
            Err(e) => tracing::warn!("couldn't save the update check: {e}"),
        }
    }
}

/// What one check found.
#[derive(Default)]
struct Found {
    available: BTreeMap<String, Available>,
    failures: BTreeMap<String, String>,
    suggestions: HashMap<String, (String, String)>,
    /// Apps looked up on GitHub this time (an answer, match or not).
    searched: Vec<String>,
    /// Apps with an update source that were checked.
    checked: usize,
}

impl Found {
    fn record(&mut self, id: String, outcome: Result<CheckOutcome, updates::UpdateError>) {
        match outcome {
            Ok(CheckOutcome::Available(a)) => {
                self.available.insert(id, a);
            }
            Ok(CheckOutcome::UpToDate) => {}
            Err(e) => {
                self.failures
                    .insert(id, crate::widgets::update_error_text(&e));
            }
        }
    }
}

/// Apps in `found` with a version that wasn't already known.
fn newly_found(
    pending: &BTreeMap<String, Pending>,
    found: &BTreeMap<String, Available>,
) -> Vec<String> {
    found
        .iter()
        .filter(|(id, a)| {
            let known = pending.get(*id).and_then(|p| p.available.as_ref());
            known.map(|k| &k.new_version) != Some(&a.new_version)
        })
        .map(|(id, _)| id.clone())
        .collect()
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

/// Keeps entries with a job in flight, as they are (the row describes what
/// is downloading); replaces the rest with what was found.
fn merge(pending: &mut BTreeMap<String, Pending>, found: BTreeMap<String, Available>) {
    pending.retain(|id, p| found.contains_key(id) || in_flight(p));
    for (id, a) in found {
        let p = pending.entry(id).or_default();
        if !in_flight(p) {
            p.available = Some(a);
        }
    }
}

/// Whether the policy downloads what checks find.
fn downloads(config: &Config) -> bool {
    config.updates.policy != UpdatePolicy::Notify
}

/// Runs on the tokio runtime: checks every supported app concurrently and
/// asks GitHub about apps with no update info (once per session each).
async fn check_all(
    client: Client,
    library: Arc<Mutex<Library>>,
    searched: HashSet<String>,
) -> Found {
    let apps: Vec<AppRecord> = lock(&library).apps().to_vec();
    let (mut checks, unknown) = start_checks(&client, apps, &searched);
    let mut found = Found {
        checked: checks.len(),
        ..Found::default()
    };
    while let Some(joined) = checks.join_next().await {
        match joined {
            Ok((id, outcome)) => found.record(id, outcome),
            Err(e) => tracing::warn!("update check task failed: {e}"),
        }
    }
    (found.suggestions, found.searched) = suggest(&client, unknown).await;
    // After the last network wait: apps updated or re-imported while this
    // ran have stale finds.
    let library = lock(&library);
    found
        .available
        .retain(|id, a| library.get(id).is_some_and(|r| a.still_applies(r)));
    found.failures.retain(|id, _| library.get(id).is_some());
    drop(library);
    found
}

type Checks = tokio::task::JoinSet<(String, Result<CheckOutcome, updates::UpdateError>)>;

/// Starts a check for each app with an update source; returns those and
/// the apps with none (not yet looked up on GitHub).
fn start_checks(
    client: &Client,
    apps: Vec<AppRecord>,
    suggested: &HashSet<String>,
) -> (Checks, Vec<AppRecord>) {
    let mut checks = Checks::new();
    let mut unknown = Vec::new();
    for app in apps {
        match updates::classify(&app) {
            Support::Supported(_) => {
                let client = client.clone();
                checks.spawn(async move { (app.id.clone(), client.check(&app).await) });
            }
            Support::Unknown if !suggested.contains(&app.id) => unknown.push(app),
            _ => {}
        }
    }
    (checks, unknown)
}

/// Likely GitHub repos for apps with no update info, and the apps GitHub
/// answered for (a failed lookup is tried again next check).
async fn suggest(
    client: &Client,
    apps: Vec<AppRecord>,
) -> (HashMap<String, (String, String)>, Vec<String>) {
    let mut suggestions = HashMap::new();
    let mut answered = Vec::new();
    for app in apps {
        match client.suggest_github(&app.name).await {
            Ok(found) => {
                if let Some(repo) = found {
                    suggestions.insert(app.id.clone(), repo);
                }
                answered.push(app.id);
            }
            Err(e) => tracing::debug!("GitHub lookup for {} failed: {e}", app.name),
        }
    }
    (suggestions, answered)
}

fn is_due(interval: CheckInterval, last_checked: Option<u64>, now: u64) -> bool {
    let every = match interval {
        CheckInterval::Never => return false,
        CheckInterval::Hourly => 3600,
        CheckInterval::Daily => 86_400,
        CheckInterval::Weekly => 7 * 86_400,
    };
    last_checked.is_none_or(|t| now.saturating_sub(t) >= every)
}

/// Update source string for a GitHub suggestion.
pub fn github_source(owner: &str, repo: &str) -> String {
    format!("github|{owner}|{repo}|*.AppImage")
}

#[cfg(test)]
mod tests {
    use super::*;
    use updates::{FailureReason, UpdateFailure};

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
        let app: AppRecord = serde_json::from_value(serde_json::json!({
            "id": "example", "name": "Example", "path": "/tmp/example.AppImage",
            "size": 1, "sha256": "old", "kind": "Type2", "arch": "X86_64",
            "categories": [], "mime_types": [],
            "update_info": "zsync|https://example.org/new.zsync",
            "signature": { "signed": false, "has_key": false },
            "self_updating": false, "settings": {}, "versions": [], "installed_at": 1
        }))
        .unwrap();
        state.pending.insert(
            "example".into(),
            Pending {
                available: Some(example_update()),
                ..Pending::default()
            },
        );
        state.failures.insert("removed".into(), "an error".into());

        assert_eq!(state.idle(), ["example"]);
        state.reconcile(std::iter::once(&app));
        assert!(state.idle().is_empty());
        assert!(state.failures.is_empty());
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
        let context = glib::MainContext::new();
        context
            .with_thread_default(|| {
                let root = tempfile::tempdir().unwrap();
                let paths = Paths::under(root.path());
                let library = Arc::new(Mutex::new(Library::open(paths.clone()).unwrap()));
                let center = UpdateCenter::new(&Config::default(), &paths, library).unwrap();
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
            })
            .unwrap();
    }

    #[test]
    fn a_check_cannot_restore_an_error_for_an_app_removed_during_it() {
        let mut state = State {
            checking: true,
            library_ids: HashSet::from(["removed".into()]),
            ..State::default()
        };
        state.reconcile(std::iter::empty());
        let found = Found {
            failures: BTreeMap::from([("removed".into(), "an error".into())]),
            ..Found::default()
        };
        state.record(found, 1, &HashSet::new());
        assert!(state.failures.is_empty());
    }

    #[test]
    fn suggested_source_parses() {
        let s = github_source("upscayl", "upscayl");
        assert!(updates::Source::parse(&s).is_ok());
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
    fn an_older_check_never_overwrites_a_newer_save() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("last-check.json");
        // Same second; the second check made is the newer one.
        let made = |seq| LastCheck {
            at: Some(20),
            seq,
            checked: seq as usize,
            ..LastCheck::default()
        };
        made(2).save(&file);
        made(1).save(&file);
        let saved: LastCheck = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        assert_eq!(saved.checked, 2);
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
        merge(&mut pending, BTreeMap::new());
        assert_eq!(pending.keys().collect::<Vec<_>>(), ["busy"]);
    }
}
