use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::runtime::Handle;
use tokio::sync::{mpsc, watch, Notify, OwnedSemaphorePermit, Semaphore};

use super::{
    client::InstalledIdentity,
    download::{self, Transfer},
    Available, Checksum, Client, FailureReason, UpdateError, UpdateFailure,
};
use crate::appimage::{self, AppImageInfo};
use crate::config::{Config, UpdatePolicy};
use crate::library::{AppRecord, Library, LibraryError};
use crate::{fsutil, launcher, paths::Paths};

mod staged;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JobState {
    Queued,
    Downloading,
    Paused,
    Verifying,
    AwaitingApproval,
    Staged,
    Installed,
    Failed(UpdateFailure),
    Cancelled,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateEvent {
    State {
        app_id: String,
        state: JobState,
    },
    Progress {
        app_id: String,
        downloaded: u64,
        total: Option<u64>,
        bytes_per_sec: u64,
        delta_saved: u64,
    },
    /// The download is complete and waits (approval, or the app to quit):
    /// whether it was checked against a published checksum.
    Downloaded {
        app_id: String,
        checksum: bool,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UpdaterConfig {
    pub concurrency: usize,
    pub delta: bool,
    pub require_checksum: bool,
    pub keep_versions: u32,
    pub policy: UpdatePolicy,
    pub skip_metered: bool,
}

impl From<&Config> for UpdaterConfig {
    fn from(config: &Config) -> Self {
        Self {
            concurrency: config.updates.concurrency as usize,
            delta: config.updates.delta,
            require_checksum: config.updates.require_checksum,
            keep_versions: config.storage.keep_versions,
            policy: config.updates.policy,
            skip_metered: config.updates.skip_metered,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HistoryEntry {
    pub app_id: String,
    pub name: String,
    pub from: Option<String>,
    pub to: Option<String>,
    pub at: u64,
    pub ok: bool,
    pub bytes_downloaded: u64,
    pub delta: bool,
    pub note: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failure: Option<FailureReason>,
}

#[derive(Debug, Clone)]
pub struct Updater(Arc<Inner>);

#[derive(Debug)]
struct Inner {
    client: Client,
    library: Arc<Mutex<Library>>,
    paths: Paths,
    config: Mutex<UpdaterConfig>,
    metered: AtomicBool,
    jobs: Mutex<HashMap<String, watch::Sender<Control>>>,
    events: mpsc::UnboundedSender<UpdateEvent>,
    slots: Arc<Semaphore>,
    slots_changed: Notify,
    staged: watch::Sender<()>,
    history: Mutex<Vec<HistoryEntry>>,
    /// Serialises history writes, so `history` is never held during I/O.
    history_file: Mutex<()>,
    runtime: Handle,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Activity {
    Active,
    Paused,
    Cancelled,
    Applying,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Approval {
    Pending,
    Waiting,
    Granted,
}

#[derive(Debug, Clone, Copy)]
struct Control {
    activity: Activity,
    approval: Approval,
}

impl Control {
    fn needs_approval(self, policy: UpdatePolicy) -> bool {
        policy != UpdatePolicy::Automatic && self.approval != Approval::Granted
    }

    fn wait_for_approval(&mut self) -> bool {
        if self.approval != Approval::Pending {
            return false;
        }
        self.approval = Approval::Waiting;
        true
    }

    fn begin_applying(&mut self, policy: UpdatePolicy) -> bool {
        if self.activity != Activity::Active || self.needs_approval(policy) {
            return false;
        }
        self.activity = Activity::Applying;
        true
    }
}

enum Work {
    Download(Box<Available>),
    Recover(Box<staged::Pending>),
}

pub(super) struct Job {
    app_id: String,
    events: mpsc::UnboundedSender<UpdateEvent>,
    control: watch::Receiver<Control>,
    commands: watch::Sender<Control>,
    state: JobState,
    staged_dir: Option<PathBuf>,
}

const HISTORY_LIMIT: usize = 200;

impl Updater {
    /// Managed launchers must hold the same library mutex from app lookup
    /// through process spawn to serialize with the final update check and install.
    pub fn new(
        client: Client,
        library: Arc<Mutex<Library>>,
        paths: Paths,
        cfg: UpdaterConfig,
        runtime: Handle,
    ) -> (Self, mpsc::UnboundedReceiver<UpdateEvent>) {
        let (events, receiver) = mpsc::unbounded_channel();
        let history = Mutex::new(load_history(&paths.history_file()));
        let inner = Inner {
            client,
            library,
            paths,
            config: Mutex::new(cfg),
            metered: AtomicBool::new(false),
            jobs: Mutex::new(HashMap::new()),
            events,
            slots: Arc::new(Semaphore::new(Semaphore::MAX_PERMITS)),
            slots_changed: Notify::new(),
            staged: watch::Sender::new(()),
            history,
            history_file: Mutex::new(()),
            runtime,
        };
        let updater = Self(Arc::new(inner));
        for pending in staged::recover(&updater.0.paths) {
            updater.start_job(Work::Recover(Box::new(pending)));
        }
        (updater, receiver)
    }

    pub fn set_config(&self, cfg: UpdaterConfig) {
        *lock(&self.0.config) = cfg;
        self.0.slots_changed.notify_waiters();
        self.apply_staged();
    }

    /// Queue a download requested by the caller. With the Notify policy,
    /// callers only enqueue in response to a user request.
    /// Starts downloading; false if a job for the app already exists.
    pub fn enqueue(&self, available: Available) -> bool {
        self.start_job(Work::Download(Box::new(available)))
    }

    fn start_job(&self, work: Work) -> bool {
        let (app_id, state, staged_dir, approval) = match &work {
            Work::Download(available) => {
                (&available.app_id, JobState::Queued, None, Approval::Pending)
            }
            Work::Recover(pending) => (
                &pending.record.entry.app_id,
                JobState::Verifying,
                Some(pending.dir.clone()),
                if pending.record.approved {
                    Approval::Granted
                } else {
                    Approval::Pending
                },
            ),
        };
        let mut jobs = lock(&self.0.jobs);
        if jobs.contains_key(app_id) {
            if let Some(dir) = staged_dir {
                staged::remove(&dir);
            }
            return false;
        }
        let (sender, control) = watch::channel(Control {
            activity: Activity::Active,
            approval,
        });
        jobs.insert(app_id.clone(), sender.clone());
        let mut job = Job {
            app_id: app_id.clone(),
            events: self.0.events.clone(),
            control,
            commands: sender,
            state,
            staged_dir,
        };
        job.send_state();
        let inner = Arc::clone(&self.0);
        self.0.runtime.spawn(async move {
            inner.run_job(&mut job, work).await;
        });
        true
    }

    pub fn pause(&self, app_id: &str) {
        self.change_activity(app_id, |state| {
            (state == Activity::Active).then_some(Activity::Paused)
        });
    }

    pub fn resume(&self, app_id: &str) {
        self.change_activity(app_id, |state| {
            (state == Activity::Paused).then_some(Activity::Active)
        });
    }

    pub fn cancel(&self, app_id: &str) {
        self.change_activity(app_id, |state| {
            matches!(state, Activity::Active | Activity::Paused).then_some(Activity::Cancelled)
        });
    }

    fn change_activity(&self, app_id: &str, change: impl FnOnce(Activity) -> Option<Activity>) {
        if let Some(tx) = lock(&self.0.jobs).get(app_id) {
            tx.send_if_modified(|state| {
                let Some(next) = change(state.activity) else {
                    return false;
                };
                state.activity = next;
                true
            });
        }
    }

    pub fn apply_staged(&self) {
        self.0.staged.send_replace(());
    }

    pub fn history(&self) -> Vec<HistoryEntry> {
        lock(&self.0.history).clone()
    }

    /// Delay new downloads while this connection is metered and the policy
    /// has metered downloads disabled.
    pub fn set_metered(&self, metered: bool) {
        if self.0.metered.swap(metered, Ordering::Relaxed) != metered {
            self.0.slots_changed.notify_waiters();
        }
    }

    /// Approve the verified update awaiting approval for this app.
    pub fn approve(&self, app_id: &str) -> bool {
        lock(&self.0.jobs).get(app_id).is_some_and(|command| {
            command.send_if_modified(|control| {
                if control.approval != Approval::Waiting
                    || !matches!(control.activity, Activity::Active | Activity::Paused)
                {
                    return false;
                }
                control.approval = Approval::Granted;
                true
            })
        })
    }
}

impl Inner {
    async fn run_job(self: &Arc<Self>, job: &mut Job, work: Work) {
        let (mut entry, result) = match work {
            Work::Download(available) => {
                let mut entry = HistoryEntry {
                    app_id: available.app_id.clone(),
                    name: available.app_id.clone(),
                    from: available.current_version.clone(),
                    to: available.new_version.clone(),
                    at: 0,
                    ok: false,
                    bytes_downloaded: 0,
                    delta: false,
                    note: String::new(),
                    failure: None,
                };
                let result = self.update(job, &available, &mut entry).await;
                (entry, result)
            }
            Work::Recover(pending) => {
                let entry = pending.record.entry.clone();
                let result = self.resume_staged(job, *pending, &entry).await;
                (entry, result)
            }
        };
        let final_state = match result {
            Ok(()) => {
                entry.ok = true;
                JobState::Installed
            }
            Err(UpdateError::Cancelled) => {
                entry.note = "cancelled".into();
                JobState::Cancelled
            }
            Err(error) => {
                tracing::warn!(app_id = %job.app_id, %error, "update failed");
                entry.note = error.to_string();
                let reason = error.failure_reason();
                entry.failure = Some(reason);
                JobState::Failed(UpdateFailure {
                    reason,
                    detail: entry.note.clone(),
                })
            }
        };
        entry.at = fsutil::now();
        let inner = Arc::clone(self);
        let staged_dir = job.staged_dir.take();
        if let Err(error) = tokio::task::spawn_blocking(move || {
            if let Some(dir) = staged_dir {
                staged::remove(&dir);
            }
            inner.save_history(entry);
        })
        .await
        {
            tracing::warn!(%error, "could not record update history");
        }
        let mut jobs = lock(&self.jobs);
        jobs.remove(&job.app_id);
        job.emit(final_state);
    }

    async fn update(
        self: &Arc<Self>,
        job: &mut Job,
        available: &Available,
        entry: &mut HistoryEntry,
    ) -> Result<(), UpdateError> {
        let inner = Arc::clone(self);
        let id = available.app_id.clone();
        let app = tokio::task::spawn_blocking(move || inner.installed_app(&id)).await??;
        available.installed.validate(&app)?;
        entry.name.clone_from(&app.name);
        entry.from.clone_from(&app.version);
        let slot = job.during(JobState::Queued, self.acquire_slot()).await?;
        let cfg = *lock(&self.config);
        require_sha256(cfg.require_checksum, available.checksum.as_ref())?;
        let (image, delta) = download::fetch(
            &download::transfers_dir(&self.paths),
            &app.path,
            &mut Transfer {
                client: &self.client,
                available,
                job,
                bytes_downloaded: &mut entry.bytes_downloaded,
            },
            cfg.delta,
        )
        .await?;
        drop(slot);
        entry.delta = delta;
        if image.checksum.is_none() {
            entry.note = "unverified".into();
        }
        let installed = (*available.installed).clone();
        let installation =
            tokio::task::spawn_blocking(move || Installation::inspect(&app, installed, image))
                .await??;
        if entry.to.is_none() {
            entry.to.clone_from(&installation.info.version);
        }
        self.apply(job, installation, entry).await
    }

    async fn resume_staged(
        self: &Arc<Self>,
        job: &mut Job,
        pending: staged::Pending,
        entry: &HistoryEntry,
    ) -> Result<(), UpdateError> {
        job.ready(JobState::Verifying).await?;
        let inner = Arc::clone(self);
        let installation = tokio::task::spawn_blocking(move || {
            let app = inner.installed_app(&pending.record.entry.app_id)?;
            pending.inspect(&app)
        })
        .await??;
        self.apply(job, installation, entry).await
    }

    fn installed_app(&self, id: &str) -> Result<AppRecord, UpdateError> {
        let library = self.library.lock().map_err(|_| UpdateError::LibraryLock)?;
        let app = library
            .get(id)
            .ok_or_else(|| LibraryError::NotFound(id.into()))?;
        Ok(app.clone())
    }

    async fn acquire_slot(&self) -> Slot<'_> {
        loop {
            let changed = self.slots_changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            if let Some(permit) = self.try_slot() {
                return Slot {
                    permit: Some(permit),
                    changed: &self.slots_changed,
                };
            }
            changed.await;
        }
    }

    fn try_slot(&self) -> Option<OwnedSemaphorePermit> {
        // Compare in-flight permits against the live limit, including after a decrease.
        let cfg = lock(&self.config);
        if cfg.skip_metered && self.metered.load(Ordering::Relaxed) {
            return None;
        }
        let active = Semaphore::MAX_PERMITS - self.slots.available_permits();
        if active >= cfg.concurrency.clamp(1, Semaphore::MAX_PERMITS) {
            return None;
        }
        Arc::clone(&self.slots).try_acquire_owned().ok()
    }

    async fn apply(
        self: &Arc<Self>,
        job: &mut Job,
        mut installation: Installation,
        entry: &HistoryEntry,
    ) -> Result<(), UpdateError> {
        let mut staged = self.staged.subscribe();
        let mut phase = JobState::Verifying;
        loop {
            job.ready(phase.clone()).await?;
            let inner = Arc::clone(self);
            let commands = job.commands.clone();
            let entry = entry.clone();
            let retry = tokio::task::spawn_blocking(move || {
                inner.try_apply(installation, &commands, &entry)
            })
            .await??;
            let Some((pending, wait)) = retry else {
                return Ok(());
            };
            installation = pending;
            if installation.image.staged() {
                job.staged_dir = installation.image.path().parent().map(Path::to_owned);
            }
            phase = wait;
            if matches!(phase, JobState::Staged | JobState::AwaitingApproval) {
                if job.state != phase {
                    job.downloaded(installation.image.checksum.is_some());
                }
                job.emit(phase.clone());
                tokio::select! {
                    _ = job.control.changed() => {}
                    _ = staged.changed() => {}
                    _ = tokio::time::sleep(Duration::from_secs(3)), if phase == JobState::Staged => {}
                }
            }
        }
    }

    fn try_apply(
        &self,
        mut pending: Installation,
        control: &watch::Sender<Control>,
        entry: &HistoryEntry,
    ) -> Result<Option<(Installation, JobState)>, UpdateError> {
        let mut library = self.library.lock().map_err(|_| UpdateError::LibraryLock)?;
        let id = &pending.info.app_id;
        let current = library
            .get(id)
            .ok_or_else(|| LibraryError::NotFound(id.clone()))?;
        pending.installed.validate(current)?;
        let cfg = *lock(&self.config);
        let flags = *control.borrow();
        if flags.activity != Activity::Active {
            return retry_unless_cancelled(pending, flags.activity);
        }
        require_sha256(cfg.require_checksum, pending.image.checksum.as_ref())?;
        if flags.needs_approval(cfg.policy) {
            control.send_if_modified(Control::wait_for_approval);
            pending.stage(&self.paths, entry, false)?;
            return Ok(Some((pending, JobState::AwaitingApproval)));
        }
        if launcher::is_running(&current.path) {
            pending.stage(&self.paths, entry, flags.approval == Approval::Granted)?;
            return Ok(Some((pending, JobState::Staged)));
        }
        pending.image.revalidate()?;
        if appimage::sha256_file(&current.path)? != current.sha256 {
            return Err(UpdateError::AppChanged(current.id.clone()));
        }
        let cfg = lock(&self.config);
        require_sha256(cfg.require_checksum, pending.image.checksum.as_ref())?;
        if !control.send_if_modified(|state| state.begin_applying(cfg.policy)) {
            return retry_unless_cancelled(pending, control.borrow().activity);
        }
        let keep_versions = cfg.keep_versions;
        drop(cfg);
        match library.install_update(&pending.info, keep_versions) {
            Ok(()) => Ok(None),
            Err(LibraryError::Running(_)) => {
                control.send_modify(|flags| flags.activity = Activity::Active);
                pending.stage(&self.paths, entry, flags.approval == Approval::Granted)?;
                Ok(Some((pending, JobState::Staged)))
            }
            Err(error) => Err(error.into()),
        }
    }

    fn save_history(&self, entry: HistoryEntry) {
        let _writing = lock(&self.history_file);
        let entries = {
            let mut entries = lock(&self.history);
            entries.insert(0, entry);
            entries.truncate(HISTORY_LIMIT);
            entries.clone()
        };
        let path = self.paths.history_file();
        let result = serde_json::to_vec_pretty(&entries)
            .map_err(std::io::Error::other)
            .and_then(|bytes| fsutil::write_atomic(&path, &bytes));
        if let Err(error) = result {
            tracing::warn!(%error, path = %path.display(), "could not save update history");
        }
    }
}

struct Installation {
    installed: InstalledIdentity,
    image: download::Verified,
    info: AppImageInfo,
    approved_when_staged: bool,
}

impl Installation {
    fn inspect(
        app: &AppRecord,
        installed: InstalledIdentity,
        image: download::Verified,
    ) -> Result<Self, UpdateError> {
        let info = appimage::inspect(image.path())?;
        image.verify_digest(&info.sha256)?;
        if info.app_id != app.id {
            return Err(UpdateError::WrongApp {
                expected: app.id.clone(),
                actual: info.app_id,
            });
        }
        if info.arch != app.arch {
            return Err(UpdateError::WrongArchitecture {
                expected: app.arch,
                actual: info.arch,
            });
        }
        Ok(Self {
            installed,
            image,
            info,
            approved_when_staged: false,
        })
    }

    fn stage(
        &mut self,
        paths: &Paths,
        entry: &HistoryEntry,
        approved: bool,
    ) -> Result<(), UpdateError> {
        if self.image.staged() && self.approved_when_staged == approved {
            return Ok(());
        }
        self.image.stage(&paths.staging_dir())?;
        self.info.path = self.image.path().into();
        staged::save(self, entry, approved)?;
        self.image.keep();
        self.approved_when_staged = approved;
        Ok(())
    }
}

fn retry_unless_cancelled(
    pending: Installation,
    activity: Activity,
) -> Result<Option<(Installation, JobState)>, UpdateError> {
    if activity == Activity::Cancelled {
        return Err(UpdateError::Cancelled);
    }
    Ok(Some((pending, JobState::Verifying)))
}

fn require_sha256(required: bool, checksum: Option<&Checksum>) -> Result<(), UpdateError> {
    if required && !matches!(checksum, Some(Checksum::Sha256(_))) {
        return Err(UpdateError::NoChecksum);
    }
    Ok(())
}

struct Slot<'a> {
    permit: Option<OwnedSemaphorePermit>,
    changed: &'a Notify,
}

impl Drop for Slot<'_> {
    fn drop(&mut self) {
        drop(self.permit.take());
        self.changed.notify_waiters();
    }
}

impl Job {
    pub fn cancellation_check(&self) -> impl Fn() -> bool + Send + 'static {
        let control = self.control.clone();
        move || control.borrow().activity == Activity::Cancelled
    }

    pub fn emit(&mut self, state: JobState) {
        if self.state != state {
            self.state = state;
            self.send_state();
        }
    }

    fn send_state(&self) {
        let _ = self.events.send(UpdateEvent::State {
            app_id: self.app_id.clone(),
            state: self.state.clone(),
        });
    }

    fn downloaded(&self, checksum: bool) {
        let _ = self.events.send(UpdateEvent::Downloaded {
            app_id: self.app_id.clone(),
            checksum,
        });
    }

    pub fn progress(&self, downloaded: u64, total: Option<u64>, speed: u64, delta_saved: u64) {
        let _ = self.events.send(UpdateEvent::Progress {
            app_id: self.app_id.clone(),
            downloaded,
            total,
            bytes_per_sec: speed,
            delta_saved,
        });
    }

    pub async fn ready(&mut self, phase: JobState) -> Result<(), UpdateError> {
        loop {
            let control = self.control.borrow_and_update().activity;
            match control {
                Activity::Cancelled => return Err(UpdateError::Cancelled),
                Activity::Paused => {
                    self.emit(JobState::Paused);
                    self.control
                        .changed()
                        .await
                        .map_err(|_| UpdateError::Cancelled)?;
                }
                _ => {
                    self.emit(phase);
                    return Ok(());
                }
            }
        }
    }

    pub async fn during<T>(
        &mut self,
        phase: JobState,
        work: impl std::future::Future<Output = T>,
    ) -> Result<T, UpdateError> {
        tokio::pin!(work);
        loop {
            self.ready(phase.clone()).await?;
            tokio::select! {
                biased;
                changed = self.control.changed() => {
                    changed.map_err(|_| UpdateError::Cancelled)?;
                }
                result = &mut work => return Ok(result),
            }
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn load_history(path: &Path) -> Vec<HistoryEntry> {
    let result = std::fs::read(path).and_then(|bytes| {
        serde_json::from_slice::<Vec<HistoryEntry>>(&bytes).map_err(std::io::Error::other)
    });
    match result {
        Ok(mut entries) => {
            entries.truncate(HISTORY_LIMIT);
            entries
        }
        Err(error) => {
            if error.kind() != std::io::ErrorKind::NotFound {
                tracing::warn!(%error, path = %path.display(), "could not load update history");
            }
            Vec::new()
        }
    }
}
