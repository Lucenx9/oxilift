#![no_main]

use libfuzzer_sys::fuzz_target;
use oxilift_core::{appimage, testing::Fixture};
use std::sync::OnceLock;

static BASE_IMAGE: OnceLock<Vec<u8>> = OnceLock::new();

fn base_image() -> &'static [u8] {
    BASE_IMAGE.get_or_init(|| {
        Fixture::app("org.oxilift.Fuzz", "Oxilift Fuzz", "1.0")
            .file(
                "usr/share/metainfo/org.oxilift.Fuzz.metainfo.xml",
                br#"<component type="desktop-application">
                    <id>org.oxilift.Fuzz</id>
                    <name>Oxilift Fuzz</name>
                    <summary>AppImage parser fuzz fixture</summary>
                    <releases><release version="1.0"/></releases>
                </component>"#,
            )
            .signed()
            .update_info("gh-releases-zsync|example|oxilift|latest|Oxilift-*.AppImage.zsync")
            .bytes()
    })
}

fn candidate(data: &[u8]) -> Vec<u8> {
    if data.starts_with(b"\x7fELF") {
        return data.to_vec();
    }
    let Some((&mode, input)) = data.split_first() else {
        return base_image().to_vec();
    };

    match mode % 4 {
        0 => input.to_vec(),
        1 => {
            let mut image = base_image().to_vec();
            let (mutations, _) = input.as_chunks::<3>();
            for mutation in mutations {
                let offset = u16::from_le_bytes([mutation[0], mutation[1]]) as usize % image.len();
                image[offset] ^= mutation[2];
            }
            image
        }
        2 => {
            let mut image = base_image().to_vec();
            let end = input
                .get(..2)
                .map(|bytes| u16::from_le_bytes([bytes[0], bytes[1]]) as usize)
                .unwrap_or_default()
                % (image.len() + 1);
            image.truncate(end);
            image
        }
        _ => {
            let mut image = base_image().to_vec();
            image.extend_from_slice(input);
            image
        }
    }
}

fuzz_target!(|data: &[u8]| {
    let dir = tempfile::tempdir().expect("create fuzz directory");
    let path = dir.path().join("candidate.AppImage");
    std::fs::write(&path, candidate(data)).expect("write fuzz input");
    let _ = appimage::inspect(&path);
});
