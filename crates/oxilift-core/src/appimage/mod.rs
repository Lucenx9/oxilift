//! AppImage inspection.
//!
//! [`inspect`] is the whole interface: it parses the runtime ELF, reads the
//! filesystem payload in place and returns an [`AppImageInfo`]. The AppImage is
//! never executed and nothing is extracted to disk.

mod payload;
mod runtime;

pub(crate) fn dwarfs_readers_available() -> bool {
    payload::dwarfs::readers_available()
}

#[cfg(test)]
#[path = "tests/metadata_boundaries.rs"]
mod metadata_boundaries_tests;
#[cfg(test)]
#[path = "tests/payload_boundaries.rs"]
mod payload_boundaries_tests;
#[cfg(test)]
#[path = "tests/runtime_boundaries.rs"]
mod runtime_boundaries_tests;

use std::fs::File;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use goblin::elf::header::{EM_LOONGARCH, EM_PPC64, EM_RISCV, EM_S390};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::desktop_entry::{value_is_blank, DesktopFile};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AppImageKind {
    Type1,
    Type2,
}

impl std::fmt::Display for AppImageKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Type1 => "Type 1",
            Self::Type2 => "Type 2",
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Arch {
    X86_64,
    Aarch64,
    Armhf,
    I686,
    Other(u16),
}

// Other architectures are listed so their images never pass as unmarked ones.
pub(crate) const ARCH_ALIASES: [(Arch, &[&str]); 8] = [
    (Arch::X86_64, &["x86_64", "x86-64", "amd64", "x64"]),
    (Arch::Aarch64, &["aarch64", "arm64"]),
    (
        Arch::Armhf,
        &["armhf", "arm32", "armv7", "armv7l", "armv7hf"],
    ),
    (Arch::I686, &["i386", "i486", "i586", "i686", "ia32", "x86"]),
    (Arch::Other(EM_RISCV), &["riscv64"]),
    (Arch::Other(EM_LOONGARCH), &["loong64", "loongarch64"]),
    (Arch::Other(EM_PPC64), &["ppc64le", "ppc64el"]),
    (Arch::Other(EM_S390), &["s390x"]),
];

impl Arch {
    fn from_elf_machine(machine: u16) -> Self {
        use goblin::elf::header::{EM_386, EM_AARCH64, EM_ARM, EM_X86_64};
        match machine {
            EM_X86_64 => Self::X86_64,
            EM_AARCH64 => Self::Aarch64,
            EM_ARM => Self::Armhf,
            EM_386 => Self::I686,
            other => Self::Other(other),
        }
    }

    /// Architecture of the machine Oxilift runs on.
    pub fn host() -> Self {
        match std::env::consts::ARCH {
            "x86_64" => Self::X86_64,
            "aarch64" => Self::Aarch64,
            "arm" => Self::Armhf,
            "x86" => Self::I686,
            _ => Self::Other(0),
        }
    }
}

impl std::fmt::Display for Arch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::X86_64 => f.write_str("x86_64"),
            Self::Aarch64 => f.write_str("aarch64"),
            Self::Armhf => f.write_str("armhf"),
            Self::I686 => f.write_str("i686"),
            Self::Other(m) => write!(f, "elf-machine-{m}"),
        }
    }
}

/// Presence of the embedded signature sections. Oxilift reports presence
/// only; it does not validate GPG signatures.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Signature {
    pub signed: bool,
    pub has_key: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum IconFormat {
    Png,
    Svg,
}

#[derive(Clone, PartialEq, Eq)]
pub struct Icon {
    pub format: IconFormat,
    pub bytes: Vec<u8>,
    /// Pixel width for PNG icons.
    pub size: Option<u32>,
}

impl std::fmt::Debug for Icon {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Icon")
            .field("format", &self.format)
            .field("bytes", &self.bytes.len())
            .field("size", &self.size)
            .finish()
    }
}

