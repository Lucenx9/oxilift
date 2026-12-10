//! Per-app update entry and release-offer merging rules.

use std::collections::BTreeMap;

use oxilift_core::updates::{Available, Checksum, JobState};

use super::Progress;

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
    pub(super) fn permanently_failed(&self) -> bool {
        matches!(&self.job, Some(JobState::Failed(failure)) if failure.reason.is_permanent())
    }

    pub(super) fn in_flight(&self) -> bool {
        matches!(
            self.job,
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

    /// Downloading or verifying: not yet waiting for approval.
    pub(super) fn downloading(&self) -> bool {
        matches!(
            self.job,
            Some(JobState::Queued | JobState::Downloading | JobState::Paused | JobState::Verifying)
        )
    }

    pub(super) fn is_idle(&self) -> bool {
        self.available.is_some()
            && match &self.job {
                None | Some(JobState::Cancelled) => true,
                Some(JobState::Failed(failure)) => !failure.reason.is_permanent(),
                Some(_) => false,
            }
    }

    pub(crate) fn is_actionable(&self) -> bool {
        self.is_idle() || self.job == Some(JobState::AwaitingApproval)
    }

    pub(crate) fn is_ready_to_download(&self) -> bool {
        self.available.is_some() && matches!(self.job, None | Some(JobState::Cancelled))
    }

    /// Takes a check's find; a release that failed for good gets another
    /// try only once the publisher changes it.
    pub(super) fn found(&mut self, available: Available) {
        let changed = self.available.as_ref() != Some(&available);
        if changed && self.permanently_failed() {
            self.job = None;
        }
        self.available = Some(available);
    }

    pub(super) fn can_start_without_check(&mut self) -> bool {
        if let Some(JobState::Failed(failure)) = &self.job {
            if !failure.reason.is_permanent() {
                self.available = None;
            }
            return false;
        }
        self.available.is_some()
    }
}

/// Apps in `found` whose update wasn't already known.
pub(super) fn newly_found(
    pending: &BTreeMap<String, Pending>,
    found: &BTreeMap<String, Available>,
) -> Vec<String> {
    found
        .iter()
        .filter(|(id, a)| {
            pending.get(*id).is_none_or(|p| {
                !p.in_flight()
                    && p.available
                        .as_ref()
                        .is_none_or(|known| notification_offer_changed(known, a))
            })
        })
        .map(|(id, _)| id.clone())
        .collect()
}

pub(super) fn notification_offer_changed(known: &Available, found: &Available) -> bool {
    if known.new_version != found.new_version {
        return true;
    }
    match (&known.checksum, &found.checksum) {
        (Some(Checksum::Sha256(known)), Some(Checksum::Sha256(found)))
        | (Some(Checksum::Sha1(known)), Some(Checksum::Sha1(found))) => {
            !known.eq_ignore_ascii_case(found)
        }
        _ => false,
    }
}

/// Keeps in-flight jobs and remembers a permanent failure until a check
/// can actually tell whether the release changed.
pub(super) fn merge(
    pending: &mut BTreeMap<String, Pending>,
    found: BTreeMap<String, Available>,
    check_incomplete: impl Fn(&str) -> bool,
) {
    pending.retain(|id, p| {
        found.contains_key(id) || p.in_flight() || (p.permanently_failed() && check_incomplete(id))
    });
    for (id, a) in found {
        let p = pending.entry(id).or_default();
        if !p.in_flight() {
            p.found(a);
        }
    }
}

#[cfg(test)]
mod tests {
    use oxilift_core::updates::{FailureReason, UpdateFailure};

    use super::*;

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
    fn merge_keeps_jobs_in_flight_and_drops_stale_finds() {
        let mut pending = BTreeMap::new();
        let job = |state| Pending {
            job: Some(state),
            ..Pending::default()
        };
        pending.insert("busy".to_owned(), job(JobState::Downloading));
        pending.insert("stale".to_owned(), Pending::default());
        pending.insert("failed".to_owned(), job(failed("x")));
        merge(&mut pending, BTreeMap::new(), |_| false);
        assert_eq!(pending.keys().collect::<Vec<_>>(), ["busy"]);
    }
}
