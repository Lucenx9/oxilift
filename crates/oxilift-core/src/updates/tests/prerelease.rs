use super::*;

#[test]
fn appimage_filenames_preserve_prerelease_tokens() {
    for (filename, version) in [
        ("Tool-v2.0.0-rc.1-x86_64.AppImage", "2.0.0-rc.1"),
        ("Tool-v2.0.0-RC.1-x86_64.AppImage", "2.0.0-RC.1"),
        ("Tool-v2.0.0-rc-1-x86_64.AppImage", "2.0.0-rc-1"),
        ("Tool_2.0.0_beta2_aarch64.AppImage", "2.0.0-beta2"),
        ("Tool_2.0.0_beta_2_aarch64.AppImage", "2.0.0-beta-2"),
        ("Tool-2.0.0-alpha.AppImage", "2.0.0-alpha"),
        ("Tool-2.0.0-betaedition.AppImage", "2.0.0"),
    ] {
        assert_eq!(
            appimage::version_from_filename(filename).as_deref(),
            Some(version)
        );
    }
}

#[tokio::test]
async fn github_templates_can_keep_a_fixed_beta_channel_suffix() {
    let h = Harness::new();
    let mut app = h.app();
    app.settings.update_source = Some("unknown".into());
    app.path.set_file_name("Demo-1.0-beta-x86_64.AppImage");
    let server = Server::start().await;
    server.json(
        "/search/repositories?q=Demo+in%3Aname&per_page=10",
        serde_json::json!({"items": [{"full_name": "someone/demo"}]}),
    );
    let filename = "Demo-2.0-beta-x86_64.AppImage";
    server.json(
        "/repos/someone/demo/releases/latest",
        super::discovery::release("v2.0", &[server.asset(filename, None)]),
    );

    let suggestion = server.client().suggest_github(&app).await.unwrap().unwrap();
    assert_eq!(
        suggestion.source().to_string(),
        "github-asset|someone|demo|Demo-{version}-beta-x86_64.AppImage"
    );
}

#[tokio::test]
async fn checksumless_zsync_keeps_prerelease_versions_distinct() {
    let h = Harness::empty();
    h.install_bytes(ID, "2.0.0-rc.1", &fixture(ID, "2.0.0-rc.1").bytes());
    let mut app = h.app();
    let server = Server::start().await;
    app.settings.update_source = Some(format!("zsync|{}/demo.zsync", server.base));
    let publish = |version| {
        server.body(
            "/demo.zsync",
            format!(
                "zsync: 0.6.2\nFilename: Demo-{version}-x86_64.AppImage\nURL: Demo.AppImage\n\n"
            )
            .into_bytes(),
        );
    };
    let client = server.client();
    publish("2.0.0-rc.1");
    assert_eq!(client.check(&app).await.unwrap(), CheckOutcome::UpToDate);

    publish("2.0.0-rc.2");
    let outcome = client.check(&app).await.unwrap();
    let CheckOutcome::Available(update) = outcome else {
        panic!("expected a distinct release, got {outcome:?}");
    };
    assert_eq!(update.new_version.as_deref(), Some("2.0.0-rc.2"));
}
