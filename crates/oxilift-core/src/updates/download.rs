use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use reqwest::Url;
use sha1::{Digest, Sha1};
use sha2::Sha256;
use tokio::io::AsyncWriteExt;

use super::engine::{Job, JobState};
use super::{Available, Checksum, Client, UpdateError};
use crate::fsutil;

mod delta;

const MAX_IMAGE_BYTES: u64 = 16 * 1024 * 1024 * 1024;

pub(super) fn check_image_size(size: u64) -> Result<(), UpdateError> {
    if size > MAX_IMAGE_BYTES {
        return Err(UpdateError::ImageTooLarge {
            limit: MAX_IMAGE_BYTES,
        });
    }
    Ok(())
}

pub(super) struct Transfer<'a> {
    pub client: &'a Client,
    pub available: &'a Available,
    pub job: &'a mut Job,
    pub bytes_downloaded: &'a mut u64,
}

pub(super) async fn fetch(
    dir: &Path,
    seed: &Path,
    transfer: &mut Transfer<'_>,
    try_delta: bool,
) -> Result<(Verified, bool), UpdateError> {
    if let Some(size) = transfer.available.size {
        check_image_size(size)?;
    }
    let mut control_checksum = None;
    if let Some(url) = transfer
        .available
        .zsync_url
        .as_deref()
        .filter(|_| try_delta)
    {
        match delta::download(dir, seed, url, transfer, &mut control_checksum).await {
            Ok(verified) => return Ok((verified, true)),
            Err(error @ (UpdateError::Cancelled | UpdateError::ImageTooLarge { .. })) => {
                return Err(error)
            }
            Err(error) => {
                tracing::debug!(app_id = %transfer.available.app_id, %error, "delta failed; downloading full AppImage")
            }
        }
    }
    full(dir, transfer, control_checksum.as_ref())
        .await
        .map(|verified| (verified, false))
}

async fn full(
    dir: &Path,
    transfer: &mut Transfer<'_>,
    control_checksum: Option<&Checksum>,
) -> Result<Verified, UpdateError> {
    transfer.job.ready(JobState::Downloading).await?;
    let (temp, dir) = temporary_file(dir)?;
    let mut file = tokio::fs::File::from_std(temp.reopen()?);
    let response = transfer.client.get(&transfer.available.url)?.send();
    let mut response = transfer
        .job
        .during(JobState::Downloading, response)
        .await??
        .error_for_status()?;
    if let Some(size) = response.content_length() {
        check_image_size(size)?;
    }
    let mut meter = Meter::new(transfer.available.size.or(response.content_length()), 0);
    let mut digest = Hash::new(transfer.available.checksum.as_ref());
    let mut control_digest = Hash::new(control_checksum);
    while let Some(chunk) = transfer
        .job
        .during(JobState::Downloading, response.chunk())
        .await??
    {
        *transfer.bytes_downloaded += chunk.len() as u64;
        meter.record(chunk.len() as u64, transfer.job);
        meter.check_length(false)?;
        digest.update(&chunk);
        control_digest.update(&chunk);
        file.write_all(&chunk).await?;
    }
    meter.finish(transfer.job)?;
    transfer.job.ready(JobState::Verifying).await?;
    digest.verify()?;
    control_digest.verify()?;
    file.sync_all().await?;
    drop(file);
    transfer.job.ready(JobState::Verifying).await?;
    Verified::new(temp, dir, &transfer.available.url)
}

pub(super) fn temporary_file(
    dir: &Path,
) -> io::Result<(tempfile::NamedTempFile, tempfile::TempDir)> {
    std::fs::create_dir_all(dir)?;
    let dir = tempfile::Builder::new()
        .prefix(".oxilift-update-")
        .tempdir_in(dir)?;
    Ok((tempfile::NamedTempFile::new_in(dir.path())?, dir))
}

pub(super) struct Verified {
    path: PathBuf,
    _dir: tempfile::TempDir,
    staged: bool,
}

