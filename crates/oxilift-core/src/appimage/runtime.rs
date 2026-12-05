//! The AppImage runtime: the ELF executable in front of the payload.
//!
//! Only the ELF headers and the sections the AppImage spec defines are read;
//! the runtime is never executed.

use std::fs::File;
use std::os::unix::fs::FileExt;

use goblin::container::Ctx;
use goblin::elf::{header, section_header, Elf, ProgramHeader, SectionHeader};

use super::{AppImageKind, Arch, InspectError, Signature};

/// The runtime prefix is a few hundred KiB; refuse to slurp absurd headers.
const MAX_RUNTIME_LEN: u64 = 64 * 1024 * 1024;
/// Bound individual metadata sections (`.shstrtab`, `.upd_info`, signatures).
const MAX_SECTION_LEN: u64 = 1024 * 1024;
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
    let ctx = elf_ctx(&hdr)?;
    let reader = ElfReader { file, size };
    let ph_table = ElfTable::program(&hdr, ctx)?;
    let phdrs = reader.parse_table(&ph_table, |bytes, count| {
        ProgramHeader::parse(bytes, 0, count, ctx)
    })?;
    let sh_table = reader.section_table(&hdr, ctx)?;
    let shdrs = reader.parse_table(&sh_table, |bytes, count| {
        SectionHeader::parse_from(bytes, 0, count, ctx)
    })?;
    let runtime_end = headers_end(&ph_table, &sh_table).max(data_end(&shdrs, &phdrs));
    if runtime_end > MAX_RUNTIME_LEN.min(size) {
        return Err(InspectError::NotAppImage(
            "ELF headers point past end of file".into(),
        ));
    }

    let sections = Sections {
        file,
        shdrs: &shdrs,
        limit: runtime_end,
        strtab: read_shstrtab(file, &hdr, &shdrs, runtime_end),
    };
    let signature = Signature {
        signed: sections.get(".sha256_sig").is_some_and(|b| has_content(&b)),
        has_key: sections.get(".sig_key").is_some_and(|b| has_content(&b)),
    };
    let mut update_info = sections.get(".upd_info").and_then(|b| c_string(&b));
    let filesystem = match kind {
        AppImageKind::Type2 => filesystem_at(file, runtime_end)?,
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

fn elf_ctx(hdr: &header::Header) -> Result<Ctx, InspectError> {
    let container = hdr
        .container()
        .map_err(|e| InspectError::NotAppImage(e.to_string()))?;
    let endian = hdr
        .endianness()
        .map_err(|e| InspectError::NotAppImage(e.to_string()))?;
    Ok(Ctx::new(container, endian))
}

struct ElfTable {
    offset: u64,
    count: usize,
    entsize: usize,
}

impl ElfTable {
    fn program(hdr: &header::Header, ctx: Ctx) -> Result<Self, InspectError> {
        let count = usize::from(hdr.e_phnum);
        let entsize = checked_entsize(hdr.e_phentsize, ProgramHeader::size(ctx), count > 0)?;
        Ok(Self {
            offset: hdr.e_phoff,
            count,
            entsize,
        })
    }

    fn end(&self) -> u64 {
        self.offset.saturating_add(self.byte_len())
    }

    fn byte_len(&self) -> u64 {
        (self.count as u64).saturating_mul(self.entsize as u64)
    }
}

fn checked_entsize(actual: u16, expected: usize, has_entries: bool) -> Result<usize, InspectError> {
    if !has_entries {
        return Ok(0);
    }
    if usize::from(actual) != expected {
        return Err(InspectError::NotAppImage(
            "unsupported ELF header entry size".into(),
        ));
    }
    Ok(expected)
}

struct ElfReader<'a> {
    file: &'a File,
    size: u64,
}

