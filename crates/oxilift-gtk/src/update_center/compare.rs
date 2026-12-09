//! On-demand file comparison state, persistence records, and worker helpers
//! for releases without a published checksum and with incomparable versions.

use std::collections::HashSet;
use std::path::Path;
use std::sync::{Arc, Mutex};

use oxilift_core::library::Library;
use oxilift_core::updates::{Available, Client, Comparison, UpdateError};
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;

use super::check::Found;
use super::check_message::CheckMessage;
use super::Progress;
use crate::backend::lock;

#[derive(Debug, Clone, Default)]
pub(super) enum CompareState {
    #[default]
    Idle,
    Queued {
        retry_update: bool,
    },
    Comparing,
    Failed(CheckMessage),
}

/// A release without a published checksum whose version label cannot be
/// compared against the installed app until its bytes are compared.
#[derive(Debug, Clone)]
pub struct Unverified {
    pub available: Available,
    pub progress: Option<Progress>,
    pub(super) state: CompareState,
}

impl Unverified {
    pub(super) fn new(available: Available) -> Self {
        Self {
            available,
            progress: None,
            state: CompareState::Idle,
        }
    }

    pub fn is_queued(&self) -> bool {
        self.queued_retry().is_some()
    }

    pub(super) fn queued_retry(&self) -> Option<bool> {
        match self.state {
            CompareState::Queued { retry_update } => Some(retry_update),
            _ => None,
        }
    }

    pub fn is_comparing(&self) -> bool {
        matches!(self.state, CompareState::Comparing)
    }

    pub fn has_error(&self) -> bool {
        matches!(self.state, CompareState::Failed(_))
    }

    pub fn error_text(&self) -> Option<String> {
        match &self.state {
            CompareState::Failed(error) => Some(error.text()),
            _ => None,
        }
    }

    pub(super) fn is_active(&self) -> bool {
        self.is_queued() || self.is_comparing()
    }

    pub(super) fn clear_error(&mut self) {
        if matches!(self.state, CompareState::Failed(_)) {
            self.state = CompareState::Idle;
        }
    }
}

/// Remembers an on-demand file comparison for a specific release and installation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct ComparedRelease {
    pub(super) release: Available,
    pub(super) same_file: bool,
}

impl ComparedRelease {
    pub(super) fn stays_relevant(
        &self,
        id: &str,
        found: &Found,
        waiting_retries: &HashSet<String>,
    ) -> bool {
        if found.failures.contains_key(id) || waiting_retries.contains(id) {
            return true;
        }
        if found.available.get(id) == Some(&self.release) {
            return true;
        }
        self.same_file && !found.available.contains_key(id) && !found.unverified.contains_key(id)
    }
}

pub(super) struct ActiveComparison {
    pub(super) generation: u64,
    pub(super) task: tokio::task::JoinHandle<()>,
}

pub(super) enum CompareMessage {
    Progress(Progress),
    Done(Result<Comparison, UpdateError>),
}

#[derive(Clone)]
pub(super) struct CompareRequest {
    pub(super) app_id: String,
    pub(super) generation: u64,
    pub(super) candidate: Available,
    pub(super) retry_update: bool,
}

/// Compares the installed file, then ensures the live library still describes it.
pub(super) async fn run_comparison(
    client: Client,
    library: Arc<Mutex<Library>>,
    request: CompareRequest,
    tx: mpsc::UnboundedSender<CompareMessage>,
) -> Result<Comparison, UpdateError> {
    let app = lock(&library)
        .get(&request.app_id)
        .cloned()
        .ok_or_else(|| UpdateError::AppChanged(request.app_id.clone()))?;
    let outcome = client
        .compare_file(&app, &request.candidate, move |progress| {
            let _ = tx.send(CompareMessage::Progress(progress));
        })
        .await?;
    tokio::task::spawn_blocking(move || verify_live_installation(&library, &request, &app.path))
        .await
        .map_err(UpdateError::Worker)??;
    Ok(outcome)
}

