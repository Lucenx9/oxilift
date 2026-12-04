use std::collections::HashMap;
use std::os::unix::fs::PermissionsExt;
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, Semaphore};

use super::client::same_version;
use super::source::glob;
use super::*;
use crate::appimage;
use crate::library::{AppRecord, AppSettings, InstallOptions, Integration, Library};
use crate::paths::Paths;
use crate::testing::Fixture;

mod delta;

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
    server.shared.routes.lock().unwrap().insert(
        start.into(),
        Reply {
            redirect: Some(format!("{target}/target.zsync")),
            ..Reply::default()
        },
    );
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
    server.shared.routes.lock().unwrap().insert(
        format!("{RELEASES}/latest"),
        Reply {
            body,
            chunked: true,
            ..Reply::default()
        },
    );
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
async fn stages_running_app_until_forced_check_after_it_exits() {
    staged_update(true).await;
}

#[tokio::test]
async fn polls_staged_app_after_it_exits() {
    staged_update(false).await;
}

#[test]
fn updater_can_be_constructed_outside_its_runtime() {
    let h = Harness::new();
    let runtime = tokio::runtime::Builder::new_multi_thread().build().unwrap();
    let (updater, _) = h.updater_with_runtime(runtime.handle().clone());
    assert!(updater.history().is_empty());
}

#[tokio::test]
async fn restart_recovers_staged_update_and_cleans_abandoned_transfers() {
    restart_staged(false, crate::config::UpdatePolicy::Automatic).await;
}

#[tokio::test]
async fn restart_rejects_tampered_staged_update() {
    restart_staged(true, crate::config::UpdatePolicy::Automatic).await;
}

#[tokio::test]
async fn restart_remembers_approval_while_waiting_for_the_app_to_exit() {
    restart_staged(false, crate::config::UpdatePolicy::DownloadAndAsk).await;
}

async fn restart_staged(tamper: bool, policy: crate::config::UpdatePolicy) {
    let h = Harness::new();
    let server = Server::start().await;
    let old = h.app();
    let mut process = running_app(&old);
    let bytes = fixture(ID, "2.0").bytes();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .worker_threads(1)
        .build()
        .unwrap();
    let cfg = UpdaterConfig { policy, ..CFG };
    let (updater, mut events) = h.updater_with_config(runtime.handle().clone(), cfg);
    updater.enqueue(server.update(&old, &bytes));
    if policy == crate::config::UpdatePolicy::DownloadAndAsk {
        states_until(&mut events, JobState::AwaitingApproval).await;
        assert!(updater.approve(ID));
    }
    states_until(&mut events, JobState::Staged).await;
    drop(updater);
    tokio::task::spawn_blocking(move || drop(runtime))
        .await
        .unwrap();
    let staged = only_entry(&h.paths.staging_dir(), "update-");
    if tamper {
        std::fs::write(staged.join(format!("{ID}.AppImage")), b"changed").unwrap();
    }
    let partial = super::download::transfers_dir(&h.paths).join(".oxilift-update-0-dead");
    std::fs::create_dir_all(&partial).unwrap();
    std::fs::write(partial.join("partial"), b"unfinished").unwrap();
    let (updater, mut events) = h.updater_with_config(tokio::runtime::Handle::current(), cfg);
    process.kill().unwrap();
    process.wait().unwrap();
    updater.apply_staged();
    let outcome = terminal(&mut events).await;
    if tamper {
        assert!(
            matches!(outcome, JobState::Failed(message) if message.detail.starts_with("checksum mismatch:"))
        );
        assert_eq!(h.app(), old);
    } else {
        assert_eq!(outcome, JobState::Installed);
        assert_eq!(std::fs::read(&h.app().path).unwrap(), bytes);
    }
    assert_eq!(server.requests().len(), 1);
    assert!(!partial.exists());
    assert!(!staged.exists());
}

#[tokio::test]
async fn refuses_changed_staged_bytes_and_uses_private_directories() {
    let h = Harness::new();
    let server = Server::start().await;
    let old = h.app();
    let mut process = running_app(&old);
    let update = server.update(&h.app(), &fixture(ID, "2.0").bytes());
    let gate = server.block(ID);
    let (updater, mut events) = h.updater();
    updater.enqueue(update);
    server.wait_requests(1).await;
    let temp = only_entry(
        &super::download::transfers_dir(&h.paths),
        ".oxilift-update-",
    );
    let temp_mode = temp.metadata().unwrap().permissions().mode() & 0o777;
    gate.add_permits(1);
    states_until(&mut events, JobState::Staged).await;
    let staged = only_entry(&h.paths.staging_dir(), "update-");
    let staged_mode = staged.metadata().unwrap().permissions().mode() & 0o777;
    std::fs::write(
        staged.join(format!("{ID}.AppImage")),
        fixture(ID, "3.0").bytes(),
    )
    .unwrap();
    process.kill().unwrap();
    process.wait().unwrap();
    updater.apply_staged();
    assert!(
        matches!(terminal(&mut events).await, JobState::Failed(message) if message.detail.starts_with("checksum mismatch:"))
    );
    assert_eq!(temp_mode, 0o700);
    assert_eq!(staged_mode, 0o700);
    assert_eq!(h.app(), old);
}

