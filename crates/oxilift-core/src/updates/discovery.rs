use std::fs::{File, OpenOptions};
use std::io;

use rustix::fs::{flock, FlockOperation};
use rustix::io::Errno;
use tokio::task::JoinSet;

use super::{classify, CheckOutcome, Client, Support, UpdateError};
use crate::{library::AppRecord, paths::Paths};

/// Checks known sources using an installed snapshot, without opening a library writer.
pub async fn discover(
    client: Client,
    apps: Vec<AppRecord>,
) -> Vec<(AppRecord, Result<CheckOutcome, UpdateError>)> {
    let mut checks = JoinSet::new();
    for app in apps
        .into_iter()
        .filter(|app| matches!(classify(app), Support::Supported(_)))
    {
        let client = client.clone();
        checks.spawn(async move {
            let outcome = client.check(&app).await;
            (app, outcome)
        });
    }
    let mut found = Vec::with_capacity(checks.len());
    while let Some(joined) = checks.join_next().await {
        match joined {
            Ok(result) => found.push(result),
            Err(error) => tracing::warn!(%error, "update check task failed"),
        }
    }
    found
}

/// Serializes discovery across processes without blocking library changes or startup.
pub fn try_discovery_lock(paths: &Paths) -> io::Result<Option<File>> {
    let dir = paths.state_dir();
    std::fs::create_dir_all(&dir)?;
    let file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(dir.join("update-check.lock"))?;
    match flock(&file, FlockOperation::NonBlockingLockExclusive) {
        Ok(()) => Ok(Some(file)),
        Err(Errno::WOULDBLOCK) => Ok(None),
        Err(error) => Err(error.into()),
    }
}
