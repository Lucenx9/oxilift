use md4::Digest as _;
use sha1::{Digest, Sha1};

use super::*;

const BLOCK: usize = 256;

#[tokio::test]
async fn reconstructs_shifted_blocks_and_coalesces_adjacent_missing_ranges() {
    for weak_bytes in 2..=4 {
        let sample = Sample::with_weak_bytes(weak_bytes).await;
        let (updater, mut events) = sample.updater();
        updater.enqueue(sample.update.clone());
        let saved = delta_progress(&mut events).await;
        let history = updater.history();
        assert!(history[0].ok && history[0].delta);
        assert!(saved > sample.target.len() as u64 / 2);
        assert_eq!(
            history[0].bytes_downloaded + saved,
            sample.target.len() as u64
        );
        assert!(sample.server.ranges().contains(&sample.changed_range));
        sample.assert_download_requests(0);
        sample.assert_installed();
    }
}

#[tokio::test]
async fn corrupted_delta_falls_back_to_full_download() {
    let sample = Sample::new().await;
    sample.server.corrupt_range(ID);
    let (updater, mut events) = sample.updater();
    updater.enqueue(sample.update.clone());
    assert_eq!(terminal(&mut events).await, JobState::Installed);
    let history = updater.history();
    assert!(history[0].ok && !history[0].delta);
    assert!(history[0].bytes_downloaded > sample.target.len() as u64);
    assert!(!sample.server.ranges().is_empty());
    sample.assert_download_requests(1);
    sample.assert_installed();
}

#[tokio::test]
async fn full_retry_verifies_sha1_learned_from_control() {
    let sample = Sample::new().await;
    let bytes = fixture(ID, "3.0").bytes();
    let mut substituted = bytes;
    substituted.resize(sample.target.len(), 0);
    let mut update = sample.server.update(&sample.old, &substituted);
    update.checksum = None;
    update.zsync_url = sample.update.zsync_url.clone();
    let (updater, mut events) = sample.updater();
    updater.set_config(UpdaterConfig {
        delta: true,
        require_checksum: false,
        ..CFG
    });
    updater.enqueue(update);
    assert!(
        matches!(terminal(&mut events).await, JobState::Failed(message) if message.detail.starts_with("checksum mismatch:"))
    );
    sample.assert_original_preserved();
}

#[tokio::test]
async fn oversized_zsync_image_is_rejected_before_fetching_payload() {
    let sample = Sample::new().await;
    let length = 16_u64 * 1024 * 1024 * 1024 + 1;
    let block_size = 1024 * 1024;
    let sha1 = hex::encode(Sha1::digest(&sample.target));
    let mut control = format!(
        "zsync: 0.6.2\nURL: {ID}.AppImage\nLength: {length}\nBlocksize: {block_size}\nHash-Lengths: 1,2,1\nSHA-1: {sha1}\n\n"
    )
    .into_bytes();
    control.resize(control.len() + length.div_ceil(block_size) as usize * 3, 0);
    sample.server.body("/update.zsync", control);
    let mut update = sample.update.clone();
    update.size = None;
    let (updater, mut events) = sample.updater();
    updater.enqueue(update);
    assert!(
        matches!(terminal(&mut events).await, JobState::Failed(message) if message.detail.contains("update limit"))
    );
    assert_eq!(sample.server.requests(), ["/update.zsync"]);
    assert_eq!(sample.harness.app(), sample.old);
}

#[tokio::test]
async fn malformed_zsync_control_falls_back_without_range_requests() {
    let sample = Sample::new().await;
    sample.server.body("/update.zsync", "invalid control file");
    let (updater, mut events) = sample.updater();
    updater.enqueue(sample.update.clone());
    assert_eq!(terminal(&mut events).await, JobState::Installed);
    assert!(!updater.history()[0].delta);
    assert_eq!(
        updater.history()[0].bytes_downloaded,
        sample.target.len() as u64
    );
    assert!(sample.server.ranges().is_empty());
    sample.assert_installed();
}

#[tokio::test]
async fn heavily_fragmented_delta_falls_back_to_full_download() {
    let harness = Harness::empty();
    let mut seed = fixture(ID, "1.0").bytes();
    let mut target = fixture(ID, "2.0").bytes();
    let padding = seed.len().max(target.len()).div_ceil(BLOCK) * BLOCK;
    seed.resize(padding, 0);
    target.resize(padding, 0);
    // Alternating matching and differing blocks create > MAX_DELTA_RANGES (256) spans.
    for i in 0..270usize {
        let shared: Vec<u8> = (0..BLOCK)
            .map(|j| ((i * 7 + j * 13) ^ 0x5a) as u8)
            .collect();
        let diff_seed: Vec<u8> = (0..BLOCK)
            .map(|j| ((i * 11 + j * 3) ^ 0x11) as u8)
            .collect();
        let diff_target: Vec<u8> = (0..BLOCK)
            .map(|j| ((i * 17 + j * 5) ^ 0xee) as u8)
            .collect();
        seed.extend_from_slice(&shared);
        target.extend_from_slice(&shared);
        seed.extend_from_slice(&diff_seed);
        target.extend_from_slice(&diff_target);
    }
    harness.install_bytes(ID, "1.0", &seed);
    let old = harness.app();
    let server = Server::start().await;
    let mut update = server.update(&old, &target);
    update.zsync_url = Some(format!("{}/update.zsync", server.base));
    server.body(
        "/update.zsync",
        control(&target, &format!("{ID}.AppImage"), 2),
    );

    let (updater, mut events) = harness.updater();
    updater.set_config(UpdaterConfig { delta: true, ..CFG });
    updater.enqueue(update);
    assert_eq!(terminal(&mut events).await, JobState::Installed);
    assert!(!updater.history()[0].delta);
    assert!(server.ranges().is_empty());
}

