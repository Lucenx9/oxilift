use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::mpsc;

use super::*;
use crate::appimage;
use crate::library::{AppRecord, AppSettings, InstallOptions, Integration, Library};
use crate::paths::Paths;
use crate::testing::Fixture;

mod compare;
mod delta;
mod discovery;
mod identity;
mod prerelease;
mod providers;
mod server;
mod staged;
mod suggestions;

use server::Server;

const ID: &str = "org.test.Demo";
const SOURCE: &str = "github|someone|demo|Demo-*.AppImage";
const TIMEOUT: Duration = Duration::from_secs(8);

#[tokio::test]
async fn rejects_oversized_declared_download_before_requesting_payload() {
    let h = Harness::new();
    let server = Server::start().await;
    let (updater, mut events) = h.updater();
    let mut update = server.update(&h.app(), &fixture(ID, "2.0").bytes());
    update.size = Some(16 * 1024 * 1024 * 1024 + 1);
    updater.enqueue(update);
    assert!(matches!(terminal(&mut events).await, JobState::Failed(_)));
    assert!(server.requests().is_empty());
}

#[tokio::test]
async fn stalled_payload_read_releases_the_queue_slot() {
    let h = Harness::new();
    let server = Server::start().await;
    let (updater, mut events) = Updater::new(
        Client::with_read_timeout(None, Duration::from_millis(100)).unwrap(),
        h.library.clone(),
        CFG,
        tokio::runtime::Handle::current(),
    );
    let update = server.update(&h.app(), &fixture(ID, "2.0").bytes());
    let _gate = server.block(ID);
    updater.enqueue(update.clone());
    server.wait_requests(1).await;
    let outcome = tokio::time::timeout(Duration::from_millis(650), terminal(&mut events)).await;
    assert!(
        matches!(outcome, Ok(JobState::Failed(message)) if message.detail.contains("timed out"))
    );
    server.body(&format!("/{ID}.AppImage"), fixture(ID, "2.0").bytes());
    updater.enqueue(update);
    assert_eq!(terminal(&mut events).await, JobState::Installed);
}

#[tokio::test]
async fn full_download_installs_keeps_old_version_and_persists_history() {
    let h = Harness::new();
    let server = Server::start().await;
    let old = h.app();
    let bytes = fixture(ID, "2.0").bytes();
    let update = server.update(&h.app(), &bytes);
    let (updater, mut events) = h.updater();
    updater.enqueue(update.clone());
    updater.enqueue(update);
    let states = states_until(&mut events, JobState::Installed).await;
    assert_eq!(
        states,
        [
            JobState::Queued,
            JobState::Downloading,
            JobState::Verifying,
            JobState::Installed
        ]
    );
    assert_installed(&h.app(), &old, &bytes);
    assert_eq!(server.requests(), [format!("/{ID}.AppImage")]);
    let history = updater.history();
    let [entry] = history.as_slice() else {
        panic!("expected one history entry, got {history:?}");
    };
    assert_eq!(
        entry,
        &HistoryEntry {
            app_id: old.id,
            name: old.name,
            from: Some("1.0".into()),
            to: Some("2.0".into()),
            at: entry.at,
            ok: true,
            bytes_downloaded: bytes.len() as u64,
            delta: false,
            note: String::new(),
            failure: None,
        }
    );
    let (reopened, _) = h.updater();
    assert_eq!(reopened.history(), history);
    h.assert_no_temps();
}

#[tokio::test]
async fn downloaded_update_preserves_installed_appimage_access() {
    use std::os::unix::fs::PermissionsExt;

    for (mode, expected) in [(0o700, 0o700), (0o755, 0o755), (0o777, 0o755)] {
        let h = Harness::new();
        let old = h.app();
        std::fs::set_permissions(&old.path, std::fs::Permissions::from_mode(mode)).unwrap();
        let server = Server::start().await;
        let update = server.update(&old, &fixture(ID, "2.0").bytes());
        let (updater, mut events) = h.updater();
        updater.enqueue(update);
        assert_eq!(terminal(&mut events).await, JobState::Installed);
        let installed = h.app().path.metadata().unwrap().permissions().mode() & 0o777;
        assert_eq!(installed, expected, "previous mode was {mode:o}");
    }
}

