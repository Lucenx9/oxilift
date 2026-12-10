//! The UI's view of updates: what was found, what each download is doing,
//! and when we last checked. Wraps `oxilift_core::updates` (the checker
//! `Client` and the download/verify/apply `Updater`) and turns its events
//! into [`Change`]s on the GTK thread.

use std::cell::{Cell, Ref, RefCell};
use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::rc::{Rc, Weak};
use std::sync::{Arc, Mutex};

use anyhow::{anyhow, Result};
use gtk::glib;
use oxilift_core::config::{CheckInterval, Config, UpdatePolicy};
use oxilift_core::library::Library;
use oxilift_core::paths::Paths;
use oxilift_core::updates::{
    try_discovery_lock, Available, Client, Comparison, FailureReason, HistoryEntry, JobState,
    UpdateError, UpdateEvent, Updater, UpdaterConfig,
};
use tokio::sync::{mpsc, watch};

use crate::backend::{blocking, lock, runtime, Entry};

mod cache;
mod check;
pub(crate) mod check_message;
mod compare;
mod pending;
pub(crate) mod scheduled;
mod state;

use cache::{CheckSaver, LastCheck};
use check::{check_all, installed_apps, is_due, Found};
pub use compare::Unverified;
use compare::{run_comparison, ActiveComparison, CompareMessage, CompareRequest, CompareState};
use scheduled::{CheckResult, ScheduledCheck};

pub use oxilift_core::updates::DownloadProgress as Progress;
pub use pending::Pending;
pub use state::{Queue, State};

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

type Listener = Rc<dyn Fn(Change)>;

