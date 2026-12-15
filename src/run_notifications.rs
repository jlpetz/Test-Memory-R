//! The application-start event and one authorized run's events. The monitor samples live errors; the finalizer owns the verdict and files.

mod power;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError, Weak};
use std::time::{Duration, Instant};

pub(crate) use power::{RunPower, next_run};
pub use power::{cancel_pending_power, cancel_run_power, pending_power};

use crate::frontend::{ErrorCounts, RunOutcome, RunStatus};
use crate::notification_actions::{
    AppDelivery, DRAIN_LIMIT, EventKind, NotificationEvent, NotificationGate, NotificationPublisher, NotificationWorker,
};
use crate::notification_settings::{EventSettings, NotificationSettings};
use crate::power_actions::{ArmGuard, PowerAction, UefiArm};

static MESSAGES: Mutex<std::collections::VecDeque<String>> = Mutex::new(std::collections::VecDeque::new());

pub(crate) fn remember_message(message: String) {
    let mut messages = MESSAGES.lock().unwrap_or_else(PoisonError::into_inner);
    if messages.len() == 32 {
        messages.pop_front();
    }
    messages.push_back(message);
}

fn action_message(level: log::Level, text: String) {
    log::log!(target: crate::logfile::SHOWN_TARGET, level, "{text}");
    remember_message(text);
}

/// The GUI can be idle when an application action completes or a finalized run's power action fails.
pub fn take_action_messages() -> Vec<String> {
    MESSAGES.lock().unwrap_or_else(PoisonError::into_inner).drain(..).collect()
}

/// Hold this guard until a normal GUI or CLI application exits. The firmware backend coordinates overlapping application and plan scopes.
pub struct AppNotifications {
    firmware: Arc<Mutex<AppArm>>,
}

struct AppArm {
    mode: UefiArm,
    guard: Option<ArmGuard>,
}

impl Drop for AppNotifications {
    fn drop(&mut self) {
        let mut state = self.firmware.lock().unwrap_or_else(PoisonError::into_inner);
        state.mode = UefiArm::Off;
        release(state.guard.take());
    }
}

static APP_FIRMWARE: Mutex<Weak<Mutex<AppArm>>> = Mutex::new(Weak::new());
static APP_DELIVERY: Mutex<Weak<AppDelivery>> = Mutex::new(Weak::new());
static CLI_APP: Mutex<Option<AppNotifications>> = Mutex::new(None);

fn load_settings() -> Option<NotificationSettings> {
    NotificationSettings::load().inspect_err(|e| log::warn!("Notifications are off because the settings could not be read: {e}")).ok()
}

fn arm(mode: UefiArm) -> Option<ArmGuard> {
    if mode == UefiArm::Off {
        return None;
    }
    match crate::power_actions::arm(mode) {
        Ok(guard) => {
            if let Some(warning) = guard.warning() {
                action_message(log::Level::Warn, warning.to_string());
            } else if guard.preexisting() {
                action_message(log::Level::Info, "Next boot to UEFI was already armed.".into());
            } else {
                action_message(log::Level::Info, "Next boot to UEFI armed.".into());
            }
            Some(guard)
        }
        Err(e) => {
            action_message(log::Level::Warn, format!("Could not arm the next boot to UEFI: {e}"));
            None
        }
    }
}

fn release(guard: Option<ArmGuard>) -> bool {
    if let Some(guard) = guard
        && let Err(e) = guard.release()
    {
        action_message(log::Level::Warn, format!("UEFI setup may still be armed for the next boot: {e}"));
        return false;
    }
    true
}

fn prepare_app_shutdown() -> Result<Option<Weak<Mutex<AppArm>>>, ()> {
    let Some(slot) = APP_FIRMWARE.lock().unwrap_or_else(PoisonError::into_inner).upgrade() else { return Ok(None) };
    let mut state = slot.lock().unwrap_or_else(PoisonError::into_inner);
    if state.mode != UefiArm::Scoped || state.guard.as_ref().is_none_or(ArmGuard::preexisting) {
        return Ok(None);
    }
    release(state.guard.take()).then(|| Some(Arc::downgrade(&slot))).ok_or(())
}

fn restore_app_firmware(previous: Option<Weak<Mutex<AppArm>>>) {
    if let Some(slot) = previous.and_then(|slot| slot.upgrade()) {
        let mut state = slot.lock().unwrap_or_else(PoisonError::into_inner);
        if state.mode == UefiArm::Scoped {
            state.guard = arm(state.mode);
        }
    }
}

