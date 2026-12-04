//! Runs update discovery off the GTK thread and returns one check's results.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, Mutex};

use oxilift_core::config::CheckInterval;
use oxilift_core::library::{AppRecord, Library};
use oxilift_core::updates::{self, Available, CheckOutcome, Client, Support};

use crate::backend::lock;

/// What one check found.
#[derive(Default)]
pub(super) struct Found {
    pub(super) available: BTreeMap<String, Available>,
    pub(super) failures: BTreeMap<String, String>,
    pub(super) suggestions: HashMap<String, (String, String)>,
    /// Apps looked up on GitHub this time (an answer, match or not).
    pub(super) searched: Vec<String>,
    /// Apps with an update source that were checked.
    pub(super) checked: usize,
}

impl Found {
    fn record(&mut self, id: String, outcome: Result<CheckOutcome, updates::UpdateError>) {
        match outcome {
            Ok(CheckOutcome::Available(a)) => {
                self.available.insert(id, a);
            }
            Ok(CheckOutcome::UpToDate) => {}
            Err(e) => {
                self.failures
                    .insert(id, crate::widgets::update_error_text(&e));
            }
        }
    }
}

/// Runs on the tokio runtime: checks every supported app concurrently and
/// asks GitHub about apps with no update info (once per session each).
pub(super) async fn check_all(
    client: Client,
    library: Arc<Mutex<Library>>,
    searched: HashSet<String>,
) -> Found {
    let apps: Vec<AppRecord> = lock(&library).apps().to_vec();
    let (mut checks, unknown) = start_checks(&client, apps, &searched);
    let mut found = Found {
        checked: checks.len(),
        ..Found::default()
    };
    while let Some(joined) = checks.join_next().await {
        match joined {
            Ok((id, outcome)) => found.record(id, outcome),
            Err(e) => tracing::warn!("update check task failed: {e}"),
        }
    }
    (found.suggestions, found.searched) = suggest(&client, unknown).await;
    // After the last network wait: apps updated or re-imported while this
    // ran have stale finds.
    let library = lock(&library);
    found
        .available
        .retain(|id, a| library.get(id).is_some_and(|r| a.still_applies(r)));
    found.failures.retain(|id, _| library.get(id).is_some());
    drop(library);
    found
}

type Checks = tokio::task::JoinSet<(String, Result<CheckOutcome, updates::UpdateError>)>;

/// Starts a check for each app with an update source; returns those and
/// the apps with none (not yet looked up on GitHub).
fn start_checks(
    client: &Client,
    apps: Vec<AppRecord>,
    suggested: &HashSet<String>,
) -> (Checks, Vec<AppRecord>) {
    let mut checks = Checks::new();
    let mut unknown = Vec::new();
    for app in apps {
        match updates::classify(&app) {
            Support::Supported(_) => {
                let client = client.clone();
                checks.spawn(async move { (app.id.clone(), client.check(&app).await) });
            }
            Support::Unknown if !suggested.contains(&app.id) => unknown.push(app),
            _ => {}
        }
    }
    (checks, unknown)
}

/// Likely GitHub repos for apps with no update info, and the apps GitHub
/// answered for (a failed lookup is tried again next check).
async fn suggest(
    client: &Client,
    apps: Vec<AppRecord>,
) -> (HashMap<String, (String, String)>, Vec<String>) {
    let mut suggestions = HashMap::new();
    let mut answered = Vec::new();
    for app in apps {
        match client.suggest_github(&app.name).await {
            Ok(found) => {
                if let Some(repo) = found {
                    suggestions.insert(app.id.clone(), repo);
                }
                answered.push(app.id);
            }
            Err(e) => tracing::debug!("GitHub lookup for {} failed: {e}", app.name),
        }
    }
    (suggestions, answered)
}

pub(super) fn is_due(interval: CheckInterval, last_checked: Option<u64>, now: u64) -> bool {
    let every = match interval {
        CheckInterval::Never => return false,
        CheckInterval::Hourly => 3600,
        CheckInterval::Daily => 86_400,
        CheckInterval::Weekly => 7 * 86_400,
    };
    last_checked.is_none_or(|t| now.saturating_sub(t) >= every)
}
