//! Shared metadata selection over an in-image file and symlink index.

pub(super) mod dwarfs;
pub(super) mod squashfs;

use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};

use super::Icon;
use crate::desktop_entry::DesktopFile;

const MAX_METADATA_FILE: usize = 4 * 1024 * 1024;
const MAX_APPSTREAM_ALTERNATIVES: usize = 4;
const MAX_SCANNED_BINARY: usize = 256 * 1024 * 1024;
const MAX_SYMLINK_HOPS: usize = 8;
// Bound ancestor lookups even for paths supplied as arbitrary desktop entry text.
const MAX_LOOKUP_PATH: usize = 4096;

/// Everything Oxilift needs from inside the payload.
#[derive(Debug, Default)]
pub(super) struct Payload {
    pub compression: Option<String>,
    pub desktop_name: Option<String>,
    pub desktop: Option<DesktopFile>,
    pub appstream: Option<AppStream>,
    pub original_component_id: Option<String>,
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
    pub github_repo_hint: Option<String>,
    matches_desktop: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Scope {
    Desktop,
    Full,
}

trait FileReader {
    type File;
    fn read_file(&self, path: &Path, file: &Self::File, limit: usize) -> Option<Vec<u8>>;
}

enum Node<F> {
    File(F),
    Link(PathBuf),
}

struct Tree<R: FileReader> {
    reader: R,
    nodes: HashMap<PathBuf, Node<R::File>>,
}

impl<R: FileReader> Tree<R> {
    fn payload(&self, compression: Option<String>, scope: Scope) -> Payload {
        let (desktop_name, desktop) = self.read_root_desktop();
        let basic = Payload {
            desktop_name,
            desktop,
            compression,
            ..Payload::default()
        };
        if scope == Scope::Desktop {
            return basic;
        }
        let desktop = basic.desktop.as_ref();
        let desktop_name = basic.desktop_name.as_deref();
        let mut metainfo = self.metainfo_files();
        let first = metainfo
            .first()
            .and_then(|path| self.appstream(path, desktop_name));
        // Keep the historical component ID used by installed library records.
        let original_component_id = first.as_ref().and_then(|stream| stream.id.clone());
        let icon_name = desktop.and_then(|d| d.main("Icon").map(str::to_owned));
        let exec = desktop.and_then(|d| d.main("Exec")).and_then(exec_program);
        let icon = self.icon(icon_name.as_deref());
        let glibc = self.glibc_requirement(exec.as_deref());
        let appstream = self.linked_appstream(desktop_name, metainfo.get_mut(1..), first);

        Payload {
            icon,
            glibc,
            self_updating: self.has_suffix("resources/app-update.yml"),
            appstream,
            original_component_id,
            ..basic
        }
    }

    fn read(&self, path: &Path, limit: usize) -> Option<Vec<u8>> {
        let mut current = path.to_path_buf();
        for _ in 0..MAX_SYMLINK_HOPS {
            if current.as_os_str().len() > MAX_LOOKUP_PATH {
                return None;
            }
            if let Some(Node::File(file)) = self.nodes.get(&current) {
                return self.reader.read_file(&current, file, limit);
            }
            current = self.follow_link(&current)?;
        }
        None
    }

    fn follow_link(&self, path: &Path) -> Option<PathBuf> {
        path.ancestors().find_map(|prefix| {
            let Node::Link(target) = self.nodes.get(prefix)? else {
                return None;
            };
            let rest = path.strip_prefix(prefix).ok()?;
            Some(normalize(&prefix.parent()?.join(target).join(rest)))
        })
    }

    fn read_text(&self, path: &Path) -> Option<String> {
        self.read(path, MAX_METADATA_FILE)
            .map(|b| String::from_utf8_lossy(&b).into_owned())
    }

    fn read_root_desktop(&self) -> (Option<String>, Option<DesktopFile>) {
        let mut candidates: Vec<&PathBuf> = self
            .nodes
            .keys()
            .filter(|p| p.parent() == Some(Path::new("/")))
            .filter(|p| p.extension().is_some_and(|e| e == "desktop"))
            .collect();
        candidates.sort();
        for path in &candidates {
            if let Some(text) = self.read_text(path) {
                let name = path.file_name().map(|n| n.to_string_lossy().into_owned());
                return (name, Some(DesktopFile::parse(&text)));
            }
        }
        // Keep the first candidate's basename when none can be read so package IDs stay stable.
        let fallback_name = candidates
            .first()
            .and_then(|p| p.file_name())
            .map(|n| n.to_string_lossy().into_owned());
        (fallback_name, None)
    }

