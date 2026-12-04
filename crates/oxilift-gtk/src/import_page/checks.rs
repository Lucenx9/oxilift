//! The "Security & compatibility" checklist, worked out from what the
//! inspection read (nothing here runs the file).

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

fn check(level: Level, text: String) -> Check {
    Check { level, text }
}

/// Checklist rows, most important first.
pub(super) fn checks(info: &AppImageInfo, host: &Host) -> Vec<Check> {
    let mut rows = vec![
        match info.kind {
            AppImageKind::Type2 => check(Level::Ok, gettext("Valid Type 2 AppImage")),
            AppImageKind::Type1 => check(
                Level::Warn,
                gettext("Type 1 AppImage, an old format. It needs FUSE 2 to run."),
            ),
        },
        system(info, host),
        check(
            Level::Info,
            fill(
                "SHA-256 {}… Compare it with the one the publisher lists.",
                &[info.sha256.get(..12).unwrap_or(&info.sha256)],
            ),
        ),
        if info.signature.signed {
            check(
                Level::Info,
                gettext("Has an embedded signature. Oxilift doesn’t verify it."),
            )
        } else {
            check(
                Level::Warn,
                gettext("Not signed. The publisher doesn’t embed a GPG signature."),
            )
        },
    ];
    if info.self_updating {
        rows.push(check(
            Level::Info,
            gettext("Updates itself. Oxilift won’t check it for updates."),
        ));
    }
    rows.push(check(
        Level::Info,
        gettext("AppImages aren’t sandboxed: it can read your home folder and use the network."),
    ));
    rows
}

fn system(info: &AppImageInfo, host: &Host) -> Check {
    if info.arch != host.arch {
        return check(
            Level::Error,
            fill(
                "Built for {}; this computer is {}. It can’t run here.",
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

/// Whether the checklist allows installing.
pub(super) fn blocking(checks: &[Check]) -> bool {
    checks.iter().any(|c| c.level == Level::Error)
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
            name: "A".into(),
            version: None,
            summary: None,
            categories: vec![],
            mime_types: vec![],
            desktop_entry: None,
            icon: None,
            update_info: None,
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
        assert!(!blocking(&ok));
        assert_eq!(ok[1].level, Level::Ok);
        assert!(ok[1].text.contains("glibc 2.36"));
        assert_eq!(ok[3].level, Level::Info);

        let arm = checks(&info(Arch::Aarch64, None, false), &host);
        assert!(blocking(&arm));
        assert_eq!(arm[3].level, Level::Warn);

        let old_host = checks(&info(Arch::X86_64, Some((2, 38)), false), &host);
        assert!(!blocking(&old_host));
        assert_eq!(old_host[1].level, Level::Warn);
        assert!(old_host[1].text.contains("glibc 2.38"));
    }
}
