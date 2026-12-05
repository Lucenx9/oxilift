//! Keeps the last update check across sessions and serializes its writes.

use std::collections::{BTreeMap, HashMap};
use std::sync::Mutex;

use oxilift_core::library::Library;
use oxilift_core::updates::{Available, FailureReason, InstalledIdentity, JobState, UpdateFailure};
use serde::{Deserialize, Serialize};

use super::{
    check::{installed_apps, CheckFailure},
    Pending, State,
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
    // Older caches stored only the message in `failures` and cannot say
    // which installation those errors describe.
    #[serde(default, rename = "check_failures")]
    pub(super) failures: BTreeMap<String, CheckFailure>,
    #[serde(default)]
    examined: HashMap<String, InstalledIdentity>,
    #[serde(default)]
    blocked_releases: BTreeMap<String, FailureReason>,
}

impl LastCheck {
    pub(super) fn from_state(state: &State) -> Self {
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
        let mut last: Self = std::fs::read(file)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        let library = lock(library);
        let before = (last.available.len(), last.failures.len());
        last.available
            .retain(|id, a| library.get(id).is_some_and(|r| a.still_applies(r)));
        last.failures.retain(|id, failure| {
            library
                .get(id)
                .is_some_and(|app| failure.still_applies(app))
        });
        let same_installations =
            !last.examined.is_empty() && last.examined == installed_apps(library.apps().iter());
        if !same_installations || before != (last.available.len(), last.failures.len()) {
            last.checked = 0;
        }
        last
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
        State {
            last_checked: self.at,
            checked: self.checked,
            failures: self.failures,
            examined: self.examined,
            pending,
            installed,
            ..State::default()
        }
    }

    /// Saves unless a newer check was saved already (writers run on
    /// separate workers).
    pub(super) fn save(&self, file: &std::path::Path) {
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

#[cfg(test)]
mod tests {
    use super::*;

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
}
