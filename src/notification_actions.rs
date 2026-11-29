//! A real run publishes at most two messages. All playback, process creation and waits belong to notification threads.
mod command;
mod sound;

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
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

/// The GUI's in-memory master switch. Share it with each run so a mute also reaches earlier runs' pending actions.
#[derive(Clone, Debug, Default)]
pub struct NotificationGate(Arc<AtomicU64>);

impl NotificationGate {
    pub fn new(enabled: bool) -> Self {
        Self(Arc::new(AtomicU64::new(u64::from(enabled))))
    }

    pub fn enabled(&self) -> bool {
        self.epoch() & 1 != 0
    }

    pub fn set_enabled(&self, enabled: bool) {
        // Every transition changes the epoch, including a quick off/on while a sound or command is still queued.
        let _ =
            self.0.try_update(Ordering::Relaxed, Ordering::Relaxed, |epoch| (enabled != (epoch & 1 != 0)).then(|| epoch.wrapping_add(1)));
    }

    fn epoch(&self) -> u64 {
        self.0.load(Ordering::Relaxed)
    }
}

pub(crate) struct Delivery {
    pub(crate) event: NotificationEvent,
    epoch: u64,
}

#[derive(Clone)]
pub(crate) struct NotificationPublisher {
    sender: Sender<Delivery>,
    gate: NotificationGate,
}

impl NotificationPublisher {
    pub(crate) fn publish(&self, event: NotificationEvent) {
        // The latch observes the first error even while muted. Only events observed while enabled enter the delivery queue.
        let epoch = self.gate.epoch();
        if epoch & 1 != 0 {
            let _ = self.sender.send(Delivery { event, epoch });
        }
    }

    pub(crate) fn channel(gate: NotificationGate) -> (Self, Receiver<Delivery>) {
        let (sender, receiver) = mpsc::channel();
        (Self { sender, gate }, receiver)
    }
}

pub(crate) struct NotificationWorker {
    done: Receiver<()>,
}

impl NotificationWorker {
    pub(crate) fn start(settings: NotificationSettings, gate: NotificationGate) -> Option<(Self, NotificationPublisher)> {
        let (publisher, events) = NotificationPublisher::channel(gate.clone());
        let (finished, done) = mpsc::channel();
        match thread::Builder::new().name("tmr-notifications".into()).spawn(move || {
            dispatch(events, settings, &gate);
            drop(finished);
        }) {
            Ok(_) => Some((Self { done }, publisher)),
            Err(e) => {
                log::warn!("Couldn't start run notifications: {e}");
                None
            }
        }
    }

    pub(crate) fn is_finished(&self) -> bool {
        matches!(self.done.try_recv(), Err(mpsc::TryRecvError::Disconnected))
    }

    pub(crate) fn drain_until(self, deadline: Instant) {
        if self.done.recv_timeout(deadline.saturating_duration_since(Instant::now())) == Err(mpsc::RecvTimeoutError::Timeout) {
            log::warn!("Run notifications reached the process shutdown deadline");
        }
    }
}

fn dispatch(events: Receiver<Delivery>, settings: NotificationSettings, gate: &NotificationGate) {
    thread::scope(|scope| {
        let (sounds, queue) = mpsc::channel::<(EventKind, SoundChoice, Option<Arc<crate::logfile::OpenLog>>, u64)>();
        if settings.has_sounds() {
            let player = thread::Builder::new().name("tmr-notification-audio".into()).spawn_scoped(scope, move || {
                for (kind, choice, log, epoch) in queue {
                    let status = match kind {
                        EventKind::FirstError => None,
                        EventKind::End(status, _) => Some(status),
                    };
                    if let Err(e) = sound::play(choice, status, &|| gate.epoch() == epoch) {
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
        for Delivery { event, epoch } in events {
            if gate.epoch() != epoch {
                continue;
            }
            let kind = event.kind;
            let (sound, command) = match kind {
                EventKind::FirstError => (&settings.first_error.sound, &settings.first_error.command),
                EventKind::End(status, _) => (settings.end_sound(status), &settings.end.command),
            };
            if *sound != SoundChoice::Off {
                let _ = sounds.send((kind, sound.clone(), event.log.clone(), epoch));
            }
            if let Some(target) = command {
                let origin = event.log.clone();
                let task =
                    thread::Builder::new().name(format!("tmr-notification-{}", kind.name())).spawn_scoped(
                        scope,
                        move || match command::run(target, &event, &|| gate.epoch() == epoch) {
                            Ok(None) => (),
                            Ok(Some(status)) => crate::logfile::notification(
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn muting_invalidates_pending_actions_even_after_unmute_and_new_runs_are_independent() {
        let gate = NotificationGate::new(true);
        let (publisher, events) = NotificationPublisher::channel(gate.clone());
        let event = || NotificationEvent { kind: EventKind::FirstError, errors: 1, runtime: Duration::ZERO, log: None, results: None };
        publisher.publish(event());
        let queued = events.recv().unwrap();
        gate.set_enabled(true);
        assert_eq!(queued.epoch, gate.epoch());
        gate.set_enabled(false);
        publisher.publish(event());
        assert!(events.try_recv().is_err());
        let next_run = NotificationGate::new(false);
        next_run.set_enabled(true);
        assert!(!gate.enabled());
        gate.set_enabled(true);
        assert_ne!(queued.epoch, gate.epoch());
        publisher.publish(event());
        assert_eq!(events.recv().unwrap().epoch, gate.epoch());
    }
}
