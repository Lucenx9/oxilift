use std::io::{self, Write};

use gtk::{gio, prelude::NetworkMonitorExt};
use oxilift_core::updates::{self, BatchStatus, Client, FailureReason};

use crate::i18n::{gettext, plural};

pub(super) fn all() -> anyhow::Result<()> {
    let (library, config) = super::open_writer()?;
    let metered =
        config.updates.skip_metered && gio::NetworkMonitor::default().is_network_metered();
    let updater_config = (&config).into();
    let client = Client::new(config.updates.github_token)?;
    let results = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(updates::update_all(
            library,
            client,
            updater_config,
            metered,
        ));
    let mut incomplete = false;
    let mut output = io::stdout().lock();
    if results.is_empty() {
        writeln!(output, "{}", gettext("No updates found"))?;
    }
    for (id, status) in results {
        writeln!(output, "{}\t{}", id.escape_debug(), status_text(status))?;
        incomplete |= matches!(
            status,
            BatchStatus::MissingImage
                | BatchStatus::NeedsVerification
                | BatchStatus::Metered
                | BatchStatus::Failed(_)
                | BatchStatus::Cancelled
        );
    }
    if incomplete {
        anyhow::bail!("{}", gettext("Some updates could not be completed."));
    }
    Ok(())
}

fn status_text(status: BatchStatus) -> String {
    match status {
        BatchStatus::Installed => gettext("Installed"),
        BatchStatus::Staged => gettext("Update staged. Open Oxilift after the app quits."),
        BatchStatus::UpToDate => gettext("Up to date"),
        BatchStatus::SelfUpdating => gettext("This app updates itself."),
        BatchStatus::UnknownSource => gettext("No supported update source."),
        BatchStatus::MissingImage => gettext("File missing"),
        BatchStatus::NeedsVerification => plural("Release to check", "Releases to check", 1),
        BatchStatus::Metered => gettext("Waiting for an unmetered connection."),
        BatchStatus::Failed(FailureReason::Other) => gettext("Update could not be completed."),
        BatchStatus::Failed(reason) => crate::widgets::update_failure_text(reason),
        BatchStatus::Cancelled => gettext("Cancelled."),
    }
}
