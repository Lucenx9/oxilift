use std::fs::File;
use std::io::{BufReader, Read};
use std::path::Path;

use backhand::{FilesystemReader, InnerNode, SquashfsFileReader};

use super::{FileReader, Node, Payload, Scope, Tree};
use crate::appimage::InspectError;

pub(crate) fn read(file: File, offset: u64, scope: Scope) -> Result<Payload, InspectError> {
    let fs = FilesystemReader::from_reader_with_offset(BufReader::new(file), offset)
        .map_err(|e| InspectError::Payload(e.to_string()))?;
    let nodes = fs
        .files()
        .filter_map(|n| {
            let node = match &n.inner {
                InnerNode::File(file) => Node::File(file),
                InnerNode::Symlink(link) => Node::Link(link.link.clone()),
                _ => return None,
            };
            Some((n.fullpath.clone(), node))
        })
        .collect();
    let compression = fs.compressor.map(|c| format!("{c:?}").to_lowercase());
    Ok(Tree { reader: &fs, nodes }.payload(compression, scope))
}

impl<'a> FileReader for &'a FilesystemReader<'_> {
    type File = &'a SquashfsFileReader;

    fn read_file(&self, _: &Path, file: &Self::File, limit: usize) -> Option<Vec<u8>> {
        if file.file_len() > limit {
            return None;
        }
        let mut buf = Vec::with_capacity(file.file_len());
        self.file(file)
            .reader_checked()
            .ok()?
            .take(limit as u64 + 1)
            .read_to_end(&mut buf)
            .ok()?;
        (buf.len() == file.file_len()).then_some(buf)
    }
}
