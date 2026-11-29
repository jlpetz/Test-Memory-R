//! TMR's window (TODO 7): a session's events and progress in WinUI 3, through windows-reactor. A double-click opens it, or `tmr --gui ...`
//! (crates/tmr-app's `launch.rs`, TODO 29 S6). Start runs the session on its own thread with the parameters in the window's box, the exe's
//! own to begin with, as the CLI runs them (`tmr::session::run`), and the window shows its setup's facts (the info line, the system panel),
//! the large-page question (a new sign-in, whom to grant the right to, or 4 KiB pages or quit) as a dialog, and its run. Its log records go
//! to the log file, and the warnings and errors to the window's errors list too (`logger.rs`). One run a process: the engine's run settings
//! are set once (`doc/todo/29-split-design.md`).
//!
//! The engine's events cross to the window on a channel (`GuiFrontend`), which a waiter on the thread pool drains every 500 ms, reading the
//! suite's progress and the log's lines as it does (`window::listen`). `model.rs` turns what it brings into what the window shows, and
//! `window.rs` draws it.
//!
//! Where the window runs (the README's table): Windows build 22000 or later, with the Windows App Runtime 2.4 or later installed.
//! - Below 22000 (Server 2022 is 20348) Reactor's bootstrap call doesn't exist, so tmr.exe never opens the window there: a double-click
//!   runs the CLI, and `--gui` says why and runs nothing (exit 2) (`FIRST_GUI_BUILD` and `Launch::refused` in crates/tmr-app's
//!   `launch.rs`; the delay-load in its `build.rs` is what lets the exe start there at all).
//! - From 22000 to 26099 (Windows 11 21H2 to 23H2) a double-click flashes a console briefly: those builds ignore the manifest's
//!   `consoleAllocationPolicy`, so Windows opens one, which tmr.exe leaves before the window opens.
//! - From 26100 (Windows 11 24H2, Server 2025) the window is fully supported: a double-click opens it with no console.

// As the engine's (src/lib.rs): a `// SAFETY:` on every `unsafe` block, and `expect` for `unwrap()`
#![cfg_attr(not(test), warn(clippy::undocumented_unsafe_blocks, clippy::unwrap_used))]

mod chart;
mod dialogs;
mod logger;
mod model;
mod palette;
mod placement;
mod recovery;
mod report;
mod sections;
mod settings;
mod sysinfo;
mod update;
mod window;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, Sender, SyncSender};
use std::sync::{Mutex, OnceLock, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use tmr::frontend::{Event, Frontend, LargePageAnswer, LargePageQuestion, RunStatus};
use tmr::session::SessionEnd;

/// What the session's thread hands the window.
enum Feed {
    /// A session's event, as the engine sent it
    Event(Event),
    /// This sign-in lacks the right large pages need: the window asks, and answers on the reply (`GuiFrontend::ask_large_pages`)
    Ask {
        question: LargePageQuestion,
        reply: SyncSender<LargePageAnswer>,
    },
    /// The session ended: how, or the error that stopped it
    Ended(Result<SessionEnd, String>),
    /// The window's own calibration ended (the ••• menu's, TODO 110): how it did, or the error that stopped it
    Calibrated(Result<RunStatus, String>),
    SaveCalibration {
        question: String,
        reply: SyncSender<bool>,
    },
    AskAdmin(SyncSender<bool>),
}

/// The window's frontend: each event onto the window's feed, as it comes, and its console text into the log (`transcript`). No ticks:
/// they draw the CLI's ticker, and the window reads the progress on its own clock. WHEA is still polled by the engine's monitor.
struct GuiFrontend {
    feed: Sender<Feed>,
    /// The Log tab's side of the console's text, from Start
    transcript: Option<logger::Transcript>,
}

/// How often the session's thread, waiting for the large-page answer, looks whether the window has closed
const ANSWER_WAIT: Duration = Duration::from_millis(500);

impl Frontend for GuiFrontend {
    fn window_close_signal(&self) -> Option<&'static AtomicBool> {
        Some(&WINDOW_CLOSED_NORMALLY)
    }

    fn event(&self, event: Event) {
        // What the console would show for it, the log file's and the Log tab's (TODO 109): here, on the engine's thread, as the console
        // shows it, so its lines come in the console's order with the log records
        if let Some(transcript) = &self.transcript {
            let shown = tmr_cli::transcript(&event);
            tmr::logfile::write_text(&shown);
            transcript.send(&shown);
        }
        // Fails only when the window has closed, and then nothing shows the run
        let _ = self.feed.send(Feed::Event(event));
    }

    /// The window asks with a dialog, and this thread waits for its answer. Once the window has gone nobody can answer, and the session is
    /// being stopped (`end_session`): the answer to every question is then Quit, as for a frontend that can't ask (TODO 113), and the
    /// session ends with nothing allocated, as not run. A grant would go to someone with nobody picking them, and 4 KiB pages would run
    /// slower unasked, allocating the run's memory only for the stop to end the run before its first cycle.
    fn confirm_admin_run(&self) -> bool {
        let (reply, answer) = mpsc::sync_channel(1);
        self.feed.send(Feed::AskAdmin(reply)).is_ok() && wait_answer(answer).unwrap_or(false)
    }

    fn ask_large_pages(&self, question: &LargePageQuestion) -> LargePageAnswer {
        let (reply, answer) = mpsc::sync_channel(1);
        if self.feed.send(Feed::Ask { question: question.clone(), reply }).is_ok() {
            return wait_answer(answer).unwrap_or(LargePageAnswer::Quit);
        }
        LargePageAnswer::Quit
    }
}

