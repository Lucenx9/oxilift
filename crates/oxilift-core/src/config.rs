//! `~/.config/oxilift/config.toml`. Every field has a default, so a missing
//! or partial file is fine; unknown keys are ignored.

use std::io;
use std::path::{Path, PathBuf};

use rustix::fs::{renameat_with, RenameFlags, CWD};
use rustix::io::Errno;
use serde::{Deserialize, Serialize};

use crate::fsutil;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub storage: Storage,
    pub updates: Updates,
    pub integration: IntegrationDefaults,
    pub notifications: Notifications,
    pub appearance: Appearance,
    pub advanced: Advanced,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Storage {
    /// `None` means `~/Applications`.
    pub apps_dir: Option<PathBuf>,
    /// Previous versions kept for rollback.
    pub keep_versions: u32,
    /// Pre-tick app data in the removal dialog.
    pub remove_app_data: bool,
    /// Move imported files into the apps folder (else copy).
    pub move_on_import: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CheckInterval {
    Never,
    Hourly,
    Daily,
    Weekly,
}

impl CheckInterval {
    pub fn seconds(self) -> Option<u64> {
        match self {
            Self::Never => None,
            Self::Hourly => Some(3600),
            Self::Daily => Some(86_400),
            Self::Weekly => Some(7 * 86_400),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum UpdatePolicy {
    /// Only notify.
    Notify,
    /// Download and verify, ask before installing.
    DownloadAndAsk,
    /// Download, verify and install (staged while running).
    Automatic,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Updates {
    pub check: CheckInterval,
    pub policy: UpdatePolicy,
    /// Also update Oxilift itself when installed through setup.sh.
    pub auto_update_oxilift: bool,
    pub delta: bool,
    pub skip_metered: bool,
    pub concurrency: u32,
    /// Require a published SHA-256 checksum for installation.
    pub require_checksum: bool,
    /// Optional GitHub token to raise API rate limits.
    pub github_token: Option<String>,
}

impl std::fmt::Debug for Updates {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Updates")
            .field("check", &self.check)
            .field("policy", &self.policy)
            .field("auto_update_oxilift", &self.auto_update_oxilift)
            .field("delta", &self.delta)
            .field("skip_metered", &self.skip_metered)
            .field("concurrency", &self.concurrency)
            .field("require_checksum", &self.require_checksum)
            .field(
                "github_token",
                &self.github_token.as_ref().map(|_| "<redacted>"),
            )
            .finish()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum NewAppBehavior {
    Ask,
    Integrate,
    RunOnce,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct IntegrationDefaults {
    pub on_new: NewAppBehavior,
    pub watch_folders: Vec<PathBuf>,
    pub handle_appimage_files: bool,
    pub menu_entry: bool,
    pub icon: bool,
    pub mime_handlers: bool,
    pub add_to_path: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Notifications {
    pub updates_available: bool,
    pub update_installed: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Theme {
    System,
    Light,
    Dark,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Accent {
    Copper,
    System,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Density {
    Comfortable,
    Compact,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum LibraryView {
    List,
    Grid,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Appearance {
    /// Translation language code. None follows the desktop language.
    pub language: Option<String>,
    pub theme: Theme,
    pub accent: Accent,
    pub density: Density,
    pub view: LibraryView,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Advanced {
    /// `error`, `warn`, `info`, `debug` or `trace`.
    pub log_level: String,
}

impl Default for Storage {
    fn default() -> Self {
        Self {
            apps_dir: None,
            keep_versions: 2,
            remove_app_data: false,
            move_on_import: true,
        }
    }
}

impl Default for Updates {
    fn default() -> Self {
        Self {
            check: CheckInterval::Daily,
            policy: UpdatePolicy::DownloadAndAsk,
            auto_update_oxilift: true,
            delta: true,
            skip_metered: true,
            concurrency: 2,
            require_checksum: true,
            github_token: None,
        }
    }
}

impl Default for IntegrationDefaults {
    fn default() -> Self {
        Self {
            on_new: NewAppBehavior::Ask,
            watch_folders: Vec::new(),
            // Off until turned on: Settings registers Oxilift when it is.
            handle_appimage_files: false,
            menu_entry: true,
            icon: true,
            mime_handlers: true,
            add_to_path: false,
        }
    }
}

impl Default for Notifications {
    fn default() -> Self {
        Self {
            updates_available: true,
            update_installed: true,
        }
    }
}

impl Default for Appearance {
    fn default() -> Self {
        Self {
            language: None,
            theme: Theme::System,
            accent: Accent::Copper,
            density: Density::Comfortable,
            view: LibraryView::List,
        }
    }
}

impl Default for Advanced {
    fn default() -> Self {
        Self {
            log_level: "info".into(),
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("cannot access {path}: {source}")]
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("invalid config {path}: {source}")]
    Parse {
        path: PathBuf,
        source: toml::de::Error,
    },
    #[error("cannot serialize config: {0}")]
    Serialize(#[from] toml::ser::Error),
}

impl Config {
    /// Loads `path`; a missing file yields the defaults.
    pub fn load(path: &Path) -> Result<Self, ConfigError> {
        let text = fsutil::read_regular_follow(path).and_then(|bytes| {
            String::from_utf8(bytes)
                .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
        });
        match text {
            Ok(text) => toml::from_str(&text).map_err(|source| ConfigError::Parse {
                path: path.into(),
                source,
            }),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(source) => Err(ConfigError::Io {
                path: path.into(),
                source,
            }),
        }
    }

    /// Atomically writes the config.
    pub fn save(&self, path: &Path) -> Result<(), ConfigError> {
        let text = toml::to_string_pretty(self)?;
        fsutil::write_atomic(path, text.as_bytes()).map_err(|source| ConfigError::Io {
            path: path.into(),
            source,
        })
    }

    /// Moves an unreadable config aside without replacing a previous backup.
    pub fn back_up_unreadable(path: &Path, now: u64) -> std::io::Result<PathBuf> {
        let name = format!("toml.broken-{now}");
        let mut backup = path.with_extension(&name);
        let mut suffix = 1u64;
        loop {
            match renameat_with(CWD, path, CWD, &backup, RenameFlags::NOREPLACE) {
                Ok(()) => return Ok(backup),
                Err(Errno::EXIST) => {
                    backup = path.with_extension(format!("{name}-{suffix}"));
                    suffix += 1;
                }
                Err(error) => return Err(error.into()),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_file_gives_defaults_and_roundtrips() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("oxilift/config.toml");
        let mut cfg = Config::load(&path).unwrap();
        assert_eq!(cfg, Config::default());
        cfg.storage.keep_versions = 5;
        cfg.updates.auto_update_oxilift = false;
        cfg.appearance.theme = Theme::Dark;
        cfg.appearance.language = Some("it".into());
        cfg.integration.watch_folders = vec!["/home/u/Downloads".into()];
        cfg.save(&path).unwrap();
        assert_eq!(Config::load(&path).unwrap(), cfg);
    }

    #[test]
    fn partial_file_fills_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("c.toml");
        std::fs::write(&path, "[updates]\ncheck = \"weekly\"\nunknown = 1\n").unwrap();
        let cfg = Config::load(&path).unwrap();
        assert_eq!(cfg.updates.check, CheckInterval::Weekly);
        assert!(cfg.updates.auto_update_oxilift);
        assert!(cfg.updates.delta);
        assert_eq!(cfg.storage.keep_versions, 2);
    }

    #[test]
    fn debug_redacts_github_token() {
        let mut cfg = Config::default();
        cfg.updates.github_token = Some("ghp_super_secret_token_12345".into());
        let formatted = format!("{cfg:?}");
        assert!(!formatted.contains("ghp_super_secret_token_12345"));
        assert!(formatted.contains("<redacted>"));
    }

    #[test]
    fn invalid_file_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("c.toml");
        std::fs::write(&path, "[updates\n").unwrap();
        assert!(matches!(
            Config::load(&path),
            Err(ConfigError::Parse { .. })
        ));
    }

    #[test]
    fn backing_up_invalid_config_twice_preserves_both_files() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, "[first").unwrap();
        let first = Config::back_up_unreadable(&path, 4).unwrap();
        std::fs::write(&path, "[second").unwrap();
        let second = Config::back_up_unreadable(&path, 4).unwrap();

        assert_eq!(std::fs::read_to_string(first).unwrap(), "[first");
        assert_eq!(std::fs::read_to_string(second).unwrap(), "[second");
        assert!(!path.exists());
    }
}
