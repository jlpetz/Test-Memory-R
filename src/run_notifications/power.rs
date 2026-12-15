use std::sync::{Arc, Mutex, PoisonError, Weak};
use std::time::{Duration, Instant};

use super::{action_message, prepare_app_shutdown, release, restore_app_firmware};
use crate::frontend::RunStatus;
use crate::notification_actions::NotificationGate;
use crate::notification_settings::NotificationSettings;
use crate::power_actions::{ArmGuard, PowerAction};

const COUNTDOWN: Duration = Duration::from_secs(10);
struct ActiveRun {
    current: Weak<RunPower>,
    closing: bool,
}

static ACTIVE: Mutex<ActiveRun> = Mutex::new(ActiveRun { current: Weak::new(), closing: false });

#[derive(Default)]
struct Selection {
    action: Option<(PowerAction, u64)>,
    deadline: Option<Instant>,
    cancelled: bool,
    firmware: Option<ArmGuard>,
}

pub(crate) struct RunPower {
    gate: NotificationGate,
    first: PowerAction,
    pass: PowerAction,
    fail: PowerAction,
    selection: Mutex<Selection>,
}

impl RunPower {
    pub(super) fn new(first: PowerAction, pass: PowerAction, fail: PowerAction, gate: NotificationGate) -> Self {
        Self { gate, first, pass, fail, selection: Mutex::default() }
    }

    pub(super) fn for_account(settings: &NotificationSettings, gate: NotificationGate) -> Option<Arc<Self>> {
        let [first, pass, fail] = [settings.first_error_power, settings.pass_power, settings.fail_power];
        if [first, pass, fail].iter().all(|a| *a == PowerAction::Off) {
            return None;
        }
        // Check before requesting a first-error stop: a machine that can't perform the selected action should keep testing.
        let first = if first != PowerAction::Off
            && let Err(e) = crate::power_actions::availability(first)
        {
            action_message(log::Level::Warn, format!("First-error {first:?} is unavailable: {e}"));
            PowerAction::Off
        } else {
            first
        };
        let run = Arc::new(Self::new(first, pass, fail, gate));
        let mut active = ACTIVE.lock().unwrap_or_else(PoisonError::into_inner);
        if active.closing {
            return None;
        }
        active.current = Arc::downgrade(&run);
        Some(run)
    }

    pub(super) fn first_error(&self) -> bool {
        let mut selected = self.selection.lock().unwrap_or_else(PoisonError::into_inner);
        let epoch = self.gate.epoch();
        if self.first == PowerAction::Off || epoch & 1 == 0 || selected.cancelled || selected.action.is_some() {
            return false;
        }
        selected.action = Some((self.first, epoch));
        true
    }

    pub(super) fn finish(&self, status: RunStatus, firmware: Option<ArmGuard>) {
        let mut selected = self.selection.lock().unwrap_or_else(PoisonError::into_inner);
        let epoch = self.gate.epoch();
        if selected.action.is_none() && !selected.cancelled && epoch & 1 != 0 {
            let action = match status {
                RunStatus::Passed => self.pass,
                RunStatus::Failed => self.fail,
                RunStatus::NotRun | RunStatus::Interrupted => PowerAction::Off,
            };
            if action != PowerAction::Off {
                selected.action = Some((action, epoch));
            }
        }
        let action = selected.action.filter(|(_, at)| *at == epoch && !selected.cancelled);
        if matches!(action, Some((PowerAction::Firmware, _))) {
            selected.firmware = firmware;
        } else if !release(firmware) && matches!(action, Some((PowerAction::Restart | PowerAction::Shutdown, _))) {
            selected.cancelled = true;
            action_message(log::Level::Warn, "Power action cancelled because the firmware request could not be cleared.".into());
            return;
        }
        if let Some((action, _)) = action {
            selected.deadline = Some(Instant::now() + COUNTDOWN);
            action_message(
                log::Level::Info,
                format!(
                    "{action:?} pending after notifications, in at least {} seconds. Cancel in TMR or press Ctrl+C.",
                    COUNTDOWN.as_secs()
                ),
            );
        }
    }

    pub(crate) fn pending(&self) -> Option<(PowerAction, u64)> {
        let selected = self.selection.lock().unwrap_or_else(PoisonError::into_inner);
        let (action, epoch) = selected.action?;
        if selected.cancelled || epoch != self.gate.epoch() {
            return None;
        }
        let remaining = selected.deadline?.saturating_duration_since(Instant::now());
        Some((action, remaining.as_secs() + u64::from(remaining.subsec_nanos() != 0)))
    }

    pub(super) fn cancel(&self, only_pending: bool) -> bool {
        let mut selected = self.selection.lock().unwrap_or_else(PoisonError::into_inner);
        let pending = selected.action.is_some() && !selected.cancelled;
        if pending || !only_pending {
            selected.cancelled = true;
            release(selected.firmware.take());
        }
        pending
    }