#[tokio::test]
async fn rejects_discovery_after_source_or_installed_bytes_change() {
    for changed in ["source", "record", "file", "self updater"] {
        let h = Harness::new();
        let server = Server::start().await;
        let old = h.app();
        let update = server.update(&h.app(), &fixture(ID, "2.0").bytes());
        match changed {
            "source" => h
                .library
                .lock()
                .unwrap()
                .update_settings(ID, |settings| {
                    settings.update_source = Some("github|other|demo|*.AppImage".into());
                })
                .unwrap(),
            "record" => h.install(ID, "3.0"),
            "file" => std::fs::write(&old.path, fixture(ID, "3.0").bytes()).unwrap(),
            "self updater" => h.install_bytes(
                ID,
                "3.0",
                &fixture(ID, "3.0")
                    .file("resources/app-update.yml", b"")
                    .bytes(),
            ),
            _ => unreachable!(),
        }
        let current = h.app();
        let (updater, mut events) = h.updater();
        updater.enqueue(update);
        assert!(
            matches!(
                terminal(&mut events).await,
                JobState::Failed(message) if message.detail.contains("changed while the update was pending")
                    || message.detail == "this app updates itself"
            ),
            "{changed}"
        );
        assert_eq!(h.app(), current);
    }
}

#[tokio::test]
async fn refuses_staged_update_after_effective_source_changes() {
    let h = Harness::new();
    let old = h.app();
    let server = Server::start().await;
    let mut process = running_app(&old);
    let (updater, mut events) = h.updater();
    updater.enqueue(server.update(&old, &fixture(ID, "2.0").bytes()));
    states_until(&mut events, JobState::Staged).await;
    h.library
        .lock()
        .unwrap()
        .update_settings(ID, |settings| {
            settings.update_source = Some("github|other|demo|*.AppImage".into());
        })
        .unwrap();
    process.kill().unwrap();
    process.wait().unwrap();
    updater.apply_staged();
    assert!(
        matches!(terminal(&mut events).await, JobState::Failed(message) if message.detail.starts_with("effective update source"))
    );
    assert_eq!(h.app().sha256, old.sha256);
}

#[tokio::test]
async fn managed_replacement_retains_previous_file_at_zero_keep_limit() {
    let h = Harness::new();
    let server = Server::start().await;
    let old = h.app();
    let (updater, mut events) = h.updater();
    updater.set_config(UpdaterConfig {
        keep_versions: 0,
        ..CFG
    });
    updater.enqueue(server.update(&h.app(), &fixture(ID, "2.0").bytes()));
    assert_eq!(terminal(&mut events).await, JobState::Installed);
    assert_eq!(h.app().versions[0].path, old.path);
    assert_eq!(appimage::sha256_file(&old.path).unwrap(), old.sha256);
}

#[tokio::test]
async fn rejects_a_download_with_the_wrong_elf_architecture() {
    let h = Harness::new();
    let old = h.app();
    let server = Server::start().await;
    let bytes = fixture(ID, "2.0")
        .machine(goblin::elf::header::EM_AARCH64)
        .bytes();
    let (updater, mut events) = h.updater();
    updater.enqueue(server.update(&h.app(), &bytes));
    assert!(
        matches!(terminal(&mut events).await, JobState::Failed(message) if message.detail.contains("architecture"))
    );
    assert_eq!(h.app(), old);
}

#[tokio::test]
async fn live_sha256_policy_rejects_staged_sha1_only() {
    let h = Harness::new();
    let server = Server::start().await;
    let old = h.app();
    let mut process = running_app(&old);
    let bytes = fixture(ID, "2.0").bytes();
    let mut update = server.update(&h.app(), &bytes);
    update.checksum = Some(Checksum::Sha1(hex::encode(sha1::Sha1::digest(&bytes))));
    let (updater, mut events) = h.updater();
    updater.set_config(UpdaterConfig {
        require_checksum: false,
        ..CFG
    });
    updater.enqueue(update.clone());
    states_until(&mut events, JobState::Staged).await;
    updater.set_config(CFG);
    process.kill().unwrap();
    process.wait().unwrap();
    updater.apply_staged();
    assert_eq!(
        terminal(&mut events).await,
        JobState::Failed(UpdateFailure {
            reason: FailureReason::NoChecksum,
            detail: "no published SHA-256 checksum".into()
        })
    );
    updater.enqueue(update);
    assert_eq!(
        terminal(&mut events).await,
        JobState::Failed(UpdateFailure {
            reason: FailureReason::NoChecksum,
            detail: "no published SHA-256 checksum".into()
        })
    );
    assert_eq!(h.app(), old);
}

