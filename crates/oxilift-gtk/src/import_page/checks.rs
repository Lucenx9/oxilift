//! Compatibility and signature information read during inspection.

use oxilift_core::appimage::{AppImageInfo, AppImageKind};
use oxilift_core::host::Host;

use crate::i18n::{fill, gettext};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Level {
    Ok,
    Warn,
    /// Blocks the install.
    Error,
    Info,
}

pub(super) struct Check {
    pub level: Level,
    pub text: String,
}

pub(super) struct Checks {
    pub format: Check,
    pub system: Check,
    pub signature: Check,
}

impl Checks {
    pub fn blocker(&self) -> Option<&Check> {
        [&self.system, &self.format, &self.signature]
            .into_iter()
            .find(|check| check.level == Level::Error)
    }
}

fn check(level: Level, text: String) -> Check {
    Check { level, text }
}

pub(super) fn checks(info: &AppImageInfo, host: &Host) -> Checks {
    Checks {
        format: match info.kind {
            AppImageKind::Type2 => check(Level::Ok, gettext("Valid Type 2 AppImage")),
            AppImageKind::Type1 => check(
                Level::Warn,
                gettext("Type 1 AppImage, an old format. It needs FUSE 2 to run."),
            ),
        },
        system: system(info, host),
        signature: if info.signature.signed {
            check(
                Level::Info,
                gettext("Has an embedded signature. Oxilift doesn’t verify it."),
            )
        } else {
            check(Level::Warn, gettext("No embedded GPG signature"))
        },
    }
}

fn system(info: &AppImageInfo, host: &Host) -> Check {
    if info.arch != host.arch {
        return check(
            Level::Error,
            fill(
                "This file is for {}. Choose the {} build for this computer.",
                &[&info.arch.to_string(), &host.arch.to_string()],
            ),
        );
    }
    let glibc = |(major, minor): (u32, u32)| format!("glibc {major}.{minor}");
    if !host.glibc_ok(info.glibc_required) {
        let need = info.glibc_required.map(glibc).unwrap_or_default();
        let have = host.glibc.map(glibc).unwrap_or_default();
        return check(
            Level::Warn,
            fill(
                "Needs {}; this system has {}. It may not start.",
                &[&need, &have],
            ),
        );
    }
    let mut parts = vec![host.arch.to_string()];
    parts.extend(host.glibc.map(glibc));
    check(
        Level::Ok,
        fill("Matches this system: {}", &[&parts.join(", ")]),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxilift_core::appimage::{Arch, Signature};
    use std::path::PathBuf;

    fn info(arch: Arch, glibc: Option<(u32, u32)>, signed: bool) -> AppImageInfo {
        AppImageInfo {
            path: PathBuf::from("/tmp/a.AppImage"),
            kind: AppImageKind::Type2,
            arch,
            size: 1,
            sha256: "ab".repeat(32),
            compression: Some("zstd".into()),
            app_id: "a".into(),
            declared_id: None,
            name: "A".into(),
            version: None,
            summary: None,
            categories: vec![],
            mime_types: vec![],
            desktop_entry: None,
            icon: None,
            update_info: None,
            github_repo_hint: None,
            signature: Signature {
                signed,
                has_key: false,
            },
            glibc_required: glibc,
            self_updating: false,
        }
    }

    #[test]
    fn arch_mismatch_blocks_and_glibc_only_warns() {
        let host = Host {
            arch: Arch::X86_64,
            glibc: Some((2, 36)),
        };
        let ok = checks(&info(Arch::X86_64, Some((2, 31)), true), &host);
        assert!(ok.blocker().is_none());
        assert_eq!(ok.system.level, Level::Ok);
        assert!(ok.system.text.contains("glibc 2.36"));
        assert_eq!(ok.signature.level, Level::Info);

        let arm = checks(&info(Arch::Aarch64, None, false), &host);
        assert!(arm.blocker().is_some());
        assert!(arm.system.text.contains("x86_64"));
        assert_eq!(arm.signature.level, Level::Warn);

        let old_host = checks(&info(Arch::X86_64, Some((2, 38)), false), &host);
        assert!(old_host.blocker().is_none());
        assert_eq!(old_host.system.level, Level::Warn);
        assert!(old_host.system.text.contains("glibc 2.38"));
    }
}