pub struct UpdateCenter {
    me: Weak<Self>,
    client: Client,
    updater: Updater,
    library: Arc<Mutex<Library>>,
    paths: Paths,
    last_check_file: std::path::PathBuf,
    saver: CheckSaver,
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
    /// A manual request can arrive while a periodic check is waiting for the service.
    manual_requested: Cell<bool>,
    /// A source changed while a check was running.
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
            paths: paths.clone(),
            last_check_file,
            saver: CheckSaver::default(),
            state: RefCell::new(state),
            requested: RefCell::default(),
            comparisons: RefCell::default(),
            compare_generation: Cell::default(),
            auto_download: Cell::new(downloads(config)),
            require_checksum: Cell::new(config.updates.require_checksum),
            skip_metered: Cell::new(config.updates.skip_metered),
            metered: Cell::new(false),
            retry: RefCell::default(),
            manual_requested: Cell::default(),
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
            .filter(|entry| entry.missing && entry.source.is_supported())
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
        let queued: Vec<_> = self
            .state
            .borrow()
            .unverified
            .iter()
            .filter_map(|(id, entry)| Some((id.clone(), entry.queued_retry()?)))
            .collect();
        for (id, retry_update) in queued {
            self.request_comparison(&id, retry_update);
        }
    }

    fn notify(&self, change: Change) {
        let listener = self.listener.borrow().clone();
        if let Some(l) = listener {
            l(change);
        }
    }

    /// Import any results published while the window was closed or starting up.
    pub fn periodic_check(&self, interval: CheckInterval) {
        if self.state.borrow().checking {
            return;
        }
        let weak = self.me.clone();
        let paths = self.paths.clone();
        glib::spawn_future_local(async move {
            let report = blocking(move || ScheduledCheck::load_for_import(&paths)).await;
            let Some(center) = weak.upgrade() else { return };
            if center.state.borrow().checking {
                return;
            }
            let stale = match report {
                Ok(Ok(Some((report, lease)))) => center.import_scheduled(report, Some(lease)),
                _ => false,
            };
            let last = if stale {
                None
            } else {
                center.state.borrow().last_checked
            };
            if is_due(interval, last, crate::widgets::now()) {
                center.begin_check(Some(interval));
            }
        });
    }

    /// Returns whether the current library needs another check.
    fn import_scheduled(&self, mut report: ScheduledCheck, lease: Option<File>) -> bool {
        let last = self.state.borrow().last_checked;
        let at = Some(report.result.at);
        if at < last {
            return false;
        }
        let unchanged = report.result.found.reconcile(lock(&self.library).apps());
        if at == last {
            return !unchanged && self.state.borrow().examined == report.result.found.examined;
        }
        let retries = std::mem::take(&mut *self.retry.borrow_mut());
        self.finish_check(Ok(report.result), retries, lease);
        !unchanged
    }

    /// Checks every app that has an update source; looks for a GitHub match
    /// for apps without one. Under the *Download and ask* and *Automatic*
    /// policies, queues what was found.
    pub fn check(&self) {
        if self.state.borrow().checking {
            self.manual_requested.set(true);
            return;
        }
        self.begin_check(None);
    }

    fn begin_check(&self, interval: Option<CheckInterval>) {
        if self.state.borrow().checking {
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
        let (client, library, paths) = (
            self.client.clone(),
            self.library.clone(),
            self.paths.clone(),
        );
        let request = CheckRequest {
            interval,
            last_checked: self.state.borrow().last_checked,
        };
        glib::spawn_future_local(async move {
            let work = runtime()
                .spawn(run_check(client, library, paths, request))
                .await;
            let Some(center) = weak.upgrade() else { return };
            match work.map_err(anyhow::Error::from).and_then(|result| result) {
                Ok((result, lease, check_again)) => {
                    if check_again {
                        center.check_again.set(true);
                    }
                    center.finish_check(Ok(result), retries, Some(lease));
                }
                Err(error) => center.finish_check(Err(error), retries, None),
            }
        });
    }

    /// The current check may have read the previous source.
    pub fn check_after_source_change(&self) {
        if self.state.borrow().checking {
            self.check_again.set(true);
        } else {
            self.check();
        }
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
                Ok((mut suggestions, mut answered)) => {
                    let mut state = center.state.borrow_mut();
                    suggestions.retain(|id, _| state.installed.contains_key(id));
                    answered.retain(|id, _| state.installed.contains_key(id));
                    let changed = !suggestions.is_empty();
                    state.searched.extend(answered);
                    state.suggestions.extend(suggestions);
                    drop(state);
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

    fn finish_check(
        &self,
        result: Result<CheckResult>,
        retries: HashSet<String>,
        lease: Option<File>,
    ) {
        let new = match result {
            Ok(result) => self.record_check(result, lease),
            Err(e) => {
                tracing::warn!("{e:#}");
                Vec::new()
            }
        };
        self.manual_requested.set(false);
        self.state.borrow_mut().checking = false;
        self.cancel_orphaned_comparisons();
        // Retries first: they were asked for, so they install without a
        // second confirmation.
        self.resume_retries(retries);
        self.enqueue_after_check();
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

    fn record_check(&self, result: CheckResult, lease: Option<File>) -> Vec<String> {
        let mut new = self
            .state
            .borrow_mut()
            .record(result.found, result.at, &self.retry.borrow());
        self.save_check_with_lease(lease);
        if let Some(notify_only) = result.notify_only {
            new.retain(|id| notify_only.contains(id));
            self.check_again
                .set(self.check_again.get() || self.manual_requested.get());
        }
        new
    }

    fn enqueue_after_check(&self) {
        if !self.auto_download.get() {
            return;
        }
        let idle = self.state.borrow().idle();
        for id in idle {
            if !self.state.borrow().failures.contains_key(&id) {
                self.enqueue(&id);
            }
        }
    }

    fn save_check(&self) {
        self.save_check_with_lease(None);
    }

    fn save_check_with_lease(&self, lease: Option<File>) {
        let last = self.saver.snapshot(&self.state.borrow());
        let saver = self.saver.clone();
        let file = self.last_check_file.clone();
        runtime().spawn_blocking(move || {
            saver.save(&last, &file);
            drop(lease);
        });
    }

    pub fn flush_check(&self) {
        let state = self.state.borrow();
        if state.last_checked.is_some() {
            let last = self.saver.snapshot(&state);
            self.saver.save(&last, &self.last_check_file);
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
        self.request_comparison(id, false);
    }

    fn request_comparison(&self, id: &str, retry_update: bool) {
        if self.comparisons.borrow().contains_key(id) {
            return;
        }
        if self.comparisons_blocked_by_metered() {
            if self.queue_compare(id, retry_update) {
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
            retry_update,
        };
        let (tx, rx) = mpsc::unbounded_channel();
        let task = self.spawn_compare_task(request.clone(), tx);
        self.comparisons
            .borrow_mut()
            .insert(id.to_owned(), ActiveComparison { generation, task });
        self.notify(Change::List);
        self.watch_compare_events(request, rx);
    }

    fn queue_compare(&self, id: &str, retry_update: bool) -> bool {
        let mut state = self.state.borrow_mut();
        let Some(entry) = state.unverified.get_mut(id) else {
            return false;
        };
        entry.state = CompareState::Queued { retry_update };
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
        if request.retry_update && outcome == Some(false) {
            self.enqueue_requested(&request.app_id);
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
        for id in retry {
            if self.state.borrow().failures.contains_key(&id) {
                continue;
            }
            let ready = self
                .state
                .borrow()
                .pending
                .get(&id)
                .is_some_and(Pending::is_idle);
            if ready {
                self.enqueue_requested(&id);
            } else {
                self.request_comparison(&id, true);
            }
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
        self.cancel_orphaned_comparisons();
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

struct CheckRequest {
    interval: Option<CheckInterval>,
    last_checked: Option<u64>,
}

impl CheckRequest {
    fn should_import(&self, report: &CheckResult) -> bool {
        let at = Some(report.at);
        let fresh = self
            .interval
            .is_none_or(|interval| !is_due(interval, at, crate::widgets::now()));
        at > self.last_checked && fresh
    }
}

async fn run_check(
    client: Client,
    library: Arc<Mutex<Library>>,
    paths: Paths,
    request: CheckRequest,
) -> Result<(CheckResult, File, bool)> {
    let lease = wait_for_discovery(&paths).await?;
    let report = ScheduledCheck::load(&paths.state_dir()).map(|check| check.result);
    // Consume a handoff before a new probe can supersede its timestamp.
    // An explicit check still probes the sources after recording that result.
    match report {
        Some(mut result) if request.should_import(&result) => {
            let unchanged = result.found.reconcile(lock(&library).apps());
            Ok((result, lease, !unchanged || request.interval.is_none()))
        }
        _ => {
            let apps = lock(&library).apps().to_vec();
            let mut found = check_all(client, apps).await;
            let previous = LastCheck::read(&paths.state_dir().join("last-check.json"));
            found.keep_after_network_failure(Found {
                available: previous.available,
                unverified: previous.unverified,
                ..Found::default()
            });
            found.reconcile(lock(&library).apps());
            Ok((found.into(), lease, false))
        }
    }
}

async fn wait_for_discovery(paths: &Paths) -> Result<File> {
    loop {
        if let Some(lease) = try_discovery_lock(paths)? {
            return Ok(lease);
        }
        tokio::time::sleep(std::time::Duration::from_millis(250)).await;
    }
}

/// Whether the policy downloads what checks find.
fn downloads(config: &Config) -> bool {
    config.updates.policy != UpdatePolicy::Notify
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use oxilift_core::library::AppRecord;
    use oxilift_core::updates::{self, Available, FailureReason, UpdateFailure};

    use super::check::CheckFailure;
    use super::*;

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
    fn a_background_check_only_announces_offers_handed_to_gtk() {
        with_update_center(|center| {
            let mut config = Config::default();
            config.updates.policy = UpdatePolicy::Notify;
            center.set_config(&config);
            let announcements = Rc::new(RefCell::new(Vec::new()));
            let received = Rc::clone(&announcements);
            center.set_listener(Rc::new(move |change| {
                if let Change::Found(apps) = change {
                    received.borrow_mut().extend(apps);
                }
            }));
            let complete = |at, version: &str, notify_only| {
                let mut offer = example_update();
                offer.new_version = Some(version.into());
                center.finish_check(
                    Ok(CheckResult {
                        at,
                        notify_only: Some(notify_only),
                        found: Found {
                            available: BTreeMap::from([("example".into(), offer)]),
                            ..Found::default()
                        },
                    }),
                    HashSet::new(),
                    None,
                );
            };
            complete(1, "2", Vec::new());
            assert!(announcements.borrow().is_empty());
            complete(2, "3", vec!["example".into()]);
            assert_eq!(announcements.take(), ["example"]);
            assert_eq!(center.state().last_checked, Some(2));
        });
    }

    #[test]
    fn a_manual_check_consumes_a_pending_background_handoff_before_its_own_probe() {
        with_update_center(|center| {
            std::fs::create_dir_all(center.paths.state_dir()).unwrap();
            let report = CheckResult {
                at: 2,
                found: Found::default(),
                notify_only: Some(vec!["example".into()]),
            };
            oxilift_core::fsutil::write_atomic(
                &center.paths.state_dir().join("scheduled-check.json"),
                &serde_json::to_vec(&report).unwrap(),
            )
            .unwrap();
            let (result, _lease, check_again) = runtime()
                .block_on(run_check(
                    center.client.clone(),
                    center.library.clone(),
                    center.paths.clone(),
                    CheckRequest {
                        interval: None,
                        last_checked: Some(1),
                    },
                ))
                .unwrap();
            assert_eq!(result.at, 2);
            assert_eq!(result.notify_only.unwrap(), ["example"]);
            assert!(check_again);
        });
    }

    #[test]
    fn repeated_network_failures_keep_the_latest_cached_offer() {
        with_update_center(|center| {
            let mut app = example_app();
            app.path = center.paths.state_dir().join("example.AppImage");
            app.update_info =
                Some("gh-releases-direct|example|project|latest|example.AppImage".into());
            std::fs::create_dir_all(center.paths.state_dir()).unwrap();
            std::fs::write(&app.path, b"example").unwrap();
            oxilift_core::fsutil::write_atomic(
                &center.paths.library_file(),
                &serde_json::to_vec(&[&app]).unwrap(),
            )
            .unwrap();
            *lock(&center.library) = Library::open(center.paths.clone()).unwrap();
            let offer = serde_json::from_value(serde_json::json!({
                "app_id": "example",
                "new_version": "2",
                "url": "https://example.org/example.AppImage",
                "source_label": "GitHub",
                "installed": updates::InstalledIdentity::from_record(&app),
            }))
            .unwrap();
            let mut previous = LastCheck::default();
            previous.at = Some(2);
            previous.available.insert(app.id.clone(), offer);
            let scheduled = CheckResult {
                at: 2,
                found: Found {
                    available: previous.available.clone(),
                    ..Found::default()
                },
                notify_only: Some(Vec::new()),
            };
            oxilift_core::fsutil::write_atomic(
                &center.paths.state_dir().join("scheduled-check.json"),
                &serde_json::to_vec(&scheduled).unwrap(),
            )
            .unwrap();
            let client = Client::new(None)
                .unwrap()
                .with_api_base("https://127.0.0.1:0");
            for timestamp in [3, 4] {
                oxilift_core::fsutil::write_atomic(
                    &center.last_check_file,
                    &serde_json::to_vec(&previous).unwrap(),
                )
                .unwrap();
                let (result, _lease, check_again) = runtime()
                    .block_on(run_check(
                        client.clone(),
                        center.library.clone(),
                        center.paths.clone(),
                        CheckRequest {
                            interval: None,
                            last_checked: previous.at,
                        },
                    ))
                    .unwrap();
                assert!(!check_again);
                assert!(result.found.failures.contains_key(&app.id));
                assert_eq!(
                    result.found.available[&app.id].new_version.as_deref(),
                    Some("2")
                );
                previous.at = Some(timestamp);
                previous.available = result.found.available;
            }
        });
    }

    #[test]
    fn a_background_report_from_another_library_snapshot_requires_a_fresh_check() {
        with_update_center(|center| {
            let app = example_app();
            let result = CheckResult {
                at: 2,
                found: Found {
                    examined: installed_apps(std::iter::once(&app)),
                    ..Found::default()
                },
                notify_only: Some(Vec::new()),
            };
            let bytes = serde_json::to_vec(&result).unwrap();
            let report = || serde_json::from_slice(&bytes).unwrap();
            assert!(center.import_scheduled(report(), None));
            assert_eq!(center.state().last_checked, Some(2));
            // Still stale on the next tick if automatic checks were paused.
            assert!(center.import_scheduled(report(), None));
            center.finish_check(
                Ok(CheckResult {
                    at: 2,
                    found: Found::default(),
                    notify_only: None,
                }),
                HashSet::new(),
                None,
            );
            assert!(!center.import_scheduled(report(), None));
        });
    }

    #[test]
    fn a_manual_request_during_a_periodic_handoff_still_probes_the_sources() {
        with_update_center(|center| {
            center.begin_check(Some(CheckInterval::Daily));
            center.check();
            center.finish_check(
                Ok(CheckResult {
                    at: 2,
                    found: Found::default(),
                    notify_only: Some(Vec::new()),
                }),
                HashSet::new(),
                None,
            );
            assert!(
                center.state().checking,
                "the manual probe should follow the handoff"
            );
        });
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
                center.finish_check(Ok(found.into()), HashSet::new(), None);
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
    fn repeated_manual_checks_do_not_queue_another_pass() {
        with_update_center(|center| {
            center.check();
            assert!(center.state().checking);

            center.check();
            center.finish_check(Ok(Found::default().into()), HashSet::new(), None);
            assert!(
                !center.state().checking,
                "the first check should finish without a second pass"
            );

            center.check();
            assert!(
                center.state().checking,
                "another manual check should work once idle"
            );
        });
    }

    #[test]
    fn retry_requested_during_a_check_starts_one_follow_up() {
        with_update_center(|center| {
            center.state.borrow_mut().pending.insert(
                "example".into(),
                Pending {
                    available: Some(example_update()),
                    job: Some(failed("download failed")),
                    ..Pending::default()
                },
            );
            center.check();
            center.update("example");
            assert!(center.retry.borrow().contains("example"));

            center.finish_check(Ok(Found::default().into()), HashSet::new(), None);
            assert!(center.state().checking);
            assert!(center.retry.borrow().is_empty());

            center.finish_check(
                Ok(Found::default().into()),
                HashSet::from(["example".into()]),
                None,
            );
            assert!(!center.state().checking);
        });
    }

    #[test]
    fn source_changes_queue_one_more_check_before_suggestions_start() {
        with_update_center(|center| {
            center.check();
            center.check_after_source_change();
            center.check_after_source_change();

            assert!(center.state().checking);
            assert!(*center.pause_suggestions.borrow());
            assert!(
                !center.suggesting.get(),
                "suggestions started during configured checks"
            );
            center.finish_check(Ok(Found::default().into()), HashSet::new(), None);
            assert!(center.state().checking);
            assert!(*center.pause_suggestions.borrow());
            assert!(
                !center.suggesting.get(),
                "suggestions skipped the queued check"
            );

            center.finish_check(Ok(Found::default().into()), HashSet::new(), None);
            assert!(!center.state().checking);
            assert!(!*center.pause_suggestions.borrow());
            assert!(center.suggesting.get());
        });
    }
}
