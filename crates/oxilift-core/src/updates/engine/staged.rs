//! Durable records for verified updates that could not be applied immediately.

use std::io::{self, Read};
use std::os::unix::fs::PermissionsExt;
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::{HistoryEntry, Installation};
use crate::library::AppRecord;
use crate::updates::client::{valid_hash, InstalledIdentity};
use crate::updates::download::{self, Verified, STAGED_PREFIX, TRANSFER_PREFIX};
use crate::updates::{Checksum, UpdateError};
use crate::{fsutil, paths::Paths};

const RECORD_FILE: &str = "record.json";
const RECORD_LIMIT: usize = 1024 * 1024;

#[derive(Debug, Serialize, Deserialize)]
pub(super) struct Record {
    pub entry: HistoryEntry,
    pub approved: bool,
    installed: InstalledIdentity,
    filename: String,
    sha256: String,
    checksum: Option<Checksum>,
}

impl Record {
    fn validate(&self) -> io::Result<()> {
        if !valid_image_filename(Path::new(&self.filename)) {
            return Err(invalid_record());
        }
        if valid_hash(&self.sha256, 64).is_none() {
            return Err(invalid_record());
        }
        let consistent_checksum = match &self.checksum {
            Some(Checksum::Sha256(hash)) => hash.eq_ignore_ascii_case(&self.sha256),
            Some(Checksum::Sha1(hash)) => valid_hash(hash, 40).is_some(),
            None => true,
        };
        consistent_checksum.then_some(()).ok_or_else(invalid_record)
    }
}

fn valid_image_filename(path: &Path) -> bool {
    matches!(path.components().next(), Some(Component::Normal(name)) if name == path.as_os_str())
        && path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("AppImage"))
}

#[derive(Debug)]
pub(super) struct Pending {
    pub dir: PathBuf,
    pub record: Record,
}

impl Pending {
    pub fn inspect(self, app: &AppRecord) -> Result<Installation, UpdateError> {
        let Record {
            installed,
            filename,
            sha256,
            checksum,
            approved,
            ..
        } = self.record;
        installed.validate(app)?;
        let image = Verified::from_stage(self.dir.join(filename), sha256, checksum);
        image.revalidate()?;
        let mut installation = Installation::inspect(app, installed, image)?;
        installation.approved_when_staged = approved;
        Ok(installation)
    }
}

pub(super) fn save(pending: &Installation, entry: &HistoryEntry, approved: bool) -> io::Result<()> {
    let path = pending.image.path();
    let filename = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(invalid_record)?;
    let dir = path.parent().ok_or_else(invalid_record)?;
    let record = Record {
        entry: entry.clone(),
        approved,
        installed: pending.installed.clone(),
        filename: filename.into(),
        sha256: pending.image.sha256.clone(),
        checksum: pending.image.checksum.clone(),
    };
    let bytes = serde_json::to_vec(&record).map_err(io::Error::other)?;
    if bytes.len() > RECORD_LIMIT {
        return Err(invalid_record());
    }
    fsutil::write_atomic(&dir.join(RECORD_FILE), &bytes)
}

pub(super) fn recover(paths: &Paths) -> Vec<Pending> {
    remove_abandoned_transfers(paths);
    let staging = paths.staging_dir();
    if let Err(error) = download::private_dir(&staging) {
        tracing::warn!(%error, "could not open staging directory");
        return Vec::new();
    }
    entries(&staging)
        .filter(|entry| entry.file_name().to_string_lossy().starts_with(STAGED_PREFIX))
        .filter_map(|entry| {
            let dir = entry.path();
            match read_record(&dir) {
                Ok(record) => Some(Pending { dir, record }),
                Err(error) => {
                    let name = entry.file_name();
                    if error.kind() != io::ErrorKind::NotFound
                        || !name.to_string_lossy().strip_prefix(STAGED_PREFIX).is_some_and(active_writer)
                    {
                        tracing::debug!(%error, path = %dir.display(), "discarding incomplete staged update");
                        remove(&dir);
                    }
                    None
                }
            }
        })
        .collect()
}

fn read_record(dir: &Path) -> io::Result<Record> {
    let meta = std::fs::symlink_metadata(dir)?;
    if !meta.is_dir() || meta.permissions().mode() & 0o777 != 0o700 {
        return Err(invalid_record());
    }
    let path = dir.join(RECORD_FILE);
    if !std::fs::symlink_metadata(&path)?.is_file() {
        return Err(invalid_record());
    }
    let source = std::fs::File::open(&path)?;
    let mut bytes = Vec::new();
    source
        .take(RECORD_LIMIT as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > RECORD_LIMIT {
        return Err(invalid_record());
    }
    let record: Record = serde_json::from_slice(&bytes).map_err(io::Error::other)?;
    record.validate()?;
    Ok(record)
}

fn invalid_record() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid staged update record")
}

fn remove_abandoned_transfers(paths: &Paths) {
    let transfers = download::transfers_dir(paths);
    if std::fs::symlink_metadata(&transfers).is_ok_and(|meta| meta.is_dir()) {
        remove_private_transfers(&transfers);
    }
    remove_legacy_transfers(&paths.apps_dir);
}

fn remove_private_transfers(transfers: &Path) {
    for entry in entries(transfers) {
        let name = entry.file_name();
        let Some(suffix) = name
            .to_str()
            .and_then(|name| name.strip_prefix(TRANSFER_PREFIX))
        else {
            continue;
        };
        if !active_writer(suffix) {
            remove(&entry.path());
        }
    }
}

fn remove_legacy_transfers(apps_dir: &Path) {
    // Older versions created transfers next to the installed images.
    for entry in entries(apps_dir) {
        let name = entry.file_name();
        let legacy = name
            .to_str()
            .and_then(|name| name.strip_prefix(TRANSFER_PREFIX))
            .is_some_and(|suffix| {
                suffix.len() == 6 && suffix.bytes().all(|byte| byte.is_ascii_alphanumeric())
            });
        if legacy && entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            remove(&entry.path());
        }
    }
}

fn active_writer(suffix: &str) -> bool {
    suffix
        .split_once('-')
        .and_then(|(pid, _)| pid.parse::<u32>().ok())
        .is_some_and(|pid| Path::new("/proc").join(pid.to_string()).is_dir())
}

fn entries(dir: &Path) -> impl Iterator<Item = std::fs::DirEntry> {
    match std::fs::read_dir(dir) {
        Ok(entries) => Some(entries),
        Err(error) => {
            if error.kind() != io::ErrorKind::NotFound {
                tracing::warn!(%error, path = %dir.display(), "could not list update directory");
            }
            None
        }
    }
    .into_iter()
    .flatten()
    .filter_map(Result::ok)
}

pub(super) fn remove(path: &Path) {
    if let Err(error) = fsutil::remove_path(path) {
        tracing::warn!(%error, path = %path.display(), "could not remove leftover update files");
    }
}
