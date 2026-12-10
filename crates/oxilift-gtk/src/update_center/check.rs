//! Runs update discovery off the GTK thread and returns one check's results.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use oxilift_core::config::CheckInterval;
use oxilift_core::library::{AppRecord, Library};
use oxilift_core::updates::{
    self, Available, CheckOutcome, Client, FailureReason, GithubSuggestion, InstalledIdentity,
    SuggestionIdentity, Support, UpdateError,
};
use serde::{Deserialize, Serialize};

use super::check_message::{CheckMessage, Reason};
use crate::backend::lock;

/// What one check found.
#[derive(Debug, Default, Serialize, Deserialize)]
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

    fn is_network_failure(&self) -> bool {
        matches!(
            self.message,
            CheckMessage::Reason(
                Reason::Timeout(_)
                    | Reason::Failure(FailureReason::Network | FailureReason::Timeout)
                    | Reason::Http {
                        status: None | Some(408 | 429 | 500..=599),
                        ..
                    }
            )
        ) || matches!(
            &self.message,
            CheckMessage::Reason(Reason::Http { host, status: Some(403) })
                if host == "api.github.com"
        )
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
    /// A failed follow-up cannot disprove the offer just received from the service.
    pub(super) fn keep_after_network_failure(&mut self, previous: Self) {
        let still_known = |id: &String| {
            self.failures
                .get(id)
                .is_some_and(CheckFailure::is_network_failure)
        };
        self.available.extend(
            previous
                .available
                .into_iter()
                .filter(|(id, _)| still_known(id)),
        );
        self.unverified.extend(
            previous
                .unverified
                .into_iter()
                .filter(|(id, _)| still_known(id)),
        );
    }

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

pub(super) async fn check_all(client: Client, apps: Vec<AppRecord>) -> Found {
    let examined = installed_apps(apps.iter());
    let results = updates::discover(client, apps).await;
    let mut found = Found {
        checked: results.len(),
        examined,
        ..Found::default()
    };
    for (app, outcome) in results {
        found.record(app, outcome);
    }
    found
}

impl Found {
    // Drop results for apps whose source or installation changed during discovery.
    pub(super) fn reconcile(&mut self, apps: &[AppRecord]) -> bool {
        let unchanged = installed_apps(apps.iter()) == self.examined;
        if !unchanged {
            self.checked = 0;
        }
        let current: HashMap<_, _> = apps.iter().map(|app| (&app.id, app)).collect();
        self.available
            .retain(|id, a| current.get(id).is_some_and(|r| a.still_applies(r)));
        self.unverified
            .retain(|id, a| current.get(id).is_some_and(|r| a.still_applies(r)));
        self.failures
            .retain(|id, failure| current.get(id).is_some_and(|r| failure.still_applies(r)));
        unchanged
    }
}

pub(super) fn installed_apps<'a>(
    apps: impl Iterator<Item = &'a AppRecord>,
) -> HashMap<String, InstalledIdentity> {
    apps.map(|app| (app.id.clone(), InstalledIdentity::from_record(app)))
        .collect()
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
    interval
        .seconds()
        .is_some_and(|every| last_checked.is_none_or(|t| now.saturating_sub(t) >= every))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_github_rate_limit_keeps_the_offer_from_the_background_check() {
        let offer = serde_json::from_value(serde_json::json!({
            "app_id": "editor",
            "new_version": "2",
            "url": "https://example.org/editor.AppImage",
            "source_label": "GitHub",
            "installed": { "sha256": "old", "source": "https://example.org/editor.AppImage" }
        }))
        .unwrap();
        let previous = Found {
            available: BTreeMap::from([("editor".into(), offer)]),
            ..Found::default()
        };
        let failure = serde_json::from_value(serde_json::json!({
            "installed": { "sha256": "old", "source": "https://example.org/editor.AppImage" },
            "message": { "kind": "http", "value": { "host": "api.github.com", "status": 403 } }
        }))
        .unwrap();
        let mut found = Found {
            failures: BTreeMap::from([("editor".into(), failure)]),
            ..Found::default()
        };
        found.keep_after_network_failure(previous);
        assert_eq!(found.available["editor"].new_version.as_deref(), Some("2"));
    }

    #[test]
    fn periodic_checks() {
        assert!(!is_due(CheckInterval::Never, None, 10));
        assert!(is_due(CheckInterval::Daily, None, 10));
        assert!(!is_due(CheckInterval::Hourly, Some(1000), 1000 + 3599));
        assert!(is_due(CheckInterval::Hourly, Some(1000), 1000 + 3600));
    }
}
