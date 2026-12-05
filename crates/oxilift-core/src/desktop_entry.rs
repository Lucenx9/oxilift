//! Line-preserving reader/writer for freedesktop `.desktop` files.
//!
//! Comments, localized keys and unknown groups survive a round trip, which
//! matters because integration rewrites only a handful of keys of a file the
//! AppImage author wrote.

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DesktopFile {
    lines: Vec<String>,
}

pub const MAIN_GROUP: &str = "Desktop Entry";

impl DesktopFile {
    pub fn parse(text: &str) -> Self {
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
        self.lines
            .iter()
            .filter_map(|l| group_name(l))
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
        let doomed: Vec<usize> = self
            .entries(group)
            .filter(|(k, _, _)| {
                *k == key || k.strip_prefix(key).is_some_and(|r| r.starts_with('['))
            })
            .map(|(_, _, i)| i)
            .collect();
        for idx in doomed.into_iter().rev() {
            self.lines.remove(idx);
        }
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
}
