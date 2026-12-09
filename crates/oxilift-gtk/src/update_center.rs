//! The UI's view of updates: what was found, what each download is doing,
//! and when we last checked. Wraps `oxilift_core::updates` (the checker
//! `Client` and the download/verify/apply `Updater`) and turns its events
//! into [`Change`]s on the GTK thread.

use std::cell::{Cell, Ref, RefCell};
use std::collections::HashSet;
use std::rc::{Rc, Weak};
use std::sync::{Arc, Mutex};

use anyhow::{anyhow, Result};
use gtk::glib;
use oxilift_core::config::{CheckInterval, Config, UpdatePolicy};
use oxilift_core::library::Library;
use oxilift_core::paths::Paths;
use oxilift_core::updates::{
    Client, FailureReason, HistoryEntry, JobState, UpdateEvent, Updater, UpdaterConfig,
};
use tokio::sync::watch;

use crate::backend::{blocking, lock, runtime, Entry, SourceKind};

mod cache;
mod check;
pub(crate) mod check_message;
mod pending;
mod state;

use cache::{CheckSaver, LastCheck};
use check::{check_all, installed_apps, is_due, Found};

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
}

type Listener = Rc<dyn Fn(Change)>;

pub struct UpdateCenter {
    me: Weak<Self>,
    client: Client,
    updater: Updater,
    library: Arc<Mutex<Library>>,
    last_check_file: std::path::PathBuf,
    saver: CheckSaver,
    state: RefCell<State>,
    /// Jobs the user started by hand; they don't wait for a second "yes".
    requested: RefCell<HashSet<String>>,
    /// The policy downloads what checks find.
    auto_download: Cell<bool>,
    require_checksum: Cell<bool>,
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
            saver: CheckSaver::default(),
            state: RefCell::new(state),
            requested: RefCell::default(),
            auto_download: Cell::new(downloads(config)),
            require_checksum: Cell::new(config.updates.require_checksum),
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
    }

    /// Settings changed (policy, delta, concurrency, …).
    pub fn set_config(&self, config: &Config) {
        self.auto_download.set(downloads(config));
        self.require_checksum.set(config.updates.require_checksum);
        self.updater.set_config(UpdaterConfig::from(config));
        if !config.updates.require_checksum {
            self.state.borrow_mut().allow_unverified();
            self.notify(Change::List);
        }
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
        let last = self.saver.snapshot(&self.state.borrow());
        let saver = self.saver.clone();
        let file = self.last_check_file.clone();
        runtime().spawn_blocking(move || saver.save(&last, &file));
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
            if s.checking {
                s.installed.remove(&app_id);
                s.changed_during_check.insert(app_id.clone());
            }
        }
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
