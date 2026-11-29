//! The two notification events of one authorized run. Only the monitor samples live errors. The finalizer uses the engine's final
//! counters and verdict after the last WHEA drain and knows which artifacts this run actually wrote.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use crate::frontend::{ErrorCounts, RunOutcome, RunStatus};
use crate::notification_actions::{DRAIN_LIMIT, EventKind, NotificationEvent, NotificationGate, NotificationPublisher, NotificationWorker};
use crate::notification_settings::{EventSettings, NotificationSettings};

pub(crate) struct FirstError {
    published: AtomicBool,
    publisher: NotificationPublisher,
    log: Option<Arc<crate::logfile::OpenLog>>,
}

impl FirstError {
    pub(crate) fn pending(&self) -> bool {
        !self.published.load(Ordering::Relaxed)
    }

    pub(crate) fn observe(&self, errors: ErrorCounts, runtime: Duration) {
        let errors = errors.total();
        if errors > 0 && !self.published.swap(true, Ordering::Relaxed) {
            self.publisher.publish(NotificationEvent {
                kind: EventKind::FirstError,
                runtime,
                errors,
                log: self.log.clone(),
                results: None,
            });
        }
    }
}

pub(crate) struct RunNotifications {
    pub(crate) first: Option<Arc<FirstError>>,
    publisher: NotificationPublisher,
    started: Instant,
    final_tally: Option<(Option<RunOutcome>, ErrorCounts, Duration)>,
    results: Option<PathBuf>,
}

impl RunNotifications {
    pub(crate) fn for_account(gate: Option<NotificationGate>) -> Option<Self> {
        let settings = NotificationSettings::load()
            .inspect_err(|e| {
                log::warn!("Run notifications are off because the settings could not be read: {e}");
            })
            .ok()?;
        if !settings.has_actions() || gate.is_none() && !settings.enabled {
            return None;
        }
        let gate = gate.unwrap_or_else(|| NotificationGate::new(settings.enabled));
        let first_enabled = settings.first_error != EventSettings::default();
        let (worker, publisher) = NotificationWorker::start(settings, gate)?;
        let mut pending = WORKERS.lock().unwrap_or_else(PoisonError::into_inner);
        pending.retain(|w| !w.is_finished());
        pending.push(worker);
        Some(Self::new(publisher, first_enabled))
    }

    fn new(publisher: NotificationPublisher, first_enabled: bool) -> Self {
        Self {
            first: first_enabled
                .then(|| Arc::new(FirstError { published: AtomicBool::new(false), publisher: publisher.clone(), log: None })),
            publisher,
            started: Instant::now(),
            final_tally: None,
            results: None,
        }
    }

    /// After record=off has discarded any setup log and before the monitor receives its own reference.
    pub(crate) fn capture_log(&mut self) {
        if let Some(first) = self.first.as_mut() {
            Arc::get_mut(first).expect("the monitor has not started").log = crate::logfile::opened();
        }
    }

    pub(crate) fn tally(&mut self, outcome: Option<RunOutcome>, errors: ErrorCounts, runtime: Duration) {
        if let Some(first) = &self.first {
            first.observe(errors, runtime);
        }
        self.final_tally = Some((outcome, errors, runtime));
    }

    pub(crate) fn results_saved(&mut self, path: PathBuf) {
        self.results = Some(path);
    }

    pub(crate) fn finish(self, status: RunStatus) {
        let (outcome, errors, runtime) = self
            .final_tally
            .map_or_else(|| (None, 0, self.started.elapsed()), |(outcome, errors, runtime)| (outcome, errors.total(), runtime));
        self.publisher.publish(NotificationEvent {
            kind: EventKind::End(status, outcome),
            runtime,
            errors,
            log: crate::logfile::opened(),
            results: self.results,
        });
    }
}

// Each run finishes immediately after publishing. A GUI run can start while a previous run's alert or command finishes.
static WORKERS: Mutex<Vec<NotificationWorker>> = Mutex::new(Vec::new());

