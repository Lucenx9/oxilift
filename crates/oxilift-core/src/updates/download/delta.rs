use std::ops::Range;
use std::path::Path;

use reqwest::{header, StatusCode};
use sha1::{Digest, Sha1};
use sha2::{Digest as _, Sha256};
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt, SeekFrom};

use super::{check_image_size, temporary_file, Hash, Meter, Transfer, Verified};
use crate::updates::client::secure_request_url;
use crate::updates::engine::JobState;
use crate::updates::zsync::{self, Control};
use crate::updates::{Checksum, UpdateError};

/// Cap HTTP Range fan-out so heavily fragmented releases fall back to a full download.
const MAX_DELTA_RANGES: usize = 256;

pub(super) async fn download(
    dir: &Path,
    seed: &Path,
    control_url: &str,
    transfer: &mut Transfer<'_>,
) -> Result<Verified, UpdateError> {
    let control = fetch_control(control_url, transfer).await?;
    if let Some(expected) = transfer
        .available
        .size
        .filter(|&size| size != control.length)
    {
        return Err(UpdateError::SizeMismatch {
            expected,
            actual: control.length,
        });
    }
    let temp = temporary_file(dir)?;
    let output = temp.file.reopen()?;
    let seed = seed.to_owned();
    let cancelled = transfer.job.cancellation_check();
    let scan = tokio::task::spawn_blocking(move || {
        let reused = zsync::reuse(&control, &seed, &output, cancelled)?;
        Ok::<_, UpdateError>((reused, control, output))
    });
    let (reused, control, output) = transfer.job.during(JobState::Downloading, scan).await???;
    if reused.saved == 0 {
        return Err(UpdateError::Zsync(
            "installed file contains no reusable blocks",
        ));
    }
    if is_too_fragmented(&reused, control.length) {
        return Err(UpdateError::Zsync(
            "delta download is too fragmented to beat a full transfer",
        ));
    }

    let mut output = tokio::fs::File::from_std(output);
    let mut meter = Meter::new(Some(control.length), reused.saved);
    for range in reused.missing {
        output.seek(SeekFrom::Start(range.start)).await?;
        download_range(transfer, range, &mut output, &mut meter).await?;
    }
    meter.finish(transfer.job)?;
    output.set_len(control.length).await?;
    let sha256 = verify(&mut output, transfer, &control.sha1).await?;
    output.sync_all().await?;
    drop(output);
    transfer.job.ready(JobState::Verifying).await?;
    temp.persist(
        transfer.available,
        sha256,
        transfer
            .available
            .checksum
            .clone()
            .or(Some(Checksum::Sha1(control.sha1))),
    )
}

fn is_too_fragmented(reused: &zsync::Reused, length: u64) -> bool {
    let ranges = reused.missing.len();
    ranges > MAX_DELTA_RANGES || (ranges > 1 && reused.saved.saturating_mul(20) < length)
}

async fn fetch_control(url: &str, transfer: &mut Transfer<'_>) -> Result<Control, UpdateError> {
    let base = secure_request_url(url)?;
    let request = transfer.client.get(url)?.send();
    let mut response = transfer.read(request).await?.error_for_status()?;
    if response
        .content_length()
        .is_some_and(|size| size > zsync::MAX_CONTROL as u64)
    {
        return Err(UpdateError::Zsync("control file too large"));
    }
    let mut bytes = Vec::new();
    let mut header_seen = false;
    while let Some(chunk) = transfer.read(response.chunk()).await? {
        let scanned = bytes.len().min(zsync::MAX_HEADER);
        let header_bytes = &chunk[..chunk.len().min(zsync::MAX_HEADER - scanned)];
        bytes.extend_from_slice(header_bytes);
        if !header_seen
            && zsync::header_end(&bytes[..bytes.len().min(zsync::MAX_HEADER)], scanned).is_some()
        {
            let header = zsync::Header::parse(&bytes)?;
            transfer.control_checksum = header.sha1().map(Checksum::Sha1);
            if let Some(length) = header.length() {
                check_image_size(length)?;
            }
            header_seen = true;
        }
        let tail = &chunk[header_bytes.len()..];
        if tail.len() > zsync::MAX_CONTROL - bytes.len() {
            return Err(UpdateError::Zsync("control file too large"));
        }
        bytes.extend_from_slice(tail);
    }
    Control::parse(bytes, &base)
}

async fn download_range(
    transfer: &mut Transfer<'_>,
    range: Range<u64>,
    output: &mut tokio::fs::File,
    meter: &mut Meter,
) -> Result<(), UpdateError> {
    let span = format!("{}-{}", range.start, range.end - 1);
    let expected = range.end - range.start;
    let request = transfer
        .client
        .get(&transfer.available.url)?
        .header(header::RANGE, format!("bytes={span}"))
        .header(header::ACCEPT_ENCODING, "identity")
        .send();
    let mut response = transfer.read(request).await?;
    let content_range = format!("bytes {span}/{}", meter.total.unwrap_or_default());
    if response.status() != StatusCode::PARTIAL_CONTENT
        || response
            .headers()
            .get(header::CONTENT_RANGE)
            .is_none_or(|value| value.as_bytes() != content_range.as_bytes())
    {
        return Err(UpdateError::InvalidRange(
            "server returned a different byte range",
        ));
    }

    let mut actual = 0;
    while let Some(chunk) = transfer.read(response.chunk()).await? {
        let size = chunk.len() as u64;
        *transfer.bytes_downloaded += size;
        actual += size;
        if actual > expected {
            return Err(UpdateError::SizeMismatch { expected, actual });
        }
        meter.record(size, transfer.job);
        output.write_all(&chunk).await?;
    }
    if actual != expected {
        return Err(UpdateError::SizeMismatch { expected, actual });
    }
    Ok(())
}

async fn verify(
    output: &mut tokio::fs::File,
    transfer: &mut Transfer<'_>,
    sha1: &str,
) -> Result<String, UpdateError> {
    transfer.job.ready(JobState::Verifying).await?;
    output.seek(SeekFrom::Start(0)).await?;
    let mut zsync_hash = Hash::Sha1(Sha1::new(), sha1);
    let mut published_hash = Hash::new(transfer.available.checksum.as_ref());
    let mut sha256 = Sha256::new();
    let mut buffer = vec![0; 64 * 1024];
    loop {
        let count = transfer
            .job
            .during(JobState::Verifying, output.read(&mut buffer))
            .await??;
        if count == 0 {
            break;
        }
        zsync_hash.update(&buffer[..count]);
        published_hash.update(&buffer[..count]);
        sha256.update(&buffer[..count]);
    }
    zsync_hash.verify()?;
    published_hash.verify()?;
    Ok(hex::encode(sha256.finalize()))
}
