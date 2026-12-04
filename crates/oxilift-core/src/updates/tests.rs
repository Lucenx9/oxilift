use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{json, Value};
use sha1::Digest;
use tokio::sync::mpsc;

use super::client::same_version;
use super::source::glob;
use super::*;
use crate::appimage;
use crate::library::{AppRecord, AppSettings, InstallOptions, Integration, Library};
use crate::paths::Paths;
use crate::testing::Fixture;

mod delta;
mod server;
mod staged;

use server::{Reply, Server};

const ID: &str = "org.test.Demo";
const SOURCE: &str = "github|someone|demo|Demo-*.AppImage";
const RELEASES: &str = "/repos/someone/demo/releases";
const TIMEOUT: Duration = Duration::from_secs(8);

#[test]
fn source_round_trips() {
    for s in [
        SOURCE,
        "gh-releases-zsync|someone|demo|latest|*.AppImage.zsync",
        "gh-releases-zsync|someone|demo|latest-pre|*.AppImage.zsync",
        "gh-releases-zsync|someone|demo|release/v1.2|*.AppImage.zsync",
        "gh-releases-direct|someone|demo|latest|*.AppImage",
        "gh-releases-direct|someone|demo|release/v1.2|*.AppImage",
        "zsync|https://example.test/download.zsync?edition=main",
    ] {
        let source = Source::parse(s).unwrap();
        assert_eq!(source.to_string(), s);
        assert_eq!(Source::parse(&source.to_string()).unwrap(), source);
    }
    for s in [
        "",
        "other|test",
        "zsync|file:///tmp/x",
        "zsync|http://example.test/download.zsync",
        "zsync|not-a-url",
        "zsync|https://x|extra",
        "github|a|b",
        "github||b|a",
        "github|a|../b|a",
        "github|a|b|",
        "gh-releases-zsync|a|b||*.zsync",
    ] {
        assert!(
            matches!(Source::parse(s), Err(UpdateError::InvalidSource(_))),
            "{s}"
        );
    }
}

#[test]
fn classify_prefers_override_and_self_updater() {
    let h = Harness::new();
    let mut app = h.app();
    assert_eq!(
        classify(&app),
        Support::Supported(Source::parse(SOURCE).unwrap())
    );
    app.settings.update_source =
        Some("gh-releases-direct|someone|demo|latest-pre|*.AppImage".into());
    assert_eq!(
        classify(&app),
        Support::Supported(Source::parse(app.update_source().unwrap()).unwrap())
    );
    app.settings.update_source = Some("invalid".into());
    assert_eq!(classify(&app), Support::Unknown);
    app.self_updating = true;
    assert_eq!(classify(&app), Support::Unavailable);
    app.self_updating = false;
    app.settings.update_source = None;
    app.update_info = None;
    assert_eq!(classify(&app), Support::Unknown);
}

#[test]
fn globs_match_complete_asset_names() {
    for (pattern, name, matches) in [
        ("Demo-*.AppImage", "Demo-2.AppImage", true),
        ("D?m*e", "Démo-2.AppImage", true),
        ("a*b*?d", "abd", false),
        ("a*b*?d", "aabbcd", true),
        ("a**b", "ab", true),
        ("a*b", "a", false),
        ("*", "", true),
        ("ab", "zab", false),
        ("foo", "foobar", false),
        ("?", "", false),
    ] {
        assert_eq!(glob(pattern, name), matches, "{pattern} against {name}");
    }
}

#[test]
fn versions_compare_numeric_segments_and_keep_prereleases_distinct() {
    for (a, b) in [
        ("v01.002.0", "1.2"),
        ("v1.2.0-rc.3", "V1.02-rc.3"),
        ("2025.10", "2025.10.0.0"),
        ("nightly", "nightly"),
    ] {
        assert!(same_version(a, b), "{a} vs {b}");
    }
    for (a, b) in [
        ("1.2", "1.20"),
        ("2.0-rc", "2.0"),
        ("1.2.1", "1.2"),
        ("1.2-a", "1.2-b"),
    ] {
        assert!(!same_version(a, b), "{a} vs {b}");
    }
}