impl Icon {
    /// Sniffs PNG/SVG by content; anything else is rejected.
    pub fn from_bytes(bytes: Vec<u8>) -> Option<Self> {
        const PNG: &[u8] = b"\x89PNG\r\n\x1a\n";
        if bytes.starts_with(PNG) {
            let size = bytes
                .get(16..20)
                .and_then(|b| b.try_into().ok())
                .map(u32::from_be_bytes);
            return Some(Self {
                format: IconFormat::Png,
                bytes,
                size,
            });
        }
        let head = String::from_utf8_lossy(&bytes[..bytes.len().min(16 * 1024)]).to_lowercase();
        head.contains("<svg").then_some(Self {
            format: IconFormat::Svg,
            bytes,
            size: None,
        })
    }

    pub fn extension(&self) -> &'static str {
        match self.format {
            IconFormat::Png => "png",
            IconFormat::Svg => "svg",
        }
    }
}

/// Everything known about an AppImage file without running it.
#[derive(Debug, Clone)]
pub struct AppImageInfo {
    pub path: PathBuf,
    pub kind: AppImageKind,
    pub arch: Arch,
    pub size: u64,
    /// Lowercase hex SHA-256 of the whole file.
    pub sha256: String,
    /// Squashfs codec, or `DwarFS` for a payload with per-block codecs.
    pub compression: Option<String>,
    /// Reverse-DNS id when the AppImage declares one, else a slug of the name.
    pub app_id: String,
    /// AppStream component ID or reverse-DNS desktop ID, before slugging.
    pub declared_id: Option<String>,
    pub name: String,
    pub version: Option<String>,
    pub summary: Option<String>,
    pub categories: Vec<String>,
    pub mime_types: Vec<String>,
    /// The embedded `.desktop` file, used as the template for integration.
    pub desktop_entry: Option<DesktopFile>,
    pub icon: Option<Icon>,
    /// Raw `.upd_info` string, e.g. `gh-releases-zsync|owner|repo|latest|*.zsync`.
    pub update_info: Option<String>,
    pub signature: Signature,
    /// Highest `GLIBC_2.x` the main binary needs, when determinable.
    pub glibc_required: Option<(u32, u32)>,
    /// Heuristic: the app ships its own updater (electron-updater).
    pub self_updating: bool,
}

impl AppImageInfo {
    /// The raw packaged name when the display name had to use a fallback.
    pub(crate) fn blank_desktop_name(&self) -> Option<&str> {
        self.desktop_entry
            .as_ref()
            .and_then(|desktop| desktop.main("Name"))
            .filter(|name| value_is_blank(name))
    }
}

#[derive(Debug, thiserror::Error)]
pub enum InspectError {
    #[error("cannot read file: {0}")]
    Io(#[from] io::Error),
    #[error("not an AppImage: {0}")]
    NotAppImage(String),
    #[error("unreadable AppImage payload: {0}")]
    Payload(String),
}

/// Inspects the AppImage at `path`. Reads the whole file once (for the
/// SHA-256), so call it off the UI thread.
pub fn inspect(path: &Path) -> Result<AppImageInfo, InspectError> {
    inspect_with_filename(path, None)
}

/// Read from `path`, using the original filename for metadata fallbacks on rollback.
pub(crate) fn inspect_with_filename(
    path: &Path,
    filename: Option<&str>,
) -> Result<AppImageInfo, InspectError> {
    let file = crate::fsutil::open_regular_follow(path)?
        .ok_or_else(|| InspectError::NotAppImage("not a regular file".into()))?;
    inspect_file(path, file, filename)
}

pub(crate) fn inspect_file(
    path: &Path,
    file: File,
    filename: Option<&str>,
) -> Result<AppImageInfo, InspectError> {
    let size = file.metadata()?.len();
    let rt = runtime::read(&file, size)?;
    // The digest comes from the same open file as everything else, so a
    // file replaced at `path` meanwhile can't mix with these facts.
    let sha256 = sha256_at(&file)?;

    let payload = read_payload(file, &rt.filesystem, payload::Scope::Full)?;
    let path_name = path.file_name().unwrap_or_default().to_string_lossy();
    let facts = FileFacts {
        filename: filename.unwrap_or(&path_name),
        size,
        sha256,
    };
    Ok(assemble(path, facts, rt, payload))
}

/// Reads the root desktop entry for a direct launch using the reviewed descriptor.
pub(crate) fn requires_terminal(file: File) -> bool {
    let read = || -> Result<_, InspectError> {
        let rt = runtime::read(&file, file.metadata()?.len())?;
        read_payload(file, &rt.filesystem, payload::Scope::Desktop)
    };
    read().ok().and_then(|p| p.desktop).is_some_and(|d| {
        d.main("Terminal")
            .is_some_and(|s| s.eq_ignore_ascii_case("true"))
    })
}

/// Reads source links from metainfo tied to the installed desktop entry.
pub(crate) fn update_source_urls(path: &Path, installed_sha256: &str) -> Vec<String> {
    let read = || -> Result<_, InspectError> {
        let Some(file) = crate::fsutil::open_regular_follow(path)? else {
            return Ok(Vec::new());
        };
        let runtime = runtime::read(&file, file.metadata()?.len())?;
        let payload = read_payload(
            file.try_clone()?,
            &runtime.filesystem,
            payload::Scope::UpdateSource,
        )?;
        let urls = payload
            .appstream
            .map_or_else(Vec::new, |stream| stream.source_urls);
        if !urls.is_empty() && sha256_at(&file)? != installed_sha256 {
            return Ok(Vec::new());
        }
        Ok(urls)
    };
    read().unwrap_or_default()
}

fn read_payload(
    file: File,
    fs: &runtime::Filesystem,
    scope: payload::Scope,
) -> Result<payload::Payload, InspectError> {
    match *fs {
        runtime::Filesystem::Squashfs(offset) => payload::squashfs::read(file, offset, scope),
        runtime::Filesystem::Dwarfs(offset) => payload::dwarfs::read(file, offset, scope),
        runtime::Filesystem::Iso9660 => Ok(payload::Payload::default()),
    }
}

struct FileFacts<'a> {
    filename: &'a str,
    size: u64,
    sha256: String,
}

