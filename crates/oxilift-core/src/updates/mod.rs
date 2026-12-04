//! Update discovery and verified installation for the library.

mod client;
mod download;
mod engine;
mod source;
mod zsync;

pub use client::{Available, CheckOutcome, Checksum, Client};
pub use engine::{HistoryEntry, JobState, UpdateEvent, Updater, UpdaterConfig};
pub use source::{classify, Source, Support, Tag};

use crate::{appimage::InspectError, library::LibraryError};

#[derive(Debug, thiserror::Error)]
pub enum UpdateError {
    #[error("invalid update source: {0}")]
    InvalidSource(String),
    #[error("this app updates itself")]
    SelfUpdating,
    #[error("no supported update source")]
    UnknownSource,
    #[error("GitHub release has no matching AppImage for {0}")]
    NoAsset(String),
    #[error("invalid zsync control file: {0}")]
    Zsync(&'static str),
    #[error("invalid HTTP range response: {0}")]
    InvalidRange(&'static str),
    #[error("no published checksum")]
    NoChecksum,
    #[error("checksum mismatch: expected {expected}, got {actual}")]
    ChecksumMismatch { expected: String, actual: String },
    #[error("size mismatch: expected {expected} bytes, got {actual}")]
    SizeMismatch { expected: u64, actual: u64 },
    #[error("downloaded AppImage has id {actual}, expected {expected}")]
    WrongApp { expected: String, actual: String },
    #[error("installed app {0} changed while the update was pending")]
    AppChanged(String),
    #[error("update cancelled")]
    Cancelled,
    #[error("library lock poisoned")]
    LibraryLock,
    #[error("HTTP request failed: {0}")]
    Http(#[from] reqwest::Error),
    #[error("filesystem error: {0}")]
    Io(#[from] std::io::Error),
    #[error("update worker failed: {0}")]
    Worker(#[from] tokio::task::JoinError),
    #[error(transparent)]
    Inspect(#[from] InspectError),
    #[error(transparent)]
    Library(#[from] LibraryError),
}

#[cfg(test)]
mod tests;