/// Called once as the process exits, after CLI output or GUI close. All outstanding workers share one deadline.
pub fn drain() {
    let pending = std::mem::take(&mut *WORKERS.lock().unwrap_or_else(PoisonError::into_inner));
    let deadline = Instant::now() + DRAIN_LIMIT;
    for worker in pending {
        worker.drain_until(deadline);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frontend::WheaCounts;

    #[test]
    fn a_muted_first_error_is_consumed_and_end_uses_the_live_setting() {
        for enable_end in [false, true] {
            let gate = NotificationGate::new(false);
            let (publisher, reader) = NotificationPublisher::channel(gate.clone());
            let mut run = RunNotifications::new(publisher, true);
            let errors = ErrorCounts { test: 12, ..Default::default() };
            run.first.as_ref().unwrap().observe(errors, Duration::from_secs(2));
            gate.set_enabled(true);
            run.tally(Some(RunOutcome::Completed), errors, Duration::from_secs(3));
            gate.set_enabled(enable_end);
            run.finish(RunStatus::Failed);
            let events: Vec<_> = reader.into_iter().map(|delivery| delivery.event.kind).collect();
            if enable_end {
                assert_eq!(events, [EventKind::End(RunStatus::Failed, Some(RunOutcome::Completed))]);
            } else {
                assert!(events.is_empty());
            }
        }
    }

    #[test]
    fn a_burst_and_the_final_whea_drain_publish_once_each_run_and_before_end() {
        for late_only in [false, true] {
            let (publisher, reader) = NotificationPublisher::channel(NotificationGate::new(true));
            let mut run = RunNotifications::new(publisher, true);
            let mut errors = ErrorCounts::default();
            let first = run.first.as_ref().unwrap();
            first.observe(errors, Duration::ZERO);
            assert!(first.pending());
            if !late_only {
                errors.seal = 900;
                first.observe(errors, Duration::from_secs(1));
                errors.test = 500;
                first.observe(errors, Duration::from_secs(2));
            }
            errors.whea = WheaCounts { total: 1, corrected: 1 };
            run.tally(Some(RunOutcome::Interrupted), errors, Duration::from_secs(3));
            run.results_saved(PathBuf::from("run.json"));
            run.finish(RunStatus::Failed);
            let first = reader.recv().unwrap().event;
            assert!(matches!(first.kind, EventKind::FirstError));
            assert_eq!(first.errors, if late_only { 1 } else { 900 });
            assert!(first.results.is_none());
            let end = reader.recv().unwrap().event;
            assert!(matches!(end.kind, EventKind::End(RunStatus::Failed, Some(RunOutcome::Interrupted))));
            assert_eq!(end.errors, errors.total());
            assert_eq!(end.results, Some(PathBuf::from("run.json")));
            assert!(reader.try_recv().is_err());
        }
    }

    #[test]
    fn a_slow_notification_keeps_its_own_open_log_through_run_again() {
        let temp = crate::results::TempDir::new("notifications-run-again");
        let first_path = PathBuf::from(temp.file("first.log"));
        let next_path = PathBuf::from(temp.file("next.log"));
        crate::logfile::open(&first_path).unwrap();
        let (publisher, reader) = NotificationPublisher::channel(NotificationGate::new(true));
        let mut run = RunNotifications::new(publisher, true);
        run.capture_log();
        run.tally(Some(RunOutcome::Halted), ErrorCounts { test: 5, ..Default::default() }, Duration::from_secs(1));
        run.finish(RunStatus::Failed);
        crate::logfile::close();
        crate::logfile::open(&next_path).unwrap();
        for delivery in reader {
            let log = delivery.event.log.unwrap();
            assert_eq!(log.path(), first_path);
            crate::logfile::notification(Some(&log), log::Level::Warn, format_args!("late from first run"));
        }
        crate::logfile::close();
        assert_eq!(std::fs::read_to_string(first_path).unwrap().matches("late from first run").count(), 2);
        assert!(!std::fs::read_to_string(next_path).unwrap().contains("late from first run"));
    }

    #[test]
    fn end_uses_the_engine_verdict_and_only_names_confirmed_artifacts() {
        for (status, outcome) in [
            (RunStatus::Passed, Some(RunOutcome::TimeLimit)),
            (RunStatus::Failed, Some(RunOutcome::Halted)),
            (RunStatus::Interrupted, Some(RunOutcome::Interrupted)),
            (RunStatus::NotRun, Some(RunOutcome::Interrupted)),
            (RunStatus::NotRun, None),
        ] {
            let (publisher, reader) = NotificationPublisher::channel(NotificationGate::new(true));
            let mut run = RunNotifications::new(publisher, true);
            if let Some(reason) = outcome {
                run.tally(Some(reason), ErrorCounts::default(), Duration::from_secs(1));
            }
            run.finish(status);
            let only = reader.recv().unwrap().event;
            assert!(matches!(only.kind, EventKind::End(s, reason) if s == status && reason == outcome));
            assert!(only.results.is_none());
            assert!(reader.try_recv().is_err());
        }
    }
}
