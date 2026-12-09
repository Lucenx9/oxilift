//! Matches inspected package metadata independently of the library's storage key.

use super::{AppRecord, Library};
use crate::appimage::{reverse_dns_id, sanitize_id, AppImageInfo};

impl AppRecord {
    pub(super) fn package_id(&self) -> &str {
        self.package.as_ref().map_or(&self.id, |p| &p.id)
    }

    fn declared_id(&self) -> Option<&str> {
        match &self.package {
            Some(package) => package.declared_id.as_deref(),
            // Old library.json stored only the historical ID and packaged name.
            None => {
                (reverse_dns_id(&self.id) && self.id != sanitize_id(&self.name)).then_some(&self.id)
            }
        }
    }

    pub(crate) fn matches_package(&self, info: &AppImageInfo) -> bool {
        let package_name = self.blank_desktop_name().unwrap_or(&self.name);
        let incoming_name = info.blank_desktop_name().unwrap_or(&info.name);
        let same_record = self.package_id() == info.app_id && package_name == incoming_name;
        // A legacy desktop basename can differ from the actual AppStream component.
        if self.package.is_none() && same_record {
            return true;
        }
        if let (Some(installed), Some(incoming)) = (self.declared_id(), info.declared_id.as_deref())
        {
            return installed == incoming;
        }
        same_record
    }
}

impl Library {
    /// The installed app an import would affect and whether replacement needs
    /// an explicit choice. Names here are from the package, never menu aliases.
    pub fn import_match(&self, info: &AppImageInfo) -> (Option<&AppRecord>, bool) {
        let same_origin = self.candidate(|app| {
            app.declared_id() == info.declared_id.as_deref() && app.matches_package(info)
        });
        if let Some((app, multiple)) =
            same_origin.or_else(|| self.candidate(|app| app.matches_package(info)))
        {
            return (Some(app), multiple);
        }
        let conflict = self.apps.iter().find(|app| app.package_id() == info.app_id);
        (conflict, conflict.is_some())
    }

    fn candidate(&self, matches: impl Fn(&AppRecord) -> bool) -> Option<(&AppRecord, bool)> {
        let mut apps = self.apps.iter().filter(|app| matches(app));
        Some((apps.next()?, apps.next().is_some()))
    }

    pub(super) fn free_id(&self, base: &str) -> String {
        let mut id = base.to_owned();
        let mut suffix = 2usize;
        while self.get(&id).is_some() {
            id = format!("{base}-{suffix}");
            suffix += 1;
        }
        id
    }
}
