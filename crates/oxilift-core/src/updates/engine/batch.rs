use std::collections::{BTreeMap, HashSet};
use std::sync::{Arc, Mutex};

use tokio::runtime::Handle;

use super::{lock, Execution, Updater, UpdaterConfig};
use crate::library::{AppRecord, Library};
use crate::updates::{
    classify, CheckOutcome, Client, FailureReason, JobState, Support, UpdateError, UpdateEvent,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BatchStatus {
    Installed,
    Staged,
    UpToDate,
    SelfUpdating,
    UnknownSource,
    MissingImage,
    NeedsVerification,
    Metered,
    Failed(FailureReason),
    Cancelled,
}

/// Apply an explicit request to update all apps. Verified downloads for running
/// apps remain staged. The caller supplies the library's exclusive writer lock.
pub async fn update_all(
    library: Library,
    client: Client,
    config: UpdaterConfig,
    metered: bool,
) -> BTreeMap<String, BatchStatus> {
    let library = Arc::new(Mutex::new(library));
    let (updater, mut events, recovered) = Updater::start(
        client.clone(),
        library.clone(),
        config,
        Execution {
            runtime: Handle::current(),
            batch: true,
        },
    );
    let mut results = BTreeMap::new();
    finish_jobs(&mut events, recovered.into_iter().collect(), &mut results).await;
    let mut apps = lock(&library).apps().to_vec();
    apps.retain(|app| needs_check(results.get(&app.id)));
    let mut pending = HashSet::new();
    let network_allowed = !config.skip_metered || !metered;
    for app in apps {
        if let Some(status) = check_and_enqueue(&client, &updater, &app, network_allowed).await {
            results.insert(app.id, status);
        } else {
            pending.insert(app.id);
        }
    }
    finish_jobs(&mut events, pending, &mut results).await;
    results
}

fn needs_check(recovered: Option<&BatchStatus>) -> bool {
    matches!(
        recovered,
        None | Some(BatchStatus::Failed(FailureReason::AppChanged))
    )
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
    network_allowed: bool,
) -> Option<BatchStatus> {
    if !network_allowed {
        return Some(match classify(app) {
            Support::Supported(_) => BatchStatus::Metered,
            Support::Unavailable => BatchStatus::SelfUpdating,
            Support::Unknown => BatchStatus::UnknownSource,
        });
    }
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
