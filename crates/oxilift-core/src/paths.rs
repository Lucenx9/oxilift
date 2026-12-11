//! XDG locations. Everything Oxilift writes lives under the user's home.

use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Paths {
    pub home: PathBuf,
    /// `$XDG_CONFIG_HOME`, default `~/.config`.
    pub config_home: PathBuf,
    /// `$XDG_DATA_HOME`, default `~/.local/share`.
    pub data_home: PathBuf,
    /// `$XDG_CACHE_HOME`, default `~/.cache`.
    pub cache_home: PathBuf,
    /// Where optional PATH links go, `~/.local/bin`.
    pub bin_dir: PathBuf,
    /// Where installed AppImages live, default `~/Applications`.
    pub apps_dir: PathBuf,
}

impl Paths {
    /// Resolves from `$HOME` and the `XDG_*` variables.
    pub fn from_env() -> Self {
        let home = std::env::var_os("HOME").map_or_else(|| PathBuf::from("/"), PathBuf::from);
        let xdg = |var: &str, default: &str| {
            std::env::var_os(var)
                .map(PathBuf::from)
                .filter(|p| p.is_absolute())
                .unwrap_or_else(|| home.join(default))
        };
        Self {
            config_home: xdg("XDG_CONFIG_HOME", ".config"),
            data_home: xdg("XDG_DATA_HOME", ".local/share"),
            cache_home: xdg("XDG_CACHE_HOME", ".cache"),
            bin_dir: home.join(".local/bin"),
            apps_dir: home.join("Applications"),
            home,
        }
    }

    /// A fake home rooted at `root`, for tests and sandboxes.
    pub fn under(root: &Path) -> Self {
        Self {
            home: root.to_path_buf(),
            config_home: root.join(".config"),
            data_home: root.join(".local/share"),
            cache_home: root.join(".cache"),
            bin_dir: root.join(".local/bin"),
            apps_dir: root.join("Applications"),
        }
    }

    /// Resolves a configured relative apps folder against the user's home.
    pub fn with_apps_dir(mut self, dir: Option<PathBuf>) -> Self {
        if let Some(dir) = dir {
            self.apps_dir = self.home.join(dir);
        }
        self
    }

    pub fn config_file(&self) -> PathBuf {
        self.config_home.join("oxilift/config.toml")
    }

    /// `~/.local/share/oxilift`: library, history, kept versions, launchers.
    pub fn state_dir(&self) -> PathBuf {
        self.data_home.join("oxilift")
    }

    pub fn library_file(&self) -> PathBuf {
        self.state_dir().join("library.json")
    }

    pub fn library_lock_file(&self) -> PathBuf {
        self.state_dir().join("library.lock")
    }

    pub fn history_file(&self) -> PathBuf {
        self.state_dir().join("history.json")
    }

    pub fn log_file(&self) -> PathBuf {
        self.state_dir().join("oxilift.log")
    }

    /// Saved `.desktop` template and icon of an installed app.
    pub fn app_meta_dir(&self, id: &str) -> PathBuf {
        self.state_dir().join("apps").join(id)
    }

    /// Stable symlink to the current AppImage; menu entries point here so
    /// updates never break them.
    pub fn launcher(&self, id: &str) -> PathBuf {
        self.launchers_dir().join(id)
    }

    pub(crate) fn launchers_dir(&self) -> PathBuf {
        self.state_dir().join("bin")
    }

    pub fn versions_dir(&self, id: &str) -> PathBuf {
        self.state_dir().join("versions").join(id)
    }

    /// Verified downloads waiting for the app to quit.
    pub fn staging_dir(&self) -> PathBuf {
        self.state_dir().join("staged")
    }

    pub fn applications_dir(&self) -> PathBuf {
        self.data_home.join("applications")
    }

    pub fn desktop_file(&self, id: &str) -> PathBuf {
        self.applications_dir()
            .join(format!("oxilift-{id}.desktop"))
    }

    pub fn hicolor_dir(&self) -> PathBuf {
        self.data_home.join("icons/hicolor")
    }

    /// `~/…` for display.
    pub fn display(&self, path: &Path) -> String {
        match path.strip_prefix(&self.home) {
            Ok(rest) if !self.home.as_os_str().is_empty() && self.home != Path::new("/") => {
                if rest.as_os_str().is_empty() {
                    "~".to_owned()
                } else {
                    format!("~/{}", rest.display())
                }
            }
            _ => path.display().to_string(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout_under_root() {
        let p = Paths::under(Path::new("/h"));
        assert_eq!(
            p.config_file(),
            PathBuf::from("/h/.config/oxilift/config.toml")
        );
        assert_eq!(
            p.desktop_file("org.x.Y"),
            PathBuf::from("/h/.local/share/applications/oxilift-org.x.Y.desktop")
        );
        assert_eq!(
            p.launcher("a"),
            PathBuf::from("/h/.local/share/oxilift/bin/a")
        );
        assert_eq!(
            p.display(Path::new("/h/Applications/x")),
            "~/Applications/x"
        );
        assert_eq!(p.display(Path::new("/opt/x")), "/opt/x");
        assert_eq!(p.display(Path::new("/h")), "~");
    }
}
