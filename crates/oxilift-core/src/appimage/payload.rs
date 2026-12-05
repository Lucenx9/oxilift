//! Reads metadata out of the squashfs payload with `backhand`.

use std::collections::HashMap;
use std::fs::File;
use std::io::{BufReader, Read};
use std::path::{Component, Path, PathBuf};

use backhand::{FilesystemReader, InnerNode, SquashfsFileReader};

use super::{Icon, InspectError};
use crate::desktop_entry::DesktopFile;

const MAX_METADATA_FILE: usize = 4 * 1024 * 1024;
const MAX_SCANNED_BINARY: usize = 256 * 1024 * 1024;
const MAX_SYMLINK_HOPS: usize = 8;

/// Everything Oxilift needs from inside the payload.
#[derive(Debug, Default)]
pub(super) struct Payload {
    pub compression: Option<String>,
    pub desktop_name: Option<String>,
    pub desktop: Option<DesktopFile>,
    pub appstream: Option<AppStream>,
    pub icon: Option<Icon>,
    pub glibc: Option<(u32, u32)>,
    pub self_updating: bool,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct AppStream {
    pub id: Option<String>,
    pub name: Option<String>,
    pub summary: Option<String>,
    pub version: Option<String>,
}

pub(super) fn read(file: File, offset: u64) -> Result<Payload, InspectError> {
    let fs = FilesystemReader::from_reader_with_offset(BufReader::new(file), offset)
        .map_err(|e| InspectError::Payload(e.to_string()))?;
    let tree = Tree::new(&fs);

    let (desktop_name, desktop) = match tree.root_desktop_file() {
        Some(path) => {
            let text = tree.read_text(&path);
            let name = path.file_name().map(|n| n.to_string_lossy().into_owned());
            (name, text.map(|t| DesktopFile::parse(&t)))
        }
        None => (None, None),
    };
    let appstream = tree.appstream();
    let icon_name = desktop
        .as_ref()
        .and_then(|d| d.main("Icon").map(str::to_owned));
    let exec = desktop
        .as_ref()
        .and_then(|d| d.main("Exec"))
        .and_then(|e| e.split_whitespace().next())
        .map(str::to_owned);

    Ok(Payload {
        compression: fs.compressor.map(|c| format!("{c:?}").to_lowercase()),
        icon: tree.icon(icon_name.as_deref()),
        glibc: tree.glibc_requirement(exec.as_deref()),
        self_updating: tree.has_suffix("resources/app-update.yml"),
        desktop_name,
        desktop,
        appstream,
    })
}

/// Path index over the squashfs nodes, with symlink resolution.
struct Tree<'a, 'b> {
    fs: &'a FilesystemReader<'b>,
    nodes: HashMap<PathBuf, &'a InnerNode<SquashfsFileReader>>,
}

impl<'a, 'b> Tree<'a, 'b> {
    fn new(fs: &'a FilesystemReader<'b>) -> Self {
        let nodes = fs.files().map(|n| (n.fullpath.clone(), &n.inner)).collect();
        Self { fs, nodes }
    }

    fn resolve(&self, path: &Path) -> Option<(PathBuf, &'a SquashfsFileReader)> {
        let mut current = path.to_path_buf();
        for _ in 0..MAX_SYMLINK_HOPS {
            match self.nodes.get(&current)? {
                InnerNode::File(f) => return Some((current, f)),
                InnerNode::Symlink(link) => {
                    let base = current.parent().unwrap_or(Path::new("/"));
                    current = normalize(&base.join(&link.link));
                }
                _ => return None,
            }
        }
        None
    }

    fn read(&self, path: &Path, limit: usize) -> Option<Vec<u8>> {
        let (_, file) = self.resolve(path)?;
        if file.file_len() > limit {
            return None;
        }
        let mut buf = Vec::with_capacity(file.file_len());
        self.fs
            .file(file)
            .reader_checked()
            .ok()?
            .read_to_end(&mut buf)
            .ok()?;
        Some(buf)
    }

    fn read_text(&self, path: &Path) -> Option<String> {
        self.read(path, MAX_METADATA_FILE)
            .map(|b| String::from_utf8_lossy(&b).into_owned())
    }

    fn root_desktop_file(&self) -> Option<PathBuf> {
        let mut candidates: Vec<&PathBuf> = self
            .nodes
            .keys()
            .filter(|p| p.parent() == Some(Path::new("/")))
            .filter(|p| p.extension().is_some_and(|e| e == "desktop"))
            .collect();
        candidates.sort();
        candidates.first().map(|p| (*p).clone())
    }

    fn appstream(&self) -> Option<AppStream> {
        let mut paths: Vec<&PathBuf> = self
            .nodes
            .keys()
            .filter(|p| {
                let s = p.to_string_lossy();
                (s.starts_with("/usr/share/metainfo/") || s.starts_with("/usr/share/appdata/"))
                    && (s.ends_with(".appdata.xml") || s.ends_with(".metainfo.xml"))
            })
            .collect();
        paths.sort();
        let text = self.read_text(paths.first()?)?;
        parse_appstream(&text)
    }

    fn icon(&self, icon_name: Option<&str>) -> Option<Icon> {
        if let Some(icon) = self.read_icon(Path::new("/.DirIcon")) {
            return Some(icon);
        }
        let name = icon_name?;
        let bundled = self.icon_in(Path::new("/"), name);
        if name.contains('/') {
            return bundled;
        }
        bundled
            .or_else(|| self.themed_icon(name))
            .or_else(|| self.icon_in(Path::new("/usr/share/pixmaps"), name))
    }