impl GuiFrontend {
    fn confirm_calibration(&self, question: &str) -> bool {
        let (reply, answer) = mpsc::sync_channel(1);
        self.feed.send(Feed::SaveCalibration { question: question.to_owned(), reply }).is_ok() && wait_answer(answer).unwrap_or(false)
    }
}

fn wait_answer<T>(answer: mpsc::Receiver<T>) -> Option<T> {
    loop {
        match answer.recv_timeout(ANSWER_WAIT) {
            Ok(value) => return Some(value),
            Err(RecvTimeoutError::Timeout) if !WINDOW_CLOSED.load(Ordering::Relaxed) => {}
            Err(_) => return None,
        }
    }
}

/// The session's thread, from Start (Run again's the next's), and the exit status the last one ended with
static SESSION: Mutex<Option<JoinHandle<()>>> = Mutex::new(None);
/// The menu's calibration uses the same bounded shutdown as a session. Its result is separate from the last test run's exit code.
static CALIBRATION: Mutex<Option<JoinHandle<()>>> = Mutex::new(None);
static EXIT_CODE: Mutex<Option<i32>> = Mutex::new(None);

/// Set when the window has opened, for the wording of its error, and when it has closed, for the large-page question
static WINDOW_OPENED: AtomicBool = AtomicBool::new(false);
static WINDOW_CLOSED: AtomicBool = AtomicBool::new(false);
static WINDOW_CLOSED_NORMALLY: AtomicBool = AtomicBool::new(false);

/// The exe's icon, an .ico file's bytes, from `main`: the title bar's (`window::icon_path`)
static ICON: OnceLock<&'static [u8]> = OnceLock::new();

/// How long a session still running when the window closes has to finish its step and save its results, before it ends with the process
const CLOSE_GRACE: Duration = Duration::from_secs(30);

fn window_opened() {
    WINDOW_OPENED.store(true, Ordering::Relaxed);
}

/// A session's thread started: the window's first, or Run again's after the last had ended (TODO 109), whose handle it replaces
fn session_started(session: JoinHandle<()>) {
    *SESSION.lock().unwrap_or_else(PoisonError::into_inner) = Some(session);
    *EXIT_CODE.lock().unwrap_or_else(PoisonError::into_inner) = None;
}

fn session_ended(result: &Result<SessionEnd, String>) {
    let code = exit_status(result).exit_code();
    *EXIT_CODE.lock().unwrap_or_else(PoisonError::into_inner) = Some(code);
}

/// The exit status of how the session ended, as the CLI gives it (`RunStatus::exit_code`): its run's; passed (0) when the sign-out was
/// chosen; not run (2) when setup or an error stopped it (the large-page question's quit too, and no answer to it), and for a one-shot
/// command, which the window doesn't run
fn exit_status(result: &Result<SessionEnd, String>) -> RunStatus {
    match result {
        Ok(SessionEnd::Ran { status, .. }) => *status,
        Ok(SessionEnd::SignOutChosen) => RunStatus::Passed,
        Ok(SessionEnd::Stopped(_) | SessionEnd::Command(_)) | Err(_) => RunStatus::NotRun,
    }
}

/// The window has closed. Reactor 0.100.0 can't keep it open, so a session still running is stopped as Stop stops it, and has `CLOSE_GRACE`
/// to end its step and save its results; the cycles it finished are in the results file already. After that it ends with the process.
fn end_session(session: JoinHandle<()>) -> bool {
    if !session.is_finished() {
        tmr::request_stop();
    }
    let deadline = Instant::now() + CLOSE_GRACE;
    while !session.is_finished() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(50));
    }
    if session.is_finished() {
        let _ = session.join();
        true
    } else {
        false
    }
}

/// How the window ended (`main`), for tmr.exe.
#[derive(Debug, PartialEq, Eq)]
pub struct Closed {
    /// The exit status, the CLI's for the same end (`RunStatus::exit_code`)
    pub exit_code: i32,
    /// Why the window couldn't open, or failed once open, for the console and a message box
    pub error: Option<String>,
}

