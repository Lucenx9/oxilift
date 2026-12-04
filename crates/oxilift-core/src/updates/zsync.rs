use reqwest::Url;

use super::{client::valid_hash, source::is_http, UpdateError};

pub(super) struct Header<'a> {
    text: &'a str,
}

impl<'a> Header<'a> {
    pub fn parse(bytes: &'a [u8]) -> Result<Self, UpdateError> {
        let end = header_end(bytes).ok_or(UpdateError::Zsync("missing header terminator"))?;
        let text = std::str::from_utf8(&bytes[..end])
            .map_err(|_| UpdateError::Zsync("header is not UTF-8"))?;
        let header = Self { text };
        header.required("zsync")?;
        Ok(header)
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
            .filter(is_http)
            .ok_or(UpdateError::Zsync("invalid URL"))
    }
}

pub(super) fn header_end(bytes: &[u8]) -> Option<usize> {
    let mut end = 0;
    for line in bytes.split_inclusive(|&byte| byte == b'\n') {
        end += line.len();
        if matches!(line, b"\n" | b"\r\n") {
            return Some(end);
        }
    }
    None
}
