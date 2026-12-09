//! Line-preserving reader/writer for freedesktop `.desktop` files.
//!
//! Comments, localized keys and unknown groups survive a round trip, which
//! matters because integration rewrites only a handful of keys of a file the
//! AppImage author wrote.

use std::collections::HashMap;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DesktopFile {
    lines: Vec<String>,
}

pub const MAIN_GROUP: &str = "Desktop Entry";

impl DesktopFile {
    pub fn parse(text: &str) -> Self {
        let text = text.strip_prefix('\u{feff}').unwrap_or(text);
        Self {
            lines: text.lines().map(str::to_owned).collect(),
        }
    }

    /// Value of `key` in `group` (unlocalized key only). Like GLib, the
    /// last of repeated keys wins.
    pub fn get(&self, group: &str, key: &str) -> Option<&str> {
        self.entries(group)
            .filter(|(k, _, _)| *k == key)
            .last()
            .map(|(_, v, _)| v)
    }

    /// Value of `key` in the main `[Desktop Entry]` group.
    pub fn main(&self, key: &str) -> Option<&str> {
        self.get(MAIN_GROUP, key)
    }

    /// Semicolon-separated list value, empty items dropped.
    pub fn main_list(&self, key: &str) -> Vec<String> {
        self.main(key)
            .map(|v| {
                v.split(';')
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default()
    }

    pub fn groups(&self) -> Vec<String> {
        let mut seen = std::collections::HashSet::new();
        self.lines
            .iter()
            .filter_map(|l| group_name(l))
            .filter(|&name| seen.insert(name))
            .map(str::to_owned)
            .collect()
    }

    /// Sets `key` in `group`, replacing the existing value or appending it to
    /// the group. Does nothing if the group does not exist.
    ///
    /// Untrusted input can't add lines: control characters become spaces, and
    /// later duplicates of `key` (which GLib would read instead) are dropped.
    pub fn set(&mut self, group: &str, key: &str, value: &str) {
        let value: String = value
            .chars()
            .map(|c| if c.is_control() { ' ' } else { c })
            .collect();
        let line = format!("{key}={value}");
        let existing: Vec<usize> = self
            .entries(group)
            .filter(|(k, _, _)| *k == key)
            .map(|(_, _, i)| i)
            .collect();
        if let Some((&first, duplicates)) = existing.split_first() {
            for &idx in duplicates.iter().rev() {
                self.lines.remove(idx);
            }
            self.lines[first] = line;
        } else if let Some(end) = self.group_end(group) {
            self.lines.insert(end, line);
        }
    }

    /// Removes `key` (and its localized variants) from `group`.
    pub fn remove(&mut self, group: &str, key: &str) {
        self.remove_where(group, |k, _| {
            k == key || k.strip_prefix(key).is_some_and(|r| r.starts_with('['))
        });
    }

    pub(crate) fn remove_blank_name_translations(&mut self) {
        // Removing only the last blank entry would expose an older translation.
        let mut blank_by_key = HashMap::new();
        for (key, value, _) in self.entries(MAIN_GROUP) {
            if key.starts_with("Name[") {
                blank_by_key.insert(key.to_owned(), value_is_blank(value));
            }
        }
        self.remove_where(MAIN_GROUP, |key, _| blank_by_key.get(key) == Some(&true));
    }

    fn remove_where(&mut self, group: &str, matches: impl Fn(&str, &str) -> bool) {
        let doomed: Vec<usize> = self
            .entries(group)
            .filter(|(key, value, _)| matches(key, value))
            .map(|(_, _, i)| i)
            .collect();
        for idx in doomed.into_iter().rev() {
            self.lines.remove(idx);
        }
    }

    /// Moves the main `[Desktop Entry]` group (if present) ahead of any earlier
    /// groups so GIO accepts the file as a desktop entry.
    pub(crate) fn ensure_main_group_first(&mut self) {
        let Some(first_group) = self.lines.iter().position(|l| group_name(l).is_some()) else {
            return;
        };
        let Some(main_start) = self
            .lines
            .iter()
            .position(|l| group_name(l) == Some(MAIN_GROUP))
        else {
            return;
        };
        if main_start == first_group {
            return;
        }
        let main_end = self.lines[main_start + 1..]
            .iter()
            .position(|l| group_name(l).is_some())
            .map_or(self.lines.len(), |offset| main_start + 1 + offset);
        let main_block: Vec<String> = self.lines.drain(main_start..main_end).collect();
        self.lines.splice(first_group..first_group, main_block);
    }

    /// Drops lines that GLib's KeyFile parser rejects (stray non-key lines,
    /// keys before the first group, or invalid key names) while preserving
    /// valid groups, localized keys, and comments.
    pub(crate) fn sanitize_for_glib(&mut self) {
        let mut in_group = false;
        self.lines.retain(|line| {
            let line = Line(line);
            if line.is_comment_or_blank() {
                return true;
            }
            if line.is_group() {
                in_group = line.is_valid_group();
                return in_group;
            }
            in_group && line.is_valid_entry()
        });
    }

    /// `(key, value, line index)` for each entry of `group`.
    fn entries<'a, 'g>(
        &'a self,
        group: &'g str,
    ) -> impl Iterator<Item = (&'a str, &'a str, usize)> + use<'a, 'g> {
        let mut current = None;
        self.lines.iter().enumerate().filter_map(move |(i, line)| {
            if let Some(name) = group_name(line) {
                current = Some(name);
                return None;
            }
            let (k, v) = key_value(line).filter(|_| current == Some(group))?;
            Some((k, v, i))
        })
    }

    /// Index right after the last non-blank line of `group`.
    fn group_end(&self, group: &str) -> Option<usize> {
        let start = self
            .lines
            .iter()
            .position(|l| group_name(l) == Some(group))?;
        let mut end = start + 1;
        for (i, line) in self.lines.iter().enumerate().skip(start + 1) {
            if group_name(line).is_some() {
                break;
            }
            if !line.trim().is_empty() {
                end = i + 1;
            }
        }
        Some(end)
    }
}

/// Whether a desktop entry value consists only of literal or escaped whitespace.
pub(crate) fn value_is_blank(value: &str) -> bool {
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' if matches!(chars.next(), Some('s' | 't' | 'n' | 'r')) => {}
            c if c.is_whitespace() => {}
            _ => return false,
        }
    }
    true
}

