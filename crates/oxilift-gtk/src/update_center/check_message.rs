//! Stores update-check errors in a form that can be translated on display.

use oxilift_core::updates::{FailureReason, UpdateError};
use serde::{Deserialize, Serialize};

use crate::i18n::{fill, gettext};
use crate::widgets::update_failure_text;

pub(crate) fn check_error_text(error: &UpdateError) -> String {
    CheckMessage::from(error).text()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub(super) enum CheckMessage {
    Reason(Reason),
    Text(String),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
pub(super) enum Reason {
    SelfUpdating,
    UnknownSource,
    MissingImage,
    NoAsset(String),
    NoRelease(String),
    Failure(FailureReason),
    Timeout(String),
    Http { host: String, status: Option<u16> },
    Cancelled,
}

impl From<&UpdateError> for CheckMessage {
    fn from(error: &UpdateError) -> Self {
        use UpdateError as E;
        let reason = match error {
            E::SelfUpdating => Reason::SelfUpdating,
            E::InvalidSource(_) | E::UnknownSource => Reason::UnknownSource,
            E::MissingImage { .. } => Reason::MissingImage,
            E::NoAsset(pattern) => Reason::NoAsset(pattern.clone()),
            E::NoRelease(repo) => Reason::NoRelease(repo.clone()),
            E::NoChecksum => Reason::Failure(FailureReason::NoChecksum),
            E::ChecksumMismatch { .. } => Reason::Failure(FailureReason::ChecksumMismatch),
            E::SizeMismatch { .. } => Reason::Failure(FailureReason::SizeMismatch),
            E::ImageTooLarge { .. } => Reason::Failure(FailureReason::ImageTooLarge),
            E::WrongArchitecture { .. } => Reason::Failure(FailureReason::WrongArchitecture),
            E::InvalidRange(_) | E::InvalidChecksumFile => {
                Reason::Failure(FailureReason::InvalidDownload)
            }
            E::DownloadReadTimeout => Reason::Failure(FailureReason::Timeout),
            E::HttpTimeout(error) => {
                host(error).map_or(Reason::Failure(FailureReason::Timeout), Reason::Timeout)
            }
            E::Http(error) => host(error).map_or(Reason::Failure(FailureReason::Network), |host| {
                Reason::Http {
                    host,
                    status: error.status().map(|status| status.as_u16()),
                }
            }),
            E::AppChanged(_) | E::SourceChanged(_) => Reason::Failure(FailureReason::AppChanged),
            E::Cancelled => Reason::Cancelled,
            other => return Self::Text(other.to_string()),
        };
        Self::Reason(reason)
    }
}

impl CheckMessage {
    pub(super) fn can_change_source(&self) -> bool {
        matches!(
            self,
            Self::Reason(
                Reason::UnknownSource
                    | Reason::NoAsset(_)
                    | Reason::NoRelease(_)
                    | Reason::Failure(
                        FailureReason::WrongArchitecture | FailureReason::InvalidDownload
                    )
                    | Reason::Http {
                        status: Some(404 | 410),
                        ..
                    }
            )
        )
    }

    pub(crate) fn text(&self) -> String {
        match self {
            Self::Text(text) => text.clone(),
            Self::Reason(reason) => match reason {
                Reason::SelfUpdating => gettext("This app updates itself."),
                Reason::UnknownSource => gettext("No supported update source."),
                Reason::MissingImage => gettext("File missing"),
                Reason::NoAsset(pattern) => {
                    fill("The latest release has no file matching {}.", &[pattern])
                }
                Reason::NoRelease(repo) => {
                    fill("{} has no recent release on this update channel.", &[repo])
                }
                Reason::Failure(reason) => update_failure_text(*reason),
                Reason::Timeout(host) => {
                    fill("{} didn’t answer in time. Try checking again.", &[host])
                }
                Reason::Http { host, status } => http_text(host, *status),
                Reason::Cancelled => gettext("Cancelled."),
            },
        }
    }
}

fn host(error: &reqwest::Error) -> Option<String> {
    error
        .url()
        .and_then(|url| url.host_str())
        .map(str::to_owned)
}

fn http_text(host: &str, status: Option<u16>) -> String {
    match status {
        Some(403 | 429) if host == "api.github.com" => {
            gettext("GitHub’s hourly request limit was reached. Try again later.")
        }
        Some(404 | 410) => fill(
            "{} doesn’t have the update file. The app’s update source may be out of date.",
            &[host],
        ),
        Some(500..=599) => fill("{} had a server error. Try again later.", &[host]),
        Some(status) => fill("{} answered {}.", &[host, &status.to_string()]),
        None => fill("Couldn’t reach {}. Try checking again.", &[host]),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_old_failures_and_round_trips_the_reason_for_new_ones() {
        let old: CheckMessage = serde_json::from_str(r#""Couldn’t reach the server.""#).unwrap();
        assert_eq!(old.text(), "Couldn’t reach the server.");

        let message = CheckMessage::Reason(Reason::Http {
            host: "updates.example.com".into(),
            status: Some(404),
        });
        let saved = serde_json::to_string(&message).unwrap();
        let restored: CheckMessage = serde_json::from_str(&saved).unwrap();
        let CheckMessage::Reason(Reason::Http { host, status }) = restored else {
            panic!("expected a structured HTTP failure");
        };
        assert_eq!(host, "updates.example.com");
        assert_eq!(status, Some(404));
    }

    #[test]
    fn offers_a_source_change_when_the_failure_points_to_the_source() {
        let http = |status| {
            CheckMessage::Reason(Reason::Http {
                host: "updates.example.com".into(),
                status,
            })
        };
        assert!(http(Some(404)).can_change_source());
        assert!(CheckMessage::Reason(Reason::NoAsset("*.AppImage".into())).can_change_source());
        let no_release = CheckMessage::from(&UpdateError::NoRelease("someone/demo".into()));
        assert!(no_release.can_change_source());
        assert_eq!(
            no_release.text(),
            "someone/demo has no recent release on this update channel."
        );
        for status in [None, Some(429), Some(503)] {
            assert!(!http(status).can_change_source());
        }
        assert!(!CheckMessage::Text("Older cached message".into()).can_change_source());
    }

    #[test]
    fn unreadable_or_incompatible_release_assets_offer_a_source_change() {
        use oxilift_core::appimage::Arch;
        let incompatible = UpdateError::WrongArchitecture {
            expected: Arch::X86_64,
            actual: Arch::Aarch64,
        };
        let unreadable = UpdateError::InvalidRange("could not read AppImage architecture");
        for (error, expected) in [
            (incompatible, FailureReason::WrongArchitecture),
            (unreadable, FailureReason::InvalidDownload),
        ] {
            let message = CheckMessage::from(&error);
            assert!(message.can_change_source());
            assert_eq!(message.text(), update_failure_text(expected));
        }
    }
}
