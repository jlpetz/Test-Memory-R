//! Application and run events. All playback, process creation and waits belong to notification threads.
mod command;
mod sound;

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

pub(crate) use command::system_directory;
pub use sound::{play_notification_chime, preview_notification_sound};

use crate::frontend::{RunOutcome, RunStatus};
use crate::notification_settings::{NotificationSettings, SoundChoice};
use crate::run_notifications::RunPower;

const ACTION_LIMIT: Duration = Duration::from_secs(60);
pub(crate) const DRAIN_LIMIT: Duration = Duration::from_secs(65);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum EventKind {
    AppStart,
    TestStart,
    FirstError,
    End(RunStatus, Option<RunOutcome>),
}

impl EventKind {
    fn report(self, log: Option<&crate::logfile::OpenLog>, level: log::Level, message: std::fmt::Arguments<'_>) {
        if level <= log::Level::Warn && matches!(self, Self::AppStart | Self::TestStart) {
            crate::run_notifications::remember_message(message.to_string());
        }
        crate::logfile::notification(log, level, message);
    }

    fn name(self) -> &'static str {
        match self {
            Self::AppStart => "app_start",
            Self::TestStart => "test_start",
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

    pub(crate) fn epoch(&self) -> u64 {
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
    pub(crate) fn gate(&self) -> &NotificationGate {
        &self.gate
    }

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

#[derive(Default)]
struct Signal {
    done: Mutex<bool>,
    changed: Condvar,
}

impl Signal {
    fn wait(&self) {
        let guard = self.done.lock().unwrap_or_else(PoisonError::into_inner);
        drop(self.changed.wait_while(guard, |done| !*done).unwrap_or_else(PoisonError::into_inner));
    }

    fn finish(&self) {
        *self.done.lock().unwrap_or_else(PoisonError::into_inner) = true;
        self.changed.notify_all();
    }
}

/// A GUI opened directly into a plan keeps command launch and sound playback in event order, while commands can still overlap.
#[derive(Default)]
pub(crate) struct AppDelivery {
    launched: Signal,
    audio: Signal,
    finished: Signal,
}

impl NotificationWorker {
    pub(crate) fn start(
        settings: NotificationSettings, gate: NotificationGate, preceding_app: Option<Arc<AppDelivery>>, app: Option<Arc<AppDelivery>>,
        power: Option<Arc<RunPower>>,
    ) -> Option<(Self, NotificationPublisher)> {
        let (publisher, events) = NotificationPublisher::channel(gate.clone());
        let (finished, done) = mpsc::channel();
        match thread::Builder::new().name("tmr-notifications".into()).spawn(move || {
            dispatch(events, settings, &gate, preceding_app.as_deref(), app.as_deref());
            if let Some(app) = app {
                app.finished.finish();
            }
            if let Some(power) = power {
                if power.pending().is_some()
                    && let Some(previous) = preceding_app
                {
                    previous.finished.wait();
                }
                power.dispatch();
            }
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

fn dispatch(
    events: Receiver<Delivery>, settings: NotificationSettings, gate: &NotificationGate, preceding_app: Option<&AppDelivery>,
    app: Option<&AppDelivery>,
) {
    thread::scope(|scope| {
        let (sounds, queue) = mpsc::channel::<(EventKind, SoundChoice, Option<Arc<crate::logfile::OpenLog>>, u64)>();
        if settings.has_sounds() {
            let player = thread::Builder::new().name("tmr-notification-audio".into()).spawn_scoped(scope, move || {
                if let Some(previous) = preceding_app {
                    previous.audio.wait();
                }
                for (kind, choice, log, epoch) in queue {
                    let status = match kind {
                        EventKind::AppStart | EventKind::TestStart => Some(RunStatus::Passed),
                        EventKind::FirstError => None,
                        EventKind::End(status, _) => Some(status),
                    };
                    if let Err(e) = sound::play(choice, status, &|| gate.epoch() == epoch) {
                        kind.report(log.as_deref(), log::Level::Warn, format_args!("Couldn't play {} notification: {e}", kind.name()));
                    }
                }
                if let Some(app) = app {
                    app.audio.finish();
                }
            });
            if let Err(e) = player {
                log::warn!("Couldn't start notification audio: {e}");
                if let Some(app) = app {
                    app.audio.finish();
                }
            }
        } else if let Some(app) = app {
            app.audio.finish();
        }
        if let Some(previous) = preceding_app {
            previous.launched.wait();
        }
        for Delivery { event, epoch } in events {
            if gate.epoch() != epoch {
                continue;
            }
            let kind = event.kind;
            let (sound, command) = match kind {
                EventKind::AppStart => (&settings.app_start.sound, &settings.app_start.command),
                EventKind::TestStart => (&settings.test_start.sound, &settings.test_start.command),
                EventKind::FirstError => (&settings.first_error.sound, &settings.first_error.command),
                EventKind::End(status, _) => (settings.end_sound(status), &settings.end.command),
            };
            if *sound != SoundChoice::Off {
                let _ = sounds.send((kind, sound.clone(), event.log.clone(), epoch));
            }
            if let Some(target) = command {
                let origin = event.log.clone();
                let (launch, launched) = mpsc::channel();
                let task =
                    thread::Builder::new().name(format!("tmr-notification-{}", kind.name())).spawn_scoped(
                        scope,
                        move || match command::run(target, &event, &|| gate.epoch() == epoch, launch) {
                            Ok(None) => (),
                            Ok(Some(status)) => kind.report(
                                event.log.as_deref(),
                                if status.success() { log::Level::Info } else { log::Level::Warn },
                                format_args!("{} notification command exited with {status}", kind.name()),
                            ),
                            Err(e) => kind.report(
                                event.log.as_deref(),
                                log::Level::Warn,
                                format_args!("{} notification command '{}': {e}", kind.name(), target.display()),
                            ),
                        },
                    );
                if let Err(e) = task {
                    kind.report(
                        origin.as_deref(),
                        log::Level::Warn,
                        format_args!("Couldn't start {} notification command: {e}", kind.name()),
                    );
                } else {
                    // Process creation is ordered; each job's supervision continues independently until its original deadline.
                    let _ = launched.recv();
                }
            }
            if matches!(kind, EventKind::End(..)) {
                break;
            }
        }
        drop(sounds);
        if let Some(app) = app {
            app.launched.finish();
        }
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
