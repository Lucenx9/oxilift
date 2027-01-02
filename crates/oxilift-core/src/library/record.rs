//! What the library remembers about each installed AppImage.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::appimage::{AppImageInfo, AppImageKind, Arch, Signature};

/// Desktop integration switches for one app.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Integration {
    pub menu_entry: bool,
    pub icon: bool,
    /// Keep the app's `MimeType=` (URL schemes, file types).
    pub mime_handlers: bool,
    /// Symlink in `~/.local/bin`.
    pub add_to_path: bool,
}

impl Default for Integration {
    fn default() -> Self {
        Self {
            menu_entry: true,
            icon: true,
            mime_handlers: true,
            add_to_path: false,
        }
    }
}

impl Integration {
    pub const NONE: Self = Self {
        menu_entry: false,
        icon: false,
        mime_handlers: false,
        add_to_path: false,
    };

    pub fn is_integrated(&self) -> bool {
        self.menu_entry
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct LaunchOptions {
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
}

/// Everything the user can change about an installed app.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppSettings {
    pub integration: Integration,
    pub launch: LaunchOptions,
    /// Overrides the embedded update info, same syntax
    /// (`gh-releases-zsync|…`, `zsync|url`, `github|owner|repo|pattern`).
    pub update_source: Option<String>,
    /// Overrides the menu entry name.
    pub menu_name: Option<String>,
}

/// A previous version kept for rollback.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeptVersion {
    pub version: Option<String>,
    pub path: PathBuf,
    pub sha256: String,
    pub size: u64,
    pub installed_at: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) fallback_name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppRecord {
    /// Stable library key for files, settings, and update jobs.
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) package: Option<PackageIdentity>,
    pub name: String,
    pub version: Option<String>,
    pub summary: Option<String>,
    /// The current AppImage file.
    pub path: PathBuf,
    pub size: u64,
    pub sha256: String,
    pub kind: AppImageKind,
    pub arch: Arch,
    pub compression: Option<String>,
    pub categories: Vec<String>,
    pub mime_types: Vec<String>,
    pub update_info: Option<String>,
    pub signature: Signature,
    pub glibc_required: Option<(u32, u32)>,
    pub self_updating: bool,
    pub settings: AppSettings,
    pub versions: Vec<KeptVersion>,
    /// A retained file copied into this install and no longer in `versions`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) restored_from: Option<super::removal::FileStamp>,
    pub installed_at: u64,
    pub last_used: Option<u64>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(super) removing: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) pending_trash: Option<super::trash::PendingTrash>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) pending_delete: Option<super::removal::FileStamp>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(super) removal_started_without_image: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct PackageIdentity {
    pub id: String,
    pub declared_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blank_desktop_name: Option<String>,
}

impl AppRecord {
    pub(crate) fn from_info(
        id: &str,
        info: &AppImageInfo,
        path: PathBuf,
        settings: AppSettings,
    ) -> Self {
        Self {
            id: id.to_owned(),
            package: Some(PackageIdentity {
                id: info.app_id.clone(),
                declared_id: info.declared_id.clone(),
                blank_desktop_name: info.blank_desktop_name().map(str::to_owned),
            }),
            name: info.name.clone(),
            version: info.version.clone(),
            summary: info.summary.clone(),
            path,
            size: info.size,
            sha256: info.sha256.clone(),
            kind: info.kind,
            arch: info.arch,
            compression: info.compression.clone(),
            categories: info.categories.clone(),
            mime_types: info.mime_types.clone(),
            update_info: info.update_info.clone(),
            signature: info.signature,
            glibc_required: info.glibc_required,
            self_updating: info.self_updating,
            settings,
            versions: Vec::new(),
            restored_from: None,
            installed_at: crate::fsutil::now(),
            last_used: None,
            removing: false,
            pending_trash: None,
            pending_delete: None,
            removal_started_without_image: false,
        }
    }

    /// The update source in effect: the user's override, else embedded info.
    pub fn update_source(&self) -> Option<&str> {
        self.settings
            .update_source
            .as_deref()
            .or(self.update_info.as_deref())
    }

    pub fn menu_name(&self) -> &str {
        self.settings.menu_name.as_deref().unwrap_or(&self.name)
    }

    pub(crate) fn blank_desktop_name(&self) -> Option<&str> {
        self.package.as_ref()?.blank_desktop_name.as_deref()
    }

    /// Command name used for the optional PATH link.
    pub fn command_name(&self) -> String {
        command_name(&self.name, &self.id)
    }
}

/// Name of the `~/.local/bin` link for an app: its name as a lowercase
/// slug, or its id when the name has no ASCII letters or digits.
pub fn command_name(name: &str, id: &str) -> String {
    let slug: String = name
        .to_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    let slug = slug.trim_matches('-').to_owned();
    if slug.is_empty() {
        id.to_lowercase()
    } else {
        slug
    }
}