fn only_entry(dir: &std::path::Path, prefix: &str) -> std::path::PathBuf {
    let mut entries = dir
        .read_dir()
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| {
            path.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with(prefix)
        });
    let path = entries.next().unwrap();
    assert!(entries.next().is_none());
    path
}

fn running_app(app: &AppRecord) -> std::process::Child {
    let process = Command::new("/bin/sleep")
        .arg("30")
        .env("APPIMAGE", &app.path)
        .spawn()
        .unwrap();
    assert!(crate::launcher::is_running(&app.path));
    process
}

async fn staged_update(force_check: bool) {
    let h = Harness::new();
    let server = Server::start().await;
    let old = h.app();
    let installed_bytes = std::fs::read(&old.path).unwrap();
    let mut process = running_app(&old);
    let bytes = fixture(ID, "2.0").bytes();
    let (updater, mut events) = h.updater();
    updater.enqueue(server.update(&h.app(), &bytes));
    states_until(&mut events, JobState::Staged).await;
    assert_eq!(h.app(), old);
    assert_eq!(std::fs::read(&old.path).unwrap(), installed_bytes);
    assert_eq!(h.paths.staging_dir().read_dir().unwrap().count(), 1);
    assert!(updater.history().is_empty());
    process.kill().unwrap();
    process.wait().unwrap();
    if force_check {
        updater.apply_staged();
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(2), terminal(&mut events))
                .await
                .unwrap(),
            JobState::Installed
        );
    } else {
        assert_eq!(terminal(&mut events).await, JobState::Installed);
    }
    assert_installed(&h.app(), &old, &bytes);
    assert_eq!(h.paths.staging_dir().read_dir().unwrap().count(), 0);
    h.assert_no_temps();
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

struct Server {
    base: String,
    shared: Arc<ServerState>,
}

#[derive(Default)]
struct ServerState {
    routes: Mutex<HashMap<String, Reply>>,
    requests: Mutex<Vec<Request>>,
    arrived: tokio::sync::Notify,
}

#[derive(Clone)]
struct Request {
    path: String,
    range: Option<String>,
}

#[derive(Clone, Default)]
struct Reply {
    body: Vec<u8>,
    gate: Option<Arc<Semaphore>>,
    corrupt_range: bool,
    redirect: Option<String>,
    chunked: bool,
}

impl Server {
    async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let shared = Arc::new(ServerState::default());
        let state = shared.clone();
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                tokio::spawn(state.clone().respond(stream));
            }
        });
        Self { base, shared }
    }

    fn body(&self, path: &str, body: impl Into<Vec<u8>>) {
        self.shared.routes.lock().unwrap().insert(
            path.into(),
            Reply {
                body: body.into(),
                ..Reply::default()
            },
        );
    }

    fn json(&self, path: &str, body: Value) {
        self.body(path, serde_json::to_vec(&body).unwrap());
    }

    fn client(&self) -> Client {
        Client::new(None).unwrap().with_api_base(&self.base)
    }

    fn asset(&self, name: &str, digest: Option<&str>) -> Value {
        json!({
            "name": name, "browser_download_url": format!("{}/assets/{name}", self.base),
            "size": 123, "digest": digest.map(|digest| format!("sha256:{digest}")),
        })
    }

    fn update(&self, app: &AppRecord, bytes: &[u8]) -> Available {
        let id = &app.id;
        let path = format!("/{id}.AppImage");
        self.body(&path, bytes);
        Available {
            app_id: id.clone(),
            current_version: app.version.clone(),
            new_version: Some("2.0".into()),
            url: format!("{}{path}", self.base),
            size: Some(bytes.len() as u64),
            checksum: Some(Checksum::Sha256(hex::encode(Sha256::digest(bytes)))),
            zsync_url: None,
            source_label: "test · localhost".into(),
            installed: Box::new(super::client::InstalledIdentity::from_record(app)),
        }
    }

    fn block(&self, id: &str) -> Arc<Semaphore> {
        let gate = Arc::new(Semaphore::new(0));
        self.shared
            .routes
            .lock()
            .unwrap()
            .get_mut(&format!("/{id}.AppImage"))
            .unwrap()
            .gate = Some(gate.clone());
        gate
    }

    fn requests(&self) -> Vec<String> {
        self.shared
            .requests
            .lock()
            .unwrap()
            .iter()
            .map(|record| record.path.clone())
            .collect()
    }

    fn ranges(&self) -> Vec<String> {
        self.shared
            .requests
            .lock()
            .unwrap()
            .iter()
            .filter_map(|record| record.range.clone())
            .collect()
    }

    fn corrupt_range(&self, id: &str) {
        self.shared
            .routes
            .lock()
            .unwrap()
            .get_mut(&format!("/{id}.AppImage"))
            .unwrap()
            .corrupt_range = true;
    }

    async fn wait_requests(&self, total: usize) {
        tokio::time::timeout(TIMEOUT, self.await_requests(total))
            .await
            .unwrap();
    }

    async fn assert_no_more_requests(&self, total: usize) {
        assert!(
            tokio::time::timeout(Duration::from_millis(150), self.await_requests(total))
                .await
                .is_err()
        );
    }

    async fn await_requests(&self, total: usize) {
        loop {
            let arrival = self.shared.arrived.notified();
            if self.shared.requests.lock().unwrap().len() >= total {
                return;
            }
            arrival.await;
        }
    }
}

