//! Keeps the last update check across sessions and serializes its writes.

use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use oxilift_core::library::Library;
use oxilift_core::updates::{Available, FailureReason, InstalledIdentity, JobState, UpdateFailure};
use serde::{Deserialize, Serialize};

use super::{
    check::{installed_apps, CheckFailure},
    compare::ComparedRelease,
    Pending, State, Unverified,
};
use crate::backend::lock;

/// What the last check found, kept across restarts: a restart shouldn't
/// look "up to date", and re-checking just to redraw would spend GitHub's
/// 60 anonymous requests an hour.
#[derive(Debug, Default, Serialize, Deserialize)]
pub(super) struct LastCheck {
    pub(super) at: Option<u64>,
    /// Order the saves were made in (two checks can end the same second).
    #[serde(skip)]
    seq: u64,
    #[serde(default)]
    pub(super) checked: usize,
    pub(super) available: BTreeMap<String, Available>,
    #[serde(default)]
    pub(super) unverified: BTreeMap<String, Available>,
    #[serde(default)]
    pub(super) compared: BTreeMap<String, ComparedRelease>,
    // Older caches stored only the message in `failures` and cannot say
    // which installation those errors describe.
    #[serde(default, rename = "check_failures")]
    pub(super) failures: BTreeMap<String, CheckFailure>,
    #[serde(default)]
    examined: HashMap<String, InstalledIdentity>,
    #[serde(default)]
    blocked_releases: BTreeMap<String, FailureReason>,
}

/// Serializes cache writes for one [`super::UpdateCenter`] so an older check
/// never overwrites a newer one, without sharing global state across instances.
#[derive(Clone, Default)]
pub(super) struct CheckSaver {
    next: Arc<AtomicU64>,
    saved: Arc<Mutex<u64>>,
}

impl CheckSaver {
    pub(super) fn snapshot(&self, state: &State) -> LastCheck {
        let seq = self.next.fetch_add(1, Ordering::Relaxed) + 1;
        LastCheck::from_state(state, seq)
    }

    /// Saves unless a newer check was saved already (writers run on
    /// separate workers).
    pub(super) fn save(&self, last: &LastCheck, file: &std::path::Path) {
        let mut saved = self.saved.lock().unwrap_or_else(|e| e.into_inner());
        if *saved > last.seq {
            return;
        }
        let write = || -> std::io::Result<()> {
            oxilift_core::fsutil::write_atomic(file, &serde_json::to_vec(last)?)
        };
        match write() {
            Ok(()) => *saved = last.seq,
            Err(e) => tracing::warn!("couldn't save the update check: {e}"),
        }
    }
}

impl LastCheck {
    pub(super) fn read(file: &std::path::Path) -> Self {
        std::fs::read(file)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }

    fn from_state(state: &State, seq: u64) -> Self {
        Self {
            at: state.last_checked,
            seq,
            checked: state.checked,
            available: state
                .pending
                .iter()
                .filter_map(|(id, p)| Some((id.clone(), p.available.clone()?)))
                .collect(),
            unverified: state
                .unverified
                .iter()
                .map(|(id, u)| (id.clone(), u.available.clone()))
                .collect(),
            compared: state.compared.clone(),
            failures: state.failures.clone(),
            examined: state.examined.clone(),
            blocked_releases: state
                .pending
                .iter()
                .filter_map(|(id, pending)| {
                    pending.available.as_ref()?;
                    match &pending.job {
                        Some(JobState::Failed(failure)) if failure.reason.is_permanent() => {
                            Some((id.clone(), failure.reason))
                        }
                        _ => None,
                    }
                })
                .collect(),
        }
    }

    /// Reads the file, dropping finds for apps that changed since.
    pub(super) fn load(file: &std::path::Path, library: &Mutex<Library>) -> Self {
        let mut last = Self::read(file);
        let library = lock(library);
        let before = (
            last.available.len(),
            last.unverified.len(),
            last.failures.len(),
        );
        last.available
            .retain(|id, a| library.get(id).is_some_and(|r| a.still_applies(r)));
        last.unverified
            .retain(|id, a| library.get(id).is_some_and(|r| a.still_applies(r)));
        last.compared.retain(|id, c| {
            c.release.asset_id.is_some()
                && library.get(id).is_some_and(|r| c.release.still_applies(r))
        });
        last.failures.retain(|id, failure| {
            library
                .get(id)
                .is_some_and(|app| failure.still_applies(app))
        });
        let after = (
            last.available.len(),
            last.unverified.len(),
            last.failures.len(),
        );
        last.reclassify_legacy_unverified();
        let same_installations =
            !last.examined.is_empty() && last.examined == installed_apps(library.apps().iter());
        if !same_installations || before != after {
            last.checked = 0;
        }
        last
    }

    /// Moves pre-upgrade checksumless entries with incomparable versions out of
    /// available/blocked updates so the user gets Compare file right away.
    fn reclassify_legacy_unverified(&mut self) {
        let legacy: Vec<String> = self
            .available
            .iter()
            .filter(|(id, available)| {
                self.blocked_releases
                    .get(*id)
                    .is_none_or(|reason| *reason == FailureReason::NoChecksum)
                    && available.needs_verification()
                    && !self
                        .compared
                        .get(*id)
                        .is_some_and(|c| !c.same_file && c.release == **available)
            })
            .map(|(id, _)| id.clone())
            .collect();
        for id in legacy {
            if let Some(available) = self.available.remove(&id) {
                self.blocked_releases.remove(&id);
                self.unverified.insert(id, available);
            }
        }
    }

    pub(super) fn restore(self, installed: HashMap<String, InstalledIdentity>) -> State {
        let pending = self
            .available
            .into_iter()
            .map(|(id, available)| {
                let job = self.blocked_releases.get(&id).map(|&reason| {
                    JobState::Failed(UpdateFailure {
                        reason,
                        detail: String::new(),
                    })
                });
                (
                    id,
                    Pending {
                        available: Some(available),
                        job,
                        ..Pending::default()
                    },
                )
            })
            .collect();
        let unverified = self
            .unverified
            .into_iter()
            .map(|(id, available)| (id, Unverified::new(available)))
            .collect();
        State {
            last_checked: self.at,
            checked: self.checked,
            failures: self.failures,
            examined: self.examined,
            pending,
            unverified,
            compared: self.compared,
            installed,
            ..State::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_older_check_never_overwrites_a_newer_save() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("last-check.json");
        let saver = CheckSaver::default();
        // Same second; the second check made is the newer one.
        let made = |seq| LastCheck {
            at: Some(20),
            seq,
            checked: seq as usize,
            ..LastCheck::default()
        };
        saver.save(&made(2), &file);
        saver.save(&made(1), &file);
        let saved: LastCheck = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        assert_eq!(saved.checked, 2);
    }

    #[test]
    fn independent_savers_do_not_block_each_other() {
        let dir = tempfile::tempdir().unwrap();
        let first = dir.path().join("first.json");
        let second = dir.path().join("second.json");
        let saver_a = CheckSaver::default();
        let saver_b = CheckSaver::default();
        saver_a.save(
            &LastCheck {
                at: Some(20),
                seq: 10,
                checked: 10,
                ..LastCheck::default()
            },
            &first,
        );
        saver_b.save(
            &LastCheck {
                at: Some(20),
                seq: 1,
                checked: 1,
                ..LastCheck::default()
            },
            &second,
        );
        let saved: LastCheck = serde_json::from_slice(&std::fs::read(&second).unwrap()).unwrap();
        assert_eq!(saved.checked, 1);
    }
}
