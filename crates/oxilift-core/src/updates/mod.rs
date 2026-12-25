//! Update discovery and verified installation for the library.

mod client;
mod discovery;
mod download;
mod engine;
mod source;
mod zsync;

pub use client::{
    Available, CheckOutcome, Checksum, Client, Comparison, GithubSuggestion, InstalledIdentity,
    SuggestionIdentity,
};
pub use discovery::{discover, try_discovery_lock};
pub use download::DownloadProgress;
pub use engine::history::HistoryEntry;
pub use engine::{update_all, BatchStatus, JobState, UpdateEvent, Updater, UpdaterConfig};
pub use source::{classify, GithubRepository, Source, Support, Tag};

use crate::{appimage::InspectError, library::LibraryError};

fn valid_image_filename(path: &std::path::Path) -> bool {
    matches!(path.components().next(), Some(std::path::Component::Normal(name)) if name == path.as_os_str())
        && path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("AppImage"))
}

/// Stable reasons a client can present without exposing a diagnostic string.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum FailureReason {
    NoChecksum,
    ChecksumMismatch,
    SizeMismatch,
    ImageTooLarge,
    WrongApp,
    WrongArchitecture,
    AppChanged,
    Network,
    Timeout,
    InvalidDownload,
    Other,
}

impl FailureReason {
    /// Trying the same release again gives the same result.
    pub fn is_permanent(self) -> bool {
        matches!(
            self,
            Self::NoChecksum | Self::ImageTooLarge | Self::WrongApp | Self::WrongArchitecture
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateFailure {
    pub reason: FailureReason,
    pub detail: String,
}

#[derive(Debug, thiserror::Error)]
pub enum UpdateError {
    #[error("invalid update source: {0}")]
    InvalidSource(String),
    #[error("this app updates itself")]
    SelfUpdating,
    #[error("no supported update source")]
    UnknownSource,
    #[error("installed AppImage file is missing")]
    MissingImage { observed_at: std::time::Instant },
    #[error("release has no matching AppImage for {0}")]
    NoAsset(String),
    #[error("{0} has no recent release on this update channel")]
    NoRelease(String),
    #[error("invalid zsync control file: {0}")]
    Zsync(&'static str),
    #[error("invalid HTTP range response: {0}")]
    InvalidRange(&'static str),
    #[error("no published SHA-256 checksum")]
    NoChecksum,
    #[error("checksum mismatch: expected {expected}, got {actual}")]
    ChecksumMismatch { expected: String, actual: String },
    #[error("size mismatch: expected {expected} bytes, got {actual}")]
    SizeMismatch { expected: u64, actual: u64 },
    #[error("AppImage exceeds the {limit}-byte update limit")]
    ImageTooLarge { limit: u64 },
    #[error("GitHub response exceeds the {limit}-byte limit")]
    GithubResponseTooLarge { limit: usize },
    #[error("invalid GitHub response: {0}")]
    GithubResponse(#[from] serde_json::Error),
    #[error("release response exceeds the {limit}-byte limit")]
    ReleaseResponseTooLarge { limit: usize },
    #[error("invalid release response: {0}")]
    ReleaseResponse(serde_json::Error),
    #[error("configured checksum file has no matching SHA-256")]
    InvalidChecksumFile,
    #[error("downloaded AppImage has id {actual}, expected {expected}")]
    WrongApp { expected: String, actual: String },
    #[error("downloaded AppImage has architecture {actual}, expected {expected}")]
    WrongArchitecture {
        expected: crate::appimage::Arch,
        actual: crate::appimage::Arch,
    },
    #[error("installed app {0} changed while the update was pending")]
    AppChanged(String),
    #[error("effective update source for {0} changed while the update was pending")]
    SourceChanged(String),
    #[error("update cancelled")]
    Cancelled,
    #[error("library lock poisoned")]
    LibraryLock,
    #[error("HTTP request failed: {0}")]
    Http(reqwest::Error),
    #[error("HTTP request timed out: {0}")]
    HttpTimeout(reqwest::Error),
    #[error("HTTP request timed out while waiting for update data")]
    DownloadReadTimeout,
    #[error("filesystem error: {0}")]
    Io(#[from] std::io::Error),
    #[error("update worker failed: {0}")]
    Worker(#[from] tokio::task::JoinError),
    #[error(transparent)]
    Inspect(#[from] InspectError),
    #[error(transparent)]
    Library(#[from] LibraryError),
}

impl From<reqwest::Error> for UpdateError {
    fn from(error: reqwest::Error) -> Self {
        if error.is_timeout() {
            Self::HttpTimeout(error)
        } else {
            Self::Http(error)
        }
    }
}

impl UpdateError {
    fn failure_reason(&self) -> FailureReason {
        match self {
            Self::NoChecksum => FailureReason::NoChecksum,
            Self::ChecksumMismatch { .. } => FailureReason::ChecksumMismatch,
            Self::SizeMismatch { .. } => FailureReason::SizeMismatch,
            Self::ImageTooLarge { .. } => FailureReason::ImageTooLarge,
            Self::WrongApp { .. } => FailureReason::WrongApp,
            Self::WrongArchitecture { .. } => FailureReason::WrongArchitecture,
            Self::AppChanged(_) | Self::SourceChanged(_) => FailureReason::AppChanged,
            Self::Http(_) => FailureReason::Network,
            Self::HttpTimeout(_) | Self::DownloadReadTimeout => FailureReason::Timeout,
            Self::Inspect(_) | Self::Zsync(_) | Self::InvalidRange(_) => {
                FailureReason::InvalidDownload
            }
            _ => FailureReason::Other,
        }
    }
}

#[cfg(test)]
mod tests;
