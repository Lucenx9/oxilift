use std::collections::HashMap;
use std::fs::File;
use std::io::{BufReader, Read};
use std::ops::Range;
use std::os::unix::fs::FileExt;
use std::path::Path;

use md4::{Digest, Md4};

use super::{Control, UpdateError};

pub(in crate::updates) struct Reused {
    pub saved: u64,
    pub missing: Vec<Range<u64>>,
}

pub(in crate::updates) fn reuse(
    control: &Control,
    seed: &Path,
    output: &File,
    cancelled: impl Fn() -> bool,
) -> Result<Reused, UpdateError> {
    let file = File::open(seed)?;
    let length = file.metadata()?.len();
    let mut input = BufReader::with_capacity(64 * 1024, file);
    let mut index = Index::new(control);
    let mut window = Window::new(control.block_size);
    window.reset(&mut input, length)?;
    let mut found = vec![false; control.records().len()];
    let mut pos = 0;
    let mut checkpoint = 0;
    let mut hash_budget = length
        .saturating_mul(16)
        .saturating_add(control.block_size as u64);
    while pos < length && !index.blocks.is_empty() {
        if pos >= checkpoint {
            check_cancelled(&cancelled)?;
            checkpoint = pos.saturating_add(32 * 1024);
        }
        let Some(matches) = index.find(control, &window, &mut hash_budget)? else {
            window.slide(&mut input, length - pos)?;
            pos += 1;
            continue;
        };
        // A common block can match thousands of targets; stay cancellable.
        matches.chunks(256).try_for_each(|batch| {
            check_cancelled(&cancelled)?;
            batch.iter().try_for_each(|&target| {
                found[target] = true;
                window
                    .write(output, control.block(target))
                    .map_err(UpdateError::from)
            })
        })?;
        pos = pos.saturating_add(control.block_size as u64);
        if pos < length {
            window.reset(&mut input, length - pos)?;
        }
    }
    Ok(missing_ranges(control, &found))
}

fn check_cancelled(cancelled: impl Fn() -> bool) -> Result<(), UpdateError> {
    if cancelled() {
        Err(UpdateError::Cancelled)
    } else {
        Ok(())
    }
}

fn missing_ranges(control: &Control, found: &[bool]) -> Reused {
    let mut reused = Reused {
        saved: 0,
        missing: Vec::new(),
    };
    for (i, &found) in found.iter().enumerate() {
        let block = control.block(i);
        if found {
            reused.saved += block.end - block.start;
        } else if let Some(prev) = reused
            .missing
            .last_mut()
            .filter(|prev| prev.end == block.start)
        {
            prev.end = block.end;
        } else {
            reused.missing.push(block);
        }
    }
    reused
}

#[derive(Hash, PartialEq, Eq)]
struct BlockKey {
    weak: u32,
    strong: [u8; 16],
}

struct Index {
    weak: HashMap<u32, usize>,
    blocks: HashMap<BlockKey, Vec<usize>>,
}

impl Index {
    fn new(control: &Control) -> Self {
        let mut weak = HashMap::new();
        let mut blocks: HashMap<BlockKey, Vec<usize>> = HashMap::new();
        for (i, (rolling, hash)) in control.records().enumerate() {
            let weak_sum = rolling
                .iter()
                .fold(0, |sum, &byte| (sum << 8) | u32::from(byte));
            let mut strong = [0; 16];
            strong[..hash.len()].copy_from_slice(hash);
            let targets = blocks
                .entry(BlockKey {
                    weak: weak_sum,
                    strong,
                })
                .or_default();
            if targets.is_empty() {
                *weak.entry(weak_sum).or_default() += 1;
            }
            targets.push(i);
        }
        Self { weak, blocks }
    }

    fn find(
        &mut self,
        control: &Control,
        window: &Window,
        hash_budget: &mut u64,
    ) -> Result<Option<Vec<usize>>, UpdateError> {
        let weak = window.rolling.key(control.weak_bytes);
        let Some(count) = self.weak.get_mut(&weak) else {
            return Ok(None);
        };
        // A control file with heavy weak-hash collisions can cost more to scan than to fetch.
        *hash_budget = hash_budget
            .checked_sub(control.block_size as u64)
            .ok_or(UpdateError::Zsync("too many rolling checksum collisions"))?;
        let mut strong = window.md4();
        strong[control.strong_bytes..].fill(0);
        let matches = self.blocks.remove(&BlockKey { weak, strong });
        if matches.is_some() {
            *count -= 1;
            if *count == 0 {
                self.weak.remove(&weak);
            }
        }
        Ok(matches)
    }
}

struct Window {
    bytes: Vec<u8>,
    start: usize,
    rolling: Rolling,
}

impl Window {
    fn new(size: usize) -> Self {
        Self {
            bytes: vec![0; size],
            start: 0,
            rolling: Rolling::default(),
        }
    }

    fn reset(&mut self, input: &mut impl Read, remaining: u64) -> std::io::Result<()> {
        let take = remaining.min(self.bytes.len() as u64) as usize;
        input.read_exact(&mut self.bytes[..take])?;
        self.bytes[take..].fill(0);
        self.start = 0;
        self.rolling = Rolling::new(&self.bytes);
        Ok(())
    }

    fn slide(&mut self, input: &mut impl Read, remaining: u64) -> std::io::Result<()> {
        let mut next = [0];
        if remaining > self.bytes.len() as u64 {
            input.read_exact(&mut next)?;
        }
        let incoming = next[0];
        let outgoing = std::mem::replace(&mut self.bytes[self.start], incoming);
        self.rolling.slide(outgoing, incoming, self.bytes.len());
        self.start = (self.start + 1) & (self.bytes.len() - 1);
        Ok(())
    }

    fn md4(&self) -> [u8; 16] {
        let (head, tail) = self.bytes.split_at(self.start);
        let mut md4 = Md4::new();
        md4.update(tail);
        md4.update(head);
        md4.finalize().into()
    }

    fn write(&self, output: &File, range: Range<u64>) -> std::io::Result<()> {
        let (head, tail) = self.bytes.split_at(self.start);
        let needed = (range.end - range.start) as usize;
        let first = needed.min(tail.len());
        output.write_all_at(&tail[..first], range.start)?;
        if first < needed {
            output.write_all_at(&head[..needed - first], range.start + first as u64)?;
        }
        Ok(())
    }
}

#[derive(Default)]
struct Rolling {
    a: u16,
    b: u16,
}

impl Rolling {
    fn new(bytes: &[u8]) -> Self {
        let mut sum = Self::default();
        for &byte in bytes {
            sum.a = sum.a.wrapping_add(u16::from(byte));
            sum.b = sum.b.wrapping_add(sum.a);
        }
        sum
    }

    fn slide(&mut self, outgoing: u8, incoming: u8, size: usize) {
        let outgoing = u16::from(outgoing);
        self.a = self
            .a
            .wrapping_sub(outgoing)
            .wrapping_add(u16::from(incoming));
        self.b = self
            .b
            .wrapping_sub((size as u16).wrapping_mul(outgoing))
            .wrapping_add(self.a);
    }

    fn key(&self, bytes: usize) -> u32 {
        let combined = (u32::from(self.a) << 16) | u32::from(self.b);
        combined & (u32::MAX >> (8 * (4 - bytes)))
    }
}