fn assemble(
    path: &Path,
    FileFacts {
        filename,
        size,
        sha256,
    }: FileFacts<'_>,
    rt: runtime::Runtime,
    p: payload::Payload,
) -> AppImageInfo {
    let desktop = p.desktop.as_ref();
    let stream = p.appstream.as_ref();

    let name = desktop
        .and_then(|d| d.main("Name"))
        .filter(|name| !value_is_blank(name))
        .map(str::to_owned)
        .or_else(|| stream.and_then(|s| s.name.clone()))
        .unwrap_or_else(|| name_from_filename(filename));
    let version = [
        desktop.and_then(|d| d.main("X-AppImage-Version")),
        stream.and_then(|s| s.version.as_deref()),
    ]
    .into_iter()
    .flatten()
    .find(|version| !version.trim().is_empty())
    .map(str::to_owned)
    .or_else(|| version_from_filename(filename));
    let (app_id, declared_id) = package_ids(&p, &name);
    let name = if name.trim().is_empty() {
        app_id.clone()
    } else {
        name
    };

    AppImageInfo {
        path: path.to_path_buf(),
        kind: rt.kind,
        arch: rt.arch,
        size,
        sha256,
        compression: p.compression,
        app_id,
        declared_id,
        summary: desktop
            .and_then(|d| d.main("Comment"))
            .map(str::to_owned)
            .or_else(|| stream.and_then(|s| s.summary.clone())),
        categories: desktop
            .map(|d| d.main_list("Categories"))
            .unwrap_or_default(),
        mime_types: desktop.map(|d| d.main_list("MimeType")).unwrap_or_default(),
        name,
        version,
        desktop_entry: p.desktop,
        icon: p.icon,
        update_info: rt.update_info,
        signature: rt.signature,
        glibc_required: p.glibc,
        self_updating: p.self_updating,
    }
}

fn package_ids(payload: &payload::Payload, name: &str) -> (String, Option<String>) {
    let desktop = payload
        .desktop_name
        .as_deref()
        .and_then(|n| n.strip_suffix(".desktop"));
    let component = payload
        .original_component_id
        .as_deref()
        .map(|id| id.trim_end_matches(".desktop"))
        .filter(|id| !id.is_empty());
    // Keep the historical storage ID for existing libraries.
    let id = desktop
        .filter(|id| id.contains('.'))
        .or(component)
        .or(desktop)
        .unwrap_or(name);
    let declared = component.or_else(|| desktop.filter(|id| reverse_dns_id(id)));
    (sanitize_id(id), declared.map(str::to_owned))
}

