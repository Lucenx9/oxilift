//! Background updates for native installations created by setup.sh.

pub mod manual;

use std::path::PathBuf;
use std::process::Command;
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};

use anyhow::{ensure, Result};
use gtk::{gio, glib, prelude::*};
use oxilift_core::config::Updates;
use oxilift_core::updates::Client;

use crate::backend::{blocking, runtime, Backend};
use crate::i18n::n_;

pub const RESTART_ACTION: &str = "restart-for-update";
const TEMPORARY_FAILURE: i32 = 75;
const RETRY_SECONDS: u64 = 15 * 60;

enum Check {
    UpToDate,
    Retry,
    Failed,
    Ready(String),
}

#[derive(Clone)]
struct Installation {
    prefix: PathBuf,
    store: PathBuf,
    helper: PathBuf,
}

pub(crate) fn stable_launcher() -> Option<PathBuf> {
    Some(Installation::detect()?.prefix.join("bin/oxilift"))
}

impl Installation {
    fn detect() -> Option<Self> {
        let executable = std::env::current_exe().ok()?;
        let release = executable.parent()?.parent()?;
        let store = release.parent()?.parent()?;
        let prefix = store.parent()?.parent()?;
        let helper = release.join("libexec/oxilift/setup.sh");
        let expected = prefix
            .join("lib/oxilift/releases")
            .join(env!("CARGO_PKG_VERSION"))
            .join("bin/oxilift");
        if executable != expected || !helper.is_file() {
            return None;
        }
        let active = store.join("current").canonicalize().ok()?;
        let launcher = prefix.join("bin/oxilift").canonicalize().ok()?;
        (active.starts_with(store.join("releases")) && launcher == active.join("bin/oxilift")).then(
            || Self {
                prefix: prefix.to_owned(),
                store: store.to_owned(),
                helper,
            },
        )
    }

    fn pending_version(&self) -> Option<String> {
        let current = self.store.join("current").read_link().ok()?;
        let version = current.strip_prefix("releases").ok()?.to_str()?;
        (current.components().count() == 2
            && version != env!("CARGO_PKG_VERSION")
            && self.prefix.join("bin/oxilift").is_file())
        .then(|| version.to_owned())
    }

    fn recently_checked(&self, interval: u64) -> bool {
        self.store
            .join(".last-check")
            .metadata()
            .and_then(|metadata| metadata.modified())
            .ok()
            .and_then(|date| date.elapsed().ok())
            .is_some_and(|elapsed| elapsed.as_secs() < interval)
    }

    fn run(&self, requested: bool) -> Result<Check> {
        let output = Command::new(&self.helper)
            .arg(if requested {
                "--update-now"
            } else {
                "--update"
            })
            .arg(&self.prefix)
            .output()?;
        if output.status.code() == Some(TEMPORARY_FAILURE) {
            return Ok(Check::Retry);
        }
        ensure!(
            output.status.success(),
            "{}: {}",
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        );
        let version = String::from_utf8(output.stdout)?;
        let version = version.trim();
        if version.is_empty() {
            Ok(self.pending_version().map_or(Check::UpToDate, Check::Ready))
        } else {
            Ok(Check::Ready(version.to_owned()))
        }
    }

    async fn check(self, requested: bool) -> Check {
        match blocking(move || self.run(requested))
            .await
            .and_then(|result| result)
        {
            Ok(result) => result,
            Err(error) => {
                tracing::warn!(%error, "Oxilift update check failed");
                Check::Failed
            }
        }
    }
}

pub fn schedule(
    app: &adw::Application,
    backend: &Rc<Backend>,
    ready: impl FnOnce(PathBuf, String) + 'static,
) {
    let Some(installation) = Installation::detect() else {
        return;
    };
    let launcher = installation.prefix.join("bin/oxilift");
    let mut requests = manual::Requests::register(app);
    let weak = Rc::downgrade(backend);
    glib::spawn_future_local(async move {
        let Some(version) = wait_for_update(installation, weak, &mut requests).await else {
            return;
        };
        tracing::info!(%version, "Oxilift update ready for next launch");
        ready(launcher, version);
        requests.status(manual::READY, false);
    });
}