#[tokio::test]
async fn checksum_mismatch_removes_temp_and_preserves_installed_bytes() {
    let h = Harness::new();
    let server = Server::start().await;
    let old = h.app();
    let original = std::fs::read(&old.path).unwrap();
    let mut update = server.update(&h.app(), &fixture(ID, "2.0").bytes());
    update.checksum = Some(Checksum::Sha256("ab".repeat(32)));
    let (updater, mut events) = h.updater();
    updater.enqueue(update);
    let state = terminal(&mut events).await;
    assert!(
        matches!(state, JobState::Failed(message) if message.detail.starts_with("checksum mismatch:"))
    );
    assert_eq!(h.app(), old);
    assert_eq!(std::fs::read(&old.path).unwrap(), original);
    assert!(!updater.history()[0].ok);
    h.assert_no_temps();
}

#[tokio::test]
async fn full_download_rejects_partial_content_without_a_known_size_or_checksum() {
    let h = Harness::new();
    let server = Server::start().await;
    let old = h.app();
    let bytes = fixture(ID, "2.0").bytes();
    let mut update = server.update(&old, &bytes);
    update.size = None;
    update.checksum = None;
    let path = format!("/{ID}.AppImage");
    server.reply(&path, server::Reply::partial(&bytes[..bytes.len() - 1]));
    let (updater, mut events) = h.updater();
    updater.set_config(UpdaterConfig {
        require_checksum: false,
        ..CFG
    });
    updater.enqueue(update.clone());
    let state = terminal(&mut events).await;
    assert!(
        matches!(&state, JobState::Failed(failure) if failure.reason == FailureReason::InvalidDownload),
        "{state:?}"
    );
    assert_eq!(updater.history()[0].bytes_downloaded, 0);
    assert_eq!(h.app(), old);
    h.assert_no_temps();

    server.body(&path, bytes.as_slice());
    updater.enqueue(update);
    assert_eq!(terminal(&mut events).await, JobState::Installed);
    assert_installed(&h.app(), &old, &bytes);
}

#[tokio::test]
async fn checksum_policy_can_refuse_or_record_unverified_installs() {
    let h = Harness::new();
    let server = Server::start().await;
    let mut update = server.update(&h.app(), &fixture(ID, "2.0").bytes());
    update.checksum = None;
    let (updater, mut events) = h.updater();
    updater.enqueue(update.clone());
    assert_eq!(
        terminal(&mut events).await,
        JobState::Failed(UpdateFailure {
            reason: FailureReason::NoChecksum,
            detail: "no published SHA-256 checksum".into()
        })
    );
    assert!(server.requests().is_empty());
    assert_eq!(h.app().version.as_deref(), Some("1.0"));
    updater.set_config(UpdaterConfig {
        require_checksum: false,
        ..CFG
    });
    updater.enqueue(update);
    assert_eq!(terminal(&mut events).await, JobState::Installed);
    let history = updater.history();
    assert_eq!(history[0].note, "unverified");
    assert!(history[0].ok && !history[1].ok);
    h.assert_no_temps();
}

#[tokio::test]
async fn cancellation_interrupts_a_stalled_download_and_cleans_up() {
    let h = Harness::new();
    let server = Server::start().await;
    let old = h.app();
    let update = server.update(&h.app(), &fixture(ID, "2.0").bytes());
    let _gate = server.block(ID);
    let (updater, mut events) = h.updater();
    updater.enqueue(update);
    server.wait_requests(1).await;
    updater.cancel(ID);
    assert_eq!(terminal(&mut events).await, JobState::Cancelled);
    assert_eq!(updater.history()[0].note, "cancelled");
    assert_eq!(h.app(), old);
    h.assert_no_temps();
}

#[tokio::test]
async fn pausing_stops_stream_until_resumed() {
    let h = Harness::new();
    let server = Server::start().await;
    let old = h.app();
    let bytes = fixture(ID, "2.0").bytes();
    let update = server.update(&h.app(), &bytes);
    let gate = server.block(ID);
    let (updater, mut events) = h.updater();
    updater.enqueue(update);
    server.wait_requests(1).await;
    updater.pause(ID);
    states_until(&mut events, JobState::Paused).await;
    gate.add_permits(1);
    assert!(
        tokio::time::timeout(Duration::from_millis(150), events.recv())
            .await
            .is_err()
    );
    assert_eq!(h.app(), old);
    updater.resume(ID);
    assert_eq!(
        states_until(&mut events, JobState::Installed).await,
        [
            JobState::Downloading,
            JobState::Verifying,
            JobState::Installed,
        ]
    );
    assert_installed(&h.app(), &old, &bytes);
}