#[tokio::test]
async fn verifies_published_checksum_even_when_reconstructed_sha1_matches() {
    let sample = Sample::new().await;
    let mut update = sample.update.clone();
    update.checksum = Some(Checksum::Sha256("ab".repeat(32)));
    let (updater, mut events) = sample.updater();
    updater.enqueue(update);
    let outcome = terminal(&mut events).await;
    assert!(
        matches!(outcome, JobState::Failed(message) if message.detail.starts_with("checksum mismatch:"))
    );
    assert!(!updater.history()[0].ok);
    sample.assert_download_requests(1);
    sample.assert_original_preserved();
}

struct Sample {
    harness: Harness,
    old: AppRecord,
    server: Server,
    update: Available,
    seed: Vec<u8>,
    target: Vec<u8>,
    changed_range: String,
}

impl Sample {
    async fn new() -> Self {
        Self::with_weak_bytes(2).await
    }

    async fn with_weak_bytes(weak_bytes: usize) -> Self {
        let harness = Harness::empty();
        let mut seed = fixture(ID, "1.0").bytes();
        let mut target = fixture(ID, "2.0").bytes();
        let padding = seed.len().max(target.len()).div_ceil(BLOCK) * BLOCK;
        seed.resize(padding, 0);
        target.resize(padding, 0);

        // A shared tail shifted by a few bytes, two adjacent changed blocks,
        // and a short final block whose checksum includes zero padding.
        let tail = (0..5 * BLOCK + 17)
            .map(|i| (i * 13 + (i / 41) * 31) as u8)
            .collect::<Vec<_>>();
        target.extend_from_slice(&tail);
        seed.extend_from_slice(b"shift");
        seed.extend_from_slice(&tail[..BLOCK]);
        seed.extend(std::iter::repeat_n(0xff, 2 * BLOCK));
        seed.extend_from_slice(&tail[3 * BLOCK..]);

        harness.install_bytes(ID, "1.0", &seed);
        let old = harness.app();
        let server = Server::start().await;
        let mut update = server.update(&old, &target);
        update.zsync_url = Some(format!("{}/update.zsync", server.base));
        server.body(
            "/update.zsync",
            control(&target, &format!("{ID}.AppImage"), weak_bytes),
        );
        let changed_range = format!("bytes={}-{}", padding + BLOCK, padding + 3 * BLOCK - 1);
        Self {
            harness,
            old,
            server,
            update,
            seed,
            target,
            changed_range,
        }
    }

    fn updater(&self) -> (Updater, mpsc::UnboundedReceiver<UpdateEvent>) {
        let (updater, events) = self.harness.updater();
        updater.set_config(UpdaterConfig { delta: true, ..CFG });
        (updater, events)
    }

    fn assert_installed(&self) {
        let app = self.harness.app();
        assert_installed(&app, &self.old, &self.target);
        assert_eq!(std::fs::read(&app.versions[0].path).unwrap(), self.seed);
        self.harness.assert_no_temps();
    }

    fn assert_download_requests(&self, full_downloads: usize) {
        let requests = self.server.requests();
        let expected = 1 + self.server.ranges().len() + full_downloads;
        assert_eq!(
            requests.len(),
            expected,
            "control, ranges, and full downloads"
        );
        assert_eq!(requests[0], "/update.zsync");
    }

    fn assert_original_preserved(&self) {
        assert_eq!(self.harness.app(), self.old);
        assert_eq!(std::fs::read(&self.old.path).unwrap(), self.seed);
        assert_eq!(
            std::fs::read(self.harness.paths.launcher(ID)).unwrap(),
            self.seed
        );
        self.harness.assert_no_temps();
    }
}

async fn delta_progress(events: &mut mpsc::UnboundedReceiver<UpdateEvent>) -> u64 {
    let mut saved = 0;
    loop {
        match tokio::time::timeout(TIMEOUT, events.recv())
            .await
            .unwrap()
            .unwrap()
        {
            UpdateEvent::Progress { progress, .. } => saved = progress.delta_saved,
            UpdateEvent::State {
                state: JobState::Installed,
                ..
            } => return saved,
            UpdateEvent::State {
                state: JobState::Failed(error),
                ..
            } => panic!("{}", error.detail),
            _ => {}
        }
    }
}

fn control(bytes: &[u8], filename: &str, weak_bytes: usize) -> Vec<u8> {
    let sha1 = hex::encode(Sha1::digest(bytes));
    let mut out = format!(
        "zsync: 0.6.2\nFilename: {filename}\nMTime: Fri, 04 Dec 2026 10:00:00 +0000\nBlocksize: {BLOCK}\nLength: {}\nHash-Lengths: 2,{weak_bytes},6\nURL: {filename}\nSHA-1: {sha1}\n\n",
        bytes.len()
    ).into_bytes();
    for block in bytes.chunks(BLOCK) {
        let rolling_b: usize = block
            .iter()
            .enumerate()
            .map(|(i, &byte)| (BLOCK - i) * usize::from(byte))
            .sum();
        let rolling_a: u32 = block.iter().map(|&byte| u32::from(byte)).sum();
        let rolling = ((rolling_a << 16) | (rolling_b as u32 & 0xffff)).to_be_bytes();
        out.extend_from_slice(&rolling[4 - weak_bytes..]);
        let mut padded = [0; BLOCK];
        padded[..block.len()].copy_from_slice(block);
        let md4 = md4::Md4::digest(padded);
        out.extend_from_slice(&md4[..6]);
    }
    out
}
