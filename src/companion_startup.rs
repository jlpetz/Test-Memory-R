//! Process ownership spans GUI runs. A workload borrows that session to apply its priority until the suite ends.
use std::sync::{Mutex, PoisonError};

use crate::hardware::companions::Session;
pub use crate::hardware::companions::helper_main;
use crate::hardware::{Companion, Integrations};

#[derive(Default)]
struct Owner {
    session: Option<Session>,
    ran: bool,
    closed: bool,
}

static OWNER: Mutex<Owner> = Mutex::new(Owner { session: None, ran: false, closed: false });
static CLOSE_EDITS: Mutex<(Option<bool>, Option<bool>)> = Mutex::new((None, None));

pub fn enabled(settings: &Integrations) -> bool {
    settings.zen_start && Companion::Zen.enabled(settings) || settings.lhm_start && Companion::Libre.enabled(settings)
}

fn prepare(settings: &Integrations, high_all_threads: bool, idle: bool) -> Vec<String> {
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
    owner.session.get_or_insert_with(Session::default).ensure(settings, high_all_threads)
}

/// Called on a background thread so a desktop UAC prompt does not stall the window's message loop.
pub fn open_window(settings: &Integrations) -> Vec<String> {
    prepare(settings, false, true)
}

/// A saved change to an owned instance's exit policy also applies when the user closes the window before another run.
pub fn edited_close(source: Companion, close: bool) {
    let mut edits = CLOSE_EDITS.lock().unwrap_or_else(PoisonError::into_inner);
    match source {
        Companion::Zen => edits.0 = Some(close),
        Companion::Libre => edits.1 = Some(close),
    }
}

pub(crate) struct Run;

impl Run {
    pub(crate) fn begin(settings: &Integrations, high_all_threads: bool, mut report: impl FnMut(&str)) -> Self {
        for message in prepare(settings, high_all_threads, false) {
            report(&message);
        }
        Self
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
