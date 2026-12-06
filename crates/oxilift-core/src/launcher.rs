//! Launching AppImages and detecting whether they are running.

use std::ffi::OsString;
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

use crate::library::LaunchOptions;

mod managed;
mod terminal;
pub use managed::launch_managed;

const STARTUP_GRACE: Duration = Duration::from_secs(1);

/// A detached process whose exit status is available during startup.
pub struct Launch {
    pid: u32,
    started: Instant,
    exit: Receiver<(Duration, io::Result<ExitStatus>)>,
}

impl Launch {
    pub fn pid(&self) -> u32 {
        self.pid
    }

    /// Report a failure during startup. An app that stays open or exits
    /// successfully has launched. Wait outside the library lock.
    pub fn check_startup(self) -> io::Result<()> {
        let remaining = STARTUP_GRACE.saturating_sub(self.started.elapsed());
        match self.exit.recv_timeout(remaining) {
            Ok((elapsed, status)) if elapsed <= STARTUP_GRACE => {
                let status = status?;
                if status.success() {
                    Ok(())
                } else {
                    Err(io::Error::other(status.to_string()))
                }
            }
            Ok(_) | Err(RecvTimeoutError::Timeout) => Ok(()),
            Err(error) => Err(io::Error::other(error)),
        }
    }
}

/// Starts `program` (normally an app's launcher link) detached from Oxilift,
/// with the app's launch options plus `extra` arguments.
pub fn launch(program: &Path, opts: &LaunchOptions, extra: &[OsString]) -> io::Result<Launch> {
    let mut command = host_command(program);
    command
        .args(&opts.args)
        .args(extra)
        .envs(opts.env.iter().map(|(key, value)| (key, value)));
    spawn(command)
}

fn host_command(program: &Path) -> Command {
    let mut command = Command::new(program);
    if let Some(appdir) = std::env::var_os("APPDIR").filter(|p| Path::new(p).is_absolute()) {
        host_environment(&mut command, Path::new(&appdir), |key| {
            std::env::var_os(key)
        });
    }
    command
}

fn spawn(mut command: Command) -> io::Result<Launch> {
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()?;
    let started = Instant::now();
    let pid = child.id();
    let (send, exit) = mpsc::channel();
    // Reap the child when it exits so it never lingers as a zombie.
    std::thread::spawn(move || {
        let status = child.wait();
        let _ = send.send((started.elapsed(), status));
    });
    Ok(Launch { pid, started, exit })
}

/// Starts a supported, unmanaged AppImage in place. A file without
/// execute bits needs the owner's bit before it can be launched.
pub fn launch_unmanaged(path: &Path) -> io::Result<Option<Launch>> {
    let Some(file) = prepare_unmanaged(path)? else {
        return Ok(None);
    };
    let path = std::path::absolute(path)?;
    if crate::appimage::requires_terminal(file) {
        terminal::launch(&[path.into_os_string()]).map(Some)
    } else {
        launch(&path, &LaunchOptions::default(), &[]).map(Some)
    }
}

fn prepare_unmanaged(path: &Path) -> io::Result<Option<std::fs::File>> {
    let Ok(Some(file)) = crate::fsutil::open_regular_follow(path) else {
        return Ok(None);
    };
    if !crate::appimage::has_appimage_magic(&file) {
        return Ok(None);
    }
    let mut permissions = file.metadata()?.permissions();
    if permissions.mode() & 0o111 == 0 {
        permissions.set_mode(permissions.mode() | 0o100);
        file.set_permissions(permissions)?;
    }
    Ok(Some(file))
}