#[tokio::test]
async fn concurrency_limits_requests_and_accepts_live_changes() {
    let h = Harness::new();
    let second = "org.test.Second";
    let third = "org.test.Third";
    h.install(second, "1.0");
    h.install(third, "1.0");
    let server = Server::start().await;
    let first_update = server.update(&h.app(), &fixture(ID, "2.0").bytes());
    let second_update = server.update(&h.app_by_id(second), &fixture(second, "2.0").bytes());
    let third_update = server.update(&h.app_by_id(third), &fixture(third, "2.0").bytes());
    let first_gate = server.block(ID);
    let second_gate = server.block(second);
    let (updater, mut events) = h.updater();
    updater.enqueue(first_update);
    server.wait_requests(1).await;
    updater.enqueue(second_update);
    server.assert_no_more_requests(2).await;
    updater.set_config(UpdaterConfig {
        concurrency: 2,
        ..CFG
    });
    server.wait_requests(2).await;
    updater.set_config(CFG);
    updater.enqueue(third_update);
    first_gate.add_permits(1);
    assert_eq!(terminal(&mut events).await, JobState::Installed);
    server.assert_no_more_requests(3).await;
    second_gate.add_permits(1);
    assert_eq!(terminal(&mut events).await, JobState::Installed);
    assert_eq!(terminal(&mut events).await, JobState::Installed);
    assert_eq!(
        server.requests(),
        [ID, second, third].map(|id| format!("/{id}.AppImage"))
    );
}

#[tokio::test]
async fn metered_connection_holds_queued_download_until_unmetered() {
    let h = Harness::new();
    let old = h.app();
    let server = Server::start().await;
    let (updater, mut events) = h.updater();
    updater.set_metered(true);
    updater.enqueue(server.update(&old, &fixture(ID, "2.0").bytes()));
    assert_eq!(
        states_until(&mut events, JobState::Queued).await,
        [JobState::Queued]
    );
    server.assert_no_more_requests(1).await;
    assert_eq!(h.app(), old);
    updater.set_metered(false);
    assert_eq!(terminal(&mut events).await, JobState::Installed);
}

#[tokio::test]
async fn a_finished_download_says_it_was_checked_against_a_checksum() {
    let h = Harness::new();
    let old = h.app();
    let server = Server::start().await;
    let (updater, mut events) = h.updater();
    updater.set_config(UpdaterConfig::from(&crate::config::Config::default()));
    updater.enqueue(server.update(&old, &fixture(ID, "2.0").bytes()));
    let mut verified = None;
    loop {
        let event = tokio::time::timeout(TIMEOUT, events.recv())
            .await
            .unwrap()
            .unwrap();
        match event {
            UpdateEvent::Downloaded { checksum, .. } => verified = Some(checksum),
            UpdateEvent::State {
                state: JobState::AwaitingApproval,
                ..
            } => break,
            _ => {}
        }
    }
    assert_eq!(verified, Some(true), "reported before waiting for approval");
}

#[tokio::test]
async fn default_policy_waits_for_explicit_approval_after_verification() {
    let h = Harness::new();
    let old = h.app();
    let server = Server::start().await;
    let (updater, mut events) = h.updater();
    updater.set_config(UpdaterConfig::from(&crate::config::Config::default()));
    assert!(!updater.approve(ID));
    updater.enqueue(server.update(&old, &fixture(ID, "2.0").bytes()));
    states_until(&mut events, JobState::AwaitingApproval).await;
    assert_eq!(h.app(), old);
    updater.apply_staged();
    assert!(
        tokio::time::timeout(Duration::from_millis(100), events.recv())
            .await
            .is_err(),
        "retrying a staged update cannot approve it"
    );
    assert!(updater.approve(ID));
    assert_eq!(terminal(&mut events).await, JobState::Installed);
    assert!(!updater.approve(ID));
}

fn assert_installed(new: &AppRecord, old: &AppRecord, bytes: &[u8]) {
    assert_eq!(new.version.as_deref(), Some("2.0"));
    assert_eq!(std::fs::read(&new.path).unwrap(), bytes);
    assert_eq!(new.versions.len(), 1);
    assert_eq!(new.versions[0].version, old.version);
    assert!(new.versions[0].path.is_file());
    assert_eq!(new.settings, old.settings);
}