fn verify_live_installation(
    library: &Mutex<Library>,
    request: &CompareRequest,
    compared_path: &Path,
) -> Result<(), UpdateError> {
    let library = lock(library);
    let live = library
        .get(&request.app_id)
        .ok_or_else(|| UpdateError::AppChanged(request.app_id.clone()))?;
    if live.path != compared_path || !request.candidate.still_applies(live) {
        return Err(UpdateError::AppChanged(request.app_id.clone()));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use oxilift_core::library::AppRecord;
    use oxilift_core::paths::Paths;

    use super::*;
    use crate::update_center::cache::{CheckSaver, LastCheck};
    use crate::update_center::check::installed_apps;
    use crate::update_center::{State, UpdateCenter};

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

    fn example_github_unverified(asset_id: Option<u64>) -> Available {
        serde_json::from_value(serde_json::json!({
            "app_id": "example",
            "current_version": "e99485e",
            "new_version": "1.1.0",
            "url": "https://github.com/someone/demo/releases/download/v1.1.0/Demo-1.1.0-x64.AppImage",
            "filename": "Demo-1.1.0-x64.AppImage",
            "asset_id": asset_id,
            "size": 123,
            "source_label": "GitHub · someone/demo",
            "installed": { "sha256": "old", "source": "zsync|https://example.org/old.zsync" }
        }))
        .unwrap()
    }

    #[test]
    fn unverified_releases_stay_out_of_available_counts_and_persist_same_file_comparison() {
        let root = tempfile::tempdir().unwrap();
        let paths = Paths::under(root.path());
        let mut app = example_app();
        app.settings.update_source = Some("zsync|https://example.org/old.zsync".into());
        let installed = installed_apps(std::iter::once(&app));
        let candidate = example_github_unverified(Some(101));
        let found = |release: Available| Found {
            checked: 1,
            unverified: BTreeMap::from([(app.id.clone(), release)]),
            examined: installed.clone(),
            ..Found::default()
        };

        let mut state = State {
            installed: installed.clone(),
            ..State::default()
        };
        let announced = state.record(found(candidate.clone()), 1, &HashSet::new());
        assert!(announced.is_empty() && state.unverified.contains_key(&app.id));
        assert!(state.pending.is_empty() && state.versions().is_empty());
        assert_eq!(state.actionable().count(), 0);

        state.unverified.get_mut(&app.id).unwrap().state = CompareState::Comparing;
        let same = state.apply_comparison(&app.id, candidate.clone(), Ok(Comparison::SameFile));
        assert_eq!(same, Some(true));
        state.record(found(candidate.clone()), 2, &HashSet::new());
        assert!(state.unverified.is_empty(), "same asset stays dismissed");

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
        reopened.record(found(candidate), 3, &HashSet::new());
        assert!(reopened.unverified.is_empty());

        reopened.record(
            found(example_github_unverified(Some(102))),
            4,
            &HashSet::new(),
        );
        assert!(reopened.unverified.contains_key(&app.id));
    }

    fn compared_state(
        app: &AppRecord,
        candidate: &Available,
        comparison: Comparison,
    ) -> (State, Found) {
        let installed = installed_apps(std::iter::once(app));
        let found = Found {
            checked: 1,
            unverified: BTreeMap::from([(app.id.clone(), candidate.clone())]),
            examined: installed.clone(),
            ..Found::default()
        };
        let mut state = State {
            installed,
            ..State::default()
        };
        state.record(
            Found {
                checked: 1,
                unverified: BTreeMap::from([(app.id.clone(), candidate.clone())]),
                examined: found.examined.clone(),
                ..Found::default()
            },
            1,
            &HashSet::new(),
        );
        state.unverified.get_mut(&app.id).unwrap().state = CompareState::Comparing;
        let expected = Some(comparison == Comparison::SameFile);
        assert_eq!(
            state.apply_comparison(&app.id, candidate.clone(), Ok(comparison)),
            expected
        );
        (state, found)
    }

    #[test]
    fn mutable_releases_without_an_asset_id_do_not_cache_comparisons() {
        let mut app = example_app();
        app.settings.update_source = Some("zsync|https://example.org/old.zsync".into());
        let candidate = example_github_unverified(None);
        let (mut state, recheck) = compared_state(&app, &candidate, Comparison::SameFile);
        assert!(state.unverified.is_empty());

        state.record(recheck, 2, &HashSet::new());
        assert!(state.unverified.contains_key(&app.id));
    }

    #[test]
    fn different_file_comparison_promotes_release_without_inventing_a_checksum() {
        let mut app = example_app();
        app.settings.update_source = Some("zsync|https://example.org/old.zsync".into());
        let candidate = example_github_unverified(Some(101));
        let (mut state, recheck) = compared_state(&app, &candidate, Comparison::DifferentFile);
        assert_eq!(state.idle(), [app.id.clone()]);
        assert_eq!(
            state.pending[&app.id]
                .available
                .as_ref()
                .and_then(|a| a.checksum.as_ref()),
            None
        );

        state.record(recheck, 2, &HashSet::new());
        assert!(state.unverified.is_empty());
        assert_eq!(state.idle(), [app.id]);
    }

    #[test]
    fn legacy_cache_reclassifies_incomparable_checksumless_updates_and_drops_no_checksum_block() {
        let root = tempfile::tempdir().unwrap();
        let paths = Paths::under(root.path());
        let mut app = example_app();
        app.settings.update_source = Some("zsync|https://example.org/old.zsync".into());
        let installed = installed_apps(std::iter::once(&app));
        let legacy = serde_json::json!({
            "at": 1,
            "checked": 1,
            "available": { "example": example_github_unverified(None) },
            "examined": installed,
            "blocked_releases": { "example": "NoChecksum" }
        });
        let cache = root.path().join("last-check.json");
        std::fs::write(&cache, serde_json::to_vec(&legacy).unwrap()).unwrap();
        oxilift_core::fsutil::write_atomic(
            &paths.library_file(),
            &serde_json::to_vec(&[&app]).unwrap(),
        )
        .unwrap();
        let library = Mutex::new(Library::open(paths).unwrap());

        let mut restored = LastCheck::load(&cache, &library).restore(installed);
        assert!(restored.pending.is_empty());
        assert!(restored.unverified.contains_key(&app.id));
        assert_eq!(restored.checked, 1);

        restored.set_job_state(app.id.clone(), oxilift_core::updates::JobState::Verifying);
        assert!(restored.unverified.is_empty());
        assert_eq!(
            restored.pending[&app.id].available.as_ref(),
            Some(&example_github_unverified(None))
        );
    }

    #[test]
    fn metered_connection_queues_file_comparison_until_cancelled_or_unmetered() {
        gtk::glib::MainContext::new()
            .with_thread_default(|| {
                let root = tempfile::tempdir().unwrap();
                let paths = Paths::under(root.path());
                let library = Arc::new(Mutex::new(Library::open(paths.clone()).unwrap()));
                let center =
                    UpdateCenter::new(&oxilift_core::config::Config::default(), &paths, library)
                        .unwrap();
                center.state.borrow_mut().unverified.insert(
                    "example".into(),
                    Unverified::new(example_github_unverified(Some(101))),
                );
                center.set_metered(true);
                center.compare("example");
                assert!(center.state().unverified["example"].is_queued());
                assert!(center.comparisons.borrow().is_empty());

                center.cancel_compare("example");
                assert!(!center.state().unverified["example"].is_queued());

                center.resume_retries(HashSet::from(["example".into()]));
                assert_eq!(
                    center.state().unverified["example"].queued_retry(),
                    Some(true)
                );
                center.cancel_compare("example");
                assert_eq!(center.state().unverified["example"].queued_retry(), None);
            })
            .unwrap();
    }
}