impl Verified {
    pub fn new(
        temp: tempfile::NamedTempFile,
        dir: tempfile::TempDir,
        url: &str,
    ) -> Result<Self, UpdateError> {
        let url = Url::parse(url).ok();
        let name = url
            .as_ref()
            .and_then(|u| u.path_segments()?.next_back())
            .filter(|name| {
                name.rsplit_once('.').is_some_and(|(stem, ext)| {
                    !stem.is_empty() && ext.eq_ignore_ascii_case("appimage")
                })
            })
            .unwrap_or("app.AppImage");
        let path = dir.path().join(name);
        temp.persist(&path).map_err(|error| error.error)?;
        Ok(Self {
            path,
            _dir: dir,
            staged: false,
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn staged(&self) -> bool {
        self.staged
    }

    pub fn stage(&mut self, staging: &Path) -> Result<(), UpdateError> {
        if self.staged {
            return Ok(());
        }
        std::fs::create_dir_all(staging)?;
        let dir = tempfile::Builder::new()
            .prefix("update-")
            .tempdir_in(staging)?;
        let filename = self
            .path
            .file_name()
            .unwrap_or_else(|| "app.AppImage".as_ref());
        let target = dir.path().join(filename);
        fsutil::move_file(&self.path, &target)?;
        self.path = target;
        self._dir = dir;
        self.staged = true;
        Ok(())
    }
}

enum Hash<'a> {
    Sha256(Sha256, &'a str),
    Sha1(Sha1, &'a str),
    None,
}

impl<'a> Hash<'a> {
    fn new(checksum: Option<&'a Checksum>) -> Self {
        match checksum {
            Some(Checksum::Sha256(hash)) => Self::Sha256(Sha256::new(), hash),
            Some(Checksum::Sha1(hash)) => Self::Sha1(Sha1::new(), hash),
            None => Self::None,
        }
    }

    fn update(&mut self, bytes: &[u8]) {
        match self {
            Self::Sha256(hash, _) => hash.update(bytes),
            Self::Sha1(hash, _) => hash.update(bytes),
            Self::None => {}
        }
    }

    fn verify(self) -> Result<(), UpdateError> {
        let (actual, expected) = match self {
            Self::Sha256(hash, expected) => (hex::encode(hash.finalize()), expected),
            Self::Sha1(hash, expected) => (hex::encode(hash.finalize()), expected),
            Self::None => return Ok(()),
        };
        if actual.eq_ignore_ascii_case(expected) {
            Ok(())
        } else {
            Err(UpdateError::ChecksumMismatch {
                expected: expected.into(),
                actual,
            })
        }
    }
}

struct Meter {
    total: Option<u64>,
    downloaded: u64,
    delta_saved: u64,
    last_bytes: u64,
    last_at: Instant,
    sent: bool,
    speed: f64,
}

impl Meter {
    fn new(total: Option<u64>, delta_saved: u64) -> Self {
        Self {
            total,
            downloaded: 0,
            delta_saved,
            last_bytes: 0,
            last_at: Instant::now(),
            sent: false,
            speed: 0.0,
        }
    }

    fn record(&mut self, bytes: u64, job: &Job) {
        self.downloaded += bytes;
        if self.last_at.elapsed() >= Duration::from_millis(100) {
            self.report(job);
        }
    }

    fn check_length(&self, finished: bool) -> Result<(), UpdateError> {
        let actual = self.downloaded + self.delta_saved;
        check_image_size(actual)?;
        if let Some(expected) = self.total {
            if actual > expected || (finished && actual != expected) {
                return Err(UpdateError::SizeMismatch { expected, actual });
            }
        }
        Ok(())
    }

    fn finish(&mut self, job: &Job) -> Result<(), UpdateError> {
        self.check_length(true)?;
        if self.last_bytes != self.downloaded || !self.sent {
            self.report(job);
        }
        Ok(())
    }

    fn report(&mut self, job: &Job) {
        let elapsed = self.last_at.elapsed().as_secs_f64().max(0.001);
        let sample = (self.downloaded - self.last_bytes) as f64 / elapsed;
        self.speed = if self.speed == 0.0 {
            sample
        } else {
            0.7 * self.speed + 0.3 * sample
        };
        self.sent = true;
        self.last_bytes = self.downloaded;
        self.last_at = Instant::now();
        job.progress(
            self.downloaded,
            self.total,
            self.speed as u64,
            self.delta_saved,
        );
    }
}
