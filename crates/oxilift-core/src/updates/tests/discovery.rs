use serde_json::{json, Value};
use sha1::Digest;

use super::super::{
    client::{comparable_versions, same_version},
    source::glob,
};
use super::server::Reply;
use super::*;

const RELEASES: &str = "/repos/someone/demo/releases";

#[tokio::test]
async fn release_notes_use_the_requested_tag() {
    let server = Server::start().await;
    server.json(
        &format!("{RELEASES}/tags/v2.0.0"),
        json!({"tag_name": "v2.0.0", "assets": [], "body": "* A new feature"}),
    );
    server.json(
        &format!("{RELEASES}/tags/v2.1.0"),
        json!({"tag_name": "v2.1.0", "assets": [], "body": null}),
    );
    let client = server.client();
    assert_eq!(
        client
            .release_notes("someone", "demo", "v2.0.0".into())
            .await
            .unwrap()
            .as_deref(),
        Some("* A new feature"),
    );
    assert_eq!(
        client
            .release_notes("someone", "demo", "v2.1.0".into())
            .await
            .unwrap(),
        None
    );
}

#[test]
fn source_round_trips() {
    for s in [
        SOURCE,
        "gh-releases-zsync|someone|demo|latest|*.AppImage.zsync",
        "gh-releases-zsync|someone|demo|latest-pre|*.AppImage.zsync",
        "gh-releases-zsync|someone|demo|latest-all|*.AppImage.zsync",
        "gh-releases-zsync|someone|demo|release/v1.2|*.AppImage.zsync",
        "gh-releases-direct|someone|demo|latest|*.AppImage",
        "gh-releases-direct|someone|demo|release/v1.2|*.AppImage",
        "github-asset|someone|demo|Demo-{version}.AppImage",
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
        "github-asset|a|b|Demo-*.AppImage",
        "github-asset|a|b|Demo-{version}-{version}.AppImage",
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
        assert!(
            comparable_versions(&Some(a.into()), &Some(b.into())),
            "{a} vs {b}"
        );
    }
    for (a, b) in [
        (Some("e99485e"), Some("1.1.0")),
        (Some("7a9f12c"), Some("1.1.0")),
        (Some("1234567"), Some("1.1.0")),
        (Some("2026-04-01"), Some("1.1.0")),
        (Some("nightly"), Some("1.1.0")),
        (None, Some("1.1.0")),
        (Some("1.1.0"), None),
    ] {
        assert!(
            !comparable_versions(&a.map(str::to_owned), &b.map(str::to_owned)),
            "{a:?} vs {b:?}"
        );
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
async fn a_missing_installed_image_is_not_up_to_date() {
    let h = Harness::new();
    let app = h.app();
    let server = Server::start().await;
    let latest = format!("{RELEASES}/latest");
    server.json(
        &latest,
        release(
            "v1.0",
            &[server.asset("Demo-1.AppImage", Some(&app.sha256))],
        ),
    );
    std::fs::remove_file(&app.path).unwrap();
    let result = server.client().check(&app).await;

    assert!(
        matches!(result, Err(UpdateError::MissingImage { .. })),
        "{result:?}"
    );
    assert!(server.requests().is_empty());
}

#[tokio::test]
async fn prerelease_skips_drafts_and_reads_only_matching_sha256sums_entry() {
    let h = Harness::new();
    let server = Server::start().await;
    let mut app = h.app();
    app.settings.update_source =
        Some("gh-releases-zsync|someone|demo|latest-pre|Demo-?.AppImage.zsync".into());
    let name = "Demo-2.AppImage";
    let mut next = release(
        "v2.0-rc.1",
        &[
            server.asset(name, None),
            server.asset("Demo-2.AppImage.zsync", None),
            server.asset("SHA256SUMS.txt", None),
        ],
    );
    next["prerelease"] = json!(true);
    server.json(
        RELEASES,
        json!([{"draft":true,"prerelease":true,"tag_name":"v3","assets":[]}, next]),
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
async fn release_channels_choose_between_stable_and_prerelease() {
    let h = Harness::new();
    let server = Server::start().await;
    let published = |tag: &str, prerelease: bool| {
        let mut release = release(
            tag,
            &[
                server.asset("Demo.AppImage", Some(&"ab".repeat(32))),
                server.asset("Demo.AppImage.zsync", None),
            ],
        );
        release["prerelease"] = json!(prerelease);
        release
    };
    let stable = published("v3.0", false);
    let beta = published("v3.0-beta.1", true);
    let mut draft = published("v4.0", false);
    draft["draft"] = json!(true);
    for (channel, releases, expected) in [
        ("latest-pre", json!([stable, beta]), Some("3.0-beta.1")),
        ("latest-pre", json!([stable]), None),
        ("latest-all", json!([draft, stable, beta]), Some("3.0")),
        ("latest-all", json!([beta, stable]), Some("3.0-beta.1")),
        ("latest-all", json!([draft]), None),
    ] {
        server.json(RELEASES, releases);
        let mut app = h.app();
        app.settings.update_source = Some(format!(
            "gh-releases-zsync|someone|demo|{channel}|*.AppImage.zsync"
        ));
        let result = server.client().check(&app).await;
        if let Some(version) = expected {
            let update = available(result.unwrap());
            assert_eq!(update.new_version.as_deref(), Some(version), "{channel}");
        } else {
            assert!(
                matches!(result, Err(UpdateError::NoRelease(repo)) if repo == "someone/demo"),
                "{channel}"
            );
        }
    }
}

#[tokio::test]
async fn github_uses_a_bare_hash_from_the_appimages_sha256sum_sidecar() {
    let h = Harness::new();
    let server = Server::start().await;
    server.json(
        &format!("{RELEASES}/latest"),
        release(
            "v2.0",
            &[
                server.asset("Demo-2.AppImage", None),
                server.asset("Other.AppImage.sha256sum", None),
                server.asset("Demo-2.AppImage.sha256sum", None),
            ],
        ),
    );
    let hash = "ab".repeat(32);
    server.body("/assets/Other.AppImage.sha256sum", "cd".repeat(32));
    server.body("/assets/Demo-2.AppImage.sha256sum", format!("{hash}\n"));

    let update = available(server.client().check(&h.app()).await.unwrap());
    assert_eq!(update.checksum, Some(Checksum::Sha256(hash)));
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
async fn obsidian_selects_the_x86_64_appimage_with_a_generic_pattern() {
    let h = Harness::new();
    let server = Server::start().await;
    let mut app = h.app();
    app.arch = appimage::Arch::X86_64;
    app.settings.update_source = Some("github|obsidianmd|obsidian-releases|*.AppImage".into());
    const ARM: &str = "Obsidian-1.15.1-arm64.AppImage";
    const X86: &str = "Obsidian-1.15.1.AppImage";
    const X86_SHA256: &str = "515ff49bb263d08841069adc46002dae94562e5041fb7762b3a1dcb7be10a51a";
    const LATEST: &str = "/repos/obsidianmd/obsidian-releases/releases/latest";
    // https://github.com/obsidianmd/obsidian-releases/releases/tag/v1.15.1
    server.json(
        LATEST,
        release(
            "v1.15.1",
            &[
                server.asset(
                    ARM,
                    Some("2a0c0cae8329c708035c8aff905ba6bdec4153be300657cccb5a94ff0bbba898"),
                ),
                server.asset(X86, Some(X86_SHA256)),
            ],
        ),
    );
    let client = server.client();
    let update = available(client.check(&app).await.unwrap());
    assert_eq!(update.filename.as_deref(), Some(X86));

    app.version = Some("1.15.1".into());
    app.sha256 = X86_SHA256.into();
    assert_eq!(client.check(&app).await.unwrap(), CheckOutcome::UpToDate);
    assert_eq!(server.requests(), [LATEST, LATEST]);

    app.arch = appimage::Arch::Aarch64;
    let mut update = available(client.check(&app).await.unwrap());
    assert_eq!(update.filename.as_deref(), Some(ARM));
    app.arch = appimage::Arch::X86_64;
    assert!(!update.still_applies(&app));
    update.filename = None;
    assert!(!update.still_applies(&app));
}

#[tokio::test]
async fn github_zsync_refuses_a_release_with_only_foreign_appimages() {
    let h = Harness::new();
    let server = Server::start().await;
    let mut app = h.app();
    app.arch = appimage::Arch::I686;
    app.settings.update_source =
        Some("gh-releases-zsync|someone|demo|latest|*.AppImage.zsync".into());
    let latest = format!("{RELEASES}/latest");
    server.json(
        &latest,
        release(
            "v2",
            &[
                server.asset("Demo-x86_64.AppImage", None),
                server.asset("Demo-x86_64.AppImage.zsync", None),
                server.asset("Demo-arm64.AppImage", None),
                server.asset("Demo-arm64.AppImage.zsync", None),
            ],
        ),
    );
    assert!(matches!(
        server.client().check(&app).await,
        Err(UpdateError::NoAsset(_))
    ));
    assert_eq!(server.requests(), [latest]);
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
                server.asset("Demo.AppImage", None),
                server.asset("Demo-aarch64.AppImage", None),
                server.asset("Demo-x86_64.AppImage", None),
            ],
        ),
    );
    let update = available(server.client().check(&app).await.unwrap());
    assert!(update.url.ends_with("/Demo-x86_64.AppImage"));
}

#[tokio::test]
async fn other_architectures_are_not_mistaken_for_an_unmarked_image() {
    let h = Harness::new();
    let server = Server::start().await;
    let mut app = h.app();
    app.arch = appimage::Arch::X86_64;
    server.json(
        &format!("{RELEASES}/latest"),
        release(
            "v2.0",
            &[
                server.asset("Demo-2.0-riscv64.AppImage", None),
                server.asset("Demo-2.0-loong64.AppImage", None),
                server.asset("Demo-2.0-ppc64le.AppImage", None),
                server.asset("Demo-2.0-s390x.AppImage", None),
                server.asset("Demo-2.0.AppImage", None),
            ],
        ),
    );
    let update = available(server.client().check(&app).await.unwrap());
    assert!(update.url.ends_with("/Demo-2.0.AppImage"), "{}", update.url);
}

#[tokio::test]
async fn selects_32_bit_builds_only_for_the_matching_architecture() {
    use appimage::Arch;

    let h = Harness::new();
    let server = Server::start().await;
    let client = server.client();
    let mut app = h.app();
    let generic = "Demo-2.0.AppImage";
    for (alias, arch) in [
        ("ia32", Arch::I686),
        ("i486", Arch::I686),
        ("i586", Arch::I686),
        ("arm32", Arch::Armhf),
    ] {
        let name = format!("Demo-2.0-{alias}.AppImage");
        server.json(
            &format!("{RELEASES}/latest"),
            release(
                "v2.0",
                &[server.asset(&name, None), server.asset(generic, None)],
            ),
        );
        app.arch = Arch::X86_64;
        let update = available(client.check(&app).await.unwrap());
        assert_eq!(update.filename.as_deref(), Some(generic), "{alias}");

        app.arch = arch;
        let update = available(client.check(&app).await.unwrap());
        assert_eq!(update.filename.as_deref(), Some(name.as_str()));
    }
}

#[tokio::test]
async fn prefixed_release_tags_compare_with_the_installed_version() {
    let h = Harness::new();
    let server = Server::start().await;
    let latest = format!("{RELEASES}/latest");
    let client = server.client();
    let publish = |tag| {
        server.json(
            &latest,
            release(tag, &[server.asset("Demo-x64.AppImage", None)]),
        );
    };
    for (tag, version) in [
        ("app-v1.2.3", "1.2.3"),
        ("release-1.2.3", "1.2.3"),
        ("release-1.0-rc", "1.0-rc"),
        ("app-v1.2.3-beta-2", "1.2.3-beta-2"),
        ("app-v1.2.3+build.7", "1.2.3+build.7"),
        ("releases/linux/v1.2.3-rc.1+build.7", "1.2.3-rc.1+build.7"),
    ] {
        publish(tag);
        let mut app = h.app();
        app.version = Some(version.into());
        assert_eq!(
            client.check(&app).await.unwrap(),
            CheckOutcome::UpToDate,
            "{tag}"
        );
        let update = available(client.check(&h.app()).await.unwrap());
        assert_eq!(update.new_version.as_deref(), Some(version), "{tag}");
    }
    for tag in [
        "release-1.0-rc-extra",
        "app-v1.0+build..7",
        "release-1.0-pro",
    ] {
        publish(tag);
        assert!(
            matches!(
                client.check(&h.app()).await.unwrap(),
                CheckOutcome::NeedsVerification(_)
            ),
            "{tag}"
        );
    }
}

#[tokio::test]
async fn github_asset_templates_keep_the_complete_release_version() {
    let h = Harness::new();
    let mut app = h.app();
    app.version = Some("1.2.3-rc.1+build.7".into());
    app.settings.update_source =
        Some("github-asset|someone|demo|Demo-{version}-x64.AppImage".into());
    let server = Server::start().await;
    let hash = "ab".repeat(32);
    let name = "Demo-1.2.3-rc.1+build.7-x64.AppImage";
    server.json(
        &format!("{RELEASES}/latest"),
        release(
            "demo-app-v1.2.3-rc.1+build.7",
            &[
                server.asset("Demo-1.2.3-x64.AppImage", None),
                server.asset(name, Some(&hash)),
            ],
        ),
    );
    let update = available(server.client().check(&app).await.unwrap());
    assert_eq!(update.filename.as_deref(), Some(name));
    assert_eq!(update.checksum, Some(Checksum::Sha256(hash)));
}

#[tokio::test]
async fn published_digest_takes_precedence_over_release_version() {
    let h = Harness::new();
    let server = Server::start().await;
    let mut app = h.app();
    let latest = format!("{RELEASES}/latest");
    let name = "Demo-2.AppImage";
    app.version = Some("e99485e".into());
    server.json(
        &latest,
        release("v1.1.0", &[server.asset(name, Some(&app.sha256))]),
    );
    let client = server.client();
    assert_eq!(client.check(&app).await.unwrap(), CheckOutcome::UpToDate);
    app.version = Some("1.1.0".into());
    server.json(
        &latest,
        release("v1.1.0", &[server.asset(name, Some(&"ab".repeat(32)))]),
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
async fn direct_zsync_resolves_relative_urls_and_compares_local_sha1() {
    let h = Harness::new();
    let server = Server::start().await;
    let mut app = h.app();
    app.settings.update_source = Some(format!("zsync|{}/downloads/update.zsync", server.base));
    let control = |hash| {
        format!("zsync: 0.6.2\nFilename: Demo.AppImage\nLength: {}\nURL: Demo.AppImage\nSHA-1: {hash}\n\n", app.size)
    };
    let hash = hex::encode(sha1::Sha1::digest(std::fs::read(&app.path).unwrap()));
    // GitHub redirects release assets to opaque CDN paths, like zsync2's referer.
    server.reply(
        "/downloads/update.zsync",
        Reply::redirect(format!("{}/cdn/blob-1", server.base)),
    );
    server.body("/cdn/blob-1", control(hash));
    let client = server.client();
    assert_eq!(client.check(&app).await.unwrap(), CheckOutcome::UpToDate);
    server.body("/cdn/blob-1", control("ab".repeat(20)));
    let update = available(client.check(&app).await.unwrap());
    assert_eq!(
        update.url,
        format!("{}/downloads/Demo.AppImage", server.base)
    );
    assert_eq!(update.size, Some(app.size));
    assert_eq!(update.source_label, "zsync · 127.0.0.1");
}

#[tokio::test]
async fn zsync_updates_a_filename_identified_app_from_an_extensionless_url() {
    assert_filename_based_zsync_update("Demo", "Demo-2.0.AppImage", "/download").await;
}

#[tokio::test]
async fn zsync_falls_back_when_the_publisher_filename_is_too_long() {
    let filename = format!("Demo-{}.AppImage", "x".repeat(300));
    assert_filename_based_zsync_update("Demo", &filename, "/Demo-2.0.AppImage").await;
}

#[tokio::test]
async fn zsync_decodes_the_download_name_when_the_publisher_filename_cannot_be_used() {
    let filename = format!("Café Notes-{}.AppImage", "x".repeat(300));
    assert_filename_based_zsync_update("Café Notes", &filename, "/Caf%C3%A9%20Notes-2.0.AppImage")
        .await;
}

async fn assert_filename_based_zsync_update(name: &str, filename: &str, url_path: &str) {
    let h = Harness::empty();
    let server = Server::start().await;
    let bare = |version: &str| {
        Fixture::default()
            .file("version", version.as_bytes())
            .bytes()
    };
    h.install_bytes(name, "1.0", &bare("1.0"));
    let id = appimage::sanitize_id(name);
    h.library
        .lock()
        .unwrap()
        .update_settings(&id, |settings| {
            settings.update_source = Some(format!("zsync|{}/update.zsync", server.base));
        })
        .unwrap();
    let image = bare("2.0");
    let sha1 = hex::encode(sha1::Sha1::digest(&image));
    server.body(
        "/update.zsync",
        format!(
            "zsync: 0.6.2\nFilename: {filename}\nLength: {}\nURL: {url_path}\nSHA-1: {sha1}\n\n",
            image.len()
        ),
    );
    server.body(url_path, image.clone());
    let update = available(server.client().check(&h.app_by_id(&id)).await.unwrap());
    let (updater, mut events) = h.updater_with_config(
        tokio::runtime::Handle::current(),
        UpdaterConfig {
            delta: false,
            require_checksum: false,
            ..CFG
        },
    );

    assert!(updater.enqueue(update));
    assert_eq!(terminal(&mut events).await, JobState::Installed);
    let current = h.app_by_id(&id);
    let expected = format!("{name}-2.0.AppImage");
    assert_eq!(current.path.file_name().unwrap(), expected.as_str());
    assert_eq!(std::fs::read(current.path).unwrap(), image);
}

pub(super) fn available(outcome: CheckOutcome) -> Available {
    match outcome {
        CheckOutcome::Available(update) => *update,
        other => panic!("expected an available update, got {other:?}"),
    }
}

pub(super) fn release(tag: &str, assets: &[Value]) -> Value {
    json!({ "tag_name": tag, "assets": assets })
}