fn start_event(kind: EventKind, log: Option<Arc<crate::logfile::OpenLog>>) -> NotificationEvent {
    NotificationEvent { kind, errors: 0, runtime: Duration::ZERO, log, results: None }
}

pub fn app_started(gate: NotificationGate) -> AppNotifications {
    start_app(load_settings(), gate)
}

fn app_guard(mode: UefiArm) -> AppNotifications {
    let app = AppNotifications { firmware: Arc::new(Mutex::new(AppArm { mode, guard: arm(mode) })) };
    *APP_FIRMWARE.lock().unwrap_or_else(PoisonError::into_inner) = Arc::downgrade(&app.firmware);
    app
}

fn start_app(settings: Option<NotificationSettings>, gate: NotificationGate) -> AppNotifications {
    let Some(settings) = settings.filter(|settings| settings.enabled && gate.enabled()) else { return app_guard(UefiArm::Off) };
    let app = app_guard(settings.app_uefi);
    if settings.app_start != EventSettings::default() {
        let done = Arc::new(AppDelivery::default());
        if let Some((worker, publisher)) = NotificationWorker::start(settings, gate, None, Some(done.clone()), None) {
            *APP_DELIVERY.lock().unwrap_or_else(PoisonError::into_inner) = Arc::downgrade(&done);
            publisher.publish(start_event(EventKind::AppStart, None));
            remember(worker);
        }
    }
    app
}

pub(crate) struct FirstError {
    published: AtomicBool,
    publisher: NotificationPublisher,
    log: Option<Arc<crate::logfile::OpenLog>>,
    power: Option<Arc<RunPower>>,
}

impl FirstError {
    pub(crate) fn pending(&self) -> bool {
        !self.published.load(Ordering::Relaxed)
    }

