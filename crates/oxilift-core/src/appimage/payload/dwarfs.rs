//! Read a directory index, then request individual regular files by exact path.

mod process;

use std::collections::HashMap;
use std::fs::File;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use serde::Deserialize;

use super::{FileReader, Node, Payload, Scope, Tree};
use crate::appimage::InspectError;
use process::Readers;

const MAX_TREE_JSON: u64 = 16 << 20;
const MAX_PATH_BYTES: usize = 32 << 20;

pub(in crate::appimage) fn readers_available() -> bool {
    process::tools_directory().is_ok()
}

pub(crate) fn read(file: File, offset: u64, scope: Scope) -> Result<Payload, InspectError> {
    let reader = Readers::open(file, offset).map_err(payload_error)?;
    let listing = reader.list(MAX_TREE_JSON).map_err(payload_error)?;
    let index: Listing =
        serde_json::from_reader(io::BufReader::new(listing)).map_err(payload_error)?;
    let mut nodes = HashMap::new();
    let mut budget = MAX_PATH_BYTES;
    for entry in index.root.inodes {
        entry
            .index(Path::new("/"), &mut nodes, &mut budget)
            .map_err(payload_error)?;
    }
    Ok(Tree { reader, nodes }.payload(Some("DwarFS".into()), scope))
}

fn payload_error(e: impl std::fmt::Display) -> InspectError {
    InspectError::Payload(format!("DwarFS: {e}"))
}

#[derive(Deserialize)]
struct Listing {
    root: Entry,
}

#[derive(Deserialize)]
struct Entry {
    #[serde(default)]
    name: String,
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    inodes: Vec<Entry>,
    size: Option<u64>,
    target: Option<PathBuf>,
}

impl Entry {
    fn index(
        self,
        parent: &Path,
        nodes: &mut HashMap<PathBuf, Node<u64>>,
        budget: &mut usize,
    ) -> io::Result<()> {
        if Path::new(&self.name).file_name() != Some(self.name.as_ref()) {
            return Err(io::Error::other("invalid directory entry"));
        }
        let path = parent.join(self.name);
        *budget = budget
            .checked_sub(path.as_os_str().len())
            .ok_or_else(|| io::Error::other("directory paths exceed inspection limit"))?;
        match (self.kind.as_str(), self.size, self.target) {
            ("file", Some(size), _) => {
                nodes.insert(path, Node::File(size));
            }
            ("link", _, Some(target)) => {
                nodes.insert(path, Node::Link(target));
            }
            ("directory", _, _) => {
                for child in self.inodes {
                    child.index(&path, nodes, budget)?;
                }
            }
            _ => {}
        }
        Ok(())
    }
}

impl FileReader for Readers {
    type File = u64;

    fn read_file(&self, path: &Path, &size: &u64, limit: usize) -> Option<Vec<u8>> {
        if size > limit as u64 {
            return None;
        }
        let name = path.strip_prefix("/").ok()?;
        // Directory ancestors and GNU long-name headers accompany the selected file.
        let stream = self
            .extract(&exact_pattern(name.to_str()?), size + (256 << 10))
            .ok()?;
        let mut archive = tar::Archive::new(stream);
        for entry in archive.entries().ok()? {
            let mut entry = entry.ok()?;
            if entry.path().ok()?.as_ref() != name {
                continue;
            }
            if !entry.header().entry_type().is_file() || entry.size() != size {
                return None;
            }
            let mut bytes = Vec::with_capacity(size as usize);
            entry.read_to_end(&mut bytes).ok()?;
            return (bytes.len() as u64 == size).then_some(bytes);
        }
        None
    }
}

// The leading colon disables the tool's special "i:" prefix.
fn exact_pattern(name: &str) -> String {
    let mut pattern = String::from(":");
    for c in name.chars() {
        if r"\*?[]{}".contains(c) {
            pattern.push('\\');
        }
        pattern.push(c);
    }
    pattern
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::Fixture;

    const DESKTOP: &[u8] = b"[Desktop Entry]\nType=Application\nName=Example Tool\nTerminal=true\nExec=tool --open %U\nIcon=tool\nCategories=Utility;\nMimeType=text/plain;\n";

    fn fixture_reader() -> (tempfile::TempDir, Readers) {
        let dir = tempfile::tempdir().unwrap();
        let mut image = Fixture::default().runtime();
        let offset = image.len() as u64;
        image.extend_from_slice(include_bytes!("../fixtures/desktop.dwarfs"));
        let path = dir.path().join("fixture.AppImage");
        std::fs::write(&path, image).unwrap();
        let reader = Readers::open(File::open(path).unwrap(), offset).unwrap();
        (dir, reader)
    }

    #[test]
    fn reader_enforces_size_boundaries_and_regular_files() {
        let (_dir, reader) = fixture_reader();
        let path = Path::new("/share/applications/Tool[1].desktop");
        let size = DESKTOP.len() as u64;

        assert_eq!(
            reader.read_file(path, &size, size as usize).unwrap(),
            DESKTOP
        );
        assert_eq!(reader.read_file(path, &size, size as usize - 1), None);
        assert_eq!(
            reader.read_file(Path::new("/resources/app-update.yml"), &0, 0),
            Some(Vec::new())
        );
        assert_eq!(
            reader.read_file(Path::new("/org.example.Tool.desktop"), &0, 0),
            None
        );
    }
}