pub(crate) fn reverse_dns_id(id: &str) -> bool {
    id.split('.').count() >= 3
        && id.split('.').all(|part| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
        })
}

/// Lowercase hex SHA-256 of a file, streamed.
pub fn sha256_file(path: &Path) -> io::Result<String> {
    let file = crate::fsutil::open_regular_follow(path)?
        .ok_or_else(|| io::Error::other("expected a regular file"))?;
    sha256_at(&file)
}

/// Hashes a whole open file with positional reads (its offset is left
/// alone for other readers).
pub(crate) fn sha256_at(file: &File) -> io::Result<String> {
    use std::os::unix::fs::FileExt;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 1 << 16];
    let mut at = 0u64;
    loop {
        let n = file.read_at(&mut buf, at)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        at += n as u64;
    }
    Ok(hex::encode(hasher.finalize()))
}

/// Whether `path` looks like an AppImage (ELF + `AI` magic, type 1 or 2),
/// cheaply.
pub fn is_appimage(path: &Path) -> bool {
    crate::fsutil::open_regular_follow(path)
        .ok()
        .flatten()
        .is_some_and(has_appimage_magic)
}

pub(crate) fn has_appimage_magic(mut input: impl Read) -> bool {
    let mut head = [0u8; 11];
    input.read_exact(&mut head).is_ok()
        && head.starts_with(b"\x7fELF")
        && &head[8..10] == b"AI"
        && matches!(head[10], 1 | 2)
}

pub(crate) fn arch_from_header(bytes: &[u8]) -> Option<Arch> {
    if !has_appimage_magic(bytes) {
        return None;
    }
    let header = goblin::elf::Elf::parse_header(bytes).ok()?;
    Some(Arch::from_elf_machine(header.e_machine))
}

/// Keeps `[A-Za-z0-9._-]`, maps everything else to `-`.
pub fn sanitize_id(raw: &str) -> String {
    let id: String = raw
        .trim()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
                c
            } else {
                '-'
            }
        })
        .collect();
    let id = id.trim_matches(['-', '.']).to_owned();
    if id.is_empty() {
        "appimage".to_owned()
    } else {
        id
    }
}

/// Best-effort `(name, version)` from a file name like
/// `Obsidian-1.7.4.AppImage`. Only that extension is dropped: `Tool-1.2.3`
/// has none. Keep conventional prerelease suffixes such as `-rc.1`.
pub fn name_and_version_from_filename(name: &str) -> (String, Option<String>) {
    let stem = name
        .len()
        .checked_sub(".AppImage".len())
        .and_then(|i| name.split_at_checked(i))
        .filter(|(stem, ext)| !stem.trim().is_empty() && ext.eq_ignore_ascii_case(".AppImage"))
        .map_or(name, |(stem, _)| stem);
    // Keep the original stem for the fallback name.
    let versioned_stem = without_download_counters(stem);
    let parts: Vec<&str> = versioned_stem.split(['-', '_']).collect();
    // Keep historical name boundaries because the name can be the package ID.
    match parts.iter().position(|p| looks_like_version(p)) {
        Some(0) | None => (stem.to_owned(), spaced_version(&parts, None)),
        Some(i) => {
            let name = parts[..i].join(" ");
            let name = if name.trim().is_empty() {
                stem.to_owned()
            } else {
                name
            };
            if let Some(version) = spaced_version(&parts, Some(i)) {
                return (name, Some(version));
            }
            let mut version = parts[i].trim_start_matches(['v', 'V']).to_owned();
            append_prerelease(&mut version, &parts[i + 1..]);
            (name, Some(version))
        }
    }
}