    pub(crate) fn observe(&self, errors: ErrorCounts, runtime: Duration) {
        let errors = errors.total();
        if errors > 0 && !self.published.swap(true, Ordering::Relaxed) {
            if let Some(power) = &self.power
                && power.first_error()
            {
                crate::runner::request_halt();
            }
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
    power: Option<Arc<RunPower>>,
    cli_app: Option<UefiArm>,
    test_uefi: UefiArm,
    firmware: Option<ArmGuard>,
    gate: NotificationGate,
}

impl RunNotifications {
    pub(crate) fn for_account(gate: Option<NotificationGate>) -> Option<Self> {
        let settings = load_settings()?;
        if !settings.has_actions() || gate.is_none() && !settings.enabled {
            return None;
        }
        let cli_app = gate.is_none().then_some(settings.app_uefi);
        let gate = gate.unwrap_or_else(|| NotificationGate::new(settings.enabled));
        let first_enabled = settings.first_error != EventSettings::default() || settings.first_error_power != PowerAction::Off;
        let test_uefi = settings.test_uefi;
        let power = RunPower::for_account(&settings, gate.clone());
        let preceding_app = APP_DELIVERY.lock().unwrap_or_else(PoisonError::into_inner).upgrade();
        let (worker, publisher) = NotificationWorker::start(settings, gate, preceding_app, None, power.clone())?;
        remember(worker);
        let mut run = Self::new(publisher, first_enabled);
        if let Some(first) = &mut run.first {
            Arc::get_mut(first).expect("the monitor has not started").power = power.clone();
        }
        run.power = power;
        run.cli_app = cli_app;
        run.test_uefi = test_uefi;
        Some(run)
    }

    fn new(publisher: NotificationPublisher, first_enabled: bool) -> Self {
        Self {
            first: first_enabled
                .then(|| Arc::new(FirstError { published: AtomicBool::new(false), publisher: publisher.clone(), log: None, power: None })),
            gate: publisher.gate().clone(),
            publisher,
            started: Instant::now(),
            final_tally: None,
            results: None,
            power: None,
            cli_app: None,
            test_uefi: UefiArm::Off,
            firmware: None,
        }
    }

    pub(crate) fn test_started(&mut self) {
        if self.gate.enabled() && !power::closing() {
            if let Some(mode) = self.cli_app.take() {
                // A CLI invocation becomes a real application launch only when its plan has passed validation and preflight.
                CLI_APP.lock().unwrap_or_else(PoisonError::into_inner).get_or_insert_with(|| {
                    let app = app_guard(mode);
                    self.publisher.publish(start_event(EventKind::AppStart, None));
                    app
                });
            }
            self.firmware = arm(self.test_uefi);
            self.publisher.publish(start_event(EventKind::TestStart, crate::logfile::opened()));
        }
    }

    /// After record=off has discarded any setup log and before the monitor receives its own reference.
    pub(crate) fn capture_log(&mut self) {
        if let Some(first) = self.first.as_mut() {
            Arc::get_mut(first).expect("the monitor has not started").log = crate::logfile::opened();
        }
    }

    pub(crate) fn tally(&mut self, outcome: Option<RunOutcome>, errors: ErrorCounts, runtime: Duration) {
        // WHEA errors during a failed allocation still deserve their error sound and failed verdict. The suite never started.
        if outcome.is_none()
            && let Some(power) = &self.power
        {
            power.cancel(false);
        }
        if let Some(first) = &self.first {
            first.observe(errors, runtime);
        }
        self.final_tally = Some((outcome, errors, runtime));
    }

    pub(crate) fn results_saved(&mut self, path: PathBuf) {
        self.results = Some(path);
    }

    pub(crate) fn finish(mut self, status: RunStatus) {
        let (outcome, errors, runtime) = self
            .final_tally
            .map_or_else(|| (None, 0, self.started.elapsed()), |(outcome, errors, runtime)| (outcome, errors.total(), runtime));
        if let Some(power) = &self.power
            && outcome.is_some()
        {
            power.finish(status, self.firmware.take());
        } else {
            release(self.firmware.take());
        }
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

fn remember(worker: NotificationWorker) {
    let mut workers = WORKERS.lock().unwrap_or_else(PoisonError::into_inner);
    workers.retain(|w| !w.is_finished());
    workers.push(worker);
}

/// Called once as the process exits, after CLI output or GUI close. All outstanding workers share one deadline.
pub fn drain() {
    let pending = std::mem::take(&mut *WORKERS.lock().unwrap_or_else(PoisonError::into_inner));
    let deadline = Instant::now() + if pending_power().is_some() { DRAIN_LIMIT * 4 } else { DRAIN_LIMIT };
    for worker in pending {
        worker.drain_until(deadline);
    }
    drop(CLI_APP.lock().unwrap_or_else(PoisonError::into_inner).take());
    if let Err(e) = crate::power_actions::retry_pending_cleanup() {
        action_message(log::Level::Warn, format!("UEFI cleanup at exit failed. The next boot may still enter setup: {e}"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frontend::WheaCounts;

    #[test]
    fn setup_failure_with_whea_keeps_failure_notifications_and_requests_no_power_action() {
        let gate = NotificationGate::new(true);
        let power = Arc::new(RunPower::new(PowerAction::Restart, PowerAction::Off, PowerAction::Shutdown, gate.clone()));
        let (publisher, events) = NotificationPublisher::channel(gate);
        let mut run = RunNotifications::new(publisher, true);
        Arc::get_mut(run.first.as_mut().unwrap()).unwrap().power = Some(power.clone());
        run.power = Some(power.clone());
        run.tally(None, ErrorCounts { whea: WheaCounts { total: 1, corrected: 1 }, ..Default::default() }, Duration::from_secs(1));
        run.finish(RunStatus::Failed);
        assert!(power.pending().is_none());
        assert!(!power.first_error());
        let kinds: Vec<_> = events.into_iter().map(|delivery| delivery.event.kind).collect();
        assert_eq!(kinds, [EventKind::FirstError, EventKind::End(RunStatus::Failed, None)]);
    }

    #[test]
    fn plan_start_precedes_first_error_and_end_and_mute_skips_the_start() {
        for enabled in [false, true] {
            let gate = NotificationGate::new(enabled);
            let (publisher, events) = NotificationPublisher::channel(gate.clone());
            let mut run = RunNotifications::new(publisher, true);
            run.test_started();
            gate.set_enabled(true);
            run.tally(Some(RunOutcome::Completed), ErrorCounts { test: 1, ..Default::default() }, Duration::from_secs(1));
            run.finish(RunStatus::Failed);
            let mut expected = vec![EventKind::FirstError, EventKind::End(RunStatus::Failed, Some(RunOutcome::Completed))];
            if enabled {
                expected.insert(0, EventKind::TestStart);
            }
            let kinds: Vec<_> = events.into_iter().map(|delivery| delivery.event.kind).collect();
            assert_eq!(kinds, expected);
        }
    }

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
