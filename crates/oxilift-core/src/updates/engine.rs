use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::runtime::Handle;
use tokio::sync::{mpsc, watch, Notify, OwnedSemaphorePermit, Semaphore};

use super::{
    client::InstalledIdentity,
    download::{self, Transfer},
    Available, Checksum, Client, UpdateError,
};
use crate::appimage::{self, AppImageInfo};
use crate::library::{AppRecord, Library, LibraryError};
use crate::{fsutil, launcher, paths::Paths};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JobState {
    Queued,
    Downloading,
    Paused,
    Verifying,
    Staged,
    Installed,
    Failed(String),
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
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UpdaterConfig {
    pub concurrency: usize,
    pub delta: bool,
    pub require_checksum: bool,
    pub keep_versions: u32,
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
}

#[derive(Debug, Clone)]
pub struct Updater(Arc<Inner>);

#[derive(Debug)]
struct Inner {
    client: Client,
    library: Arc<Mutex<Library>>,
    paths: Paths,
    config: Mutex<UpdaterConfig>,
    jobs: Mutex<HashMap<String, watch::Sender<Control>>>,
    events: mpsc::UnboundedSender<UpdateEvent>,
    slots: Arc<Semaphore>,
    slots_changed: Notify,
    staged: watch::Sender<()>,
    history: Mutex<Vec<HistoryEntry>>,
    runtime: Handle,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Control {
    Active,
    Paused,
    Cancelled,
    Applying,
}

pub(super) struct Job {
    app_id: String,
    events: mpsc::UnboundedSender<UpdateEvent>,
    control: watch::Receiver<Control>,
    commands: watch::Sender<Control>,
    state: JobState,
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
    ) -> (Self, mpsc::UnboundedReceiver<UpdateEvent>) {
        let (events, receiver) = mpsc::unbounded_channel();
        let history = Mutex::new(load_history(&paths.history_file()));
        let inner = Inner {
            client,
            library,
            paths,
            config: Mutex::new(cfg),
            jobs: Mutex::new(HashMap::new()),
            events,
            slots: Arc::new(Semaphore::new(Semaphore::MAX_PERMITS)),
            slots_changed: Notify::new(),
            staged: watch::Sender::new(()),
            history,
            runtime: Handle::current(),
        };
        (Self(Arc::new(inner)), receiver)
    }

    pub fn set_config(&self, cfg: UpdaterConfig) {
        *lock(&self.0.config) = cfg;
        self.0.slots_changed.notify_waiters();
        self.apply_staged();
    }

    pub fn enqueue(&self, available: Available) {
        let mut jobs = lock(&self.0.jobs);
        if jobs.contains_key(&available.app_id) {
            return;
        }
        let (sender, control) = watch::channel(Control::Active);
        jobs.insert(available.app_id.clone(), sender.clone());
        let mut job = Job {
            app_id: available.app_id.clone(),
            events: self.0.events.clone(),
            control,
            commands: sender,
            state: JobState::Queued,
        };
        job.send_state();
        let inner = Arc::clone(&self.0);
        self.0.runtime.spawn(async move {
            inner.run_job(&mut job, available).await;
        });
    }

    pub fn pause(&self, app_id: &str) {
        self.change_control(app_id, |state| {
            (state == Control::Active).then_some(Control::Paused)
        });
    }

    pub fn resume(&self, app_id: &str) {
        self.change_control(app_id, |state| {
            (state == Control::Paused).then_some(Control::Active)
        });
    }

    pub fn cancel(&self, app_id: &str) {
        self.change_control(app_id, |state| {
            matches!(state, Control::Active | Control::Paused).then_some(Control::Cancelled)
        });
    }

    fn change_control(&self, app_id: &str, change: impl FnOnce(Control) -> Option<Control>) {
        if let Some(tx) = lock(&self.0.jobs).get(app_id) {
            tx.send_if_modified(|state| {
                let Some(next) = change(*state) else {
                    return false;
                };
                *state = next;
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
}

impl Inner {
    async fn run_job(self: &Arc<Self>, job: &mut Job, available: Available) {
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
        };
        let result = self.update(job, &available, &mut entry).await;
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
                tracing::warn!(app_id = %available.app_id, %error, "update failed");
                entry.note = error.to_string();
                JobState::Failed(entry.note.clone())
            }
        };
        entry.at = fsutil::now();
        let inner = Arc::clone(self);
        if let Err(error) = tokio::task::spawn_blocking(move || inner.save_history(entry)).await {
            tracing::warn!(%error, "could not record update history");
        }
        let mut jobs = lock(&self.jobs);
        jobs.remove(&available.app_id);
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
        self.apply(job, installation).await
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
    ) -> Result<(), UpdateError> {
        let mut staged = self.staged.subscribe();
        let mut phase = JobState::Verifying;
        loop {
            job.ready(phase.clone()).await?;
            let inner = Arc::clone(self);
            let commands = job.commands.clone();
            let retry =
                tokio::task::spawn_blocking(move || inner.try_apply(installation, &commands))
                    .await??;
            let Some(pending) = retry else {
                return Ok(());
            };
            installation = pending;
            if installation.image.staged() {
                phase = JobState::Staged;
                job.during(phase.clone(), async {
                    tokio::select! {
                        _ = tokio::time::sleep(Duration::from_secs(3)) => {}
                        _ = staged.changed() => {}
                    }
                })
                .await?;
            }
        }
    }

    fn try_apply(
        &self,
        mut pending: Installation,
        control: &watch::Sender<Control>,
    ) -> Result<Option<Installation>, UpdateError> {
        let mut library = self.library.lock().map_err(|_| UpdateError::LibraryLock)?;
        let id = &pending.info.app_id;
        let current = library
            .get(id)
            .ok_or_else(|| LibraryError::NotFound(id.clone()))?;
        pending.installed.validate(current)?;
        if *control.borrow() == Control::Cancelled {
            return Err(UpdateError::Cancelled);
        }
        if launcher::is_running(&current.path) {
            pending.stage(&self.paths)?;
            return Ok(Some(pending));
        }
        if appimage::sha256_file(&current.path)? != current.sha256 {
            return Err(UpdateError::AppChanged(current.id.clone()));
        }
        pending.image.revalidate()?;
        let cfg = lock(&self.config);
        require_sha256(cfg.require_checksum, pending.image.checksum.as_ref())?;
        if !control.send_if_modified(|state| {
            if *state != Control::Active {
                return false;
            }
            *state = Control::Applying;
            true
        }) {
            return Ok(Some(pending));
        }
        let keep_versions = cfg.keep_versions;
        drop(cfg);
        match library.install_update(&pending.info, keep_versions) {
            Ok(()) => Ok(None),
            Err(LibraryError::Running(_)) => {
                control.send_replace(Control::Active);
                pending.stage(&self.paths)?;
                Ok(Some(pending))
            }
            Err(error) => Err(error.into()),
        }
    }

    fn save_history(&self, entry: HistoryEntry) {
        let mut entries = lock(&self.history);
        entries.insert(0, entry);
        entries.truncate(HISTORY_LIMIT);
        let path = self.paths.history_file();
        let result = serde_json::to_vec_pretty(&*entries)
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
        })
    }

    fn stage(&mut self, paths: &Paths) -> Result<(), UpdateError> {
        self.image.stage(&paths.staging_dir())?;
        self.info.path = self.image.path().into();
        Ok(())
    }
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
        move || *control.borrow() == Control::Cancelled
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
            let control = *self.control.borrow_and_update();
            match control {
                Control::Cancelled => return Err(UpdateError::Cancelled),
                Control::Paused => {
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
