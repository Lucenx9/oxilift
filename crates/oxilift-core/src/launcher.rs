//! Launching AppImages and detecting whether they are running.

use std::ffi::OsString;
use std::io;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::library::LaunchOptions;

/// Starts `program` (normally an app's launcher link) detached from Oxilift,
/// with the app's launch options plus `extra` arguments. Returns the PID.
pub fn launch(program: &Path, opts: &LaunchOptions, extra: &[OsString]) -> io::Result<u32> {
    let mut child = Command::new(program)
        .args(&opts.args)
        .args(extra)
        .envs(opts.env.iter().map(|(k, v)| (k, v)))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()?;
    let pid = child.id();
    // Reap the child when it exits so it never lingers as a zombie.
    std::thread::spawn(move || child.wait());
    Ok(pid)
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
        let exe = dir.path().join("Fake.AppImage");
        std::fs::copy("/bin/sleep", &exe).unwrap();

        let mut by_exe = Command::new(&exe).arg("5").spawn().unwrap();
        assert!(wait_until(
            || running_pids(std::slice::from_ref(&exe)).contains(&by_exe.id())
        ));
        by_exe.kill().unwrap();
        by_exe.wait().unwrap();
        assert!(wait_until(|| !is_running(&exe)));

        let mut by_env = Command::new("/bin/sleep")
            .arg("5")
            .env("APPIMAGE", &exe)
            .spawn()
            .unwrap();
        assert!(wait_until(
            || running_pids(std::slice::from_ref(&exe)).contains(&by_env.id())
        ));
        by_env.kill().unwrap();
        by_env.wait().unwrap();
    }

    #[test]
    fn launch_passes_args_and_env() {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("out");
        let script = dir.path().join("app");
        std::fs::write(
            &script,
            format!("#!/bin/sh\necho \"$FOO $*\" > {}\n", out.display()),
        )
        .unwrap();
        crate::fsutil::set_executable(&script).unwrap();
        let opts = LaunchOptions {
            args: vec!["--a".into()],
            env: vec![("FOO".into(), "bar".into())],
        };
        launch(&script, &opts, &["file.txt".into()]).unwrap();
        assert!(wait_until(
            || std::fs::read_to_string(&out).is_ok_and(|s| s == "bar --a file.txt\n")
        ));
    }
}