fn fixture(id: &str, version: &str) -> Fixture {
    Fixture::app(id, "Demo", version).update_info(SOURCE)
}

const CFG: UpdaterConfig = UpdaterConfig {
    concurrency: 1,
    delta: false,
    require_checksum: true,
    keep_versions: 2,
    policy: crate::config::UpdatePolicy::Automatic,
    skip_metered: true,
};

struct Harness {
    _root: tempfile::TempDir,
    paths: Paths,
    library: Arc<Mutex<Library>>,
}

impl Harness {
    fn new() -> Self {
        let this = Self::empty();
        this.install(ID, "1.0");
        this
    }

    fn empty() -> Self {
        let root = tempfile::tempdir().unwrap();
        let paths = Paths::under(root.path());
        let library = Arc::new(Mutex::new(Library::open(paths.clone()).unwrap()));
        Self {
            _root: root,
            paths,
            library,
        }
    }

    fn install(&self, id: &str, version: &str) {
        self.install_bytes(id, version, &fixture(id, version).bytes());
    }

    fn install_bytes(&self, id: &str, version: &str, bytes: &[u8]) {
        self.install_named(&format!("{id}-{version}.AppImage"), bytes);
    }

    fn install_named(&self, filename: &str, bytes: &[u8]) {
        let input = self.paths.home.join(filename);
        std::fs::write(&input, bytes).unwrap();
        let info = appimage::inspect(&input).unwrap();
        let settings = AppSettings {
            integration: Integration::NONE,
            ..Default::default()
        };
        self.library
            .lock()
            .unwrap()
            .install(
                &info,
                &InstallOptions {
                    settings: Some(settings),
                    ..Default::default()
                },
            )
            .unwrap();
    }

    fn app(&self) -> AppRecord {
        self.app_by_id(ID)
    }

    fn app_by_id(&self, id: &str) -> AppRecord {
        self.library.lock().unwrap().get(id).unwrap().clone()
    }

    fn updater(&self) -> (Updater, mpsc::UnboundedReceiver<UpdateEvent>) {
        self.updater_with_runtime(tokio::runtime::Handle::current())
    }

    fn updater_with_runtime(
        &self,
        runtime: tokio::runtime::Handle,
    ) -> (Updater, mpsc::UnboundedReceiver<UpdateEvent>) {
        self.updater_with_config(runtime, CFG)
    }

    fn updater_with_config(
        &self,
        runtime: tokio::runtime::Handle,
        cfg: UpdaterConfig,
    ) -> (Updater, mpsc::UnboundedReceiver<UpdateEvent>) {
        Updater::new(
            Client::new(None).unwrap(),
            self.library.clone(),
            cfg,
            runtime,
        )
    }

    fn assert_no_temps(&self) {
        if let Ok(mut transfers) = super::download::transfers_dir(&self.paths).read_dir() {
            assert!(transfers.next().is_none());
        }
    }
}

fn state(event: UpdateEvent) -> Option<JobState> {
    match event {
        UpdateEvent::State { state, .. } => Some(state),
        UpdateEvent::Progress { .. } | UpdateEvent::Downloaded { .. } => None,
    }
}

async fn terminal(events: &mut mpsc::UnboundedReceiver<UpdateEvent>) -> JobState {
    loop {
        let event = tokio::time::timeout(TIMEOUT, events.recv())
            .await
            .unwrap()
            .unwrap();
        if let Some(state @ (JobState::Installed | JobState::Failed(_) | JobState::Cancelled)) =
            state(event)
        {
            return state;
        }
    }
}

async fn states_until(
    events: &mut mpsc::UnboundedReceiver<UpdateEvent>,
    target: JobState,
) -> Vec<JobState> {
    let mut states = Vec::new();
    loop {
        let event = tokio::time::timeout(TIMEOUT, events.recv())
            .await
            .unwrap()
            .unwrap();
        if let Some(state) = state(event) {
            let found = state == target;
            assert!(
                found
                    || !matches!(
                        state,
                        JobState::Installed | JobState::Failed(_) | JobState::Cancelled
                    ),
                "stopped at {state:?}, wanted {target:?}"
            );
            states.push(state);
            if found {
                return states;
            }
        }
    }
}
