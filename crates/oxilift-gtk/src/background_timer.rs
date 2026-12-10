//! Installs per-user units on demand for a native installation.

use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{bail, Context, Result};
use gtk::{gio, glib::variant::ToVariant};
use oxilift_core::config::CheckInterval;
use oxilift_core::{fsutil, paths::Paths};

const SERVICE: &str = "io.github.lucenx9.Oxilift.check-updates.service";
const TIMER: &str = "io.github.lucenx9.Oxilift.check-updates.timer";

#[derive(Clone)]
pub(crate) struct BackgroundTimer {
    paths: Paths,
    executable: PathBuf,
    unit_dir: PathBuf,
}

impl BackgroundTimer {
    pub(crate) fn launcher() -> Option<PathBuf> {
        if std::env::var_os("APPIMAGE").is_some() || std::env::var_os("APPDIR").is_some() {
            return None;
        }
        crate::self_update::stable_launcher().or_else(|| {
            let exe = std::env::current_exe().ok()?;
            (exe.ends_with("bin/oxilift")).then_some(exe)
        })
    }

    pub(crate) fn new(paths: Paths, executable: PathBuf) -> Result<Self> {
        Ok(Self {
            unit_dir: user_unit_dir()?,
            paths,
            executable,
        })
    }

    fn unit(&self, name: &str) -> PathBuf {
        self.unit_dir.join(name)
    }

    pub(crate) fn configured(&self) -> bool {
        self.unit(TIMER).is_file()
    }

    /// Keep the user's choice while automatic checks are paused.
    pub(crate) fn configure(&self, interval: CheckInterval) -> Result<()> {
        let service = self.unit(SERVICE);
        let timer = self.unit(TIMER);
        let new_service = self.service_unit()?;
        let new_timer = timer_unit(interval);
        let changed = write_changed(&service, &new_service)? | write_changed(&timer, &new_timer)?;
        if interval == CheckInterval::Never {
            self.stop()?;
        } else {
            systemctl(&["enable", TIMER])?;
            systemctl(&[if changed { "restart" } else { "start" }, TIMER])?;
        }
        Ok(())
    }

    pub(crate) fn remove(&self) -> Result<()> {
        self.stop()?;
        self.remove_files()
    }

    /// A failed first activation can leave files even when systemctl is unavailable.
    pub(crate) fn undo_setup(&self) -> Result<()> {
        let stopped = self.stop();
        let unlinked = remove_unit(&self.unit_dir.join("timers.target.wants").join(TIMER));
        let removed = self.remove_files();
        unlinked?;
        removed.and(stopped)
    }

    fn remove_files(&self) -> Result<()> {
        remove_unit(&self.unit(TIMER))?;
        remove_unit(&self.unit(SERVICE))?;
        systemctl(&["daemon-reload"])
    }

    fn stop(&self) -> Result<()> {
        systemctl(&["disable", "--now", TIMER])?;
        systemctl(&["stop", SERVICE])
    }

    fn service_unit(&self) -> Result<String> {
        let mut unit = format!(
            "[Unit]\nDescription=Check for Oxilift updates\n\n[Service]\nType=oneshot\nTimeoutStartSec=5min\nExecStart=:{} check --scheduled\n",
            quote(&self.executable)?,
        );
        for (name, value) in [
            ("XDG_CONFIG_HOME", &self.paths.config_home),
            ("XDG_DATA_HOME", &self.paths.data_home),
            ("XDG_CACHE_HOME", &self.paths.cache_home),
        ] {
            let assignment = PathBuf::from(format!(
                "{name}={}",
                value.to_str().context("non-UTF-8 XDG path")?
            ));
            unit.push_str(&format!("Environment={}\n", quote(&assignment)?));
        }
        Ok(unit)
    }
}

fn user_unit_dir() -> Result<PathBuf> {
    const MANAGER: &str = "org.freedesktop.systemd1.Manager";
    let bus = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE)?;
    let reply = bus.call_sync(
        Some("org.freedesktop.systemd1"),
        "/org/freedesktop/systemd1",
        "org.freedesktop.DBus.Properties",
        "Get",
        Some(&(MANAGER, "UnitPath").to_variant()),
        None,
        gio::DBusCallFlags::NONE,
        2_000,
        gio::Cancellable::NONE,
    )?;
    let (value,) = reply
        .get::<(gtk::glib::Variant,)>()
        .context("missing UnitPath")?;
    let paths = value.get::<Vec<String>>().context("invalid UnitPath")?;
    // The persistent user control directory precedes the runtime paths.
    // Its sibling is the manager's XDG config directory for user units.
    let config = paths
        .first()
        .map(Path::new)
        .filter(|path| path.ends_with("systemd/user.control"))
        .map(|path| path.with_file_name("user"))
        .context("systemd has no persistent user configuration directory")?;
    anyhow::ensure!(
        paths.iter().map(Path::new).any(|path| path == config),
        "systemd does not load user units from {}",
        config.display()
    );
    Ok(config)
}

fn timer_unit(interval: CheckInterval) -> String {
    let calendar = match interval {
        CheckInterval::Hourly => "*-*-* *:00:00 UTC",
        CheckInterval::Never | CheckInterval::Daily => "*-*-* 00:00:00 UTC",
        CheckInterval::Weekly => "Mon *-*-* 00:00:00 UTC",
    };
    format!(
        "[Unit]\nDescription=Check for Oxilift updates periodically\n\n[Timer]\nOnCalendar={calendar}\nOnActiveSec=1min\nPersistent=true\n\n[Install]\nWantedBy=timers.target\n"
    )
}

fn systemctl(args: &[&str]) -> Result<()> {
    let output = Command::new("systemctl")
        .args(["--user", "--no-ask-password"])
        .args(args)
        .output()
        .context("running systemctl --user")?;
    if !output.status.success() {
        bail!(
            "systemctl {}: {}",
            args[0],
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(())
}

fn write_changed(path: &Path, contents: &str) -> Result<bool> {
    if std::fs::read(path).is_ok_and(|bytes| bytes == contents.as_bytes()) {
        return Ok(false);
    }
    fsutil::write_atomic(path, contents.as_bytes())?;
    Ok(true)
}

fn remove_unit(path: &Path) -> io::Result<()> {
    match std::fs::remove_file(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

fn quote(path: &Path) -> Result<String> {
    let value = path.to_str().context("non-UTF-8 systemd unit argument")?;
    let mut quoted = String::from("\"");
    for ch in value.chars() {
        match ch {
            '%' => quoted.push_str("%%"),
            '\\' => quoted.push_str("\\\\"),
            '"' => quoted.push_str("\\\""),
            '\n' => quoted.push_str("\\n"),
            '\r' => quoted.push_str("\\r"),
            '\t' => quoted.push_str("\\t"),
            _ => quoted.push(ch),
        }
    }
    quoted.push('"');
    Ok(quoted)
}