/// Keep host paths while omitting the launcher's temporary AppImage mount.
/// Per-app environment settings are applied after this.
fn host_environment(command: &mut Command, appdir: &Path, get: impl Fn(&str) -> Option<OsString>) {
    for key in ["APPDIR", "APPIMAGE", "ARGV0", "OWD"] {
        command.env_remove(key);
    }
    for key in [
        "GTK_DATA_PREFIX",
        "GSETTINGS_SCHEMA_DIR",
        "GTK_EXE_PREFIX",
        "GDK_PIXBUF_MODULE_FILE",
    ] {
        if get(key).is_some_and(|value| Path::new(&value).starts_with(appdir)) {
            command.env_remove(key);
        }
    }
    for key in [
        "PATH",
        "LD_LIBRARY_PATH",
        "XDG_DATA_DIRS",
        "GI_TYPELIB_PATH",
        "GTK_PATH",
        "GIO_EXTRA_MODULES",
    ] {
        let Some(value) = get(key) else {
            continue;
        };
        let paths: Vec<_> = std::env::split_paths(&value)
            .filter(|path| !path.starts_with(appdir))
            .collect();
        if paths.is_empty() {
            command.env_remove(key);
        } else if let Ok(value) = std::env::join_paths(paths) {
            command.env(key, value);
        }
    }
}

/// PIDs of processes running any of `files`: either the executable itself
/// (`/proc/<pid>/exe`) or a process whose `APPIMAGE` variable names it.
pub fn running_pids(files: &[PathBuf]) -> Vec<u32> {
    let targets: Vec<PathBuf> = files.iter().filter_map(|f| f.canonicalize().ok()).collect();
    if targets.is_empty() {
        return Vec::new();
    }
    let Ok(procs) = std::fs::read_dir("/proc") else {
        return Vec::new();
    };
    procs
        .flatten()
        .filter_map(|e| e.file_name().to_str()?.parse::<u32>().ok())
        .filter(|&pid| pid != std::process::id())
        .filter(|&pid| runs_any(pid, &targets))
        .collect()
}

pub fn is_running(file: &Path) -> bool {
    !running_pids(&[file.to_path_buf()]).is_empty()
}

fn runs_any(pid: u32, targets: &[PathBuf]) -> bool {
    let proc_dir = PathBuf::from(format!("/proc/{pid}"));
    if let Ok(exe) = std::fs::read_link(proc_dir.join("exe")) {
        if targets.contains(&exe) {
            return true;
        }
    }
    std::fs::read(proc_dir.join("environ")).is_ok_and(|env| {
        env.split(|&b| b == 0)
            .filter_map(|var| var.strip_prefix(b"APPIMAGE="))
            .any(|v| {
                let path = Path::new(std::ffi::OsStr::from_bytes(v));
                targets
                    .iter()
                    .any(|t| t == path || path.canonicalize().is_ok_and(|c| &c == t))
            })
    })
}

