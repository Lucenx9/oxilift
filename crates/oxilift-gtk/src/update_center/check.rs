//! Runs update discovery off the GTK thread and returns one check's results.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use oxilift_core::config::CheckInterval;
use oxilift_core::library::{AppRecord, Library};
use oxilift_core::updates::{
    self, Available, CheckOutcome, Client, GithubSuggestion, InstalledIdentity, SuggestionIdentity,
    Support, UpdateError,
};
use serde::{Deserialize, Serialize};

use super::check_message::{CheckMessage, Reason};
use crate::backend::lock;

/// What one check found.
#[derive(Default)]
pub(super) struct Found {
    pub(super) available: BTreeMap<String, Available>,
    pub(super) unverified: BTreeMap<String, Available>,
    pub(super) failures: BTreeMap<String, CheckFailure>,
    /// Apps with an update source that were checked.
    pub(super) checked: usize,
    pub(super) examined: HashMap<String, InstalledIdentity>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct CheckFailure {
    installed: InstalledIdentity,
    message: CheckMessage,
    #[serde(skip)]
    observed_at: Option<Instant>,
}

impl CheckFailure {
    pub(super) fn new(app: &AppRecord, error: &updates::UpdateError) -> Self {
        Self {
            installed: InstalledIdentity::from_record(app),
            message: CheckMessage::from(error),
            observed_at: match error {
                updates::UpdateError::MissingImage { observed_at } => Some(*observed_at),
                _ => None,
            },
        }
    }

    pub(super) fn still_applies(&self, app: &AppRecord) -> bool {
        self.installed.validate(app).is_ok()
    }

    pub(super) fn was_missing_before(&self, before: Instant) -> bool {
        matches!(self.message, CheckMessage::Reason(Reason::MissingImage))
            && self.observed_at.is_none_or(|at| at < before)
    }

    pub(crate) fn text(&self) -> String {
        self.message.text()
    }

    pub(crate) fn can_change_source(&self) -> bool {
        self.message.can_change_source()
    }

    #[cfg(test)]
    pub(super) fn fixture(app: &AppRecord, message: &str) -> Self {
        Self {
            installed: InstalledIdentity::from_record(app),
            message: CheckMessage::Text(message.into()),
            observed_at: None,
        }
    }
}

impl Found {
    fn record(&mut self, app: AppRecord, outcome: Result<CheckOutcome, updates::UpdateError>) {
        match outcome {
            Ok(CheckOutcome::Available(a)) => {
                self.available.insert(app.id, *a);
            }
            Ok(CheckOutcome::NeedsVerification(a)) => {
                self.unverified.insert(app.id, *a);
            }
            Ok(CheckOutcome::UpToDate) => {}
            Err(error) => {
                let failure = CheckFailure::new(&app, &error);
                self.failures.insert(app.id, failure);
            }
        }
    }
}

/// Runs on the tokio runtime: checks every app with an update source concurrently.
pub(super) async fn check_all(client: Client, library: Arc<Mutex<Library>>) -> Found {
    let apps: Vec<AppRecord> = lock(&library).apps().to_vec();
    let expected_apps = installed_apps(apps.iter());
    let mut checks = start_checks(&client, apps);
    let mut found = Found {
        checked: checks.len(),
        examined: expected_apps,
        ..Found::default()
    };
    while let Some(joined) = checks.join_next().await {
        match joined {
            Ok((app, outcome)) => found.record(app, outcome),
            Err(e) => tracing::warn!("update check task failed: {e}"),
        }
    }
    // After the last network wait: apps updated or re-imported while this
    // ran have stale finds.
    let library = lock(&library);
    if installed_apps(library.apps().iter()) != found.examined {
        found.checked = 0;
    }
    found
        .available
        .retain(|id, a| library.get(id).is_some_and(|r| a.still_applies(r)));
    found
        .unverified
        .retain(|id, a| library.get(id).is_some_and(|r| a.still_applies(r)));
    found.failures.retain(|id, failure| {
        library
            .get(id)
            .is_some_and(|app| failure.still_applies(app))
    });
    drop(library);
    found
}

pub(super) fn installed_apps<'a>(
    apps: impl Iterator<Item = &'a AppRecord>,
) -> HashMap<String, InstalledIdentity> {
    apps.map(|app| (app.id.clone(), InstalledIdentity::from_record(app)))
        .collect()
}

type Checks = tokio::task::JoinSet<(AppRecord, Result<CheckOutcome, updates::UpdateError>)>;

/// Starts a check for each app with an update source.
fn start_checks(client: &Client, apps: Vec<AppRecord>) -> Checks {
    let mut checks = Checks::new();
    for app in apps {
        if matches!(updates::classify(&app), Support::Supported(_)) {
            let client = client.clone();
            checks.spawn(async move {
                let outcome = client.check(&app).await;
                (app, outcome)
            });
        }
    }
    checks
}

/// Looks up suggestions independently of checks against configured sources.
/// A failed lookup is retried on a later check.
pub(super) async fn suggest(
    client: Client,
    library: Arc<Mutex<Library>>,
    searched: HashMap<String, SuggestionIdentity>,
) -> (
    HashMap<String, GithubSuggestion>,
    HashMap<String, SuggestionIdentity>,
) {
    let apps: Vec<_> = lock(&library)
        .apps()
        .iter()
        .filter(|app| matches!(updates::classify(app), Support::Unknown))
        .filter(|app| {
            searched
                .get(&app.id)
                .is_none_or(|identity| identity.validate(app).is_err())
        })
        .cloned()
        .collect();
    let mut suggestions = HashMap::new();
    let mut answered = HashMap::new();
    for app in apps {
        match client.suggest_github(&app).await {
            Ok(found) => {
                if let Some(suggestion) = found {
                    suggestions.insert(app.id.clone(), suggestion);
                }
                let identity = SuggestionIdentity::from_record(&app);
                answered.insert(app.id, identity);
            }
            Err(error) => {
                tracing::debug!(app = %app.name, %error, "GitHub lookup failed");
                if matches!(&error, UpdateError::Http(error)
                    if matches!(error.status().map(|status| status.as_u16()), Some(403 | 429)))
                {
                    break;
                }
            }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn periodic_checks() {
        assert!(!is_due(CheckInterval::Never, None, 10));
        assert!(is_due(CheckInterval::Daily, None, 10));
        assert!(!is_due(CheckInterval::Hourly, Some(1000), 1000 + 3599));
        assert!(is_due(CheckInterval::Hourly, Some(1000), 1000 + 3600));
    }
}
