use super::*;
use crate::testing::Fixture;

fn write(dir: &tempfile::TempDir, name: &str, fx: &Fixture) -> PathBuf {
    let path = dir.path().join(name);
    fx.write_to(&path).unwrap();
    path
}

#[test]
fn inspects_type2_metadata() {
    let dir = tempfile::tempdir().unwrap();
    let fx = Fixture::app("md.obsidian.Obsidian", "Obsidian", "1.7.4")
        .update_info(
            "gh-releases-zsync|obsidianmd|obsidian-releases|latest|Obsidian-*.AppImage.zsync",
        )
        .signed();
    let path = write(&dir, "Obsidian-1.7.4.AppImage", &fx);

    let info = inspect(&path).unwrap();
    assert_eq!(info.kind, AppImageKind::Type2);
    assert_eq!(info.arch, Arch::X86_64);
    assert_eq!(info.app_id, "md.obsidian.Obsidian");
    assert_eq!(info.name, "Obsidian");
    assert_eq!(info.version.as_deref(), Some("1.7.4"));
    assert_eq!(info.categories, vec!["Utility", "Development"]);
    assert_eq!(info.mime_types, vec!["x-scheme-handler/obsidian"]);
    assert_eq!(
        info.update_info.as_deref(),
        Some("gh-releases-zsync|obsidianmd|obsidian-releases|latest|Obsidian-*.AppImage.zsync")
    );
    assert!(info.signature.signed && info.signature.has_key);
    assert_eq!(info.glibc_required, Some((2, 31)));
    assert_eq!(info.size, std::fs::metadata(&path).unwrap().len());
    assert_eq!(info.sha256, sha256_file(&path).unwrap());
    assert_eq!(info.sha256.len(), 64);
    assert!(info.compression.is_some());
    let icon = info.icon.unwrap();
    assert_eq!(icon.format, IconFormat::Png);
    assert_eq!(icon.size, Some(48));
    assert!(!info.self_updating);
}

#[test]
fn reports_arch_from_elf_header() {
    let dir = tempfile::tempdir().unwrap();
    let fx =
        Fixture::app("org.example.Tool", "Tool", "2.0").machine(goblin::elf::header::EM_AARCH64);
    let info = inspect(&write(&dir, "tool.AppImage", &fx)).unwrap();
    assert_eq!(info.arch, Arch::Aarch64);
    assert!(!info.signature.signed);
    assert_eq!(info.update_info, None);
}

#[test]
fn falls_back_to_filename_and_themed_icon() {
    let dir = tempfile::tempdir().unwrap();
    let svg = b"<?xml version=\"1.0\"?><svg xmlns=\"http://www.w3.org/2000/svg\"/>";
    let fx = Fixture::default()
        .file(
            "tool.desktop",
            b"[Desktop Entry]\nName=Tool\nExec=tool\nIcon=tool\n",
        )
        .file("usr/share/icons/hicolor/scalable/apps/tool.svg", svg)
        .file(
            "usr/share/icons/hicolor/32x32/apps/tool.png",
            crate::testing::PNG_1X1,
        );
    let info = inspect(&write(&dir, "Tool-v3.1.0-x86_64.AppImage", &fx)).unwrap();
    assert_eq!(info.app_id, "tool");
    assert_eq!(info.version.as_deref(), Some("3.1.0"));
    assert_eq!(info.icon.unwrap().format, IconFormat::Svg);

    // Without the extension, the last part of the version is not one.
    let info = inspect(&write(&dir, "Tool-3.1.0", &fx)).unwrap();
    assert_eq!(info.version.as_deref(), Some("3.1.0"));
}

#[test]
fn detects_electron_self_updater() {
    let dir = tempfile::tempdir().unwrap();
    let fx = Fixture::app("com.example.Chat", "Chat", "5.0")
        .file("resources/app-update.yml", b"provider: github\n");
    assert!(
        inspect(&write(&dir, "chat.AppImage", &fx))
            .unwrap()
            .self_updating
    );
}

#[test]
fn type1_reports_header_facts_only() {
    let dir = tempfile::tempdir().unwrap();
    let fx = Fixture::default().type1();
    let info = inspect(&write(&dir, "Old-1.0.AppImage", &fx)).unwrap();
    assert_eq!(info.kind, AppImageKind::Type1);
    assert_eq!(info.name, "Old");
    assert_eq!(info.version.as_deref(), Some("1.0"));
}

#[test]
fn rejects_non_appimages() {
    let dir = tempfile::tempdir().unwrap();
    let plain = dir.path().join("plain");
    std::fs::write(&plain, b"#!/bin/sh\necho hi\n").unwrap();
    assert!(matches!(inspect(&plain), Err(InspectError::NotAppImage(_))));
    assert!(!is_appimage(&plain));

    let mut truncated = Fixture::app("a.b", "A", "1").bytes();
    truncated.truncate(truncated.len() / 2);
    let path = dir.path().join("broken.AppImage");
    std::fs::write(&path, truncated).unwrap();
    assert!(is_appimage(&path));
    assert!(inspect(&path).is_err());
}