    fn icon_in(&self, dir: &Path, name: &str) -> Option<Icon> {
        std::iter::once(dir.join(name))
            .chain(
                ["svg", "png"]
                    .into_iter()
                    .map(|ext| dir.join(format!("{name}.{ext}"))),
            )
            .find_map(|path| self.read_icon(&normalize(&path)))
    }

    /// Largest bundled hicolor icon that matches the name.
    fn themed_icon(&self, name: &str) -> Option<Icon> {
        let mut themed: Vec<(u32, &PathBuf)> = self
            .nodes
            .keys()
            .filter(|p| p.starts_with("/usr/share/icons/hicolor"))
            .filter(|p| {
                p.file_name().is_some_and(|f| f == name) || p.file_stem().is_some_and(|s| s == name)
            })
            .map(|p| (hicolor_rank(p), p))
            .collect();
        themed.sort();
        themed.iter().rev().find_map(|(_, p)| self.read_icon(p))
    }

    fn read_icon(&self, path: &Path) -> Option<Icon> {
        Icon::from_bytes(self.read(path, MAX_METADATA_FILE)?)
    }

    /// Highest `GLIBC_x.y` symbol version referenced by the main binary.
    fn glibc_requirement(&self, exec: Option<&str>) -> Option<(u32, u32)> {
        let mut candidates = vec![PathBuf::from("/AppRun")];
        if let Some(exec) = exec.filter(|e| !e.contains("AppRun")) {
            let name = Path::new(exec).file_name()?;
            candidates.insert(0, Path::new("/usr/bin").join(name));
            candidates.insert(1, Path::new("/").join(name));
        }
        candidates
            .iter()
            .filter_map(|p| self.read(p, MAX_SCANNED_BINARY))
            .filter(|bytes| bytes.starts_with(b"\x7fELF"))
            .find_map(|bytes| max_glibc(&bytes))
    }

    fn has_suffix(&self, suffix: &str) -> bool {
        self.nodes.keys().any(|p| p.ends_with(suffix))
    }
}

fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::from("/");
    for comp in path.components() {
        match comp {
            Component::ParentDir => {
                out.pop();
            }
            Component::Normal(c) => out.push(c),
            _ => {}
        }
    }
    out
}

/// Sort key for hicolor paths: scalable first, then by pixel size.
fn hicolor_rank(path: &Path) -> u32 {
    let s = path.to_string_lossy();
    if s.contains("/scalable/") {
        return u32::MAX;
    }
    s.split('/')
        .find_map(|seg| seg.split_once('x').and_then(|(w, _)| w.parse().ok()))
        .unwrap_or(0)
}

pub(super) fn max_glibc(bytes: &[u8]) -> Option<(u32, u32)> {
    const NEEDLE: &[u8] = b"GLIBC_2.";
    let mut best: Option<(u32, u32)> = None;
    let mut i = 0;
    while let Some(pos) = find(&bytes[i..], NEEDLE) {
        let start = i + pos + NEEDLE.len();
        let digits: String = bytes[start..]
            .iter()
            .take_while(|b| b.is_ascii_digit())
            .map(|&b| char::from(b))
            .collect();
        if let Ok(minor) = digits.parse::<u32>() {
            best = best.max(Some((2, minor)));
        }
        i = start;
    }
    best
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

pub(super) fn parse_appstream(xml: &str) -> Option<AppStream> {
    let doc = roxmltree::Document::parse(xml).ok()?;
    let root = doc.root_element();
    let child_text = |tag: &str| {
        root.children()
            .find(|n| {
                n.has_tag_name(tag)
                    && n.attribute(("http://www.w3.org/XML/1998/namespace", "lang"))
                        .is_none()
            })
            .and_then(|n| n.text())
            .map(|t| t.trim().to_owned())
            .filter(|t| !t.is_empty())
    };
    let version = root
        .descendants()
        .find(|n| n.has_tag_name("release"))
        .and_then(|n| n.attribute("version"))
        .map(str::to_owned);
    Some(AppStream {
        id: child_text("id"),
        name: child_text("name"),
        summary: child_text("summary"),
        version,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn glibc_scan_takes_maximum() {
        let bin = b"\x7fELF....GLIBC_2.17\0GLIBC_2.34\0GLIBC_2.2.5\0";
        assert_eq!(max_glibc(bin), Some((2, 34)));
        assert_eq!(max_glibc(b"nothing"), None);
    }

    #[test]
    fn appstream_reads_first_release() {
        let xml = r#"<?xml version="1.0"?>
<component type="desktop-application">
  <id>md.obsidian.Obsidian</id>
  <name>Obsidian</name>
  <name xml:lang="it">Ossidiana</name>
  <summary>Markdown knowledge base</summary>
  <releases><release version="1.7.4" date="2024-10-01"/><release version="1.7.3"/></releases>
</component>"#;
        let a = parse_appstream(xml);
        assert_eq!(
            a,
            Some(AppStream {
                id: Some("md.obsidian.Obsidian".into()),
                name: Some("Obsidian".into()),
                summary: Some("Markdown knowledge base".into()),
                version: Some("1.7.4".into()),
            })
        );
    }

    #[test]
    fn normalize_resolves_parent_segments() {
        assert_eq!(
            normalize(Path::new("/usr/share/../share/icons/a.png")),
            PathBuf::from("/usr/share/icons/a.png")
        );
    }
}