pub fn load_notes(action: gio::SimpleAction, version: String, backend: &Rc<Backend>) {
    action.set_state(&(version.as_str(), "").to_variant());
    let backend = Rc::downgrade(backend);
    glib::spawn_future_local(async move {
        let network = gio::NetworkMonitor::default();
        while let Some(backend) = backend.upgrade() {
            let skip_metered = backend.config.borrow().updates.skip_metered;
            drop(backend);
            if !network_allowed(&network, skip_metered) {
                glib::timeout_future_seconds(60).await;
                continue;
            }

            // The release is public. A saved token can expire independently of the update.
            let tag = format!("v{version}");
            let fetch = runtime().spawn(async move {
                Client::new(None)?
                    .release_notes("Lucenx9", "oxilift", tag)
                    .await
            });
            let Ok(Ok(notes)) = fetch.await else {
                glib::timeout_future(Duration::from_secs(RETRY_SECONDS)).await;
                continue;
            };
            let preview = notes.as_deref().map(notes_preview).unwrap_or_default();
            action.set_state(&(version, preview).to_variant());
            return;
        }
    });
}

fn notes_preview(body: &str) -> String {
    let end = body
        .char_indices()
        .nth(8_000)
        .map_or(body.len(), |(offset, _)| offset);
    let mut in_comment = false;
    body[..end]
        .lines()
        .map(str::trim)
        .filter_map(|line| release_comment_tail(line, &mut in_comment))
        .filter(|line| !line.starts_with("**Full Changelog**:"))
        .filter(|line| {
            !line.starts_with('<') || line.starts_with("<https://") || line.starts_with("<http://")
        })
        .map(preview_line)
        .collect::<Vec<_>>()
        .join("\n")
        .trim()
        .to_owned()
}

// Release metadata uses standalone HTML comments. A PR title can quote
// the same delimiter as literal text in the middle of a bullet.
fn release_comment_tail<'a>(mut line: &'a str, in_comment: &mut bool) -> Option<&'a str> {
    loop {
        let comment = if *in_comment {
            line
        } else if let Some(comment) = line.strip_prefix("<!--") {
            comment
        } else {
            return Some(line);
        };
        let Some((_, tail)) = comment.split_once("-->") else {
            *in_comment = true;
            return None;
        };
        *in_comment = false;
        line = tail.trim_start();
        if line.is_empty() {
            return None;
        }
    }
}

fn preview_line(line: &str) -> String {
    let line = line
        .split_once(char::is_whitespace)
        .filter(|(marker, _)| marker.len() <= 6 && marker.bytes().all(|c| c == b'#'))
        .map_or(line, |(_, title)| title.trim_start());
    let line = line.replace("**", "");
    let line = compact_pr_reference(line);
    match line.strip_prefix("* ").or_else(|| line.strip_prefix("- ")) {
        Some(item) => format!("• {item}"),
        None => line,
    }
}

fn compact_pr_reference(line: String) -> String {
    let Some((text, number)) = line.rsplit_once(" in https://github.com/Lucenx9/oxilift/pull/")
    else {
        return line;
    };
    if !number.is_empty() && number.bytes().all(|c| c.is_ascii_digit()) {
        format!("{text} in #{number}")
    } else {
        line
    }
}

async fn wait_for_update(
    installation: Installation,
    backend: Weak<Backend>,
    requests: &mut manual::Requests,
) -> Option<String> {
    let mut last_attempt = None;
    let network = gio::NetworkMonitor::default();
    let mut delay = 5;
    loop {
        let requested = requests.wait(delay).await;
        delay = 60;
        let settings = backend.upgrade()?.config.borrow().updates.clone();
        if let Some(version) = installation.pending_version() {
            return Some(version);
        }
        if requested && !network_allowed(&network, settings.skip_metered) {
            requests.status(
                n_("Check your connection or metered network setting."),
                true,
            );
            continue;
        }
        if !requested && !is_due(&settings, &network, last_attempt, &installation) {
            continue;
        }
        requests.status(n_("Checking for updates…"), false);
        let result = installation.clone().check(requested).await;
        last_attempt = Some((Instant::now(), !matches!(result, Check::UpToDate)));
        let message = match result {
            Check::Ready(version) => return Some(version),
            Check::UpToDate => n_("Oxilift is up to date."),
            Check::Retry => n_("Another check is in progress. Try again shortly."),
            Check::Failed => n_("Couldn’t check for Oxilift updates. Try again."),
        };
        requests.status(message, true);
    }
}

