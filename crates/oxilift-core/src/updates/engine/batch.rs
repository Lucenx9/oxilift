use std::collections::{BTreeMap, HashSet};
use std::sync::{Arc, Mutex};

use tokio::runtime::Handle;

use super::{Execution, Updater, UpdaterConfig};
use crate::library::{AppRecord, Library};
use crate::updates::{CheckOutcome, Client, FailureReason, JobState, UpdateError, UpdateEvent};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BatchStatus {
    Installed,
    Staged,
    UpToDate,
    SelfUpdating,
    UnknownSource,
    MissingImage,
    NeedsVerification,
    Failed(FailureReason),
    Cancelled,
}

/// Apply an explicit request to update all apps. Verified downloads for running
/// apps remain staged. The caller supplies the library's exclusive writer lock.
pub async fn update_all(
    library: Library,
    client: Client,
    config: UpdaterConfig,
) -> BTreeMap<String, BatchStatus> {
    let mut apps = library.apps().to_vec();
    let (updater, mut events, recovered) = Updater::start(
        client.clone(),
        Arc::new(Mutex::new(library)),
        config,
        Execution {
            runtime: Handle::current(),
            batch: true,
        },
    );
    let mut pending: HashSet<_> = recovered.into_iter().collect();
    let mut results = BTreeMap::new();
    apps.retain(|app| !pending.contains(&app.id));
    for app in apps {
        if let Some(status) = check_and_enqueue(&client, &updater, &app).await {
            results.insert(app.id, status);
        } else {
            pending.insert(app.id);
        }
    }
    finish_jobs(&mut events, pending, &mut results).await;
    results
}

async fn finish_jobs(
    events: &mut tokio::sync::mpsc::UnboundedReceiver<UpdateEvent>,
    mut pending: HashSet<String>,
    results: &mut BTreeMap<String, BatchStatus>,
) {
    while !pending.is_empty() {
        let Some(event) = events.recv().await else {
            break;
        };
        if let UpdateEvent::State { app_id, state } = event {
            if let Some(status) = finished(state).filter(|_| pending.remove(&app_id)) {
                results.insert(app_id, status);
            }
        }
    }
    results.extend(pending.into_iter().map(|id| (id, BatchStatus::Cancelled)));
}

/// Returns a final result for this app or leaves a queued job to collect.
async fn check_and_enqueue(
    client: &Client,
    updater: &Updater,
    app: &AppRecord,
) -> Option<BatchStatus> {
    Some(match client.check(app).await {
        Ok(CheckOutcome::UpToDate) => BatchStatus::UpToDate,
        Ok(CheckOutcome::NeedsVerification(_)) => BatchStatus::NeedsVerification,
        Ok(CheckOutcome::Available(update)) => {
            return (!updater.enqueue(*update))
                .then_some(BatchStatus::Failed(FailureReason::Other));
        }
        Err(UpdateError::SelfUpdating) => BatchStatus::SelfUpdating,
        Err(UpdateError::UnknownSource) => BatchStatus::UnknownSource,
        Err(UpdateError::MissingImage { .. }) => BatchStatus::MissingImage,
        Err(error) => BatchStatus::Failed(error.failure_reason()),
    })
}

fn finished(state: JobState) -> Option<BatchStatus> {
    match state {
        JobState::Installed => Some(BatchStatus::Installed),
        JobState::Staged => Some(BatchStatus::Staged),
        JobState::Failed(failure) => Some(BatchStatus::Failed(failure.reason)),
        JobState::Cancelled => Some(BatchStatus::Cancelled),
        _ => None,
    }
}