#[tokio::test]
async fn latest_release_prefers_digest_and_uses_digest_if_current_version_unknown() {
    let h = Harness::new();
    let server = Server::start().await;
    let mut app = h.app();
    let hash = "ab".repeat(32);
    let primary = server.asset("Demo-2.AppImage", Some(&hash.to_uppercase()));
    server.json(
        &format!("{RELEASES}/latest"),
        release(
            "v2.0",
            &[primary, server.asset("Demo-2.AppImage.sha256", None)],
        ),
    );
    let client = server.client();
    let update = available(client.check(&app).await.unwrap());
    assert_eq!(update.current_version.as_deref(), Some("1.0"));
    assert_eq!(update.new_version.as_deref(), Some("2.0"));
    assert_eq!(update.size, Some(123));
    assert_eq!(update.source_label, "GitHub · someone/demo");
    assert_eq!(update.checksum, Some(Checksum::Sha256(hash.clone())));
    assert_eq!(server.requests(), [format!("{RELEASES}/latest")]);
    app.version = None;
    app.sha256 = hash;
    assert_eq!(client.check(&app).await.unwrap(), CheckOutcome::UpToDate);
    app.version = Some("v02.0.0".into());
    assert_eq!(client.check(&app).await.unwrap(), CheckOutcome::UpToDate);
}

#[tokio::test]
async fn prerelease_skips_drafts_and_reads_only_matching_sha256sums_entry() {
    let h = Harness::new();
    let server = Server::start().await;
    let mut app = h.app();
    app.settings.update_source =
        Some("gh-releases-zsync|someone|demo|latest-pre|Demo-?.AppImage.zsync".into());
    let name = "Demo-2.AppImage";
    let next = release(
        "v2.0-rc.1",
        &[
            server.asset(name, None),
            server.asset("Demo-2.AppImage.zsync", None),
            server.asset("SHA256SUMS.txt", None),
        ],
    );
    server.json(
        RELEASES,
        json!([{"draft":true,"tag_name":"v3","assets":[]}, next]),
    );
    let hash = "af".repeat(32);
    server.body(
        "/assets/SHA256SUMS.txt",
        format!(
            "{}  other.File\n{} *./{name}\n",
            "ff".repeat(32),
            hash.to_uppercase()
        ),
    );
    let update = available(server.client().check(&app).await.unwrap());
    assert_eq!(update.new_version.as_deref(), Some("2.0-rc.1"));
    assert_eq!(update.checksum, Some(Checksum::Sha256(hash)));
    assert_eq!(update.url, format!("{}/assets/{name}", server.base));
    assert_eq!(
        update.zsync_url,
        Some(format!("{}/assets/{name}.zsync", server.base))
    );
}

#[tokio::test]
async fn named_release_encodes_tag_and_falls_back_to_zsync_sha1() {
    let h = Harness::new();
    let server = Server::start().await;
    let mut app = h.app();
    app.settings.update_source = Some("gh-releases-zsync|someone|demo|legacy/v2|*.zsync".into());
    server.json(
        &format!("{RELEASES}/tags/legacy%2Fv2"),
        release(
            "v2.0",
            &[
                server.asset("Demo-2.AppImage", None),
                server.asset("Demo-2.AppImage.zsync", None),
            ],
        ),
    );
    let hash = "ab".repeat(20);
    server.body(
        "/assets/Demo-2.AppImage.zsync",
        format!("zsync: 0.6.2\r\nSHA-1: {}\r\n\r\n", hash.to_uppercase()),
    );
    let update = available(server.client().check(&app).await.unwrap());
    assert_eq!(update.checksum, Some(Checksum::Sha1(hash)));
}

#[tokio::test]
async fn direct_release_selects_installed_architecture_for_named_tag() {
    let h = Harness::new();
    let server = Server::start().await;
    let mut app = h.app();
    app.settings.update_source =
        Some("gh-releases-direct|someone|demo|release/v2|*.AppImage".into());
    server.json(
        &format!("{RELEASES}/tags/release%2Fv2"),
        release(
            "v2",
            &[
                server.asset("Demo-aarch64.AppImage", None),
                server.asset("Demo-x86_64.AppImage", None),
            ],
        ),
    );
    let update = available(server.client().check(&app).await.unwrap());
    assert!(update.url.ends_with("/Demo-x86_64.AppImage"));
}

#[tokio::test]
async fn published_digest_takes_precedence_over_release_version() {
    let app = Harness::new();
    let server = Server::start().await;
    let app = app.app();
    let latest = format!("{RELEASES}/latest");
    let name = "Demo-2.AppImage";
    server.json(
        &latest,
        release("v2", &[server.asset(name, Some(&app.sha256))]),
    );
    let client = server.client();
    assert_eq!(client.check(&app).await.unwrap(), CheckOutcome::UpToDate);
    server.json(
        &latest,
        release("v1.0", &[server.asset(name, Some(&"ab".repeat(32)))]),
    );
    assert!(matches!(
        client.check(&app).await.unwrap(),
        CheckOutcome::Available(_)
    ));
}