impl ElfReader<'_> {
    fn section_table(&self, hdr: &header::Header, ctx: Ctx) -> Result<ElfTable, InspectError> {
        let mut count = usize::from(hdr.e_shnum);
        let has_table = count > 0 || hdr.e_shoff != 0;
        let entsize = checked_entsize(hdr.e_shentsize, SectionHeader::size(ctx), has_table)?;
        if count == 0 && hdr.e_shoff != 0 {
            // ELF extended numbering: real section count is in section 0's sh_size.
            let first = ElfTable {
                offset: hdr.e_shoff,
                count: 1,
                entsize,
            };
            let sh0 = self.parse_table(&first, |bytes, _| {
                SectionHeader::parse_from(bytes, 0, 1, ctx)
            })?;
            count = usize::try_from(sh0.first().map_or(0, |s| s.sh_size)).map_err(|_| {
                InspectError::NotAppImage("ELF headers point past end of file".into())
            })?;
        }
        Ok(ElfTable {
            offset: hdr.e_shoff,
            count,
            entsize,
        })
    }

    fn parse_table<T>(
        &self,
        table: &ElfTable,
        parse: impl FnOnce(&[u8], usize) -> goblin::error::Result<Vec<T>>,
    ) -> Result<Vec<T>, InspectError> {
        if table.count == 0 {
            return Ok(Vec::new());
        }
        let len = self.table_len(table)?;
        let bytes = read_at(self.file, table.offset, len)?;
        parse(&bytes, table.count).map_err(|e| InspectError::NotAppImage(e.to_string()))
    }

    fn table_len(&self, table: &ElfTable) -> Result<usize, InspectError> {
        let byte_len = table.byte_len();
        let in_bounds = byte_len > 0 && table.end() <= MAX_RUNTIME_LEN.min(self.size);
        if !in_bounds {
            return Err(InspectError::NotAppImage(
                "ELF headers point past end of file".into(),
            ));
        }
        usize::try_from(byte_len)
            .map_err(|_| InspectError::NotAppImage("ELF headers point past end of file".into()))
    }
}

struct Sections<'a> {
    file: &'a File,
    shdrs: &'a [SectionHeader],
    limit: u64,
    strtab: Option<Vec<u8>>,
}

impl Sections<'_> {
    fn get(&self, name: &str) -> Option<Vec<u8>> {
        let strtab = self.strtab.as_deref()?;
        let sh = self
            .shdrs
            .iter()
            .find(|sh| matches_section_name(strtab, sh.sh_name, name))?;
        read_section(self.file, sh, self.limit)
    }
}

fn read_shstrtab(
    file: &File,
    hdr: &header::Header,
    shdrs: &[SectionHeader],
    limit: u64,
) -> Option<Vec<u8>> {
    let idx = if hdr.e_shstrndx == section_header::SHN_XINDEX as u16 {
        usize::try_from(shdrs.first()?.sh_link).ok()?
    } else {
        usize::from(hdr.e_shstrndx)
    };
    let sh = shdrs.get(idx).filter(|_| idx != 0)?;
    read_section(file, sh, limit)
}

fn matches_section_name(strtab: &[u8], offset: usize, name: &str) -> bool {
    let target = name.as_bytes();
    strtab
        .get(offset..)
        .is_some_and(|rest| rest.starts_with(target) && rest.get(target.len()) == Some(&0))
}

fn read_section(file: &File, sh: &SectionHeader, limit: u64) -> Option<Vec<u8>> {
    if sh.sh_type == section_header::SHT_NOBITS || sh.sh_size > MAX_SECTION_LEN {
        return None;
    }
    let end = sh.sh_offset.checked_add(sh.sh_size)?;
    if end > limit {
        return None;
    }
    let len = usize::try_from(sh.sh_size).ok()?;
    read_at(file, sh.sh_offset, len).ok()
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
fn headers_end(ph_table: &ElfTable, sh_table: &ElfTable) -> u64 {
    ph_table.end().max(sh_table.end()).max(EHDR_LEN as u64)
}

/// End of the furthest section or segment with file contents.
fn data_end(shdrs: &[SectionHeader], phdrs: &[ProgramHeader]) -> u64 {
    let sections = shdrs
        .iter()
        .filter(|sh| sh.sh_type != section_header::SHT_NOBITS)
        .map(|sh| sh.sh_offset.saturating_add(sh.sh_size));
    let segments = phdrs
        .iter()
        .map(|ph| ph.p_offset.saturating_add(ph.p_filesz));
    sections.chain(segments).max().unwrap_or(0)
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