fn is_due(
    settings: &Updates,
    network: &gio::NetworkMonitor,
    last: Option<(Instant, bool)>,
    installation: &Installation,
) -> bool {
    settings.auto_update_oxilift
        && network_allowed(network, settings.skip_metered)
        && settings.check.seconds().is_some_and(|seconds| {
            !installation.recently_checked(seconds)
                && last.is_none_or(|(last, retry)| {
                    let interval = if retry { RETRY_SECONDS } else { seconds };
                    last.elapsed().as_secs() >= interval
                })
        })
}

fn network_allowed(network: &gio::NetworkMonitor, skip_metered: bool) -> bool {
    network.is_network_available() && !(skip_metered && network.is_network_metered())
}

#[cfg(test)]
mod tests {
    use std::fs::{File, FileTimes};
    use std::time::SystemTime;

    use super::*;

    #[test]
    fn a_silent_check_detects_a_release_switched_by_another_installer() {
        let directory = tempfile::tempdir().unwrap();
        let prefix = directory.path();
        let installation = Installation {
            prefix: prefix.to_owned(),
            store: prefix.join("lib/oxilift"),
            helper: PathBuf::from("/bin/true"),
        };
        let current = installation.store.join("current");
        let running = PathBuf::from("releases").join(env!("CARGO_PKG_VERSION"));
        let updated = PathBuf::from("releases/1.2.3");
        for release in [&running, &updated] {
            let bin = installation.store.join(release).join("bin");
            std::fs::create_dir_all(&bin).unwrap();
            File::create(bin.join("oxilift")).unwrap();
        }
        std::fs::create_dir(prefix.join("bin")).unwrap();
        std::os::unix::fs::symlink(current.join("bin/oxilift"), prefix.join("bin/oxilift"))
            .unwrap();
        std::os::unix::fs::symlink(running, &current).unwrap();
        assert!(matches!(installation.run(true).unwrap(), Check::UpToDate));

        let staged = installation.store.join("next");
        std::os::unix::fs::symlink(updated, &staged).unwrap();
        std::fs::rename(staged, current).unwrap();
        assert!(matches!(installation.run(true).unwrap(), Check::Ready(v) if v == "1.2.3"));
    }

    #[test]
    fn check_history_survives_launches_and_respects_the_interval() {
        let directory = tempfile::tempdir().unwrap();
        let store = directory.path().to_owned();
        let stamp = File::create(store.join(".last-check")).unwrap();
        stamp
            .set_times(FileTimes::new().set_modified(SystemTime::now() - Duration::from_secs(7200)))
            .unwrap();
        let installed = Installation {
            prefix: store.clone(),
            store,
            helper: PathBuf::new(),
        };
        assert!(!installed.recently_checked(3600));
        assert!(installed.recently_checked(86_400));
        assert!(installed.recently_checked(7 * 86_400));
    }

    #[test]
    fn notes_preview_keeps_references_and_hides_release_comments() {
        let body = "<!-- Generated --> <!--\nRelease checklist\n-->\n#42 fixed\n<https://example.test>\n* Support the literal `<!--` marker";
        assert_eq!(
            notes_preview(body),
            "#42 fixed\n<https://example.test>\n• Support the literal `<!--` marker"
        );
    }

    #[test]
    fn notes_preview_shortens_generated_pull_request_references() {
        let body = "* Faster imports by @dev in https://github.com/Lucenx9/oxilift/pull/42";
        assert_eq!(notes_preview(body), "• Faster imports by @dev in #42");
        let external = "See https://github.com/example/project/pull/42";
        assert_eq!(notes_preview(external), external);
    }

    #[test]
    fn notes_preview_uses_plain_text_and_bullets() {
        let notes = "<!-- comment -->\n\n## Changes\n\n* **Faster** imports\n- Keep <names>\n\n**Full Changelog**: https://example.test/compare";
        assert_eq!(
            notes_preview(notes),
            "Changes\n\n• Faster imports\n• Keep <names>"
        );
        assert!(notes_preview(
            "<!-- comment -->\n\n\n**Full Changelog**: https://example.test/compare"
        )
        .is_empty());
    }
}
