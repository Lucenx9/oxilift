use std::io;
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use reqwest::{header, Url};
use sha1::{Digest, Sha1};
use sha2::{Digest as _, Sha256};
use tokio::io::AsyncWriteExt;

use super::engine::{Job, JobState};
use super::{Available, Checksum, Client, UpdateError};
use crate::{appimage, fsutil, paths::Paths};

mod content_disposition;
mod delta;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DownloadProgress {
    pub downloaded: u64,
    pub total: Option<u64>,
    pub bytes_per_sec: u64,
    pub delta_saved: u64,
}

impl DownloadProgress {
    /// Bytes available locally, including blocks reused by zsync.
    pub fn done(&self) -> u64 {
        self.downloaded + self.delta_saved
    }
}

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
    /// The zsync header's SHA-1, also used to verify a full fallback.
    control_checksum: Option<Checksum>,
}

impl<'a> Transfer<'a> {
    pub(super) fn new(
        client: &'a Client,
        available: &'a Available,
        job: &'a mut Job,
        bytes_downloaded: &'a mut u64,
    ) -> Self {
        Self {
            client,
            available,
            job,
            bytes_downloaded,
            control_checksum: None,
        }
    }

    async fn read<T>(
        &mut self,
        work: impl std::future::Future<Output = Result<T, reqwest::Error>>,
    ) -> Result<T, UpdateError> {
        self.job.read(work, self.client.download_read_timeout).await
    }
}

fn whole_image_response(response: reqwest::Response) -> Result<reqwest::Response, UpdateError> {
    let response = response.error_for_status()?;
    // A 206 response's Content-Length describes only the returned range.
    if response.status() != reqwest::StatusCode::OK {
        return Err(UpdateError::InvalidRange(
            "server did not return the complete file",
        ));
    }
    if let Some(size) = response.content_length() {
        check_image_size(size)?;
    }
    Ok(response)
}

pub(super) async fn compare(
    client: &Client,
    available: &Available,
    request: reqwest::RequestBuilder,
    mut on_progress: impl FnMut(DownloadProgress),
) -> Result<String, UpdateError> {
    if let Some(size) = available.size {
        check_image_size(size)?;
    }
    let response = read_with_timeout(client.download_read_timeout, request.send()).await?;
    let mut response = whole_image_response(response)?;
    let content_type = response
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(';').next());
    if content_type.is_some_and(|kind| kind == "application/json" || kind.ends_with("+json")) {
        return Err(UpdateError::InvalidRange(
            "server did not return the complete file",
        ));
    }
    let mut meter = Meter::new(available.size.or(response.content_length()), 0);
    let mut digest = Hash::new(available.checksum.as_ref());
    let mut sha256 = Sha256::new();
    while let Some(chunk) =
        read_with_timeout(client.download_read_timeout, response.chunk()).await?
    {
        meter.record_progress(chunk.len() as u64, &mut on_progress);
        meter.check_length(false)?;
        digest.update(&chunk);
        sha256.update(&chunk);
    }
    meter.finish_progress(&mut on_progress)?;
    digest.verify()?;
    Ok(hex::encode(sha256.finalize()))
}

async fn read_with_timeout<T>(
    timeout: Duration,
    work: impl std::future::Future<Output = Result<T, reqwest::Error>>,
) -> Result<T, UpdateError> {
    tokio::time::timeout(timeout, work)
        .await
        .map_err(|_| UpdateError::DownloadReadTimeout)?
        .map_err(Into::into)
}

pub(super) async fn fetch(
    dir: &Path,
    seed: &Path,
    mut transfer: Transfer<'_>,
    try_delta: bool,
) -> Result<(Verified, bool), UpdateError> {
    if let Some(size) = transfer.available.size {
        check_image_size(size)?;
    }
    if let Some(url) = transfer
        .available
        .zsync_url
        .as_deref()
        .filter(|_| try_delta)
    {
        match delta::download(dir, seed, url, &mut transfer).await {
            Ok(verified) => return Ok((verified, true)),
            Err(error @ (UpdateError::Cancelled | UpdateError::ImageTooLarge { .. })) => {
                return Err(error)
            }
            Err(error) => {
                tracing::debug!(app_id = %transfer.available.app_id, %error, "delta failed; downloading full AppImage")
            }
        }
    }
    full(dir, &mut transfer)
        .await
        .map(|verified| (verified, false))
}

