use super::*;
use crate::testing::PNG_1X1;

#[test]
fn formats_appimage_metadata_types() {
    assert_eq!(AppImageKind::Type1.to_string(), "Type 1");
    assert_eq!(AppImageKind::Type2.to_string(), "Type 2");

    for (arch, label) in [
        (Arch::X86_64, "x86_64"),
        (Arch::Aarch64, "aarch64"),
        (Arch::Armhf, "armhf"),
        (Arch::I686, "i686"),
        (Arch::Other(42), "elf-machine-42"),
    ] {
        assert_eq!(arch.to_string(), label);
    }
    #[cfg(target_arch = "x86_64")]
    assert_eq!(Arch::host(), Arch::X86_64);

    let icon = Icon {
        format: IconFormat::Png,
        bytes: PNG_1X1.to_vec(),
        size: Some(48),
    };
    assert_eq!(
        format!("{icon:?}"),
        format!(
            "Icon {{ format: Png, bytes: {}, size: Some(48) }}",
            PNG_1X1.len()
        )
    );
}

#[test]
fn validates_reverse_dns_ids_and_complete_appimage_magic() {
    for valid in ["org.example.Tool", "io.github.some-project.App_2"] {
        assert!(reverse_dns_id(valid));
    }
    for invalid in ["example.Tool", "org..Tool", "org.example.Tool!"] {
        assert!(!reverse_dns_id(invalid));
    }

    let mut magic = [0u8; 11];
    magic[..4].copy_from_slice(b"\x7fELF");
    magic[8..10].copy_from_slice(b"AI");
    magic[10] = 2;
    assert!(has_appimage_magic(magic.as_slice()));
    for index in [0, 8, 9, 10] {
        let mut partial = magic;
        partial[index] = 0;
        assert!(!has_appimage_magic(partial.as_slice()));
    }
    assert!(!has_appimage_magic(&magic[..10]));
}

#[test]
fn prerelease_versions_stop_before_architecture_tokens() {
    assert_eq!(
        name_and_version_from_filename("Tool-1.0-beta-x86_64.AppImage"),
        ("Tool".into(), Some("1.0-beta".into()))
    );
    assert_eq!(
        name_and_version_from_filename("Tool-1.0-beta2-aarch64.AppImage"),
        ("Tool".into(), Some("1.0-beta2".into()))
    );
}

#[test]
fn download_counters_are_not_part_of_the_version() {
    assert_eq!(
        name_and_version_from_filename("Tool (1).AppImage"),
        ("Tool (1)".into(), None)
    );
    for (filename, version) in [
        ("Tool-v1.2.3 (1).AppImage", "1.2.3"),
        ("Tool-1.2.3-rc.1 (12).AppImage", "1.2.3-rc.1"),
        ("Tool-1.2.3 (1) (2).AppImage", "1.2.3"),
    ] {
        assert_eq!(
            name_and_version_from_filename(filename),
            ("Tool".into(), Some(version.into()))
        );
    }
}

#[test]
fn spaced_versions_preserve_filename_based_identity() {
    for (filename, name, version) in [
        ("Tool 1.2.3 x86_64.AppImage", "Tool 1.2.3 x86_64", "1.2.3"),
        ("Tool 1.2.3 (1) (2).AppImage", "Tool 1.2.3 (1) (2)", "1.2.3"),
        ("Tool-1.2.3 x86_64.AppImage", "Tool", "1.2.3"),
        ("Tool 1.2+7.AppImage", "Tool 1.2+7", "1.2+7"),
        ("Tool-1.2+git.7 x86_64.AppImage", "Tool", "1.2+git.7"),
        (
            "My Tool v2.0-rc.1 (2).AppImage",
            "My Tool v2.0-rc.1 (2)",
            "2.0-rc.1",
        ),
        ("My Tool-2.0 beta 2 arm64.AppImage", "My Tool", "2.0-beta-2"),
        ("Studio 2.0 Pro-1.2.3.AppImage", "Studio 2.0 Pro", "1.2.3"),
        ("Studio 2.0 Pro 1.2.AppImage", "Studio 2.0 Pro 1.2", "1.2"),
    ] {
        assert_eq!(
            name_and_version_from_filename(filename),
            (name.into(), Some(version.into())),
            "{filename}"
        );
    }
    for name in ["Tool 3D.Model.AppImage", "Studio 2.0 Pro.AppImage"] {
        assert_eq!(version_from_filename(name), None, "{name}");
    }
    for (name, version) in [
        ("Tool 1.2.3 rc 1.2 x86_64.AppImage", "1.2.3-rc-1.2"),
        ("Tool 1.2.3-rc-1.2 x86_64.AppImage", "1.2.3-rc-1.2"),
        ("My Tool-1.2.3-qt-6.7.2-x86_64.AppImage", "1.2.3"),
        ("My Tool-1.2.3-qt-6.7.2 x86_64.AppImage", "1.2.3"),
        ("Tool-1.2.3 notes (draft).AppImage", "1.2.3 notes (draft)"),
    ] {
        assert_eq!(
            version_from_filename(name).as_deref(),
            Some(version),
            "{name}"
        );
    }
}