#[tokio::test]
async fn refuses_redirect_to_an_http_url_with_credentials() {
    let h = Harness::new();
    let server = Server::start().await;
    let mut app = h.app();
    let start = "/redirect.zsync";
    let target = server.base.replacen("://", "://user:password@", 1);
    server.reply(start, Reply::redirect(format!("{target}/target.zsync")));
    app.settings.update_source = Some(format!("zsync|{}{start}", server.base));
    assert!(matches!(
        server.client().check(&app).await,
        Err(UpdateError::Http(_))
    ));
    assert_eq!(server.requests(), [start]);
}

#[tokio::test]
async fn rejects_oversized_chunked_github_json() {
    let h = Harness::new();
    let server = Server::start().await;
    let mut body = vec![b' '; 8 * 1024 * 1024];
    body.extend_from_slice(br#"{"tag_name":"v1.0","assets":[]}"#);
    server.reply(&format!("{RELEASES}/latest"), Reply::chunked(body));
    assert!(matches!(
        server.client().check(&h.app()).await,
        Err(UpdateError::GithubResponseTooLarge { .. })
    ));
}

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
        h.paths.clone(),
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
async fn direct_zsync_resolves_relative_urls_and_compares_local_sha1() {
    let h = Harness::new();
    let server = Server::start().await;
    let mut app = h.app();
    app.settings.update_source = Some(format!("zsync|{}/downloads/update.zsync", server.base));
    let control = |hash| {
        format!("zsync: 0.6.2\nFilename: Demo.AppImage\nLength: {}\nURL: Demo.AppImage\nSHA-1: {hash}\n\n", app.size)
    };
    let hash = hex::encode(sha1::Sha1::digest(std::fs::read(&app.path).unwrap()));
    server.body("/downloads/update.zsync", control(hash));
    let client = server.client();
    assert_eq!(client.check(&app).await.unwrap(), CheckOutcome::UpToDate);
    server.body("/downloads/update.zsync", control("ab".repeat(20)));
    let update = available(client.check(&app).await.unwrap());
    assert_eq!(
        update.url,
        format!("{}/downloads/Demo.AppImage", server.base)
    );
    assert_eq!(update.size, Some(app.size));
    assert_eq!(update.source_label, "zsync · 127.0.0.1");
}

#[tokio::test]
async fn suggests_first_repo_with_a_host_appimage() {
    let server = Server::start().await;
    let host = match appimage::Arch::host() {
        appimage::Arch::X86_64 => "x86_64",
        appimage::Arch::Aarch64 => "aarch64",
        appimage::Arch::Armhf => "armhf",
        appimage::Arch::I686 => "i686",
        appimage::Arch::Other(_) => return,
    };
    let other = if host == "aarch64" {
        "x86_64"
    } else {
        "aarch64"
    };
    server.json(
        "/search/repositories?q=Demo+Tool+in%3Aname&per_page=10",
        json!({
            "items": [{"full_name": "a/empty"}, {"full_name":"a/foreign"}, {"full_name":"b/demo"}]
        }),
    );
    server.json(
        "/repos/a/foreign/releases/latest",
        release(
            "v1",
            &[server.asset(&format!("Demo-{other}.AppImage"), None)],
        ),
    );
    server.json(
        "/repos/b/demo/releases/latest",
        release(
            "v1",
            &[server.asset(&format!("Demo-{host}.AppImage"), None)],
        ),
    );
    assert_eq!(
        server.client().suggest_github("Demo Tool").await.unwrap(),
        Some(("b".into(), "demo".into()))
    );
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
    assert_eq!(history.len(), 1);
    let entry = &history[0];
    assert!(entry.ok && !entry.delta);
    assert_eq!(entry.bytes_downloaded, bytes.len() as u64);
    assert_eq!(entry.from.as_deref(), Some("1.0"));
    assert_eq!(entry.to.as_deref(), Some("2.0"));
    assert_eq!(entry.name, old.name);
    let (reopened, _) = h.updater();
    assert_eq!(reopened.history(), history);
    h.assert_no_temps();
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

fn available(outcome: CheckOutcome) -> Available {
    match outcome {
        CheckOutcome::Available(update) => update,
        other => panic!("expected an available update, got {other:?}"),
    }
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
        let input = self.paths.home.join(format!("{id}-{version}.AppImage"));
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
            self.paths.clone(),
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

fn release(tag: &str, assets: &[Value]) -> Value {
    json!({ "tag_name": tag, "assets": assets })
}