async fn full(dir: &Path, transfer: &mut Transfer<'_>) -> Result<Verified, UpdateError> {
    transfer.job.ready(JobState::Downloading).await?;
    let mut temp = temporary_file(dir)?;
    let mut file = tokio::fs::File::from_std(temp.file.reopen()?);
    let request = transfer.client.get(&transfer.available.url)?.send();
    let mut response = whole_image_response(transfer.read(request).await?)?;
    temp.response_name = content_disposition::filename(response.headers());
    let mut meter = Meter::new(transfer.available.size.or(response.content_length()), 0);
    let mut digest = Hash::new(transfer.available.checksum.as_ref());
    let control_checksum = transfer.control_checksum.take();
    let mut control_digest = Hash::new(control_checksum.as_ref());
    let mut sha256 = Sha256::new();
    while let Some(chunk) = transfer.read(response.chunk()).await? {
        *transfer.bytes_downloaded += chunk.len() as u64;
        meter.record(chunk.len() as u64, transfer.job);
        meter.check_length(false)?;
        digest.update(&chunk);
        control_digest.update(&chunk);
        sha256.update(&chunk);
        file.write_all(&chunk).await?;
    }
    meter.finish(transfer.job)?;
    transfer.job.ready(JobState::Verifying).await?;
    digest.verify()?;
    control_digest.verify()?;
    file.sync_all().await?;
    drop(file);
    transfer.job.ready(JobState::Verifying).await?;
    temp.persist(
        transfer.available,
        hex::encode(sha256.finalize()),
        transfer.available.checksum.clone().or(control_checksum),
    )
}

pub(super) fn transfers_dir(paths: &Paths) -> PathBuf {
    paths.state_dir().join("transfers")
}

pub(super) const TRANSFER_PREFIX: &str = ".oxilift-update-";
pub(super) const STAGED_PREFIX: &str = "update-";