/// Opens the window, to run `args` (the command line, its exe's name first, less `--gui`), and returns when it closes and the session has
/// ended (`end_session`), with the exit status and the window's error, if it had one (`closed`). `icon` is the exe's icon, an .ico file's
/// bytes, for the title bar. The window needs the Windows App Runtime 2.4 or later, which Reactor offers to download when it is missing.
pub fn main(mut args: Vec<String>, icon: &'static [u8]) -> Closed {
    if let Err(e) = tmr::home::initialize() {
        return Closed { exit_code: RunStatus::NotRun.exit_code(), error: Some(e) };
    }
    let language = match tmr::language::LanguagePreference::take(&mut args) {
        Ok(value) => value,
        Err(e) => return Closed { exit_code: RunStatus::NotRun.exit_code(), error: Some(e) },
    };
    let _ = ICON.set(icon);
    let pending_master = window::PendingMaster::default();
    let shown = windows_reactor::App::run_component::<window::Window>((args, language, pending_master.clone()));
    WINDOW_CLOSED_NORMALLY.store(shown.is_ok(), Ordering::Relaxed);
    WINDOW_CLOSED.store(true, Ordering::Relaxed);
    let calibration = CALIBRATION.lock().unwrap_or_else(PoisonError::into_inner).take();
    let calibration_ended = calibration.is_none_or(end_session);
    let session = SESSION.lock().unwrap_or_else(PoisonError::into_inner).take();
    let started = session.is_some();
    let session_ended = session.is_none_or(end_session);
    // Closing the window may retire its feed before the run can deliver the final batch.
    if session_ended
        && calibration_ended
        && let Err(error) = pending_master.flush()
    {
        log::error!("Could not save the notifications switch on close: {error}");
    }
    if shown.is_ok() {
        tmr::logfile::write_text(recovery::CLOSED);
    }
    let opened = WINDOW_OPENED.load(Ordering::Relaxed);
    let exit_code = *EXIT_CODE.lock().unwrap_or_else(PoisonError::into_inner);
    let closed = closed(shown.err().map(|e| e.to_string()), opened, started, exit_code);
    if let Some(error) = &closed.error {
        // In the run's log too, when Start opened one
        log::error!("{error}");
    }
    closed
}