// Installation can add another counter after the browser's " (1)".
pub(crate) fn without_download_counters(mut stem: &str) -> &str {
    while let Some((base, _)) = stem
        .strip_suffix(')')
        .and_then(|s| s.rsplit_once(" ("))
        .filter(|(_, n)| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
    {
        stem = base;
    }
    stem
}

fn spaced_version(parts: &[&str], explicit: Option<usize>) -> Option<String> {
    if !parts.iter().any(|part| part.contains(' ')) {
        return None;
    }
    let mut words = Vec::new();
    let mut limit = None;
    for (i, part) in parts.iter().enumerate() {
        let start = words.len();
        words.extend(part.split_ascii_whitespace());
        // A later toolchain version must not displace an explicit app version.
        if explicit == Some(i)
            && words
                .get(start)
                .is_some_and(|word| looks_like_version(word))
        {
            limit = Some(start + 1);
        }
    }
    complete_version(&words, limit.unwrap_or(words.len()))
}

fn complete_version(words: &[&str], limit: usize) -> Option<String> {
    let words = without_architecture(words);
    // Match a complete suffix so "Studio 2.0 Pro" stays a product name.
    // Try the base before any dotted number belonging to a prerelease.
    for (i, word) in words.iter().enumerate().take(limit).skip(1) {
        let number = word.trim_start_matches(['v', 'V']);
        let base = without_build_metadata(number);
        if !base.contains('.') || !prerelease_number(base) {
            continue;
        }
        let mut version = number.to_owned();
        let suffix = &words[i + 1..];
        if append_prerelease(&mut version, suffix) == suffix.len() {
            return Some(version);
        }
    }
    None
}

fn without_architecture<'a>(words: &'a [&'a str]) -> &'a [&'a str] {
    let known = |word: &str| {
        ARCH_ALIASES
            .iter()
            .any(|(_, aliases)| aliases.iter().any(|alias| word.eq_ignore_ascii_case(alias)))
    };
    match words {
        [rest @ .., x86, "64"] if x86.eq_ignore_ascii_case("x86") => rest,
        [rest @ .., arch] if known(arch) => rest,
        _ => words,
    }
}

fn looks_like_version(s: &str) -> bool {
    let s = s.trim_start_matches(['v', 'V']);
    s.contains('.') && s.chars().next().is_some_and(|c| c.is_ascii_digit())
}

/// Release tags must match the complete version, including any channel and build.
pub(crate) fn is_release_version(version: &str) -> bool {
    let base = match version.split_once('-') {
        Some((base, channel)) if prerelease_suffix(channel).is_some() => base,
        Some(_) => return false,
        None => without_build_metadata(version),
    };
    base.contains('.') && prerelease_number(base)
}

fn prerelease_suffix(part: &str) -> Option<&str> {
    let suffix = ["alpha", "beta", "rc"].into_iter().find_map(|label| {
        let (prefix, suffix) = part.split_at_checked(label.len())?;
        prefix.eq_ignore_ascii_case(label).then_some(suffix)
    })?;
    let number = without_build_metadata(suffix);
    (number.is_empty() || prerelease_number(number.strip_prefix(['.', '-']).unwrap_or(number)))
        .then_some(suffix)
}

/// Returns the number of tokens consumed by the prerelease.
fn append_prerelease(version: &mut String, parts: &[&str]) -> usize {
    let Some((&part, remaining)) = parts.split_first() else {
        return 0;
    };
    let Some(suffix) = prerelease_suffix(part) else {
        return 0;
    };
    version.push('-');
    version.push_str(part);
    if let Some(number) = remaining
        .first()
        .filter(|number| suffix.is_empty() && prerelease_number(without_build_metadata(number)))
    {
        version.push('-');
        version.push_str(number);
        return 2;
    }
    1
}

// Validate the numeric part separately, but keep the full token in the version.
fn without_build_metadata(token: &str) -> &str {
    token
        .split_once('+')
        .filter(|(_, build)| {
            build.split('.').all(|part| {
                !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_alphanumeric())
            })
        })
        .map_or(token, |(number, _)| number)
}

fn prerelease_number(s: &str) -> bool {
    s.split('.')
        .all(|number| !number.is_empty() && number.bytes().all(|byte| byte.is_ascii_digit()))
}

fn name_from_filename(name: &str) -> String {
    name_and_version_from_filename(name).0
}

pub(crate) fn version_from_filename(name: &str) -> Option<String> {
    name_and_version_from_filename(name).1
}

#[cfg(test)]
mod tests;