pub(super) fn private_dir(path: &Path) -> io::Result<()> {
    if let Err(error) = std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(path)
    {
        if error.kind() != io::ErrorKind::AlreadyExists {
            return Err(error);
        }
    }
    let meta = std::fs::symlink_metadata(path)?;
    if !meta.is_dir() {
        return Err(io::Error::other(
            "update directory must be a real directory",
        ));
    }
    if meta.permissions().mode() & 0o777 != 0o700 {
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

fn private_tempdir(parent: &Path, prefix: &str) -> io::Result<tempfile::TempDir> {
    private_dir(parent)?;
    tempfile::Builder::new()
        .prefix(prefix)
        .permissions(std::fs::Permissions::from_mode(0o700))
        .tempdir_in(parent)
}

fn temporary_file(dir: &Path) -> io::Result<TransferFile> {
    let prefix = format!("{TRANSFER_PREFIX}{}-", std::process::id());
    let dir = private_tempdir(dir, &prefix)?;
    let file = tempfile::NamedTempFile::new_in(dir.path())?;
    Ok(TransferFile {
        file,
        dir,
        response_name: None,
    })
}

struct TransferFile {
    file: tempfile::NamedTempFile,
    dir: tempfile::TempDir,
    response_name: Option<String>,
}

impl TransferFile {
    fn persist(
        self,
        available: &Available,
        sha256: String,
        checksum: Option<Checksum>,
    ) -> Result<Verified, UpdateError> {
        let Self {
            file,
            dir,
            response_name,
        } = self;
        let path = persist_image(file, dir.path(), available, response_name.as_deref())?;
        Ok(Verified {
            path,
            dir: Some(dir),
            staged: false,
            sha256,
            checksum,
        })
    }
}

fn persist_image(
    mut file: tempfile::NamedTempFile,
    dir: &Path,
    available: &Available,
    response_name: Option<&str>,
) -> io::Result<PathBuf> {
    let url_name = download_name_from_url(&available.url);
    let names = available
        .filename
        .as_deref()
        .into_iter()
        .chain(url_name.as_deref())
        .chain(response_name)
        .filter(|name| super::valid_image_filename(Path::new(name)));
    let name_too_long = rustix::io::Errno::NAMETOOLONG.raw_os_error();
    for name in names {
        let path = dir.join(name);
        match file.persist(&path) {
            Ok(_) => return Ok(path),
            Err(error)
                if error.error.raw_os_error() == Some(name_too_long)
                    || error.error.kind() == io::ErrorKind::InvalidInput =>
            {
                file = error.file
            }
            Err(error) => return Err(error.error),
        }
    }
    let path = dir.join("app.AppImage");
    file.persist(&path).map_err(|error| error.error)?;
    Ok(path)
}

pub(super) fn download_name_from_url(url: &str) -> Option<String> {
    let url = Url::parse(url).ok()?;
    let segment = url.path_segments()?.next_back()?;
    let bytes = glib::Uri::unescape_bytes(segment, Some("/")).ok()?;
    std::str::from_utf8(&bytes)
        .ok()
        .filter(|name| !name.contains('\0'))
        .map(str::to_owned)
}

pub(super) struct Verified {
    path: PathBuf,
    dir: Option<tempfile::TempDir>,
    staged: bool,
    pub sha256: String,
    pub checksum: Option<Checksum>,
}

impl Verified {
    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn staged(&self) -> bool {
        self.staged
    }

    pub fn from_stage(path: PathBuf, sha256: String, checksum: Option<Checksum>) -> Self {
        Self {
            path,
            sha256,
            checksum,
            dir: None,
            staged: true,
        }
    }

    pub fn keep(&mut self) {
        if let Some(dir) = &mut self.dir {
            dir.disable_cleanup(true);
        }
    }

    pub fn verify_digest(&self, actual: &str) -> Result<(), UpdateError> {
        if self.sha256 != actual {
            return Err(UpdateError::ChecksumMismatch {
                expected: self.sha256.clone(),
                actual: actual.into(),
            });
        }
        Ok(())
    }

    pub fn revalidate(&self) -> Result<(), UpdateError> {
        let file = fsutil::open_regular(&self.path)?;
        check_image_size(file.metadata()?.len())?;
        self.verify_digest(&appimage::sha256_at(&file)?)
    }

    pub fn stage(&mut self, staging: &Path) -> Result<(), UpdateError> {
        if self.staged {
            return Ok(());
        }
        let prefix = format!("{STAGED_PREFIX}{}-", std::process::id());
        let dir = private_tempdir(staging, &prefix)?;
        let filename = self
            .path
            .file_name()
            .unwrap_or_else(|| "app.AppImage".as_ref());
        let target = dir.path().join(filename);
        fsutil::move_file(&self.path, &target)?;
        self.path = target;
        self.dir = Some(dir);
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
        self.record_progress(bytes, |progress| job.progress(progress));
    }

    fn record_progress(&mut self, bytes: u64, on_progress: impl FnOnce(DownloadProgress)) {
        self.downloaded += bytes;
        if self.last_at.elapsed() >= Duration::from_millis(100) {
            self.report_progress(on_progress);
        }
    }

    fn check_length(&self, finished: bool) -> Result<(), UpdateError> {
        let actual = self.downloaded + self.delta_saved;
        check_image_size(actual)?;
        let Some(expected) = self.total else {
            return Ok(());
        };
        let valid = if finished {
            actual == expected
        } else {
            actual <= expected
        };
        if valid {
            Ok(())
        } else {
            Err(UpdateError::SizeMismatch { expected, actual })
        }
    }

    fn finish(&mut self, job: &Job) -> Result<(), UpdateError> {
        self.finish_progress(|progress| job.progress(progress))
    }

    fn finish_progress(
        &mut self,
        on_progress: impl FnOnce(DownloadProgress),
    ) -> Result<(), UpdateError> {
        self.check_length(true)?;
        if self.last_bytes != self.downloaded || !self.sent {
            self.report_progress(on_progress);
        }
        Ok(())
    }

    fn report_progress(&mut self, on_progress: impl FnOnce(DownloadProgress)) {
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
        on_progress(DownloadProgress {
            downloaded: self.downloaded,
            total: self.total,
            bytes_per_sec: self.speed as u64,
            delta_saved: self.delta_saved,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn revalidate_rejects_symlink_replacement() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("real.AppImage");
        let staged = dir.path().join("staged.AppImage");
        std::fs::write(&real, b"payload").unwrap();
        std::os::unix::fs::symlink(&real, &staged).unwrap();
        let verified = Verified::from_stage(staged, appimage::sha256_file(&real).unwrap(), None);
        assert!(matches!(verified.revalidate(), Err(UpdateError::Io(_))));
    }

    #[test]
    fn streaming_budget_applies_without_a_declared_length() {
        let mut meter = Meter::new(None, 0);
        meter.downloaded = MAX_IMAGE_BYTES;
        assert!(meter.check_length(false).is_ok());
        meter.downloaded += 1;
        assert!(matches!(
            meter.check_length(false),
            Err(UpdateError::ImageTooLarge { .. })
        ));
    }
}
