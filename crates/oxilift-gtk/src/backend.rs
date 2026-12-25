//! The UI's single door into `oxilift-core`.
//!
//! Core work is blocking (library, filesystem) or async (network). Both run
//! on a tokio runtime off the GTK thread; the UI awaits the results from
//! `glib::spawn_future_local`, so the main loop never blocks.

mod snapshot;

use snapshot::build_snapshot;
pub(crate) use snapshot::{free_space, path_in_location, LocationIds};
pub use snapshot::{AppsVolume, Entry, Snapshot, SourceKind, Status};

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

use anyhow::{anyhow, Context, Result};
use oxilift_core::appimage;
use oxilift_core::config::Config;
use oxilift_core::host::Host;
use oxilift_core::integration;
use oxilift_core::launcher;
use oxilift_core::library::{
    self, AppRecord, AppSettings, Library, LibraryError, RemovalPlan, Review,
};
use oxilift_core::paths::Paths;
use oxilift_core::updates;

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
        let (library, paths) = (self.library.clone(), self.paths.clone());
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
            let existing_icon = existing
                .as_ref()
                .is_some_and(|app| integration::icon_path(&paths, &app.id).is_some());
            let icon = info.icon.as_ref().and_then(|i| {
                gtk::gdk::Texture::from_bytes(&gtk::glib::Bytes::from(i.bytes.as_slice())).ok()
            });
            Ok(Inspected {
                icon,
                info,
                existing,
                existing_file_present,
                existing_icon,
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
    /// The installed app has a saved icon, kept when the new file has none.
    pub existing_icon: bool,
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

/// Locks the library, recovering from a poisoned lock (a panic elsewhere
/// does not make the data inconsistent: every write is atomic on disk).
pub fn lock(library: &Mutex<Library>) -> MutexGuard<'_, Library> {
    library.lock().unwrap_or_else(|p| p.into_inner())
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

#[cfg(test)]
mod tests {
    use super::*;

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
}
