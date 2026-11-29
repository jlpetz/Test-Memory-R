//! A real run publishes at most two messages. All playback, process creation and waits belong to notification threads.
mod command;
mod sound;

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::{Duration, Instant};

pub use sound::{play_notification_chime, preview_notification_sound};

use crate::frontend::{RunOutcome, RunStatus};
use crate::notification_settings::{NotificationSettings, SoundChoice};

const ACTION_LIMIT: Duration = Duration::from_secs(60);
pub(crate) const DRAIN_LIMIT: Duration = Duration::from_secs(65);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum EventKind {
    FirstError,
    End(RunStatus, Option<RunOutcome>),
}

impl EventKind {
    fn name(self) -> &'static str {
        match self {
            Self::FirstError => "first_error",
            Self::End(..) => "end",
        }
    }
}

#[derive(Debug)]
pub(crate) struct NotificationEvent {
    pub kind: EventKind,
    pub errors: u64,
    pub runtime: Duration,
    pub log: Option<Arc<crate::logfile::OpenLog>>,
    pub results: Option<PathBuf>,
}

#[derive(Clone)]
pub(crate) struct NotificationPublisher(Sender<NotificationEvent>);

impl NotificationPublisher {
    pub(crate) fn publish(&self, event: NotificationEvent) {
        // The latch and finalizer bound the unbounded channel to one first_error and one end. The sender never waits for capacity.
        let _ = self.0.send(event);
    }

    #[cfg(test)]
    pub(crate) fn channel() -> (Self, Receiver<NotificationEvent>) {
        let (sender, receiver) = mpsc::channel();
        (Self(sender), receiver)
    }
}

pub(crate) struct NotificationWorker {
    publisher: NotificationPublisher,
    done: Receiver<()>,
}

impl NotificationWorker {
    pub(crate) fn start(settings: NotificationSettings) -> Option<Self> {
        if settings == NotificationSettings::default() {
            return None;
        }
        let (sender, events) = mpsc::channel();
        let (finished, done) = mpsc::channel();
        match thread::Builder::new().name("tmr-notifications".into()).spawn(move || {
            dispatch(events, settings);
            drop(finished);
        }) {
            Ok(_) => Some(Self { publisher: NotificationPublisher(sender), done }),
            Err(e) => {
                log::warn!("Couldn't start run notifications: {e}");
                None
            }
        }
    }

    pub(crate) fn publisher(&self) -> NotificationPublisher {
        self.publisher.clone()
    }

    pub(crate) fn is_finished(&self) -> bool {
        matches!(self.done.try_recv(), Err(mpsc::TryRecvError::Disconnected))
    }

    pub(crate) fn drain_until(self, deadline: Instant) {
        drop(self.publisher);
        if self.done.recv_timeout(deadline.saturating_duration_since(Instant::now())) == Err(mpsc::RecvTimeoutError::Timeout) {
            log::warn!("Run notifications reached the process shutdown deadline");
        }
    }
}

fn dispatch(events: Receiver<NotificationEvent>, settings: NotificationSettings) {
    thread::scope(|scope| {
        let (sounds, queue) = mpsc::channel::<(EventKind, SoundChoice, Option<Arc<crate::logfile::OpenLog>>)>();
        if settings.first_error.sound != SoundChoice::Off || settings.end.sound != SoundChoice::Off {
            let player = thread::Builder::new().name("tmr-notification-audio".into()).spawn_scoped(scope, move || {
                for (kind, choice, log) in queue {
                    let status = match kind {
                        EventKind::FirstError => None,
                        EventKind::End(status, _) => Some(status),
                    };
                    if let Err(e) = preview_notification_sound(choice, status) {
                        crate::logfile::notification(
                            log.as_deref(),
                            log::Level::Warn,
                            format_args!("Couldn't play {} notification: {e}", kind.name()),
                        );
                    }
                }
            });
            if let Err(e) = player {
                log::warn!("Couldn't start notification audio: {e}");
            }
        }
        for event in events {
            let kind = event.kind;
            let prefs = match kind {
                EventKind::FirstError => &settings.first_error,
                EventKind::End(..) => &settings.end,
            };
            if prefs.sound != SoundChoice::Off {
                let _ = sounds.send((kind, prefs.sound.clone(), event.log.clone()));
            }
            if let Some(target) = &prefs.command {
                let origin = event.log.clone();
                let task =
                    thread::Builder::new().name(format!("tmr-notification-{}", kind.name())).spawn_scoped(
                        scope,
                        move || match command::run(target, &event) {
                            Ok(status) => crate::logfile::notification(
                                event.log.as_deref(),
                                if status.success() { log::Level::Info } else { log::Level::Warn },
                                format_args!("{} notification command exited with {status}", kind.name()),
                            ),
                            Err(e) => crate::logfile::notification(
                                event.log.as_deref(),
                                log::Level::Warn,
                                format_args!("{} notification command '{}': {e}", kind.name(), target.display()),
                            ),
                        },
                    );
                if let Err(e) = task {
                    crate::logfile::notification(
                        origin.as_deref(),
                        log::Level::Warn,
                        format_args!("Couldn't start {} notification command: {e}", kind.name()),
                    );
                }
            }
            if matches!(kind, EventKind::End(..)) {
                break;
            }
        }
        drop(sounds);
    });
}