impl std::fmt::Display for DesktopFile {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        for line in &self.lines {
            writeln!(f, "{line}")?;
        }
        Ok(())
    }
}

fn key_value(line: &str) -> Option<(&str, &str)> {
    if line.trim_start().starts_with('#') {
        return None;
    }
    let (k, v) = line.split_once('=')?;
    Some((k.trim(), v.trim()))
}

fn group_name(line: &str) -> Option<&str> {
    line.trim().strip_prefix('[')?.strip_suffix(']')
}

struct Line<'a>(&'a str);

impl Line<'_> {
    fn is_comment_or_blank(&self) -> bool {
        let trimmed = self.0.trim();
        trimmed.is_empty() || trimmed.starts_with('#')
    }

    fn is_group(&self) -> bool {
        group_name(self.0).is_some()
    }

    fn is_valid_group(&self) -> bool {
        group_name(self.0).is_some_and(|group| {
            !group.is_empty()
                && !group
                    .chars()
                    .any(|c| c.is_control() || matches!(c, '[' | ']'))
        })
    }

    fn is_valid_entry(&self) -> bool {
        let Some((key, _)) = key_value(self.0).filter(|_| !self.0.contains('\0')) else {
            return false;
        };
        Key(key).is_valid()
    }
}

struct Key<'a>(&'a str);

