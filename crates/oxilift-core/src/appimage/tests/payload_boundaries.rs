use super::*;
use crate::testing::{Fixture, PNG_1X1};

fn write(dir: &tempfile::TempDir, name: &str, fixture: &Fixture) -> PathBuf {
    let path = dir.path().join(name);
    fixture.write_to(&path).unwrap();
    path
}

#[test]
fn squashfs_follows_diricon_and_enforces_metadata_size_boundaries() {
    let dir = tempfile::tempdir().unwrap();
    let linked = Fixture::default()
        .file(
            "org.example.Linked.desktop",
            b"[Desktop Entry]\nName=Linked Icon\nExec=AppRun\n",
        )
        .file("assets/icon.png", PNG_1X1)
        .symlink(".DirIcon", "assets/icon.png");
    let linked_info = inspect(&write(&dir, "Linked.AppImage", &linked)).unwrap();
    assert!(linked_info.icon.is_some());

    let max_metadata_len = 4 * 1024 * 1024;
    for (size, expected_name) in [
        (max_metadata_len, "Boundary"),
        (max_metadata_len + 1, "Fallback"),
    ] {
        let mut desktop = vec![b' '; size];
        let prefix = b"[Desktop Entry]\nName=Boundary\nExec=AppRun\n";
        desktop[..prefix.len()].copy_from_slice(prefix);
        let fixture = Fixture::default().file("org.example.Boundary.desktop", &desktop);
        let path = write(&dir, "Fallback.AppImage", &fixture);

        let info = inspect(&path).unwrap();
        assert_eq!(info.name, expected_name);
        assert_eq!(info.declared_id.as_deref(), Some("org.example.Boundary"));
        assert_eq!(info.desktop_entry.is_some(), size == max_metadata_len);
    }
}

#[test]
fn prefers_canonical_and_same_named_appstream_metadata() {
    let dir = tempfile::tempdir().unwrap();
    let desktop = b"[Desktop Entry]\nType=Application\nName=Tool\nExec=AppRun\n";
    let canonical = br#"<component type="desktop-application">
        <id>org.example.Tool</id><summary>Canonical metadata</summary>
    </component>"#;
    let legacy = br#"<component type="desktop-application">
        <id>org.example.Tool</id><summary>Legacy metadata</summary>
    </component>"#;
    let canonical_fixture = Fixture::default()
        .file("org.example.Tool.desktop", desktop)
        .file(
            "usr/share/metainfo/org.example.Tool.metainfo.xml",
            canonical,
        )
        .file("share/metainfo/org.example.Tool.metainfo.xml", legacy);
    let info = inspect(&write(&dir, "Canonical.AppImage", &canonical_fixture)).unwrap();
    assert_eq!(info.summary.as_deref(), Some("Canonical metadata"));

    let unrelated = |id: &str| {
        format!(
            "<component type=\"desktop-application\"><id>{id}</id><summary>{id}</summary></component>"
        )
    };
    let mut same_name_fixture = Fixture::default()
        .file("org.example.Tool.desktop", desktop)
        .file(
            "usr/share/metainfo/a-first.metainfo.xml",
            unrelated("org.example.First").as_bytes(),
        );
    for name in ["b", "c", "d", "e"] {
        same_name_fixture = same_name_fixture.file(
            &format!("usr/share/metainfo/{name}.metainfo.xml"),
            unrelated(&format!("org.example.{name}")).as_bytes(),
        );
    }
    same_name_fixture = same_name_fixture.file(
        "usr/share/metainfo/org.example.Tool.metainfo.xml",
        br#"<component type="desktop-application">
            <id>org.example.Tool</id><summary>Same-name metadata</summary>
        </component>"#,
    );
    let info = inspect(&write(&dir, "SameName.AppImage", &same_name_fixture)).unwrap();
    assert_eq!(info.summary.as_deref(), Some("Same-name metadata"));
}
