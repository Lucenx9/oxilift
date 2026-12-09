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
fn skips_blank_desktop_name_when_inspecting() {
    let dir = tempfile::tempdir().unwrap();
    for (desktop, appstream, expected) in [
        ("", "", "_1.0"),
        (r"\s\t", "Catalog Tool", "Catalog Tool"),
        (r"Writer\sPro", "Catalog Tool", r"Writer\sPro"),
    ] {
        let xml =
            format!("<component><id>org.example.Tool</id><name>{appstream}</name></component>");
        let fixture = Fixture::app("org.example.Tool", desktop, "3.1.0").file(
            "usr/share/metainfo/org.example.Tool.metainfo.xml",
            xml.as_bytes(),
        );
        let image = write(&dir, "_1.0.AppImage", &fixture);

        assert_eq!(inspect(&image).unwrap().name, expected);
    }
}

#[test]
fn skips_empty_version_metadata_when_inspecting() {
    let dir = tempfile::tempdir().unwrap();
    for (desktop, appstream, expected) in [
        ("", "", "3.1.0"),
        (" ", "3.0", "3.0"),
        ("4.0", "3.0", "4.0"),
    ] {
        let xml = format!(
            "<component><releases><release version=\"{appstream}\"/></releases></component>"
        );
        let fixture = Fixture::app("org.example.Tool", "Tool", desktop).file(
            "usr/share/metainfo/org.example.Tool.metainfo.xml",
            xml.as_bytes(),
        );
        let image = write(&dir, "Tool-3.1.0.AppImage", &fixture);

        let info = inspect(&image).unwrap();

        assert_eq!(info.version.as_deref(), Some(expected));
    }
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

#[test]
fn inspects_stripped_elf_runtime_without_section_headers() {
    let dir = tempfile::tempdir().unwrap();
    let payload_offset = 0x200u64;
    let dyn_offset = 0x180u64;
    let mut elf = Vec::new();
    elf.extend_from_slice(b"\x7fELF\x02\x01\x01\0");
    elf.extend_from_slice(&[b'A', b'I', 2, 0, 0, 0, 0, 0]);
    elf.extend_from_slice(&2u16.to_le_bytes()); // ET_EXEC
    elf.extend_from_slice(&goblin::elf::header::EM_X86_64.to_le_bytes());
    elf.extend_from_slice(&1u32.to_le_bytes());
    elf.extend_from_slice(&0u64.to_le_bytes()); // entry
    elf.extend_from_slice(&64u64.to_le_bytes()); // phoff
    elf.extend_from_slice(&0u64.to_le_bytes()); // shoff (stripped)
    elf.extend_from_slice(&0u32.to_le_bytes()); // flags
    elf.extend_from_slice(&64u16.to_le_bytes()); // ehsize
    elf.extend_from_slice(&56u16.to_le_bytes()); // phentsize
    elf.extend_from_slice(&2u16.to_le_bytes()); // phnum
    elf.extend_from_slice(&0u16.to_le_bytes()); // shentsize
    elf.extend_from_slice(&0u16.to_le_bytes()); // shnum (stripped)
    elf.extend_from_slice(&0u16.to_le_bytes()); // shstrndx
                                                // Program header 0: PT_LOAD covering the runtime up to payload_offset
    let push_phdr = |buf: &mut Vec<u8>, p_type: u32, p_offset: u64, p_filesz: u64| {
        buf.extend_from_slice(&p_type.to_le_bytes());
        buf.extend_from_slice(&5u32.to_le_bytes()); // PF_R | PF_X
        buf.extend_from_slice(&p_offset.to_le_bytes());
        buf.extend_from_slice(&0x400000u64.to_le_bytes());
        buf.extend_from_slice(&0x400000u64.to_le_bytes());
        buf.extend_from_slice(&p_filesz.to_le_bytes());
        buf.extend_from_slice(&p_filesz.to_le_bytes());
        buf.extend_from_slice(&0x1000u64.to_le_bytes());
    };
    push_phdr(
        &mut elf,
        goblin::elf::program_header::PT_LOAD,
        0,
        payload_offset,
    );
    push_phdr(
        &mut elf,
        goblin::elf::program_header::PT_DYNAMIC,
        dyn_offset,
        32,
    );
    elf.resize(dyn_offset as usize, 0);
    elf.extend_from_slice(&[0u8; 32]); // DT_NULL terminated dynamic table
    elf.resize(payload_offset as usize, 0);

    let full = Fixture::app("org.example.Stripped", "Stripped", "1.0").bytes();
    let squashfs_start = full.windows(4).position(|w| w == b"hsqs").unwrap();
    elf.extend_from_slice(&full[squashfs_start..]);

    let path = dir.path().join("Stripped.AppImage");
    std::fs::write(&path, elf).unwrap();

    let info = inspect(&path).unwrap();
    assert_eq!(
        (
            info.kind,
            info.arch,
            info.app_id.as_str(),
            info.name.as_str(),
            info.version.as_deref()
        ),
        (
            AppImageKind::Type2,
            Arch::X86_64,
            "org.example.Stripped",
            "Stripped",
            Some("1.0")
        )
    );
}

#[test]
fn inspects_runtime_with_sections_after_section_header_table() {
    let dir = tempfile::tempdir().unwrap();
    let names = b"\0.shstrtab\0.upd_info\0.sha256_sig\0.sig_key\0";
    let upd = b"zsync|https://example.org/app.zsync\0";
    let sig = [0xABu8; 64];
    let key = [0xCDu8; 64];
    let shoff = 64u64;
    let shnum = 5u16;
    let sht_end = shoff + u64::from(shnum) * 64;
    let sections: [(u32, u32, &[u8]); 4] =
        [(1, 3, names), (11, 1, upd), (21, 1, &sig), (33, 1, &key)];

    let mut headers = vec![0u8; 64]; // SHN_UNDEF
    let mut data = Vec::new();
    let mut offset = sht_end;
    for (name, kind, bytes) in sections {
        headers.extend_from_slice(&name.to_le_bytes());
        headers.extend_from_slice(&kind.to_le_bytes());
        headers.extend_from_slice(&0u64.to_le_bytes());
        headers.extend_from_slice(&0u64.to_le_bytes());
        headers.extend_from_slice(&offset.to_le_bytes());
        headers.extend_from_slice(&(bytes.len() as u64).to_le_bytes());
        headers.extend_from_slice(&0u32.to_le_bytes());
        headers.extend_from_slice(&0u32.to_le_bytes());
        headers.extend_from_slice(&1u64.to_le_bytes());
        headers.extend_from_slice(&0u64.to_le_bytes());
        data.extend_from_slice(bytes);
        offset += bytes.len() as u64;
    }

    let mut elf = Vec::new();
    elf.extend_from_slice(b"\x7fELF\x02\x01\x01\0");
    elf.extend_from_slice(&[b'A', b'I', 2, 0, 0, 0, 0, 0]);
    elf.extend_from_slice(&2u16.to_le_bytes());
    elf.extend_from_slice(&goblin::elf::header::EM_X86_64.to_le_bytes());
    elf.extend_from_slice(&1u32.to_le_bytes());
    elf.extend_from_slice(&0u64.to_le_bytes());
    elf.extend_from_slice(&0u64.to_le_bytes());
    elf.extend_from_slice(&shoff.to_le_bytes());
    elf.extend_from_slice(&0u32.to_le_bytes());
    elf.extend_from_slice(&64u16.to_le_bytes());
    elf.extend_from_slice(&56u16.to_le_bytes());
    elf.extend_from_slice(&0u16.to_le_bytes());
    elf.extend_from_slice(&64u16.to_le_bytes());
    elf.extend_from_slice(&shnum.to_le_bytes());
    elf.extend_from_slice(&1u16.to_le_bytes());
    elf.extend_from_slice(&headers);
    elf.extend_from_slice(&data);

    let full = Fixture::app("org.example.AfterSht", "AfterSht", "2.0").bytes();
    let squashfs_start = full.windows(4).position(|w| w == b"hsqs").unwrap();
    elf.extend_from_slice(&full[squashfs_start..]);

    let path = dir.path().join("AfterSht.AppImage");
    std::fs::write(&path, elf).unwrap();

    let info = inspect(&path).unwrap();
    assert_eq!(info.app_id, "org.example.AfterSht");
    assert_eq!(
        info.update_info.as_deref(),
        Some("zsync|https://example.org/app.zsync")
    );
    assert!(info.signature.signed && info.signature.has_key);
}

#[test]
fn rejects_fifo_and_directory_without_blocking() {
    let dir = tempfile::tempdir().unwrap();
    let fifo = dir.path().join("pipe.AppImage");
    rustix::fs::mknodat(
        rustix::fs::CWD,
        &fifo,
        rustix::fs::FileType::Fifo,
        rustix::fs::Mode::RUSR | rustix::fs::Mode::WUSR,
        0,
    )
    .unwrap();

    for non_regular in [fifo.as_path(), dir.path()] {
        assert!(!is_appimage(non_regular));
        assert!(matches!(
            inspect(non_regular),
            Err(InspectError::NotAppImage(_))
        ));
        assert!(sha256_file(non_regular).is_err());
    }
}

#[test]
fn skips_broken_root_desktop_symlink_for_valid_desktop_entry() {
    let dir = tempfile::tempdir().unwrap();
    let fx = Fixture::default()
        .symlink("a-broken.desktop", "missing.desktop")
        .file(
            "z-real.desktop",
            b"[Desktop Entry]\nType=Application\nName=Real App\nExec=AppRun\nTerminal=true\n",
        );
    let path = write(&dir, "Real.AppImage", &fx);
    let info = inspect(&path).unwrap();
    assert_eq!(info.app_id, "z-real");
    assert_eq!(info.name, "Real App");
    assert!(requires_terminal(File::open(&path).unwrap()));

    // When no root .desktop can be read, retain its basename for stable IDs.
    let only_broken = Fixture::default()
        .symlink("org.example.Broken.desktop", "missing.desktop")
        .file(
            "usr/share/metainfo/org.example.Broken.metainfo.xml",
            br#"<component type="desktop-application">
                <id>org.example.Broken</id>
                <url type="vcs-browser">https://github.com/someone/broken</url>
            </component>"#,
        );
    let path = write(&dir, "Other.AppImage", &only_broken);
    let info = inspect(&path).unwrap();
    assert_eq!(info.app_id, "org.example.Broken");
    assert!(update_source_urls(&path, &info.sha256).is_empty());
}

#[test]
fn scans_glibc_from_quoted_and_env_exec_and_falls_back_to_apprun() {
    let dir = tempfile::tempdir().unwrap();
    let fx_env = Fixture::default()
        .file(
            "org.example.Env.desktop",
            b"[Desktop Entry]\nName=Env\nExec=env FOO=1 \"/opt/My App/AppRun\" %U\n",
        )
        .file("opt/My App/AppRun", b"\x7fELF...GLIBC_2.38\0")
        .file("AppRun", b"#!/bin/sh\n");
    let info = inspect(&write(&dir, "Env.AppImage", &fx_env)).unwrap();
    assert_eq!(info.glibc_required, Some((2, 38)));

    for exec in [
        b"/".as_slice(),
        b"my\0app".as_slice(),
        b"env \"-iSmyapp --flag\" other".as_slice(),
    ] {
        let mut desktop = b"[Desktop Entry]\nName=RootExec\nExec=".to_vec();
        desktop.extend_from_slice(exec);
        desktop.push(b'\n');
        let fx = Fixture::default()
            .file("org.example.RootExec.desktop", &desktop)
            .file("usr/bin/other", b"\x7fELF...GLIBC_2.99\0")
            .file("AppRun", b"\x7fELF...GLIBC_2.35\0");
        let info = inspect(&write(&dir, "RootExec.AppImage", &fx)).unwrap();
        assert_eq!(info.glibc_required, Some((2, 35)));
    }
}

#[test]
fn rejects_unsupported_elf_header_entry_size_and_supports_extended_numbering() {
    let dir = tempfile::tempdir().unwrap();
    let mut bad = Fixture::app("org.example.BadEnt", "BadEnt", "1.0").bytes();
    // Corrupt e_shentsize (offset 58..60 in ELF64 header) from 64 to 72.
    bad[58..60].copy_from_slice(&72u16.to_le_bytes());
    let bad_path = dir.path().join("BadEnt.AppImage");
    std::fs::write(&bad_path, bad).unwrap();
    assert!(matches!(
        inspect(&bad_path),
        Err(InspectError::NotAppImage(_))
    ));

    // Extended section numbering: e_shnum = 0, e_shstrndx = SHN_XINDEX (0xffff),
    // with section 0 storing sh_size = 5 and sh_link = 1.
    let mut ext = Fixture::app("org.example.Ext", "Ext", "1.0")
        .update_info("zsync|https://example.org/ext.zsync")
        .bytes();
    let shoff = u64::from_le_bytes(ext[40..48].try_into().unwrap()) as usize;
    ext[60..62].copy_from_slice(&0u16.to_le_bytes()); // e_shnum = 0
    ext[62..64].copy_from_slice(&(goblin::elf::section_header::SHN_XINDEX as u16).to_le_bytes());
    ext[shoff + 32..shoff + 40].copy_from_slice(&5u64.to_le_bytes()); // sh0.sh_size = 5
    ext[shoff + 40..shoff + 44].copy_from_slice(&1u32.to_le_bytes()); // sh0.sh_link = 1
    let ext_path = dir.path().join("Ext.AppImage");
    std::fs::write(&ext_path, ext).unwrap();
    let info = inspect(&ext_path).unwrap();
    assert_eq!(
        info.update_info.as_deref(),
        Some("zsync|https://example.org/ext.zsync")
    );
}

#[test]
fn recognizes_svg_icon_with_long_license_header() {
    let mut svg = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!-- ");
    svg.push_str(&"License text. ".repeat(120));
    svg.push_str(" -->\n<svg xmlns=\"http://www.w3.org/2000/svg\"/>");
    assert!(svg.len() > 1024);
    let icon = Icon::from_bytes(svg.into_bytes()).unwrap();
    assert_eq!(icon.format, IconFormat::Svg);
}

#[test]
fn describes_the_appimage_from_the_metadata_linked_to_its_desktop_entry() {
    let dir = tempfile::tempdir().unwrap();
    let fx = Fixture::default()
        .file(
            "org.example.Sketch.desktop",
            b"[Desktop Entry]\nType=Application\nName=Sketch\nExec=AppRun\n",
        )
        .file(
            "usr/share/metainfo/org.example.Addon.metainfo.xml",
            br#"<component type="addon">
                <id>org.example.Addon</id><summary>Accessory for Sketch</summary>
                <releases><release version="99.0"/></releases>
            </component>"#,
        )
        .file(
            "usr/share/metainfo/org.example.Editor.metainfo.xml",
            br#"<component type="desktop-application">
                <id>org.example.Editor</id><summary>Sketch editor</summary>
                <launchable type="desktop-id">org.example.Sketch.desktop</launchable>
                <releases><release version="2.0"/></releases>
            </component>"#,
        );
    let info = inspect(&write(&dir, "Sketch-2.0.AppImage", &fx)).unwrap();

    assert_eq!(
        (info.version.as_deref(), info.summary.as_deref()),
        (Some("2.0"), Some("Sketch editor"))
    );
    assert_eq!(
        (info.app_id.as_str(), info.declared_id.as_deref()),
        ("org.example.Sketch", Some("org.example.Addon"))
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
