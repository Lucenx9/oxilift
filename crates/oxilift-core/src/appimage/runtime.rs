//! The AppImage runtime: the ELF executable in front of the payload.
//!
//! Only the ELF headers and the sections the AppImage spec defines are read;
//! the runtime is never executed.

use std::fs::File;
use std::os::unix::fs::FileExt;

use goblin::elf::{header, section_header, Elf};

use super::{AppImageKind, Arch, InspectError, Signature};

/// The runtime prefix is a few hundred KiB; refuse to slurp absurd headers.
const MAX_RUNTIME_LEN: u64 = 64 * 1024 * 1024;
/// Large enough for both ELF32 (52) and ELF64 (64) headers.
const EHDR_LEN: usize = 64;
/// Type 1 images store update info at a fixed ISO 9660 offset.
const TYPE1_UPDATE_INFO: (u64, usize) = (33651, 512);

#[derive(Debug)]
pub(super) enum Filesystem {
    Squashfs(u64),
    Dwarfs(u64),
    Iso9660,
}

#[derive(Debug)]
pub(super) struct Runtime {
    pub kind: AppImageKind,
    pub arch: Arch,
    pub filesystem: Filesystem,
    pub update_info: Option<String>,
    pub signature: Signature,
}

pub(super) fn read(file: &File, size: u64) -> Result<Runtime, InspectError> {
    let mut ident = [0u8; EHDR_LEN];
    file.read_exact_at(&mut ident, 0)
        .map_err(|_| InspectError::NotAppImage("file is too small".into()))?;
    let kind = appimage_kind(&ident)?;
    let hdr = Elf::parse_header(&ident).map_err(|e| InspectError::NotAppImage(e.to_string()))?;
    let runtime_len = headers_end(&hdr);
    if runtime_len > MAX_RUNTIME_LEN || runtime_len > size {
        return Err(InspectError::NotAppImage(
            "ELF headers point past end of file".into(),
        ));
    }
    let mut prefix = vec![0u8; usize::try_from(runtime_len).unwrap_or(0)];
    file.read_exact_at(&mut prefix, 0)?;
    let elf = Elf::parse(&prefix).map_err(|e| InspectError::NotAppImage(e.to_string()))?;
    let section = |name: &str| section_bytes(&elf, &prefix, name);

    let signature = Signature {
        signed: section(".sha256_sig").is_some_and(has_content),
        has_key: section(".sig_key").is_some_and(has_content),
    };
    let mut update_info = section(".upd_info").and_then(c_string);
    let filesystem = match kind {
        AppImageKind::Type2 => {
            let offset = runtime_len.max(data_end(&elf));
            filesystem_at(file, offset)?
        }
        AppImageKind::Type1 => {
            update_info = update_info.or_else(|| type1_update_info(file));
            Filesystem::Iso9660
        }
    };

    Ok(Runtime {
        kind,
        arch: Arch::from_elf_machine(hdr.e_machine),
        filesystem,
        update_info,
        signature,
    })
}

fn appimage_kind(ident: &[u8]) -> Result<AppImageKind, InspectError> {
    if &ident[..4] != header::ELFMAG {
        return Err(InspectError::NotAppImage("not an ELF executable".into()));
    }
    match &ident[8..11] {
        [b'A', b'I', 1] => Ok(AppImageKind::Type1),
        [b'A', b'I', 2] => Ok(AppImageKind::Type2),
        _ => Err(InspectError::NotAppImage("missing AppImage magic".into())),
    }
}

/// End of the section and program header tables.
fn headers_end(hdr: &header::Header) -> u64 {
    let sh_end = hdr
        .e_shoff
        .saturating_add(u64::from(hdr.e_shnum) * u64::from(hdr.e_shentsize));
    let ph_end = hdr
        .e_phoff
        .saturating_add(u64::from(hdr.e_phnum) * u64::from(hdr.e_phentsize));
    sh_end.max(ph_end).max(EHDR_LEN as u64)
}

/// End of the furthest section or segment with file contents.
fn data_end(elf: &Elf) -> u64 {
    let sections = elf
        .section_headers
        .iter()
        .filter(|sh| sh.sh_type != section_header::SHT_NOBITS)
        .map(|sh| sh.sh_offset.saturating_add(sh.sh_size));
    let segments = elf
        .program_headers
        .iter()
        .map(|ph| ph.p_offset.saturating_add(ph.p_filesz));
    sections.chain(segments).max().unwrap_or(0)
}

fn section_bytes<'a>(elf: &Elf, prefix: &'a [u8], name: &str) -> Option<&'a [u8]> {
    let sh = elf
        .section_headers
        .iter()
        .find(|sh| elf.shdr_strtab.get_at(sh.sh_name) == Some(name))?;
    if sh.sh_type == section_header::SHT_NOBITS {
        return None;
    }
    prefix.get(sh.file_range()?)
}

fn type1_update_info(file: &File) -> Option<String> {
    read_at(file, TYPE1_UPDATE_INFO.0, TYPE1_UPDATE_INFO.1)
        .ok()
        .as_deref()
        .and_then(c_string)
}

fn filesystem_at(file: &File, offset: u64) -> Result<Filesystem, InspectError> {
    let magic = read_at(file, offset, 6)
        .map_err(|_| InspectError::Payload(format!("missing filesystem at offset {offset}")))?;
    match magic.as_slice() {
        b"DWARFS" => Ok(Filesystem::Dwarfs(offset)),
        [b'h', b's', b'q', b's', ..] => Ok(Filesystem::Squashfs(offset)),
        _ => Err(InspectError::Payload(format!(
            "unknown filesystem at offset {offset}"
        ))),
    }
}

fn read_at(file: &File, offset: u64, len: usize) -> std::io::Result<Vec<u8>> {
    let mut buf = vec![0u8; len];
    file.read_exact_at(&mut buf, offset)?;
    Ok(buf)
}

/// NUL-terminated, whitespace-trimmed string; `None` when empty.
fn c_string(bytes: &[u8]) -> Option<String> {
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    let s = String::from_utf8_lossy(&bytes[..end]).trim().to_owned();
    (!s.is_empty()).then_some(s)
}

fn has_content(bytes: &[u8]) -> bool {
    bytes.iter().any(|&b| b != 0)
}
