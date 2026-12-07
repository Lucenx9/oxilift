//! Per-app progress, approvals and cancellation while the updater is running.

use std::path::PathBuf;
use std::time::Duration;

use tokio::sync::{mpsc, watch};
use tokio::time::{sleep, Instant};

use crate::config::UpdatePolicy;
use crate::updates::{DownloadProgress, UpdateError, UpdateFailure};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JobState {
    Queued,
    Downloading,
    Paused,
    Verifying,
    AwaitingApproval,
    Staged,
    Installed,
    Failed(UpdateFailure),
    Cancelled,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateEvent {
    State {
        app_id: String,
        state: JobState,
    },
    Progress {
        app_id: String,
        progress: DownloadProgress,
    },
    /// The download is complete and waits (approval, or the app to quit):
    /// whether it was checked against a published checksum.
    Downloaded {
        app_id: String,
        checksum: bool,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Activity {
    Active,
    Paused,
    Cancelled,
    Applying,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Approval {
    Pending,
    Waiting,
    Granted,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct Control {
    pub(super) activity: Activity,
    pub(super) approval: Approval,
}

impl Control {
    pub(super) fn needs_approval(self, policy: UpdatePolicy) -> bool {
        policy != UpdatePolicy::Automatic && self.approval != Approval::Granted
    }

    pub(super) fn wait_for_approval(&mut self) -> bool {
        if self.approval != Approval::Pending {
            return false;
        }
        self.approval = Approval::Waiting;
        true
    }

    pub(super) fn begin_applying(&mut self, policy: UpdatePolicy) -> bool {
        if self.activity != Activity::Active || self.needs_approval(policy) {
            return false;
        }
        self.activity = Activity::Applying;
        true
    }
}

pub(in crate::updates) struct Job {
    pub(super) app_id: String,
    pub(super) events: mpsc::UnboundedSender<UpdateEvent>,
    pub(super) control: watch::Receiver<Control>,
    pub(super) commands: watch::Sender<Control>,
    pub(super) state: JobState,
    pub(super) staged_dir: Option<PathBuf>,
}

impl Job {
    pub fn cancellation_check(&self) -> impl Fn() -> bool + Send + 'static {
        let control = self.control.clone();
        move || control.borrow().activity == Activity::Cancelled
    }

    pub fn emit(&mut self, state: JobState) {
        if self.state != state {
            self.state = state;
            self.send_state();
        }
    }

    pub(super) fn send_state(&self) {
        let _ = self.events.send(UpdateEvent::State {
            app_id: self.app_id.clone(),
            state: self.state.clone(),
        });
    }

    pub(super) fn downloaded(&self, checksum: bool) {
        let _ = self.events.send(UpdateEvent::Downloaded {
            app_id: self.app_id.clone(),
            checksum,
        });
    }

    pub fn progress(&self, progress: DownloadProgress) {
        let _ = self.events.send(UpdateEvent::Progress {
            app_id: self.app_id.clone(),
            progress,
        });
    }

    pub async fn ready(&mut self, phase: JobState) -> Result<(), UpdateError> {
        loop {
            let control = self.control.borrow_and_update().activity;
            match control {
                Activity::Cancelled => return Err(UpdateError::Cancelled),
                Activity::Paused => {
                    self.emit(JobState::Paused);
                    self.control
                        .changed()
                        .await
                        .map_err(|_| UpdateError::Cancelled)?;
                }
                _ => {
                    self.emit(phase);
                    return Ok(());
                }
            }
        }
    }

    pub async fn during<T>(
        &mut self,
        phase: JobState,
        work: impl std::future::Future<Output = T>,
    ) -> Result<T, UpdateError> {
        self.run(phase, work, None).await
    }

    pub async fn read<T>(
        &mut self,
        work: impl std::future::Future<Output = Result<T, reqwest::Error>>,
        timeout: Duration,
    ) -> Result<T, UpdateError> {
        Ok(self
            .run(JobState::Downloading, work, Some(timeout))
            .await??)
    }

    async fn run<T>(
        &mut self,
        phase: JobState,
        work: impl std::future::Future<Output = T>,
        mut remaining: Option<Duration>,
    ) -> Result<T, UpdateError> {
        tokio::pin!(work);
        loop {
            // `ready` waits out an explicit pause before starting the timer.
            self.ready(phase.clone()).await?;
            let started = Instant::now();
            tokio::select! {
                biased;
                changed = self.control.changed() => {
                    changed.map_err(|_| UpdateError::Cancelled)?;
                    remaining = remaining.map(|time| time.saturating_sub(started.elapsed()));
                }
                result = &mut work => return Ok(result),
                _ = sleep(remaining.unwrap_or_default()), if remaining.is_some() => {
                    return Err(UpdateError::DownloadReadTimeout);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::sync::oneshot;

    #[tokio::test(start_paused = true)]
    async fn pending_read_resumes_after_a_pause_longer_than_its_timeout() {
        let (commands, control) = watch::channel(Control {
            activity: Activity::Active,
            approval: Approval::Pending,
        });
        let (events, mut updates) = mpsc::unbounded_channel();
        let mut job = Job {
            app_id: "example".into(),
            events,
            control,
            commands: commands.clone(),
            state: JobState::Downloading,
            staged_dir: None,
        };
        let (started, reading) = oneshot::channel();
        let (send, receive) = oneshot::channel();
        let timeout = Duration::from_millis(300);
        let mut read = tokio::spawn(async move {
            job.read(
                async {
                    started.send(()).unwrap();
                    Ok(receive.await.unwrap())
                },
                timeout,
            )
            .await
        });
        reading.await.unwrap();
        commands.send_modify(|state| state.activity = Activity::Paused);
        assert!(matches!(
            updates.recv().await,
            Some(UpdateEvent::State {
                state: JobState::Paused,
                ..
            })
        ));

        sleep(timeout * 2).await;
        commands.send_modify(|state| state.activity = Activity::Active);
        assert!(matches!(
            updates.recv().await,
            Some(UpdateEvent::State {
                state: JobState::Downloading,
                ..
            })
        ));
        let pending = tokio::time::timeout(timeout / 4, &mut read).await;
        assert!(
            pending.is_err(),
            "resumed read finished before receiving its payload: {pending:?}"
        );

        send.send(b"remaining bytes").unwrap();
        assert_eq!(read.await.unwrap().unwrap(), b"remaining bytes");
    }
}
