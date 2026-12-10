use super::*;
use crate::testing::Fixture;

#[test]
fn accepts_zero_program_header_entry_size_without_program_headers() {
    let dir = tempfile::tempdir().unwrap();
    let mut image = Fixture::app("org.example.NoPhdr", "NoPhdr", "1.0").bytes();
    image[54..56].copy_from_slice(&0u16.to_le_bytes());
    let path = dir.path().join("NoPhdr.AppImage");
    std::fs::write(&path, image).unwrap();

    assert!(inspect(&path).is_ok());
}

#[test]
fn type1_reads_update_info_from_the_iso_offset() {
    let dir = tempfile::tempdir().unwrap();
    let update_info = b"zsync|https://example.org/legacy.zsync\0";
    let mut image = Fixture::default().type1().runtime();
    image.resize(33_651 + 512, 0);
    image[33_651..33_651 + update_info.len()].copy_from_slice(update_info);
    let path = dir.path().join("Legacy.AppImage");
    std::fs::write(&path, image).unwrap();

    let info = inspect(&path).unwrap();
    assert_eq!(
        info.update_info.as_deref(),
        Some("zsync|https://example.org/legacy.zsync")
    );
}

#[test]
fn inspects_an_elf32_type1_runtime() {
    let dir = tempfile::tempdir().unwrap();
    let mut image = Vec::new();
    image.extend_from_slice(b"\x7fELF\x01\x01\x01\0");
    image.extend_from_slice(&[b'A', b'I', 1, 0, 0, 0, 0, 0]);
    image.extend_from_slice(&2u16.to_le_bytes());
    image.extend_from_slice(&goblin::elf::header::EM_386.to_le_bytes());
    image.extend_from_slice(&1u32.to_le_bytes());
    image.extend_from_slice(&0u32.to_le_bytes());
    image.extend_from_slice(&0u32.to_le_bytes());
    image.extend_from_slice(&64u32.to_le_bytes());
    image.extend_from_slice(&0u32.to_le_bytes());
    image.extend_from_slice(&52u16.to_le_bytes());
    image.extend_from_slice(&32u16.to_le_bytes());
    image.extend_from_slice(&0u16.to_le_bytes());
    image.extend_from_slice(&40u16.to_le_bytes());
    image.extend_from_slice(&1u16.to_le_bytes());
    image.extend_from_slice(&0u16.to_le_bytes());
    image.resize(64, 0);
    image.extend_from_slice(&[0u8; 40]);
    let path = dir.path().join("Legacy-x86.AppImage");
    std::fs::write(&path, image).unwrap();

    let info = inspect(&path).unwrap();
    assert_eq!((info.kind, info.arch), (AppImageKind::Type1, Arch::I686));
}

#[test]
fn accepts_a_two_megabyte_elf_runtime() {
    let dir = tempfile::tempdir().unwrap();
    let full = Fixture::app("org.example.LargeRuntime", "Large Runtime", "1.0").bytes();
    let payload_start = full.windows(4).position(|bytes| bytes == b"hsqs").unwrap();
    let mut image = full[..payload_start].to_vec();
    let section_table = u64::from_le_bytes(image[40..48].try_into().unwrap()) as usize;
    let key_section = section_table + 4 * 64;
    let runtime_end = 2 * 1024 * 1024;
    image[key_section + 24..key_section + 32]
        .copy_from_slice(&((runtime_end - 8192) as u64).to_le_bytes());
    image.resize(runtime_end, 0);
    image.extend_from_slice(&full[payload_start..]);
    let path = dir.path().join("LargeRuntime.AppImage");
    std::fs::write(&path, image).unwrap();

    let info = inspect(&path).unwrap();
    assert_eq!(info.app_id, "org.example.LargeRuntime");
}

#[test]
fn metadata_sections_respect_the_size_limit_boundary() {
    let dir = tempfile::tempdir().unwrap();
    let update_info = "zsync|https://example.org/section.zsync";
    let max_section_len = 1024 * 1024;

    for (size, expected) in [
        (max_section_len, Some(update_info)),
        (max_section_len + 1, None),
    ] {
        let mut image = Fixture::default()
            .type1()
            .update_info(update_info)
            .runtime();
        let section_table = u64::from_le_bytes(image[40..48].try_into().unwrap()) as usize;
        let update_section = section_table + 2 * 64;
        let update_offset = u64::from_le_bytes(
            image[update_section + 24..update_section + 32]
                .try_into()
                .unwrap(),
        ) as usize;
        image[update_section + 32..update_section + 40]
            .copy_from_slice(&(size as u64).to_le_bytes());
        image.resize(update_offset + size, 0);
        let path = dir.path().join(format!("Section-{size}.AppImage"));
        std::fs::write(&path, image).unwrap();
        let file = File::open(&path).unwrap();

        let parsed = runtime::read(&file, file.metadata().unwrap().len()).unwrap();
        assert_eq!(parsed.update_info.as_deref(), expected);
    }
}
