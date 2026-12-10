//! The UI's single door into `oxilift-core`.
//!
//! Core work is blocking (library, filesystem) or async (network). Both run
//! on a tokio runtime off the GTK thread; the UI awaits the results from
//! `glib::spawn_future_local`, so the main loop never blocks.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::Instant;

use anyhow::{anyhow, Context, Result};
use oxilift_core::appimage;
use oxilift_core::config::Config;
use oxilift_core::host::Host;
use oxilift_core::library::{
    self, AppRecord, AppSettings, Library, LibraryError, RemovalPlan, Review,
};
use oxilift_core::paths::Paths;
use oxilift_core::updates::{self, Source, Support};
use oxilift_core::{integration, launcher};

static RUNTIME: OnceLock<tokio::runtime::Runtime> = OnceLock::new();

pub fn runtime() -> &'static tokio::runtime::Runtime {
    RUNTIME.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .thread_name("oxilift-worker")
            .build()
            .unwrap_or_else(|e| {
                tracing::error!("cannot start worker runtime: {e}");
                std::process::exit(1)
            })
    })
}

/// When [`Backend::config_write`] writes.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Write {
    Always,
    IfUnsaved,
    IfUnsavedOrMissing,
}

/// Runs blocking `f` on the worker pool; await it from the GTK thread.
pub async fn blocking<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> Result<T> {
    runtime()
        .spawn_blocking(f)
        .await
        .map_err(|e| anyhow!("worker failed: {e}"))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SourceKind {
    GitHub,
    Codeberg,
    GitLab,
    Https,
    Zsync,
    InApp,
    Unknown,
}

impl SourceKind {
    pub fn is_supported(self) -> bool {
        !matches!(self, Self::InApp | Self::Unknown)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Status {
    Integrated,
    NotIntegrated,
    Unmanaged,
}

/// One row of the library: a managed app or an unmanaged file.
#[derive(Debug, Clone)]
pub struct Entry {
    /// Set for managed apps.
    pub record: Option<AppRecord>,
    pub name: String,
    pub version: Option<String>,
    pub path: PathBuf,
    pub size: u64,
    pub status: Status,
    pub source: SourceKind,
    pub running: bool,
    pub icon: Option<PathBuf>,
    pub last_used: Option<u64>,
    pub installed_at: u64,
    /// Newer version found by the last update check.
    pub update: Option<String>,
    /// A managed app whose AppImage isn't at its recorded path (moved or
    /// deleted outside Oxilift). Kept for Details and removal; not
    /// launchable.
    pub missing: bool,
    /// Start of the file probe that found this managed AppImage present.
    pub present_at: Option<Instant>,
    /// Retained AppImage files that still exist and their current sizes.
    pub kept_sizes: HashMap<PathBuf, u64>,
}

impl Entry {
    pub fn id(&self) -> Option<&str> {
        self.record.as_ref().map(|r| r.id.as_str())
    }
}

#[derive(Debug, Clone, Default)]
pub struct Snapshot {
    pub entries: Vec<Entry>,
    /// (folder, number of AppImages in it)
    pub locations: Vec<(PathBuf, usize)>,
    pub(crate) location_ids: LocationIds,
    /// Bytes of current AppImages and of kept versions.
    pub storage: (u64, u64),
    pub apps_volume: AppsVolume,
    /// AppImages in the user's Downloads folder (for the empty state).
    pub in_downloads: Vec<PathBuf>,
    /// App icons, decoded on the worker.
    pub icons: Vec<(PathBuf, gtk::gdk::Texture)>,
}

pub(crate) type LocationIds = HashMap<PathBuf, (u64, u64)>;

pub(crate) fn path_in_location(path: &Path, location: &Path, ids: &LocationIds) -> bool {
    path.parent().is_some_and(|parent| {
        parent == location
            || ids
                .get(parent)
                .is_some_and(|id| ids.get(location) == Some(id))
    })
}

/// Managed AppImage bytes on the filesystem that holds the apps folder.
#[derive(Debug, Clone, Copy, Default)]
pub struct AppsVolume {
    device: Option<u64>,
    btrfs_id: Option<[u8; 16]>,
    pub capacity: Option<u64>,
    pub current: u64,
    pub kept: u64,
}

impl AppsVolume {
    fn at(dir: &Path) -> Self {
        let Some((existing, device)) = dir
            .ancestors()
            .find_map(|path| path.metadata().ok().map(|file| (path, file.dev())))
        else {
            return Self::default();
        };
        Self {
            device: Some(device),
            btrfs_id: oxilift_core::fsutil::btrfs_filesystem_id(existing),
            capacity: filesystem_bytes(existing, "filesystem::size"),
            ..Self::default()
        }
    }

    fn size_here(&self, path: &Path, file: &std::fs::Metadata) -> u64 {
        // Btrfs gives subvolumes different devices but a shared capacity.
        if self.device == Some(file.dev())
            || self
                .btrfs_id
                .is_some_and(|id| btrfs_file_id(path, file.dev()) == Some(id))
        {
            file.len()
        } else {
            0
        }
    }
}

fn btrfs_file_id(path: &Path, device: u64) -> Option<[u8; 16]> {
    oxilift_core::fsutil::btrfs_filesystem_id(path).or_else(|| {
        // The size is known even if the image cannot be opened for reading.
        let target = path.canonicalize().ok()?;
        let parent = target.parent()?;
        if parent.metadata().ok()?.dev() != device {
            return None;
        }
        oxilift_core::fsutil::btrfs_filesystem_id(parent)
    })
}

pub struct Backend {
    /// XDG paths. Its `apps_dir` is the one at startup; use [`Backend::apps_dir`].
    pub paths: Paths,
    /// The ~/Applications default, for when Settings clears the folder.
    home_apps_dir: PathBuf,
    apps_dir: RefCell<PathBuf>,
    pub library: Arc<Mutex<Library>>,
    pub config: RefCell<Config>,
    /// A change was saved this session (shutdown writes it once more).
    /// The last write asked for by a change made here.
    config_requested: Cell<u64>,
    /// False when an unreadable config couldn't be set aside.
    config_writable: bool,
    /// Told how each settings save went, so the user learns when changes
    /// won't last.
    pub on_save: RefCell<Option<SaveResult>>,
    pub downloads: Option<PathBuf>,
}

/// Called after each settings write: `None` when it was saved, else the
/// error.
pub type SaveResult = Rc<dyn Fn(Option<&str>)>;

impl Backend {
    pub fn load() -> Result<Self> {
        let base = Paths::from_env();
        let file = base.config_file();
        // A config that exists but can't be read (a typo by hand, bad
        // bytes) is set aside, so saving defaults doesn't replace it; if it
        // can't be moved, this session doesn't write the config at all.
        let (config, writable) = match Config::load(&file) {
            Ok(config) => (config, true),
            Err(e) => {
                let moved = Config::back_up_unreadable(&file, crate::widgets::now());
                match &moved {
                    Ok(aside) => tracing::warn!("{e}; kept it as {}", aside.display()),
                    Err(r) => tracing::warn!("{e}; couldn't set it aside ({r}): not saving"),
                }
                (Config::default(), moved.is_ok())
            }
        };
        let home_apps_dir = base.apps_dir.clone();
        let paths = base.with_apps_dir(config.storage.apps_dir.clone());
        let library = Library::open_exclusive(paths.clone()).context("cannot open the library")?;
        Ok(Self {
            home_apps_dir,
            apps_dir: RefCell::new(paths.apps_dir.clone()),
            paths,
            library: Arc::new(Mutex::new(library)),
            config: RefCell::new(config),
            config_requested: Cell::new(0),
            config_writable: writable,
            on_save: RefCell::default(),
            downloads: gtk::glib::user_special_dir(gtk::glib::UserDirectory::Downloads),
        })
    }

    /// Writes the config on a worker. Writes finish in call order: a slow
    /// earlier write never overwrites a later one.
    pub fn save_config(&self) {
        let job = self.config_write(Write::Always);
        let report = self.on_save.borrow().clone();
        gtk::glib::spawn_future_local(async move {
            let failed = match blocking(job).await {
                Ok(result) => result.err(),
                Err(e) => Some(format!("{e:#}")),
            };
            if let Some(report) = report {
                report(failed.as_deref());
            }
        });
    }

    /// Writes the config now if a change made here isn't on disk yet. For
    /// shutdown, when a worker might not get to run.
    pub fn flush_config(&self) {
        let _ = self.config_write(Write::IfUnsaved)();
    }

    /// Before the config file is opened: writes it if it's missing or a
    /// change made here isn't on disk yet. Otherwise leaves it alone (it
    /// may hold edits made by hand).
    pub async fn config_file_ready(&self) {
        match blocking(self.config_write(Write::IfUnsavedOrMissing)).await {
            Ok(Ok(())) => {}
            Ok(Err(e)) => tracing::warn!("{e}"),
            Err(e) => tracing::warn!("{e:#}"),
        }
    }

    /// The write job; `Err` when the change didn't reach the disk.
    fn config_write(&self, when: Write) -> impl FnOnce() -> Result<(), String> + Send + 'static {
        static WRITTEN: Mutex<u64> = Mutex::new(0);
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let seq = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        if when == Write::Always {
            self.config_requested.set(seq);
        }
        let needed = self.config_requested.get();
        let (config, file) = (self.config.borrow().clone(), self.paths.config_file());
        let writable = self.config_writable;
        move || {
            if !writable {
                return Err(format!("{} couldn’t be read or set aside", file.display()));
            }
            let mut written = WRITTEN.lock().unwrap_or_else(|e| e.into_inner());
            let saved = *written >= needed;
            let skip = match when {
                Write::Always => seq < *written,
                Write::IfUnsaved => saved,
                Write::IfUnsavedOrMissing => saved && file.exists(),
            };
            if skip {
                return Ok(());
            }
            match config.save(&file) {
                Ok(()) => {
                    *written = seq;
                    Ok(())
                }
                Err(e) => {
                    tracing::error!("{e}");
                    Err(e.to_string())
                }
            }
        }
    }

    /// Where new apps are installed.
    pub fn apps_dir(&self) -> PathBuf {
        self.apps_dir.borrow().clone()
    }

    /// Installs new apps into `dir` (`None`: ~/Applications) and saves it.
    pub async fn set_apps_dir(&self, dir: Option<PathBuf>) -> Result<()> {
        let path = dir.clone().unwrap_or_else(|| self.home_apps_dir.clone());
        let library = self.library.clone();
        let target = path.clone();
        blocking(move || lock(&library).set_apps_dir(target)).await?;
        *self.apps_dir.borrow_mut() = path;
        self.config.borrow_mut().storage.apps_dir = dir;
        self.save_config();
        Ok(())
    }

    pub fn display(&self, path: &Path) -> String {
        self.paths.display(path)
    }

    /// Reads the library and scans folders. `progress(done, total)` is
    /// called from the worker thread.
    pub async fn snapshot(
        &self,
        progress: impl Fn(usize, usize) + Send + 'static,
    ) -> Result<Snapshot> {
        let library = self.library.clone();
        let watched = self.config.borrow().integration.watch_folders.clone();
        let downloads = self.downloads.clone();
        blocking(move || {
            let mut snapshot =
                build_snapshot(&lock(&library), &watched, downloads.as_deref(), progress);
            snapshot.icons = snapshot
                .entries
                .iter()
                .filter_map(|e| e.icon.clone())
                .filter_map(|p| Some((p.clone(), gtk::gdk::Texture::from_filename(&p).ok()?)))
                .collect();
            snapshot
        })
        .await
    }

    /// Reads `path` (never runs it) and finds the installed app it would
    /// update. Also gathers what the review screen shows about this system,
    /// so none of it is read on the GTK thread.
    pub async fn inspect(&self, path: PathBuf) -> Result<Inspected> {
        let library = self.library.clone();
        let apps_dir = self.apps_dir();
        blocking(move || -> Result<Inspected> {
            let info = appimage::inspect(&path)?;
            let (existing, ambiguous) = {
                let library = lock(&library);
                let (app, ambiguous) = library.import_match(&info);
                (app.cloned(), ambiguous)
            };
            let existing_file_present = existing.as_ref().is_some_and(|app| app.path.is_file());
            let installed_copy = existing_file_present
                && existing
                    .as_ref()
                    .is_some_and(|app| matches_installed_copy(app, &info));
            let icon = info.icon.as_ref().and_then(|i| {
                gtk::gdk::Texture::from_bytes(&gtk::glib::Bytes::from(i.bytes.as_slice())).ok()
            });
            Ok(Inspected {
                icon,
                info,
                existing,
                existing_file_present,
                installed_copy,
                ambiguous,
                host: Host::current(),
                free: free_space(&apps_dir),
                in_place: in_apps_folder(&path, &apps_dir),
                destination: apps_dir,
            })
        })
        .await?
    }

    /// Installs exactly the bytes the user reviewed: a private copy is
    /// checked against the review before the library lock is taken, and the
    /// install refuses if the installed app changed since the review.
    pub async fn install_reviewed(&self, path: PathBuf, review: Review) -> Result<Entry> {
        let (library, paths) = (self.library.clone(), self.paths.clone());
        let keep_versions = self.config.borrow().storage.keep_versions;
        let (entry, icon) = blocking(move || -> Result<_> {
            let staged = library::stage(&paths, &path, review)?;
            let (record, leftover) = lock(&library).install_reviewed(staged, keep_versions)?;
            // Re-reads the original: outside the lock.
            if let Some(l) = leftover {
                l.remove();
            }
            let entry = Entry::managed(
                &paths,
                &record,
                launcher::is_running(&record.path),
                &mut AppsVolume::default(),
            );
            let icon = entry
                .icon
                .as_ref()
                .and_then(|p| Some((p.clone(), gtk::gdk::Texture::from_filename(p).ok()?)));
            Ok((entry, icon))
        })
        .await??;
        if let Some((path, texture)) = icon {
            crate::widgets::remember_icon(path, texture);
        }
        Ok(entry)
    }

    /// Changes an app's settings (re-integrates) and returns the new record.
    pub async fn update_settings(
        &self,
        id: &str,
        change: impl FnOnce(&mut AppSettings) + Send + 'static,
    ) -> Result<AppRecord> {
        self.with_app(id, move |lib, id| lib.update_settings(id, change))
            .await
    }

    pub async fn use_github_source(&self, suggestion: updates::GithubSuggestion) -> Result<()> {
        let library = self.library.clone();
        blocking(move || anyhow::Ok(suggestion.accept(&mut lock(&library))?)).await?
    }

    pub async fn set_update_source(&self, id: &str, input: Option<String>) -> Result<()> {
        let Some(repo) = input
            .as_deref()
            .filter(|text| Source::parse(text).is_err())
            .and_then(updates::GithubRepository::from_url)
        else {
            self.update_settings(id, move |settings| settings.update_source = input)
                .await?;
            return Ok(());
        };
        let library = self.library.clone();
        let id = id.to_owned();
        let app = blocking(move || {
            lock(&library)
                .get(&id)
                .cloned()
                .ok_or(LibraryError::NotFound(id))
        })
        .await??;
        let token = self.config.borrow().updates.github_token.clone();
        let suggestion = runtime()
            .spawn(async move {
                let client = updates::Client::new(token)?;
                client.suggest_github_repository(&app, &repo).await
            })
            .await??;
        self.use_github_source(suggestion).await
    }

    /// Makes the kept version with `sha256` current again.
    pub async fn rollback(&self, id: &str, sha256: String) -> Result<AppRecord> {
        let keep = self.config.borrow().storage.keep_versions;
        self.with_app(id, move |lib, id| lib.rollback(id, &sha256, keep))
            .await
    }

    pub async fn locate_appimage(&self, record: AppRecord, path: PathBuf) -> Result<()> {
        let library = self.library.clone();
        blocking(move || Ok(lock(&library).locate_appimage(&record, &path)?)).await?
    }

    /// Everything removing `id` would delete; user data pre-ticked per settings.
    pub async fn removal_plan(&self, id: &str) -> Result<RemovalPlan> {
        let library = self.library.clone();
        let id = id.to_owned();
        let select_user_data = self.config.borrow().storage.remove_app_data;
        blocking(move || Ok(lock(&library).removal_plan(&id, select_user_data)?)).await?
    }

    /// Deletes the plan's selected items; returns bytes freed.
    pub async fn remove(&self, plan: RemovalPlan) -> Result<u64> {
        let library = self.library.clone();
        blocking(move || Ok(lock(&library).remove(&plan)?)).await?
    }

    pub async fn remove_permanently(&self, plan: RemovalPlan) -> Result<u64> {
        let library = self.library.clone();
        blocking(move || Ok(lock(&library).remove_permanently(&plan)?)).await?
    }

    /// Runs a library change for `id` on the worker and returns the record after it.
    async fn with_app(
        &self,
        id: &str,
        change: impl FnOnce(&mut Library, &str) -> Result<(), LibraryError> + Send + 'static,
    ) -> Result<AppRecord> {
        let library = self.library.clone();
        let id = id.to_owned();
        blocking(move || -> Result<AppRecord> {
            let mut lib = lock(&library);
            change(&mut lib, &id)?;
            lib.get(&id)
                .cloned()
                .ok_or_else(|| anyhow!("{id} is no longer in the library"))
        })
        .await?
    }

    pub async fn launch(&self, entry: &Entry) -> Result<()> {
        let library = self.library.clone();
        let paths = self.paths.clone();
        let id = entry.id().map(str::to_owned);
        let path = entry.path.clone();
        blocking(move || -> Result<()> {
            match id {
                Some(id) => {
                    // Resolve the current version and spawn under the update lock.
                    // Terminal emulators receive this version's retained image path.
                    let launch = {
                        let library = lock(&library);
                        let current = library
                            .get(&id)
                            .ok_or_else(|| LibraryError::NotFound(id.clone()))?;
                        launcher::launch_managed(&paths, current)?
                    };
                    launch.check_startup()?;
                    match lock(&library).mark_launched(&id) {
                        Ok(()) | Err(LibraryError::NotFound(_)) => {}
                        Err(error) => {
                            tracing::warn!(app_id = %id, %error, "could not save last used time");
                        }
                    }
                }
                None => {
                    launcher::launch_unmanaged(&path)?
                        .ok_or_else(|| anyhow!("the file is not a readable AppImage"))?
                        .check_startup()?;
                }
            }
            Ok(())
        })
        .await?
    }
}

/// An inspected file and the installed app with the same id, if any.
#[derive(Debug, Clone)]
pub struct Inspected {
    pub info: appimage::AppImageInfo,
    pub existing: Option<AppRecord>,
    pub existing_file_present: bool,
    pub installed_copy: bool,
    pub ambiguous: bool,
    pub host: Host,
    /// Free bytes where the app would be installed.
    pub free: Option<u64>,
    pub in_place: bool,
    pub destination: PathBuf,
    /// The embedded icon, decoded (PNG or SVG).
    pub icon: Option<gtk::gdk::Texture>,
}

fn matches_installed_copy(app: &AppRecord, incoming: &appimage::AppImageInfo) -> bool {
    app.sha256 == incoming.sha256
        && (app.path == incoming.path
            || appimage::sha256_file(&app.path).is_ok_and(|hash| hash == incoming.sha256))
}

/// Free bytes on the filesystem holding `dir` (or its nearest existing
/// parent, for an apps folder that isn't created yet).
pub(crate) fn free_space(dir: &Path) -> Option<u64> {
    filesystem_bytes(dir, "filesystem::free")
}

fn filesystem_bytes(dir: &Path, attribute: &str) -> Option<u64> {
    use gtk::gio::prelude::FileExt;
    let existing = dir.ancestors().find(|p| p.exists())?;
    gtk::gio::File::for_path(existing)
        .query_filesystem_info(attribute, gtk::gio::Cancellable::NONE)
        .ok()
        .map(|i| i.attribute_uint64(attribute))
}

/// Locks the library, recovering from a poisoned lock (a panic elsewhere
/// does not make the data inconsistent: every write is atomic on disk).
pub fn lock(library: &Mutex<Library>) -> MutexGuard<'_, Library> {
    library.lock().unwrap_or_else(|p| p.into_inner())
}

pub fn source_kind(record: &AppRecord) -> SourceKind {
    match updates::classify(record) {
        Support::Supported(
            Source::GithubReleases { .. }
            | Source::GithubDirect { .. }
            | Source::GithubAsset { .. },
        ) => SourceKind::GitHub,
        Support::Supported(Source::Codeberg { .. }) => SourceKind::Codeberg,
        Support::Supported(Source::GitLab { .. }) => SourceKind::GitLab,
        Support::Supported(Source::Https { .. }) => SourceKind::Https,
        Support::Supported(Source::Zsync { .. }) => SourceKind::Zsync,
        Support::Unavailable => SourceKind::InApp,
        Support::Unknown => SourceKind::Unknown,
    }
}

impl Entry {
    /// Library row for an installed app.
    fn managed(paths: &Paths, r: &AppRecord, running: bool, volume: &mut AppsVolume) -> Self {
        let probe_started = Instant::now();
        let file = image_file_metadata(&r.path);
        if let Some(file) = &file {
            volume.current = volume
                .current
                .saturating_add(volume.size_here(&r.path, file));
        }
        Self {
            name: r.name.clone(),
            version: r.version.clone(),
            path: r.path.clone(),
            size: file.as_ref().map_or(r.size, std::fs::Metadata::len),
            status: if r.settings.integration.is_integrated()
                && integration::menu_entry_allows_display(paths, &r.id)
            {
                Status::Integrated
            } else {
                Status::NotIntegrated
            },
            source: source_kind(r),
            running,
            icon: integration::icon_path(paths, &r.id),
            last_used: r.last_used,
            installed_at: r.installed_at,
            update: None,
            missing: file.is_none(),
            present_at: file.map(|_| probe_started),
            kept_sizes: r
                .versions
                .iter()
                .filter_map(|v| {
                    let file = image_file_metadata(&v.path)?;
                    volume.kept = volume.kept.saturating_add(volume.size_here(&v.path, &file));
                    Some((v.path.clone(), file.len()))
                })
                .collect(),
            record: Some(r.clone()),
        }
    }
}

fn image_file_metadata(path: &Path) -> Option<std::fs::Metadata> {
    path.metadata().ok().filter(std::fs::Metadata::is_file)
}

pub fn in_apps_folder(source: &Path, destination: &Path) -> bool {
    let Some(parent) = source.parent() else {
        return false;
    };
    if parent == destination {
        return true;
    }
    oxilift_core::fsutil::directory_id(parent)
        .is_some_and(|id| oxilift_core::fsutil::directory_id(destination) == Some(id))
}

fn unmanaged_entry(path: PathBuf, running: bool) -> Entry {
    let file_name = path
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let (name, version) = appimage::name_and_version_from_filename(&file_name);
    let meta = std::fs::metadata(&path).ok();
    Entry {
        record: None,
        name,
        version,
        size: meta.as_ref().map_or(0, |m| m.len()),
        status: Status::Unmanaged,
        source: SourceKind::Unknown,
        running,
        icon: None,
        // Access time also moves when a file is read, so it isn't a launch.
        last_used: None,
        installed_at: 0,
        update: None,
        missing: false,
        present_at: None,
        kept_sizes: HashMap::new(),
        path,
    }
}

fn build_snapshot(
    lib: &Library,
    watched: &[PathBuf],
    downloads: Option<&Path>,
    progress: impl Fn(usize, usize),
) -> Snapshot {
    let unmanaged = lib.find_unmanaged(watched);
    let managed = lib.apps();
    let running = launcher::running_files(
        managed
            .iter()
            .map(|record| record.path.as_path())
            .chain(unmanaged.iter().map(PathBuf::as_path)),
    );
    let total = managed.len() + unmanaged.len();
    let mut entries = Vec::with_capacity(total);
    let mut apps_volume = AppsVolume::at(&lib.paths().apps_dir);
    for record in managed {
        let running = running.contains(&record.path);
        let entry = Entry::managed(lib.paths(), record, running, &mut apps_volume);
        entries.push(entry);
        progress(entries.len(), total);
    }
    let current = entries
        .iter()
        .filter(|entry| !entry.missing)
        .map(|entry| entry.size)
        .sum();
    for path in unmanaged {
        let running = running.contains(&path);
        entries.push(unmanaged_entry(path, running));
        progress(entries.len(), total);
    }

    let (locations, location_ids) = snapshot_locations(
        &entries,
        std::iter::once(&lib.paths().apps_dir).chain(watched),
    );
    let kept = entries
        .iter()
        .flat_map(|entry| entry.kept_sizes.values())
        .sum();
    let in_downloads = downloads
        .filter(|dir| {
            let id = oxilift_core::fsutil::directory_id(dir);
            !locations.iter().any(|(location, _)| {
                location == dir || id.is_some_and(|id| location_ids.get(location) == Some(&id))
            })
        })
        .map(|d| {
            lib.find_unmanaged(&[d.to_path_buf()])
                .into_iter()
                .filter(|p| p.parent() == Some(d))
                .collect()
        })
        .unwrap_or_default();
    Snapshot {
        entries,
        locations,
        location_ids,
        storage: (current, kept),
        apps_volume,
        in_downloads,
        icons: Vec::new(),
    }
}

fn snapshot_locations<'a>(
    entries: &[Entry],
    folders: impl Iterator<Item = &'a PathBuf>,
) -> (Vec<(PathBuf, usize)>, LocationIds) {
    let mut seen = HashSet::new();
    let folders: Vec<_> = folders.filter(|&dir| seen.insert(dir)).collect();
    let parents: HashSet<_> = folders
        .iter()
        .map(|dir| dir.as_path())
        .chain(entries.iter().filter_map(|entry| entry.path.parent()))
        .collect();
    let ids = parents
        .into_iter()
        .filter_map(|dir| Some((dir.to_owned(), oxilift_core::fsutil::directory_id(dir)?)))
        .collect();
    let locations = folders
        .into_iter()
        .map(|dir| {
            let count = entries
                .iter()
                .filter(|entry| path_in_location(&entry.path, dir, &ids))
                .count();
            (dir.clone(), count)
        })
        .collect();
    (locations, ids)
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxilift_core::library::InstallOptions;
    use oxilift_core::testing::Fixture;

    #[test]
    fn import_recognizes_the_same_apps_folder_through_a_symlink() {
        let root = tempfile::tempdir().unwrap();
        let apps = root.path().join("Applications");
        let alias = root.path().join("Alias");
        std::fs::create_dir(&apps).unwrap();
        std::os::unix::fs::symlink(&apps, &alias).unwrap();

        assert!(in_apps_folder(&apps.join("Example.AppImage"), &alias));
        assert!(in_apps_folder(&alias.join("Example.AppImage"), &apps));
        assert!(!in_apps_folder(
            &root.path().join("Example.AppImage"),
            &apps
        ));
    }

    #[test]
    fn storage_meter_counts_only_appimages_on_the_selected_volume() {
        let root = tempfile::tempdir().unwrap();
        let Ok(other) = tempfile::tempdir_in("/dev/shm") else {
            return;
        };
        if root.path().metadata().unwrap().dev() == other.path().metadata().unwrap().dev() {
            return;
        }
        let mut library = Library::open(Paths::under(root.path())).unwrap();
        let apps = library.paths().apps_dir.clone();
        for version in ["1.0", "2.0"] {
            let image = root.path().join(format!("Demo-{version}.AppImage"));
            Fixture::app("org.example.Demo", "Demo", version)
                .write_to(&image)
                .unwrap();
            let info = appimage::inspect(&image).unwrap();
            library.install(&info, &InstallOptions::default()).unwrap();
        }
        let demo = library.get("org.example.Demo").unwrap();
        let local = (demo.size, demo.versions[0].size);
        let foreign = other.path().join("Foreign.AppImage");
        Fixture::app("org.example.Foreign", "Foreign", "1.0")
            .write_to(&foreign)
            .unwrap();
        let info = appimage::inspect(&foreign).unwrap();
        let foreign_size = library
            .install(
                &info,
                &InstallOptions {
                    mode: oxilift_core::library::InstallMode::InPlace,
                    ..InstallOptions::default()
                },
            )
            .unwrap()
            .size;

        for (dir, (current, kept)) in [
            (apps, local),
            (other.path().join("Not created yet"), (foreign_size, 0)),
        ] {
            library.set_apps_dir(dir);
            let snapshot = build_snapshot(&library, &[], None, |_, _| {});
            assert_eq!(snapshot.storage, (local.0 + foreign_size, local.1));
            assert_eq!(snapshot.apps_volume.current, current);
            assert_eq!(snapshot.apps_volume.kept, kept);
        }
    }

    #[test]
    #[ignore = "requires the Btrfs fixture mounted under OXILIFT_TEST_BTRFS_ROOT"]
    fn storage_meter_counts_sibling_btrfs_subvolumes_as_one_filesystem() {
        let root =
            PathBuf::from(std::env::var_os("OXILIFT_TEST_BTRFS_ROOT").expect("Btrfs fixture root"));
        let volume = AppsVolume::at(&root.join("main/apps"));
        let local = root.join("main/apps/Current.AppImage");
        let sibling = root.join("main/retained/Previous.AppImage");
        let other = root.join("other/Foreign.AppImage");
        let local_file = local.metadata().unwrap();
        let sibling_file = sibling.metadata().unwrap();
        let other_file = other.metadata().unwrap();
        assert_ne!(local_file.dev(), sibling_file.dev());
        assert!(volume.capacity.is_some_and(|capacity| capacity > 0));
        assert_eq!(volume.size_here(&local, &local_file), local_file.len());
        assert_eq!(
            volume.size_here(&sibling, &sibling_file),
            sibling_file.len()
        );
        assert_eq!(volume.size_here(&other, &other_file), 0);
    }

    #[test]
    fn storage_counts_the_files_still_on_disk() {
        let root = tempfile::tempdir().unwrap();
        let mut library = Library::open(Paths::under(root.path())).unwrap();
        for version in ["1.0", "2.0"] {
            let image = root.path().join(format!("Demo-{version}.AppImage"));
            Fixture::app("org.example.Demo", "Demo", version)
                .write_to(&image)
                .unwrap();
            let info = appimage::inspect(&image).unwrap();
            library.install(&info, &InstallOptions::default()).unwrap();
        }
        let app = library.get("org.example.Demo").unwrap();
        let kept = &app.versions[0];

        assert_eq!(
            build_snapshot(&library, &[], None, |_, _| {}).storage,
            (app.size, kept.size)
        );
        std::fs::remove_file(&app.path).unwrap();
        let kept_size = kept.size + 4096;
        std::fs::OpenOptions::new()
            .write(true)
            .open(&kept.path)
            .unwrap()
            .set_len(kept_size)
            .unwrap();
        let snapshot = build_snapshot(&library, &[], None, |_, _| {});
        assert_eq!(snapshot.storage, (0, kept_size));
        assert_eq!(
            snapshot.entries[0].kept_sizes.get(&kept.path),
            Some(&kept_size)
        );
        std::fs::remove_file(&kept.path).unwrap();
        let snapshot = build_snapshot(&library, &[], None, |_, _| {});
        assert_eq!(snapshot.storage, (0, 0));
        assert!(snapshot.entries[0].missing);
        assert!(snapshot.entries[0].kept_sizes.is_empty());
    }

    #[test]
    fn snapshot_keeps_hidden_and_removed_desktop_entries_out_of_the_app_menu() {
        let root = tempfile::tempdir().unwrap();
        let paths = Paths::under(root.path());
        let mut library = Library::open(paths.clone()).unwrap();

        for (name, no_display) in [
            ("Hidden", true),
            ("Visible", false),
            ("Removed", false),
            ("Masked", false),
        ] {
            let hidden = name == "Masked";
            let desktop = format!(
                "[Desktop Entry]\nType=Application\nName={name}\nExec=AppRun %f\nNoDisplay={no_display}\nHidden={hidden}\nMimeType=text/plain;\n"
            );
            let image = root.path().join(format!("{name}.AppImage"));
            Fixture::default()
                .file(&format!("org.example.{name}.desktop"), desktop.as_bytes())
                .write_to(&image)
                .unwrap();
            let info = appimage::inspect(&image).unwrap();
            let installed = library.install(&info, &InstallOptions::default()).unwrap();
            let desktop_path = paths.desktop_file(&installed.id);
            let entry = std::fs::read_to_string(&desktop_path).unwrap();
            assert!(entry.contains("MimeType=text/plain;"));
            if name == "Removed" {
                std::fs::remove_file(desktop_path).unwrap();
            }
        }

        let snapshot = build_snapshot(&library, &[], None, |_, _| {});
        let status = |name| {
            &snapshot
                .entries
                .iter()
                .find(|app| app.name == name)
                .unwrap()
                .status
        };
        assert_eq!(*status("Hidden"), Status::NotIntegrated);
        assert_eq!(*status("Visible"), Status::Integrated);
        assert_eq!(*status("Removed"), Status::NotIntegrated);
        assert_eq!(*status("Masked"), Status::NotIntegrated);
    }

    #[test]
    fn snapshot_lists_the_apps_folder_once_when_also_watched() {
        let root = tempfile::tempdir().unwrap();
        let paths = Paths::under(root.path());
        let apps = paths.apps_dir.clone();
        let archive = root.path().join("Archive");
        let library = Library::open(paths).unwrap();

        let snapshot = build_snapshot(&library, &[archive.clone(), apps.clone()], None, |_, _| {});

        assert_eq!(snapshot.locations, vec![(apps, 0), (archive, 0)]);
    }

    #[test]
    fn downloads_discovered_through_an_alias_are_not_offered_for_adoption() {
        let root = tempfile::tempdir().unwrap();
        let downloads = root.path().join("Downloads");
        let alias = root.path().join("Watched");
        std::fs::create_dir(&downloads).unwrap();
        std::os::unix::fs::symlink(&downloads, &alias).unwrap();
        Fixture::app("org.example.Loose", "Loose", "1.0")
            .write_to(&downloads.join("Loose.AppImage"))
            .unwrap();
        let library = Library::open(Paths::under(root.path())).unwrap();

        let snapshot = build_snapshot(
            &library,
            std::slice::from_ref(&alias),
            Some(&downloads),
            |_, _| {},
        );
        assert_eq!(snapshot.entries.len(), 1);
        assert_eq!(snapshot.locations.last(), Some(&(alias, 1)));
        assert!(snapshot.in_downloads.is_empty());
    }
}