impl Key<'_> {
    fn is_valid(&self) -> bool {
        match self.0.split_once('[') {
            Some((base, rest)) => rest
                .strip_suffix(']')
                .is_some_and(|loc| Key(base).is_valid_base() && Key(loc).is_valid_locale()),
            None => self.is_valid_base(),
        }
    }

    fn is_valid_base(&self) -> bool {
        !self.0.is_empty()
            && self
                .0
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
    }

    fn is_valid_locale(&self) -> bool {
        !self.0.is_empty()
            && self
                .0
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'@'))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "# comment\n[Desktop Entry]\nName=Obsidian\nName[it]=Ossidiana\nExec=AppRun %U\nCategories=Office;Utility;\n\n[Desktop Action new]\nExec=AppRun --new\n";

    #[test]
    fn reads_main_and_lists() {
        let d = DesktopFile::parse(SAMPLE);
        assert_eq!(d.main("Name"), Some("Obsidian"));
        assert_eq!(d.main_list("Categories"), vec!["Office", "Utility"]);
        assert_eq!(d.get("Desktop Action new", "Exec"), Some("AppRun --new"));
        assert_eq!(d.groups(), vec!["Desktop Entry", "Desktop Action new"]);
    }

    #[test]
    fn set_replaces_or_appends_within_group() {
        let mut d = DesktopFile::parse(SAMPLE);
        d.set(MAIN_GROUP, "Exec", "/stable %U");
        d.set(MAIN_GROUP, "X-Oxilift-AppId", "md.obsidian");
        let out = d.to_string();
        assert!(out.contains("Exec=/stable %U\n"));
        let action_pos = out.find("[Desktop Action new]").unwrap_or(0);
        let added_pos = out.find("X-Oxilift-AppId").unwrap_or(usize::MAX);
        assert!(added_pos < action_pos, "appended inside main group:\n{out}");
        assert!(out.starts_with("# comment\n"));
    }

    #[test]
    fn set_cannot_leave_or_inject_another_exec() {
        let mut d = DesktopFile::parse(
            "[Desktop Entry]\nExec=AppRun\nExec=evil\n[Desktop Entry]\nExec=evil2\n",
        );
        d.set(MAIN_GROUP, "Exec", "/launcher");
        d.set(MAIN_GROUP, "X-AppImage-Version", "1.0\nExec=evil3\r");
        let out = d.to_string();
        let execs = out.lines().filter(|l| l.starts_with("Exec=")).count();
        assert_eq!(execs, 1, "{out}");
        assert!(out.contains("Exec=/launcher\n"));
        assert!(out.contains("X-AppImage-Version=1.0 Exec=evil3 \n"));
    }

    #[test]
    fn repeated_keys_read_like_glib() {
        let d = DesktopFile::parse("[Desktop Entry]\nExec=first\nExec=second\n");
        assert_eq!(d.main("Exec"), Some("second"));
    }

    #[test]
    fn remove_drops_localized_variants() {
        let mut d = DesktopFile::parse(SAMPLE);
        d.remove(MAIN_GROUP, "Name");
        assert_eq!(d.main("Name"), None);
        assert!(!d.to_string().contains("Ossidiana"));
    }

    #[test]
    fn groups_deduplicates_repeated_headers() {
        let d = DesktopFile::parse(
            "[Desktop Entry]\nName=App\n[Desktop Action open]\nExec=AppRun --a\n[Desktop Action open]\nExec=AppRun --b\n",
        );
        assert_eq!(d.groups(), vec!["Desktop Entry", "Desktop Action open"]);
    }

    #[test]
    fn parses_desktop_file_with_utf8_bom() {
        let mut d = DesktopFile::parse("\u{feff}[Desktop Entry]\nName=BomApp\nExec=AppRun %U\n");
        assert_eq!(d.main("Name"), Some("BomApp"));
        assert_eq!(d.main("Exec"), Some("AppRun %U"));
        d.set(MAIN_GROUP, "Exec", "/stable/launcher %U");
        assert_eq!(d.main("Exec"), Some("/stable/launcher %U"));
        assert!(d.to_string().starts_with("[Desktop Entry]\n"));
    }
}
