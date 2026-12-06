//! Keeps bounded update history and serializes its writes on disk.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

use super::lock;
use crate::{fsutil, updates::FailureReason};

const HISTORY_LIMIT: usize = 200;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HistoryEntry {
    pub app_id: String,
    pub name: String,
    pub from: Option<String>,
    pub to: Option<String>,
    pub at: u64,
    pub ok: bool,
    pub bytes_downloaded: u64,
    pub delta: bool,
    pub note: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failure: Option<FailureReason>,
}

#[derive(Debug)]
pub(super) struct History {
    path: PathBuf,
    entries: Mutex<Vec<HistoryEntry>>,
    writing: Mutex<()>,
}

impl History {
    pub(super) fn new(path: PathBuf) -> Self {
        Self {
            entries: Mutex::new(load_history(&path)),
            path,
            writing: Mutex::new(()),
        }
    }

    pub(super) fn entries(&self) -> Vec<HistoryEntry> {
        lock(&self.entries).clone()
    }

    pub(super) fn clear(&self) -> io::Result<()> {
        let _writing = lock(&self.writing);
        fsutil::write_atomic(&self.path, b"[]")?;
        lock(&self.entries).clear();
        Ok(())
    }

    pub(super) fn push(&self, entry: HistoryEntry) {
        let _writing = lock(&self.writing);
        let entries = {
            let mut entries = lock(&self.entries);
            entries.insert(0, entry);
            entries.truncate(HISTORY_LIMIT);
            entries.clone()
        };
        let result = serde_json::to_vec_pretty(&entries)
            .map_err(std::io::Error::other)
            .and_then(|bytes| fsutil::write_atomic(&self.path, &bytes));
        if let Err(error) = result {
            tracing::warn!(%error, path = %self.path.display(), "could not save update history");
        }
    }
}

fn load_history(path: &Path) -> Vec<HistoryEntry> {
    let result = std::fs::read(path).and_then(|bytes| {
        serde_json::from_slice::<Vec<HistoryEntry>>(&bytes).map_err(std::io::Error::other)
    });
    match result {
        Ok(mut entries) => {
            entries.truncate(HISTORY_LIMIT);
            entries
        }
        Err(error) => {
            if error.kind() != std::io::ErrorKind::NotFound {
                tracing::warn!(%error, path = %path.display(), "could not load update history");
            }
            Vec::new()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(at: u64) -> HistoryEntry {
        HistoryEntry {
            app_id: "app".into(),
            name: "App".into(),
            from: Some("1.0".into()),
            to: Some("2.0".into()),
            at,
            ok: true,
            bytes_downloaded: 512,
            delta: false,
            note: String::new(),
            failure: None,
        }
    }

    #[test]
    fn clearing_history_persists_and_allows_later_events() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("history.json");
        let original = History::new(path.clone());
        original.push(event(1));
        let history = History::new(path.clone());
        assert_eq!(history.entries(), [event(1)]);

        history.clear().unwrap();
        assert!(history.entries().is_empty());
        assert!(History::new(path.clone()).entries().is_empty());

        history.push(event(2));
        assert_eq!(History::new(path).entries(), [event(2)]);
    }

    #[test]
    fn failed_clear_preserves_the_entries_in_memory() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("history.json");
        let history = History::new(path.clone());
        history.push(event(1));
        let saved = root.path().join("saved-history.json");
        std::fs::rename(&path, &saved).unwrap();
        std::fs::create_dir(&path).unwrap();

        assert!(history.clear().is_err());
        assert_eq!(history.entries(), [event(1)]);
        assert_eq!(History::new(saved).entries(), [event(1)]);
    }
}
