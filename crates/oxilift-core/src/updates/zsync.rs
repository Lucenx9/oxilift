use std::ops::Range;

use reqwest::Url;

use super::{client::valid_hash, download::check_image_size, source::secure_url, UpdateError};

mod seed;

pub(super) use seed::{reuse, Reused};

pub(super) const MAX_HEADER: usize = 64 * 1024;
pub(super) const MAX_CONTROL: usize = 32 * 1024 * 1024;

pub(super) struct Header<'a> {
    text: &'a str,
}

impl<'a> Header<'a> {
    pub fn parse(bytes: &'a [u8]) -> Result<Self, UpdateError> {
        Self::split(bytes).map(|(header, _)| header)
    }

    fn split(bytes: &'a [u8]) -> Result<(Self, usize), UpdateError> {
        let end = header_end(&bytes[..bytes.len().min(MAX_HEADER)], 0)
            .ok_or(UpdateError::Zsync("missing header terminator"))?;
        let text = std::str::from_utf8(&bytes[..end])
            .map_err(|_| UpdateError::Zsync("header is not UTF-8"))?;
        let header = Self { text };
        header.required("zsync")?;
        Ok((header, end))
    }

    pub fn get(&self, key: &str) -> Option<&'a str> {
        self.text.lines().find_map(|line| {
            let (field, value) = line.split_once(':')?;
            field.eq_ignore_ascii_case(key).then(|| value.trim())
        })
    }

    fn required(&self, key: &'static str) -> Result<&'a str, UpdateError> {
        self.get(key)
            .filter(|value| !value.is_empty())
            .ok_or(UpdateError::Zsync(key))
    }

    pub fn sha1(&self) -> Option<String> {
        valid_hash(self.get("SHA-1")?, 40)
    }

    pub fn length(&self) -> Option<u64> {
        self.get("Length")?.parse().ok()
    }

    pub fn url(&self, base: &Url) -> Result<Url, UpdateError> {
        base.join(self.required("URL")?)
            .ok()
            .filter(secure_url)
            .ok_or(UpdateError::Zsync("invalid URL"))
    }
}

pub(super) fn header_end(bytes: &[u8], scanned: usize) -> Option<usize> {
    bytes[scanned..]
        .iter()
        .enumerate()
        .map(|(offset, byte)| (scanned + offset, *byte))
        .find_map(|(index, byte)| {
            let blank = matches!(
                &bytes[..index],
                [] | [b'\r'] | [.., b'\n'] | [.., b'\n', b'\r']
            );
            (byte == b'\n' && blank).then_some(index + 1)
        })
}

#[test]
fn header_terminator_can_span_chunks() {
    for header in [b"zsync: 0.6\n\n".as_slice(), b"zsync: 0.6\r\n\r\n"] {
        for end in 1..header.len() {
            assert_eq!(header_end(&header[..end], end - 1), None);
        }
        assert_eq!(header_end(header, header.len() - 1), Some(header.len()));
    }
}

/// The legacy format stores consecutive fixed-width block records after the header.
pub(super) struct Control {
    pub block_size: usize,
    pub length: u64,
    pub sha1: String,
    weak_bytes: usize,
    strong_bytes: usize,
    records_start: usize,
    bytes: Vec<u8>,
}

impl Control {
    pub fn parse(bytes: Vec<u8>, url: &Url) -> Result<Self, UpdateError> {
        let (header, records_start) = Header::split(&bytes)?;
        header.url(url)?;
        if header
            .get("Strong-Hash-Algorithm")
            .is_some_and(|algorithm| !algorithm.eq_ignore_ascii_case("MD4"))
            || header.get("Z-URL").is_some()
        {
            return Err(UpdateError::Zsync("unsupported block encoding"));
        }
        let length = header
            .length()
            .filter(|&n| n != 0)
            .ok_or(UpdateError::Zsync("Length"))?;
        check_image_size(length)?;
        let block_size = header
            .required("Blocksize")?
            .parse::<usize>()
            .ok()
            .filter(|&n| n.is_power_of_two() && n <= 1024 * 1024)
            .ok_or(UpdateError::Zsync("Blocksize"))?;
        let (weak_bytes, strong_bytes) = hash_lengths(header.required("Hash-Lengths")?)?;
        let sha1 = header
            .sha1()
            .ok_or(UpdateError::Zsync("missing or invalid SHA-1"))?;

        let count = length.div_ceil(block_size as u64);
        if count > 1_000_000
            || count * (weak_bytes + strong_bytes) as u64 != (bytes.len() - records_start) as u64
        {
            return Err(UpdateError::Zsync("invalid block table size"));
        }
        Ok(Self {
            block_size,
            length,
            sha1,
            weak_bytes,
            strong_bytes,
            records_start,
            bytes,
        })
    }

    pub fn block(&self, index: usize) -> Range<u64> {
        let start = index as u64 * self.block_size as u64;
        start
            ..start
                .saturating_add(self.block_size as u64)
                .min(self.length)
    }

    fn records(&self) -> impl ExactSizeIterator<Item = (&[u8], &[u8])> {
        self.bytes[self.records_start..]
            .chunks_exact(self.weak_bytes + self.strong_bytes)
            .map(|record| record.split_at(self.weak_bytes))
    }
}

fn hash_lengths(value: &str) -> Result<(usize, usize), UpdateError> {
    let invalid = UpdateError::Zsync("Hash-Lengths");
    let mut parts = value.split(',').map(|s| s.trim().parse::<usize>().ok());
    match (parts.next(), parts.next(), parts.next(), parts.next()) {
        (Some(Some(1 | 2)), Some(Some(weak @ 2..=4)), Some(Some(strong @ 1..=16)), None) => {
            Ok((weak, strong))
        }
        _ => Err(invalid),
    }
}
