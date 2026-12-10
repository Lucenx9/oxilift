//! Run only installed reader tools against the already-open image descriptor.

use std::cell::Cell;
use std::fs::File;
use std::io::{self, Seek};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use rustix::fs::{memfd_create, MemfdFlags};

use rustix::process::{getrlimit, setrlimit, Resource, Rlimit};

pub(super) struct Readers {
    file: File,
    offset: String,
    directory: PathBuf,
    address_space: u64,
    deadline: Instant,
    remaining: Cell<u8>,
}

impl Readers {
    pub(super) fn open(file: File, offset: u64) -> io::Result<Self> {
        // The helper maps the compressed image. Cap its additional address space
        // and independently bound writable memory, output, CPU and wall time.
        let address_space = file.metadata()?.len().saturating_add(768 << 20);
        Ok(Self {
            file,
            offset: offset.to_string(),
            directory: tools_directory()?,
            address_space,
            deadline: Instant::now() + Duration::from_secs(30),
            remaining: Cell::new(16),
        })
    }

    pub(super) fn list(&self, max: u64) -> io::Result<File> {
        self.run(
            "dwarfsck",
            &["--json", "--detail=directory_tree", "--no-check"],
            max,
        )
    }

    pub(super) fn extract(&self, pattern: &str, max: u64) -> io::Result<File> {
        self.run(
            "dwarfsextract",
            &["--format=gnutar", "--pattern", pattern],
            max,
        )
    }

    fn run(&self, tool: &str, args: &[&str], max: u64) -> io::Result<File> {
        self.remaining.set(
            self.remaining
                .get()
                .checked_sub(1)
                .ok_or_else(|| io::Error::other("DwarFS read limit exceeded"))?,
        );
        if Instant::now() >= self.deadline {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "DwarFS inspection timed out",
            ));
        }
        let mut output = File::from(memfd_create("oxilift-dwarfs", MemfdFlags::CLOEXEC)?);
        let mut cmd = Command::new(self.directory.join(tool));
        apply_limits(&mut cmd, self.address_space, max);
        let mut child = cmd
            .env_clear()
            .args([
                "--input=/proc/self/fd/0",
                "--image-offset",
                &self.offset,
                "--num-workers=1",
                "--cache-size=64m",
            ])
            .args(args)
            .stdin(self.file.try_clone()?)
            .stdout(output.try_clone()?)
            .stderr(Stdio::null())
            .spawn()?;
        wait(&mut child, self.deadline, tool)?;
        output.rewind()?;
        Ok(output)
    }
}

fn apply_limits(cmd: &mut Command, address_space: u64, output: u64) {
    let limits = [
        (Resource::Core, 0),
        (Resource::Cpu, 15),
        (Resource::Data, 512 << 20),
        (Resource::As, address_space),
        (Resource::Fsize, output),
    ]
    .map(|(resource, cap)| {
        let cap = Some(getrlimit(resource).current.unwrap_or(cap).min(cap));
        (
            resource,
            Rlimit {
                current: cap,
                maximum: cap,
            },
        )
    });
    // SAFETY: the post-fork closure only sets precomputed kernel resource limits.
    unsafe {
        cmd.pre_exec(move || {
            for (resource, limit) in limits {
                setrlimit(resource, limit)?;
            }
            Ok(())
        });
    }
}

fn wait(child: &mut Child, deadline: Instant, tool: &str) -> io::Result<()> {
    while Instant::now() < deadline {
        if let Some(status) = child.try_wait()? {
            return if status.success() {
                Ok(())
            } else {
                Err(io::Error::other(format!("{tool} exited with {status}; check the DwarFS image and use readers compatible with 0.15.10")))
            };
        }
        std::thread::sleep(Duration::from_millis(8));
    }
    let _ = child.kill();
    child.wait()?;
    Err(io::Error::new(
        io::ErrorKind::TimedOut,
        "DwarFS inspection timed out",
    ))
}

pub(super) fn tools_directory() -> io::Result<PathBuf> {
    let exe = std::env::current_exe()?;
    let private = exe
        .parent()
        .filter(|dir| dir.ends_with("bin"))
        .and_then(Path::parent)
        .map(|p| p.join("libexec/oxilift"));
    let configured = std::env::var_os("OXILIFT_DWARFS_TOOLS")
        .map(PathBuf::from)
        .filter(|dir| dir.is_absolute());
    configured
        .into_iter()
        .chain(private)
        .chain(["/usr/local/bin", "/usr/bin"].map(PathBuf::from))
        .find(|dir| {
            ["dwarfsck", "dwarfsextract"].iter().all(|name| {
                let tool = dir.join(name);
                tool.is_file() && crate::fsutil::check_executable(&tool).is_ok()
            })
        })
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                "install the DwarFS reader tools (dwarfsck and dwarfsextract)",
            )
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_with_output_cap(cap: u64) -> (std::process::ExitStatus, u64) {
        let dir = tempfile::tempdir().unwrap();
        let output_path = dir.path().join("output");
        let output = File::create(&output_path).unwrap();
        let mut command = Command::new("/bin/sh");
        command.args(["-c", "printf x"]).stdout(Stdio::from(output));
        apply_limits(&mut command, 1 << 30, cap);

        let status = command.status().unwrap();
        let len = std::fs::metadata(output_path).unwrap().len();
        (status, len)
    }

    #[test]
    fn process_limits_enforce_the_output_cap() {
        let (allowed, allowed_len) = write_with_output_cap(1);
        assert!(allowed.success());
        assert_eq!(allowed_len, 1);

        let (blocked, blocked_len) = write_with_output_cap(0);

        assert!(!blocked.success());
        assert_eq!(blocked_len, 0);
    }
}
