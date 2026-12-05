//! Builds tiny but structurally real AppImages for tests: a minimal ELF
//! "runtime" carrying the AppImage magic and sections, followed by a squashfs
//! payload written with `backhand`. The runtime has no code; it is never run.

use std::io::{Cursor, Seek, SeekFrom};
use std::path::Path;

use backhand::{FilesystemWriter, NodeHeader};

pub const PNG_1X1: &[u8] = &[
    0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0, 0, 0, 13, b'I', b'H', b'D', b'R', 0, 0, 0,
    48, 0, 0, 0, 48, 8, 6, 0, 0, 0, 0, 0, 0, 0,
];

#[derive(Debug, Clone)]
pub struct Fixture {
    pub machine: u16,
    pub kind: u8,
    pub update_info: Option<String>,
    pub signed: bool,
    pub files: Vec<(String, Vec<u8>)>,
    pub symlinks: Vec<(String, String)>,
}

impl Default for Fixture {
    fn default() -> Self {
        Self {
            machine: goblin::elf::header::EM_X86_64,
            kind: 2,
            update_info: None,
            signed: false,
            files: Vec::new(),
            symlinks: Vec::new(),
        }
    }
}

impl Fixture {
    /// A typical app: desktop file, icon via `.DirIcon`, AppStream metadata.
    pub fn app(id: &str, name: &str, version: &str) -> Self {
        let desktop = format!(
            "[Desktop Entry]\nType=Application\nName={name}\nComment={name} test app\nExec=AppRun %U\nIcon={id}\nCategories=Utility;Development;\nMimeType=x-scheme-handler/{scheme};\nX-AppImage-Version={version}\n",
            scheme = name.to_lowercase()
        );
        Self::default()
            .file(&format!("{id}.desktop"), desktop.as_bytes())
            .file(&format!("{id}.png"), PNG_1X1)
            .symlink(".DirIcon", &format!("{id}.png"))
            .file("AppRun", b"\x7fELF fake binary GLIBC_2.17\0GLIBC_2.31\0")
    }

    pub fn file(mut self, path: &str, bytes: &[u8]) -> Self {
        self.files.push((path.to_owned(), bytes.to_vec()));
        self
    }

    pub fn symlink(mut self, path: &str, target: &str) -> Self {
        self.symlinks.push((path.to_owned(), target.to_owned()));
        self
    }

    pub fn update_info(mut self, info: &str) -> Self {
        self.update_info = Some(info.to_owned());
        self
    }

    pub fn signed(mut self) -> Self {
        self.signed = true;
        self
    }

    pub fn type1(mut self) -> Self {
        self.kind = 1;
        self
    }

    pub fn machine(mut self, machine: u16) -> Self {
        self.machine = machine;
        self
    }

    pub fn bytes(&self) -> Vec<u8> {
        let mut out = Cursor::new(self.runtime());
        out.seek(SeekFrom::End(0)).ok();
        let offset = out.position();
        if self.kind == 2 {
            self.write_squashfs(&mut out, offset);
        }
        out.into_inner()
    }

    pub fn write_to(&self, path: &Path) -> std::io::Result<()> {
        std::fs::write(path, self.bytes())
    }

    fn write_squashfs(&self, out: &mut Cursor<Vec<u8>>, offset: u64) {
        let mut fs = FilesystemWriter::default();
        fs.set_time(0);
        let header = NodeHeader::new(0o755, 0, 0, 0);
        for (path, bytes) in &self.files {
            if let Some(parent) = Path::new(path)
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
            {
                fs.push_dir_all(parent, header).ok();
            }
            fs.push_file(Cursor::new(bytes.clone()), path, header).ok();
        }
        for (path, target) in &self.symlinks {
            fs.push_symlink(target, path, header).ok();
        }
        fs.write_with_offset(out, offset).ok();
    }

    /// ELF64 LE header + section data + section header table.
    pub(crate) fn runtime(&self) -> Vec<u8> {
        let upd = pad(self.update_info.as_deref().unwrap_or("").as_bytes(), 1024);
        let sig = if self.signed {
            vec![0xAB; 1024]
        } else {
            vec![0; 1024]
        };
        let key = if self.signed {
            vec![0xCD; 8192]
        } else {
            vec![0; 8192]
        };
        let names = b"\0.shstrtab\0.upd_info\0.sha256_sig\0.sig_key\0";
        // (name offset, type, data)
        let sections: [(u32, u32, &[u8]); 4] =
            [(1, 3, names), (11, 1, &upd), (21, 1, &sig), (33, 1, &key)];

        let mut data = Vec::new();
        let mut headers = vec![0u8; 64]; // SHN_UNDEF
        let mut offset = 64u64;
        for (name, kind, bytes) in sections {
            headers.extend(section_header(name, kind, offset, bytes.len() as u64));
            data.extend_from_slice(bytes);
            offset += bytes.len() as u64;
        }

        let mut elf = Vec::new();
        elf.extend_from_slice(b"\x7fELF\x02\x01\x01\0");
        elf.extend_from_slice(&[b'A', b'I', self.kind, 0, 0, 0, 0, 0]);
        elf.extend_from_slice(&2u16.to_le_bytes()); // ET_EXEC
        elf.extend_from_slice(&self.machine.to_le_bytes());
        elf.extend_from_slice(&1u32.to_le_bytes());
        elf.extend_from_slice(&0u64.to_le_bytes()); // entry
        elf.extend_from_slice(&0u64.to_le_bytes()); // phoff
        elf.extend_from_slice(&offset.to_le_bytes()); // shoff
        elf.extend_from_slice(&0u32.to_le_bytes()); // flags
        elf.extend_from_slice(&64u16.to_le_bytes()); // ehsize
        elf.extend_from_slice(&56u16.to_le_bytes()); // phentsize
        elf.extend_from_slice(&0u16.to_le_bytes()); // phnum
        elf.extend_from_slice(&64u16.to_le_bytes()); // shentsize
        elf.extend_from_slice(&5u16.to_le_bytes()); // shnum
        elf.extend_from_slice(&1u16.to_le_bytes()); // shstrndx
        elf.extend(data);
        elf.extend(headers);
        elf
    }
}

fn pad(bytes: &[u8], len: usize) -> Vec<u8> {
    let mut v = bytes.to_vec();
    v.resize(len.max(bytes.len()), 0);
    v
}

fn section_header(name: u32, kind: u32, offset: u64, size: u64) -> Vec<u8> {
    let mut h = Vec::with_capacity(64);
    h.extend_from_slice(&name.to_le_bytes());
    h.extend_from_slice(&kind.to_le_bytes());
    h.extend_from_slice(&0u64.to_le_bytes()); // flags
    h.extend_from_slice(&0u64.to_le_bytes()); // addr
    h.extend_from_slice(&offset.to_le_bytes());
    h.extend_from_slice(&size.to_le_bytes());
    h.extend_from_slice(&0u32.to_le_bytes()); // link
    h.extend_from_slice(&0u32.to_le_bytes()); // info
    h.extend_from_slice(&1u64.to_le_bytes()); // align
    h.extend_from_slice(&0u64.to_le_bytes()); // entsize
    h
}