impl ServerState {
    async fn respond(self: Arc<Self>, stream: TcpStream) -> std::io::Result<()> {
        let mut stream = BufReader::new(stream);
        let Some(request) = read_request(&mut stream).await? else {
            return Ok(());
        };
        let reply = self.routes.lock().unwrap().get(&request.path).cloned();
        let range = request.range.clone();
        self.requests.lock().unwrap().push(request);
        self.arrived.notify_waiters();

        let (status, reply) = reply.map_or(("404 Not Found", Reply::default()), |reply| {
            ("200 OK", reply)
        });
        write_reply(stream.get_mut(), status, reply, range).await
    }
}

async fn read_request(stream: &mut BufReader<TcpStream>) -> std::io::Result<Option<Request>> {
    let mut line = String::new();
    if stream.read_line(&mut line).await? == 0 {
        return Ok(None);
    }
    let mut request = line.split_whitespace();
    assert_eq!(request.next(), Some("GET"));
    let path = request.next().unwrap().to_owned();
    let mut range = None;
    loop {
        line.clear();
        if stream.read_line(&mut line).await? == 0 || line == "\r\n" {
            break;
        }
        if let Some((name, value)) = line.split_once(':') {
            if name.eq_ignore_ascii_case("range") {
                range = Some(value.trim().to_owned());
            }
        }
    }
    Ok(Some(Request { path, range }))
}

async fn write_reply(
    stream: &mut TcpStream,
    mut status: &str,
    mut reply: Reply,
    range: Option<String>,
) -> std::io::Result<()> {
    if let Some(url) = reply.redirect {
        return stream
            .write_all(format!("HTTP/1.1 302 Found\r\nLocation: {url}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").as_bytes())
            .await;
    }
    if reply.chunked {
        stream
            .write_all(
                b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n",
            )
            .await?;
        for chunk in reply.body.chunks(64 * 1024) {
            stream
                .write_all(format!("{:x}\r\n", chunk.len()).as_bytes())
                .await?;
            stream.write_all(chunk).await?;
            stream.write_all(b"\r\n").await?;
        }
        return stream.write_all(b"0\r\n\r\n").await;
    }
    let mut content_range = String::new();
    if let Some(range) = range {
        let (start, end) = range
            .strip_prefix("bytes=")
            .unwrap()
            .split_once('-')
            .unwrap();
        let (start, end) = (
            start.parse::<usize>().unwrap(),
            end.parse::<usize>().unwrap(),
        );
        content_range = format!(
            "Content-Range: bytes {start}-{end}/{}\r\n",
            reply.body.len()
        );
        reply.body = reply.body[start..=end].to_vec();
        if reply.corrupt_range {
            reply.body[0] ^= 0xff;
        }
        status = "206 Partial Content";
    }
    let headers = format!(
        "HTTP/1.1 {status}\r\nContent-Length: {}\r\n{content_range}Connection: close\r\n\r\n",
        reply.body.len()
    );
    stream.write_all(headers.as_bytes()).await?;
    if let Some(gate) = reply.gate {
        let first = reply.body.len().min(128);
        stream.write_all(&reply.body[..first]).await?;
        gate.acquire().await.unwrap().forget();
        stream.write_all(&reply.body[first..]).await?;
    } else {
        stream.write_all(&reply.body).await?;
    }
    stream.shutdown().await
}

fn release(tag: &str, assets: &[Value]) -> Value {
    json!({ "tag_name": tag, "assets": assets })
}