use std::os::unix::ffi::OsStrExt;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn appimage_children_keep_host_paths() {
        let mut command = Command::new("example");
        host_environment(&mut command, Path::new("/tmp/ox"), |key| match key {
            "XDG_DATA_DIRS" => Some("/tmp/ox/usr/share:/usr/share:/tmp/oxide".into()),
            "GDK_PIXBUF_MODULE_FILE" => Some("/tmp/ox//usr/lib/loaders.cache".into()),
            "GTK_PATH" => Some("/usr/lib/gtk-4.0".into()),
            "LD_LIBRARY_PATH" => Some("/tmp/ox/usr/lib".into()),
            _ => None,
        });
        let values: std::collections::BTreeMap<_, _> = command.get_envs().collect();
        let key = std::ffi::OsStr::new;
        assert_eq!(
            [
                values[key("APPIMAGE")],
                values[key("GDK_PIXBUF_MODULE_FILE")],
                values[key("LD_LIBRARY_PATH")],
                values[key("XDG_DATA_DIRS")],
                values[key("GTK_PATH")],
            ],
            [
                None,
                None,
                None,
                Some(key("/usr/share:/tmp/oxide")),
                Some(key("/usr/lib/gtk-4.0")),
            ]
        );
    }

    #[test]
    fn prepares_an_unmanaged_image_without_execute_permission() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Unmanaged.AppImage");
        std::fs::write(&path, b"\x7fELF\0\0\0\0AI\x02").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();

        assert!(prepare_unmanaged(&path).unwrap().is_some());
        assert_eq!(path.metadata().unwrap().permissions().mode() & 0o777, 0o744);
    }

    #[test]
    fn unmanaged_terminal_detection_reads_the_packaged_desktop_entry() {
        let temp = tempfile::tempdir().unwrap();
        let image = temp.path().join("Console.AppImage");
        for terminal in ["true", "false"] {
            let desktop = format!("[Desktop Entry]\nType=Application\nName=Console\nExec=AppRun\nTerminal={terminal}\n");
            crate::testing::Fixture::default()
                .file("console.desktop", desktop.as_bytes())
                .write_to(&image)
                .unwrap();
            let file = prepare_unmanaged(&image).unwrap().unwrap();
            assert_eq!(crate::appimage::requires_terminal(file), terminal == "true");
        }
    }

    fn wait_until(mut f: impl FnMut() -> bool) -> bool {
        (0..100).any(|_| {
            if f() {
                return true;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
            false
        })
    }

    #[test]
    fn detects_running_by_exe_and_appimage_env() {
        let dir = tempfile::tempdir().unwrap();
        let exe = PathBuf::from("/bin/sleep");
        let image = dir.path().join("Fake.AppImage");
        std::fs::write(&image, b"fixture").unwrap();

        let mut by_exe = Command::new(&exe).arg("5").spawn().unwrap();
        assert!(wait_until(
            || running_pids(std::slice::from_ref(&exe)).contains(&by_exe.id())
        ));
        by_exe.kill().unwrap();
        by_exe.wait().unwrap();

        let mut by_env = Command::new(&exe)
            .arg("5")
            .env("APPIMAGE", &image)
            .spawn()
            .unwrap();
        assert!(wait_until(
            || running_pids(std::slice::from_ref(&image)).contains(&by_env.id())
        ));
        by_env.kill().unwrap();
        by_env.wait().unwrap();
        assert!(wait_until(|| !is_running(&image)));
    }

    #[test]
    fn launch_passes_args_and_env() {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("out");
        let script = dir.path().join("app");
        std::fs::write(
            &script,
            "out=$1\nshift\nprintf '%s\\n' \"$FOO $*\" > \"$out\"\n",
        )
        .unwrap();
        // An overlapping process spawn can briefly inherit the fixture's
        // writable descriptor. Execute the shell and let it read the script.
        let opts = LaunchOptions {
            args: vec![
                script.to_str().unwrap().into(),
                out.to_str().unwrap().into(),
                "--a".into(),
            ],
            env: vec![("FOO".into(), "bar".into())],
        };
        launch(Path::new("/bin/sh"), &opts, &["file.txt".into()]).unwrap();
        assert!(wait_until(
            || std::fs::read_to_string(&out).is_ok_and(|s| s == "bar --a file.txt\n")
        ));
    }

    #[test]
    fn launch_reports_a_child_that_fails_during_startup() {
        let mut command = Command::new("/bin/sh");
        command.args(["-c", "exit 17"]);
        let error = spawn(command).unwrap().check_startup().unwrap_err();
        assert_eq!(error.to_string(), "exit status: 17");
    }

    #[test]
    fn launch_accepts_a_successful_short_lived_child() {
        let mut command = Command::new("/bin/sh");
        command.args(["-c", "exit 0"]);
        spawn(command).unwrap().check_startup().unwrap();
    }

    #[test]
    fn launch_unmanaged_accepts_bare_relative_filename() {
        const WORKER_NAME: &str = "OXILIFT_TEST_RELATIVE_IMAGE";
        if let Some(name) = std::env::var_os(WORKER_NAME) {
            match launch_unmanaged(Path::new(&name)) {
                Ok(Some(_)) => {}
                // Fake ELF header fails exec with ENOEXEC/InvalidInput, never NotFound (PATH lookup).
                Err(error) if error.kind() != io::ErrorKind::NotFound => {}
                Ok(None) => panic!("the relative AppImage was not found"),
                Err(error) => panic!("unexpected launch error: {error}"),
            }
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let name = "Relative.AppImage";
        let image = dir.path().join(name);
        std::fs::write(&image, b"\x7fELF\0\0\0\0AI\x02").unwrap();
        std::fs::set_permissions(&image, std::fs::Permissions::from_mode(0o644)).unwrap();
        let status = Command::new(std::env::current_exe().unwrap())
            .arg("launcher::tests::launch_unmanaged_accepts_bare_relative_filename")
            .arg("--exact")
            .current_dir(dir.path())
            .env(WORKER_NAME, name)
            .status()
            .unwrap();
        assert!(status.success());
    }
}