    /// Called after all notifications for this run finish. The session has returned and another GUI run can cancel this one.
    pub(crate) fn dispatch(&self) {
        self.dispatch_with(crate::power_actions::perform);
    }

    fn dispatch_with(&self, perform: impl FnOnce(PowerAction) -> Result<(), String>) {
        loop {
            let mut selected = self.selection.lock().unwrap_or_else(PoisonError::into_inner);
            let (Some((action, epoch)), Some(deadline)) = (selected.action, selected.deadline) else { return };
            if selected.cancelled || self.gate.epoch() != epoch {
                release(selected.firmware.take());
                return;
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if !remaining.is_zero() {
                drop(selected);
                std::thread::sleep(remaining.min(Duration::from_millis(100)));
                continue;
            }
            drop(selected);
            let restore = if matches!(action, PowerAction::Shutdown | PowerAction::Restart) {
                let Ok(restore) = prepare_app_shutdown() else {
                    self.cancel(false);
                    action_message(log::Level::Warn, format!("{action:?} cancelled because the firmware request could not be cleared."));
                    return;
                };
                restore
            } else {
                None
            };
            // A user can still cancel during a slow firmware cleanup. Claim at submission, without holding the lock across suspend.
            let mut selected = self.selection.lock().unwrap_or_else(PoisonError::into_inner);
            let firmware = selected.firmware.take();
            if selected.cancelled || self.gate.epoch() != epoch {
                drop(selected);
                release(firmware);
                restore_app_firmware(restore);
                return;
            }
            selected.action = None;
            drop(selected);
            match perform(action) {
                Ok(()) => {
                    if let Some(guard) = firmware {
                        guard.keep();
                    }
                }
                Err(e) => {
                    action_message(log::Level::Warn, format!("Windows rejected {action:?}: {e}"));
                    release(firmware);
                    restore_app_firmware(restore);
                }
            }
            return;
        }
    }
}

fn current() -> Option<Arc<RunPower>> {
    ACTIVE.lock().unwrap_or_else(PoisonError::into_inner).current.upgrade()
}

pub fn pending_power() -> Option<(PowerAction, u64)> {
    current()?.pending()
}

pub fn cancel_pending_power() -> bool {
    current().is_some_and(|run| run.cancel(true))
}

pub fn cancel_run_power() {
    let mut active = ACTIVE.lock().unwrap_or_else(PoisonError::into_inner);
    active.closing = true;
    if let Some(run) = active.current.upgrade() {
        run.cancel(false);
    }
}

pub(crate) fn next_run() {
    let mut active = ACTIVE.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(previous) = std::mem::take(&mut active.current).upgrade() {
        previous.cancel(false);
    }
    active.closing = false;
}

pub(super) fn closing() -> bool {
    ACTIVE.lock().unwrap_or_else(PoisonError::into_inner).closing
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run() -> RunPower {
        RunPower {
            gate: NotificationGate::new(true),
            first: PowerAction::Restart,
            pass: PowerAction::Shutdown,
            fail: PowerAction::Sleep,
            selection: Mutex::default(),
        }
    }

    fn take(run: &RunPower) -> Option<PowerAction> {
        run.selection.lock().unwrap().deadline = Some(Instant::now());
        let mut dispatched = None;
        run.dispatch_with(|action| {
            dispatched = Some(action);
            Ok(())
        });
        dispatched
    }

    #[test]
    fn once_per_run_after_finalize_with_first_error_precedence() {
        let failed = run();
        assert!(failed.first_error());
        assert!(!failed.first_error());
        assert!(failed.pending().is_none());
        failed.finish(RunStatus::Failed, None);
        assert_eq!(take(&failed), Some(PowerAction::Restart));
        assert_eq!(take(&failed), None);
        for (verdict, action) in [
            (RunStatus::Passed, Some(PowerAction::Shutdown)),
            (RunStatus::Failed, Some(PowerAction::Sleep)),
            (RunStatus::Interrupted, None),
            (RunStatus::NotRun, None),
        ] {
            let run = run();
            run.finish(verdict, None);
            assert_eq!(take(&run), action);
        }
    }

    #[test]
    fn cancellation_and_mute_do_not_rearm_at_end() {
        for cancel in [false, true] {
            let run = run();
            assert!(run.first_error());
            if cancel {
                assert!(run.cancel(true));
            } else {
                run.gate.set_enabled(false);
                run.gate.set_enabled(true);
            }
            run.finish(RunStatus::Failed, None);
            assert_eq!(take(&run), None);
        }
        let run = run();
        run.finish(RunStatus::Passed, None);
        assert!(run.pending().is_some());
        run.cancel(false);
        assert_eq!(take(&run), None);
    }
}