#[test]
fn sanitizes_ids_and_parses_filenames() {
    assert_eq!(sanitize_id("My App!"), "My-App");
    assert_eq!(sanitize_id("  "), "appimage");
    assert_eq!(
        name_and_version_from_filename("Obsidian-1.7.4"),
        ("Obsidian".into(), Some("1.7.4".into()))
    );
    assert_eq!(
        name_and_version_from_filename("balena_etcher-v2.1.0-x64"),
        ("balena etcher".into(), Some("2.1.0".into()))
    );
    assert_eq!(
        name_and_version_from_filename(".AppImage"),
        (".AppImage".into(), None)
    );
    assert_eq!(
        name_and_version_from_filename("Ä-1.0.appimage"),
        ("Ä".into(), Some("1.0".into()))
    );
    assert_eq!(
        name_and_version_from_filename("tool"),
        ("tool".into(), None)
    );
}

mod dwarfs {
    use super::*;
    use crate::library::{InstallOptions, Library};
    use crate::paths::Paths;
    use std::io::{Seek, SeekFrom};

    const SOURCE: &str = "zsync|https://example.org/tool.zsync";
    const ARCHIVE: &[u8] = include_bytes!("fixtures/desktop.dwarfs");

    fn image(dir: &tempfile::TempDir, archive: &[u8]) -> PathBuf {
        let mut bytes = Fixture::default().signed().update_info(SOURCE).runtime();
        bytes.extend_from_slice(archive);
        let path = dir.path().join("unrelated-name.AppImage");
        std::fs::write(&path, bytes).unwrap();
        path
    }

    #[test]
    fn imports_root_symlinks_appstream_and_runtime_metadata() {
        let dir = tempfile::tempdir().unwrap();
        let image = image(&dir, ARCHIVE);
        let info = inspect(&image).unwrap();
        let identity = (
            info.app_id.as_str(),
            info.declared_id.as_deref(),
            info.name.as_str(),
            info.version.as_deref(),
        );
        assert_eq!(
            identity,
            (
                "org.example.Tool",
                Some("org.example.Tool"),
                "Example Tool",
                Some("1.4.0")
            )
        );
        let runtime = (
            info.update_info.as_deref(),
            info.signature.signed,
            info.signature.has_key,
        );
        assert_eq!(runtime, (Some(SOURCE), true, true));
        let desktop = info.desktop_entry.as_ref().unwrap();
        assert_eq!(desktop.main("Exec"), Some("tool --open %U"));
        assert_eq!(info.categories, ["Utility"]);
        assert_eq!(info.mime_types, ["text/plain"]);
        let icon = info.icon.as_ref().unwrap();
        assert_eq!(icon.format, IconFormat::Svg);
        assert!(info.self_updating);
        assert_eq!(info.glibc_required, Some((2, 31)));

        let paths = Paths::under(dir.path());
        let mut lib = Library::open(paths.clone()).unwrap();
        let record = lib.install(&info, &InstallOptions::default()).unwrap();
        assert_eq!(record.compression.as_deref(), Some("DwarFS"));
        assert_eq!(sha256_file(&record.path).unwrap(), info.sha256);
        assert!(paths.desktop_file(&record.id).exists());
        assert!(crate::integration::icon_path(&paths, &record.id).is_some());
    }

    #[test]
    fn reads_terminal_flag_from_an_open_descriptor() {
        let dir = tempfile::tempdir().unwrap();
        let path = image(&dir, ARCHIVE);
        let mut file = File::open(&path).unwrap();
        file.seek(SeekFrom::End(0)).unwrap();
        std::fs::remove_file(path).unwrap();
        assert!(requires_terminal(file));
    }

    #[test]
    fn uses_filename_fallbacks_without_reading_unrelated_blocks() {
        let dir = tempfile::tempdir().unwrap();
        let mut archive = include_bytes!("fixtures/fallback.dwarfs").to_vec();
        // DwarFS v2's first 64-byte section header precedes the unrelated data block.
        assert_eq!(&archive[52..54], &[0, 0]);
        archive[64] ^= 0xff;
        let path = dir.path().join("Fallback-1.2.AppImage");
        std::fs::rename(image(&dir, &archive), &path).unwrap();
        let info = inspect(&path).unwrap();
        assert_eq!(
            (info.name.as_str(), info.version.as_deref()),
            ("Fallback", Some("1.2"))
        );
        assert!(info.icon.is_none() && info.desktop_entry.is_none());
        assert!(!requires_terminal(File::open(path).unwrap()));
    }

    #[test]
    fn rejects_a_truncated_dwarfs_and_defaults_terminal_to_false() {
        let dir = tempfile::tempdir().unwrap();
        let path = image(&dir, &ARCHIVE[..10]);
        assert!(matches!(inspect(&path), Err(InspectError::Payload(_))));
        assert!(!requires_terminal(File::open(path).unwrap()));
    }
}
