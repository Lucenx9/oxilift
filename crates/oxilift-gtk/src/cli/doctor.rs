use std::io::{self, Write};

use oxilift_core::diagnostics::{self, ImageStatus};
use oxilift_core::paths::Paths;

use crate::i18n::gettext;

pub(super) fn run() -> anyhow::Result<()> {
    let report = diagnostics::inspect(&Paths::from_env());
    let mut output = io::stdout().lock();
    let glibc = report.host.glibc.map_or_else(
        || gettext("glibc unknown"),
        |(major, minor)| format!("glibc {major}.{minor}"),
    );
    writeln!(
        output,
        "{}: {} · {glibc}",
        gettext("Architecture"),
        report.host.arch
    )?;
    writeln!(output, "/dev/fuse: {}", availability(report.fuse_device))?;
    writeln!(
        output,
        "{}: {}",
        gettext("DwarFS readers"),
        availability(report.dwarfs_readers)
    )?;
    if report.config_readable {
        writeln!(output, "{}", gettext("Configuration: readable"))?;
    } else {
        writeln!(output, "{}", gettext("Configuration: unreadable"))?;
    }
    let Some(apps) = report.apps else {
        writeln!(output, "{}", gettext("Library: unreadable"))?;
        anyhow::bail!("{}", gettext("Diagnostics found problems."));
    };
    writeln!(output, "{}: {}", gettext("Library"), apps.len())?;
    let mut problems = !report.config_readable;
    for app in apps {
        let issue = match app.image {
            ImageStatus::Missing => gettext("File missing"),
            ImageStatus::NotExecutable => gettext("AppImage is not executable."),
            ImageStatus::Ready if !app.launcher_ok => {
                gettext("The launcher link is missing or incorrect.")
            }
            ImageStatus::Ready => continue,
        };
        writeln!(output, "{}\t{issue}", app.id.escape_debug())?;
        problems = true;
    }
    if problems {
        anyhow::bail!("{}", gettext("Diagnostics found problems."));
    }
    Ok(())
}

fn availability(available: bool) -> String {
    if available {
        gettext("Available")
    } else {
        gettext("File missing")
    }
}