/// How the window ended, from Reactor's `error`, whether the window had `opened`, whether Start `started` a session, and the exit status
/// that session ended with (`session_ended`). The status is the session's, interrupted (3) when it outlived `CLOSE_GRACE`, and stopped
/// before testing (2) when Start never ran, whether the window failed or not: a failure ends the window, not the run under way, whose
/// status it would hide. The error says whether the window had opened.
fn closed(error: Option<String>, opened: bool, started: bool, exit_code: Option<i32>) -> Closed {
    let exit_code = match exit_code {
        Some(code) => code,
        None if started => RunStatus::Interrupted.exit_code(),
        None => RunStatus::NotRun.exit_code(),
    };
    let error = error.map(|e| if opened { format!("The window failed: {e}") } else { format!("The window couldn't open: {e}") });
    Closed { exit_code, error }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replacing_a_stored_calibration_requires_a_yes_from_the_window() {
        for choice in [Some(true), Some(false), None] {
            let (feed, window) = mpsc::channel();
            let worker =
                std::thread::spawn(move || GuiFrontend { feed, transcript: None }.confirm_calibration("Save new seal calibration?"));
            let Feed::SaveCalibration { question, reply } = window.recv().unwrap() else { panic!("expected the save question") };
            assert_eq!(question, "Save new seal calibration?");
            if let Some(answer) = choice {
                reply.send(answer).unwrap();
            }
            drop(reply);
            assert_eq!(worker.join().unwrap(), choice.unwrap_or(false));
        }
    }

    /// The large-page question (TODO 29 S6, TODO 113): the session's thread waits for the window's answer, and once nobody can answer (the
    /// question dropped, no window, or the window closed with it open), the answer to every question is Quit, so nothing is granted and
    /// nothing runs on 4 KiB pages unasked. The only test that touches the window's flags: closing is last.
    #[test]
    fn the_large_page_question_waits_for_the_window_and_gives_up_once_it_has_gone() {
        use tmr::frontend::{Candidate, Reach, Sid};
        let sign_in = LargePageQuestion::SignIn { account: r"PC\owner".to_string(), via: None, uac: false, domain: false };
        let you = Candidate::new(r"PC\owner", Reach::You, "S-1-5-21-1-2-3-1001".parse::<Sid>().unwrap());
        let grant = LargePageQuestion::Grant { candidates: vec![you], uac: false, domain: false };
        let needs = LargePageQuestion::NeedsAdministrator { account: r"PC\owner".to_string(), uac: false };
        let ask = |question: &LargePageQuestion| {
            let (feed, window) = mpsc::channel();
            let sent = question.clone();
            let asked = std::thread::spawn(move || GuiFrontend { feed, transcript: None }.ask_large_pages(&sent));
            let Ok(Feed::Ask { question: shown, reply }) = window.recv() else {
                panic!("the question wasn't asked");
            };
            assert_eq!(&shown, question, "the window shows the question asked");
            (asked, reply, window)
        };
        use LargePageAnswer::{Grant, Quit, Regular, SignOut};

        // Answered after a wait or two, the window open: it is still waited for
        let (asked, reply, _window) = ask(&sign_in);
        std::thread::sleep(ANSWER_WAIT * 3 / 2);
        reply.send(Regular).unwrap();
        assert_eq!(asked.join().unwrap(), Regular);
        let (asked, reply, _window) = ask(&sign_in);
        reply.send(SignOut).unwrap();
        assert_eq!(asked.join().unwrap(), SignOut, "the sign-out chosen");
        let (asked, reply, _window) = ask(&grant);
        reply.send(Grant(0)).unwrap();
        assert_eq!(asked.join().unwrap(), Grant(0), "the grant chosen");

        for (question, case) in [(&sign_in, "the sign-in's"), (&grant, "the grant's"), (&needs, "the administrator's")] {
            let (asked, reply, _window) = ask(question);
            drop(reply);
            assert_eq!(asked.join().unwrap(), Quit, "{case} dropped unanswered");
            let (feed, window) = mpsc::channel();
            drop(window);
            assert_eq!(GuiFrontend { feed, transcript: None }.ask_large_pages(question), Quit, "{case}, no window to ask");
        }

        // The window closes with the question open, the reply still held: the window's state may hold it after Reactor's loop has ended
        let (asked, _reply, _window) = ask(&sign_in);
        std::thread::sleep(ANSWER_WAIT / 2);
        let closed = Instant::now();
        WINDOW_CLOSED.store(true, Ordering::Relaxed);
        assert_eq!(asked.join().unwrap(), Quit, "closed unanswered");
        assert!(closed.elapsed() < 2 * ANSWER_WAIT, "given up after {:?}", closed.elapsed());
        let (asked, _reply, _window) = ask(&grant);
        assert_eq!(asked.join().unwrap(), Quit, "the grant asked once closed");
    }

    /// The exit status is the CLI's for the same end (TODO 29 S6): the sign-out chosen is 0, and the large-page question's quit, or no
    /// answer to it, not run (TODO 113)
    #[test]
    fn a_session_ends_with_the_clis_exit_status() {
        let ran = |status| Ok(SessionEnd::Ran { status, elapsed: Duration::from_secs(60), plan_only: false });
        for status in [RunStatus::Passed, RunStatus::Failed, RunStatus::NotRun, RunStatus::Interrupted] {
            assert_eq!(exit_status(&ran(status)), status);
        }
        assert_eq!(exit_status(&Ok(SessionEnd::SignOutChosen)), RunStatus::Passed, "the sign-out chosen");
        let quit = Ok(SessionEnd::Stopped(tmr::session::Stopped::NeedsLargePages));
        assert_eq!(exit_status(&quit), RunStatus::NotRun, "the large-page question's quit");
        let stopped = Ok(SessionEnd::Stopped(tmr::session::Stopped::Invalid("bad value".to_string())));
        assert_eq!((exit_status(&stopped), exit_status(&Err("bad value".to_string()))), (RunStatus::NotRun, RunStatus::NotRun));
    }

    /// The window's end: the session's status whatever became of the window, interrupted past the grace, not run without Start, and the
    /// window's error, worded by whether it had opened (TODO 29 S6)
    #[test]
    fn the_window_closes_with_the_sessions_status_and_its_own_error() {
        let failed = || Some("Unspecified error (0x80004005)".to_string());
        let ended = |exit_code, error: Option<&str>| Closed { exit_code, error: error.map(str::to_string) };
        assert_eq!(closed(None, true, true, Some(1)), ended(1, None), "a run that found errors");
        assert_eq!(closed(None, true, true, None), ended(3, None), "a session that outlived the grace");
        assert_eq!(closed(None, true, false, None), ended(2, None), "closed before Start");
        assert_eq!(closed(failed(), false, false, None), ended(2, Some("The window couldn't open: Unspecified error (0x80004005)")));
        assert_eq!(
            closed(failed(), true, false, None),
            ended(2, Some("The window failed: Unspecified error (0x80004005)")),
            "failed before Start"
        );
        assert_eq!(
            closed(failed(), true, true, Some(0)),
            ended(0, Some("The window failed: Unspecified error (0x80004005)")),
            "failed during a run that passed: the run's status"
        );
        assert_eq!(closed(failed(), true, true, None), ended(3, Some("The window failed: Unspecified error (0x80004005)")));
    }
}
