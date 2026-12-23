//! Process ownership spans GUI runs. A workload borrows that session to apply its priority until the suite ends.
use std::sync::{Mutex, PoisonError};

use crate::hardware::companions::Session;
pub use crate::hardware::companions::helper_main;
use crate::hardware::{Companion, CompanionClass, CompanionPriority, Integrations};
use crate::runner::ThreadPriority;

#[derive(Default)]
struct Owner {
    session: Option<Session>,
    ran: bool,
    closed: bool,
}

static OWNER: Mutex<Owner> = Mutex::new(Owner { session: None, ran: false, closed: false });
static CLOSE_EDITS: Mutex<(Option<bool>, Option<bool>)> = Mutex::new((None, None));

pub fn enabled(settings: &Integrations) -> bool {
    [Companion::Zen, Companion::Libre].into_iter().any(|kind| kind.start_priority(settings).is_some())
}

fn priority_request(kind: Companion, policy: CompanionPriority, worker: ThreadPriority) -> String {
    format!(
        "{} priority for a TMR-owned process: {} (TMR workers {worker}, requested class {}).",
        kind.name(),
        policy.as_str(),
        policy.resolve(worker).as_str()
    )
}

fn prepare(settings: &Integrations, worker: ThreadPriority, idle: bool) -> Vec<String> {
    let mut owner = OWNER.lock().unwrap_or_else(PoisonError::into_inner);
    if owner.closed || (idle && owner.ran) {
        return Vec::new();
    }
    if !idle {
        owner.ran = true;
        // The effective run settings, including CLI overrides, supersede earlier desktop edits.
        *CLOSE_EDITS.lock().unwrap_or_else(PoisonError::into_inner) = (None, None);
    }
    if !enabled(settings) && owner.session.is_none() {
        return Vec::new();
    }
    let mut report: Vec<_> = [Companion::Zen, Companion::Libre]
        .into_iter()
        .filter_map(|kind| kind.start_priority(settings).map(|policy| priority_request(kind, policy, worker)))
        .collect();
    report.extend(owner.session.get_or_insert_with(Session::default).ensure(settings, worker));
    report
}

/// Called on a background thread so a desktop UAC prompt does not stall the window's message loop.
pub fn open_window(settings: &Integrations, saved_worker: ThreadPriority) -> Vec<String> {
    prepare(settings, saved_worker, true)
}

/// A saved change to an owned instance's exit policy also applies when the user closes the window before another run.
pub fn edited_close(source: Companion, close: bool) {
    let mut edits = CLOSE_EDITS.lock().unwrap_or_else(PoisonError::into_inner);
    match source {
        Companion::Zen => edits.0 = Some(close),
        Companion::Libre => edits.1 = Some(close),
    }
}

pub(crate) struct Run {
    worker: ThreadPriority,
    zen: Option<CompanionPriority>,
    libre: Option<CompanionPriority>,
}

impl Run {
    pub(crate) fn begin(settings: &Integrations, worker: ThreadPriority, mut report: impl FnMut(&str)) -> Self {
        for message in prepare(settings, worker, false) {
            report(&message);
        }
        Self { worker, zen: Companion::Zen.start_priority(settings), libre: Companion::Libre.start_priority(settings) }
    }

    /// Only the worker pool changes at a per-plan boundary. Keep providers, transports and their subscriptions in place.
    pub(crate) fn change_worker(&mut self, worker: ThreadPriority) {
        let previous = std::mem::replace(&mut self.worker, worker);
        if previous == worker {
            return;
        }
        let changed = |kind, policy: Option<CompanionPriority>| -> Option<CompanionClass> {
            let policy = policy?;
            let target = policy.resolve(worker);
            if target == policy.resolve(previous) {
                return None;
            }
            log::info!(target: crate::logfile::SHOWN_TARGET, "{}", priority_request(kind, policy, worker));
            Some(target)
        };
        let zen = changed(Companion::Zen, self.zen);
        let libre = changed(Companion::Libre, self.libre);
        if (zen.is_some() || libre.is_some())
            && let Some(session) = &mut OWNER.lock().unwrap_or_else(PoisonError::into_inner).session
        {
            for message in session.set_priorities(zen, libre) {
                log::info!(target: crate::logfile::SHOWN_TARGET, "{message}");
            }
        }
    }
}

impl Drop for Run {
    fn drop(&mut self) {
        if let Some(session) = &mut OWNER.lock().unwrap_or_else(PoisonError::into_inner).session {
            for message in session.finish_run() {
                log::info!("{message}");
            }
        }
    }
}

/// Release only companions this process started, after GUI or CLI workers have finished using them.
pub fn shutdown() {
    let mut session = {
        let mut owner = OWNER.lock().unwrap_or_else(PoisonError::into_inner);
        owner.closed = true;
        owner.session.take()
    };
    let (zen, libre) = *CLOSE_EDITS.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(session) = &mut session
        && (zen.is_some() || libre.is_some())
    {
        for line in session.update_close(zen, libre) {
            log::info!("{line}");
        }
    }
}