    fn metainfo_files(&self) -> Vec<&Path> {
        let mut files: Vec<_> = self
            .nodes
            .keys()
            .map(PathBuf::as_path)
            .filter(|p| is_appstream(p))
            .collect();
        files.sort_unstable_by_key(|p| (!p.starts_with("/usr/share"), *p));
        files
    }

    fn appstream(&self, path: &Path, desktop: Option<&str>) -> Option<AppStream> {
        parse_appstream(&self.read_text(path)?, desktop)
    }

    fn linked_appstream(
        &self,
        desktop: Option<&str>,
        alternatives: Option<&mut [&Path]>,
        first: Option<AppStream>,
    ) -> Option<AppStream> {
        let (Some(desktop), Some(alternatives)) = (desktop, alternatives) else {
            return first;
        };
        if first.as_ref().is_some_and(|stream| stream.matches_desktop) {
            return first;
        }
        // Try the usual component filename first without spending the DwarFS
        // read budget on other bundled components.
        let id = desktop.strip_suffix(".desktop").unwrap_or(desktop);
        let after_same_name = |path: &&Path| {
            let name = path
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or_default();
            let stem = name
                .strip_suffix(".metainfo.xml")
                .or_else(|| name.strip_suffix(".appdata.xml"));
            stem != Some(id)
        };
        alternatives.sort_by_key(after_same_name);
        alternatives
            .iter()
            .take(MAX_APPSTREAM_ALTERNATIVES)
            .filter_map(|path| self.appstream(path, Some(desktop)))
            .find(|stream| stream.matches_desktop)
            .or(first)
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
            .or_else(|| self.icon_in(Path::new("/share/pixmaps"), name))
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
            .filter(|p| share_path(p).is_some_and(|p| p.starts_with("icons/hicolor")))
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
        let mut candidates = Vec::new();
        let mut push = |candidate: PathBuf| {
            if !candidates.contains(&candidate) {
                candidates.push(candidate);
            }
        };
        if let Some(exec) = exec {
            let path = Path::new(exec);
            if exec.contains('/') {
                push(normalize(
                    &Path::new("/").join(exec.trim_start_matches('/')),
                ));
            }
            if let Some(name) = path.file_name() {
                push(Path::new("/usr/bin").join(name));
                push(Path::new("/").join(name));
            }
        }
        push(PathBuf::from("/AppRun"));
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

fn exec_program(exec: &str) -> Option<String> {
    if exec.contains('\0') {
        return None;
    }
    let keyfile = glib::KeyFile::new();
    keyfile.set_value("Desktop Entry", "Exec", exec);
    let decoded = keyfile.string("Desktop Entry", "Exec").ok();
    let parsed = decoded
        .as_deref()
        .and_then(|s| glib::shell_parse_argv(s).ok());
    let tokens: Vec<String> = match parsed {
        Some(argv) => argv
            .into_iter()
            .filter_map(|arg| arg.into_string().ok())
            .collect(),
        None => exec.split_whitespace().map(str::to_owned).collect(),
    };
    let mut args = tokens.iter().map(String::as_str);
    let first = args.next()?;
    if !matches!(first, "env" | "/usr/bin/env" | "/bin/env") {
        return Some(first.to_owned());
    }
    unwrap_env_program(args)
}

fn unwrap_env_program<'a>(mut args: impl Iterator<Item = &'a str>) -> Option<String> {
    let mut after_options = false;
    while let Some(arg) = args.next() {
        if !after_options && arg.starts_with('-') {
            match arg {
                "--" | "-" => after_options = true,
                "-i" | "--ignore-environment" => {}
                "-u" | "--unset" | "-C" | "--chdir" => {
                    args.next()?;
                }
                _ if is_attached_env_option(arg) => {}
                _ => return None,
            }
            continue;
        }
        after_options = true;
        if !arg.contains('=') {
            return Some(arg.to_owned());
        }
    }
    None
}

fn is_attached_env_option(arg: &str) -> bool {
    ["--unset=", "-u", "--chdir=", "-C"]
        .iter()
        .any(|prefix| arg.starts_with(prefix))
}

fn is_appstream(path: &Path) -> bool {
    let Some(relative) = share_path(path) else {
        return false;
    };
    let name = relative.to_string_lossy();
    (relative.starts_with("metainfo") || relative.starts_with("appdata"))
        && (name.ends_with(".appdata.xml") || name.ends_with(".metainfo.xml"))
}

fn share_path(path: &Path) -> Option<&Path> {
    path.strip_prefix("/usr/share")
        .or_else(|_| path.strip_prefix("/share"))
        .ok()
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

fn parse_appstream(xml: &str, desktop: Option<&str>) -> Option<AppStream> {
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
    let id = child_text("id");
    let mut launchables = root
        .children()
        .filter(|node| {
            node.has_tag_name("launchable") && node.attribute("type") == Some("desktop-id")
        })
        .peekable();
    let matches_desktop = desktop.is_some_and(|desktop| {
        if launchables.peek().is_some() {
            launchables.any(|node| node.text().is_some_and(|name| name.trim() == desktop))
        } else {
            id.as_deref()
                .is_some_and(|id| id == desktop || desktop.strip_suffix(".desktop") == Some(id))
        }
    });
    Some(AppStream {
        id,
        name: child_text("name"),
        summary: child_text("summary"),
        version,
        github_repo_hint: if matches_desktop {
            github_repository(root)
        } else {
            None
        },
        matches_desktop,
    })
}

fn github_repository(root: roxmltree::Node<'_, '_>) -> Option<String> {
    if !root.has_tag_name("component") {
        return None;
    }
    root.children()
        .filter(|node| {
            node.has_tag_name("url")
                && node.attribute("type") == Some("vcs-browser")
                && node
                    .attribute(("http://www.w3.org/XML/1998/namespace", "lang"))
                    .is_none()
                && node.children().all(|child| child.is_text())
        })
        .find_map(|node| crate::github::repository_url(node.text()?))
        .map(str::to_owned)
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
        let a = parse_appstream(xml, None);
        assert_eq!(
            a,
            Some(AppStream {
                id: Some("md.obsidian.Obsidian".into()),
                name: Some("Obsidian".into()),
                summary: Some("Markdown knowledge base".into()),
                version: Some("1.7.4".into()),
                github_repo_hint: None,
                matches_desktop: false,
            })
        );
    }

    #[test]
    fn appstream_reads_only_top_level_vcs_browser_github_repo() {
        let xml = r#"<?xml version="1.0"?>
<component type="desktop-application">
  <id>io.github.lucenx9.Oxilift</id>
  <launchable type="desktop-id">io.github.lucenx9.Oxilift.desktop</launchable>
  <url type="homepage">https://github.com/wrong/homepage</url>
  <url type="bugtracker">https://github.com/wrong/bugtracker</url>
  <url type="vcs-browser">https://github.com/Lucenx9/oxilift/</url>
  <releases>
    <release version="0.1.1">
      <url type="vcs-browser">https://github.com/wrong/nested</url>
    </release>
  </releases>
</component>"#;
        let matched = parse_appstream(xml, Some("io.github.lucenx9.Oxilift.desktop")).unwrap();
        assert_eq!(matched.github_repo_hint.as_deref(), Some("Lucenx9/oxilift"));
        let unmatched = parse_appstream(xml, Some("org.example.Other.desktop")).unwrap();
        assert_eq!(unmatched.github_repo_hint, None);

        let homepage_only = r#"<component type="desktop-application">
  <id>org.example.Tool</id>
  <url type="homepage">https://github.com/example/tool</url>
</component>"#;
        let parsed = parse_appstream(homepage_only, Some("org.example.Tool.desktop")).unwrap();
        assert_eq!(parsed.github_repo_hint, None);

        let mixed_content = r#"<component type="desktop-application">
  <id>org.example.Tool</id>
  <url type="vcs-browser">https://github.com/example/tool<extra/></url>
</component>"#;
        let parsed = parse_appstream(mixed_content, Some("org.example.Tool.desktop")).unwrap();
        assert_eq!(parsed.github_repo_hint, None);
    }

    #[test]
    fn normalize_resolves_parent_segments() {
        assert_eq!(
            normalize(Path::new("/usr/share/../share/icons/a.png")),
            PathBuf::from("/usr/share/icons/a.png")
        );
    }
}
