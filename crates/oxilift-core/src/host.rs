//! Facts about this machine that decide whether an AppImage can run here.

use std::process::Command;
use std::sync::OnceLock;

use crate::appimage::Arch;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Host {
    pub arch: Arch,
    /// glibc (major, minor); `None` on non-glibc systems or if unknown.
    pub glibc: Option<(u32, u32)>,
}

impl Host {
    /// Detected once per process (`getconf GNU_LIBC_VERSION`).
    pub fn current() -> Self {
        static HOST: OnceLock<Host> = OnceLock::new();
        *HOST.get_or_init(|| Host {
            arch: Arch::host(),
            glibc: Command::new("getconf")
                .arg("GNU_LIBC_VERSION")
                .output()
                .ok()
                .and_then(|o| String::from_utf8(o.stdout).ok())
                .and_then(|s| parse_glibc(&s)),
        })
    }

    /// Whether an AppImage needing `required` glibc can run here. Unknown on
    /// either side counts as compatible (we only warn on a known mismatch).
    pub fn glibc_ok(&self, required: Option<(u32, u32)>) -> bool {
        match (required, self.glibc) {
            (Some(need), Some(have)) => need <= have,
            _ => true,
        }
    }
}

/// `"glibc 2.39"` → `(2, 39)`.
pub fn parse_glibc(s: &str) -> Option<(u32, u32)> {
    let version = s.trim().strip_prefix("glibc ")?;
    let mut parts = version.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.trim().parse().ok()?;
    Some((major, minor))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_getconf_output() {
        assert_eq!(parse_glibc("glibc 2.39\n"), Some((2, 39)));
        assert_eq!(parse_glibc("glibc 2.41.9000"), Some((2, 41)));
        assert_eq!(parse_glibc("musl"), None);
        let host = Host {
            arch: Arch::X86_64,
            glibc: Some((2, 35)),
        };
        assert!(host.glibc_ok(Some((2, 35))));
        assert!(!host.glibc_ok(Some((2, 38))));
        assert!(host.glibc_ok(None));
    }
}
