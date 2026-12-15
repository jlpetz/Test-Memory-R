//! The command-line front end (TODO 29): the console's logging, a session shown through the CLI's frontend (`render`), and how it ended:
//! the verdict, why setup stopped it, or the one-shot command it named, run on the console. The session itself is the engine's
//! (`tmr::session::run`). Its own crate since S5 of TODO 29, so the engine prints nothing, and the window (`crates/tmr-gui`) doesn't name
//! it: it has a logger of its own, which writes the same log file (`tmr::logfile`).

// Every write to stdout and stderr goes through the console's writer (`console::Writer`), so the goldens capture all of it: no print macro
#![cfg_attr(not(test), deny(clippy::print_stdout, clippy::print_stderr))]
// As the engine's (src/lib.rs): a `// SAFETY:` on every `unsafe` block, and `expect` for `unwrap()`
#![cfg_attr(not(test), warn(clippy::undocumented_unsafe_blocks, clippy::unwrap_used))]

mod console; // the one path to stdout and stderr, the ticker's, and whether stdout is a console
#[cfg(test)]
mod golden; // the console's output against goldens, for the engine/presentation split (TODO 29)
mod notifications; // the active account's notification settings, edited only by an explicit CLI command
mod prompts; // the CLI's questions, over any reader and writer (TODO 29)
mod render; // the CLI's frontend: a session's events as the console shows them (TODO 29)
pub use render::transcript; // the console's text of an event, for the window's Log tab too (TODO 109)
mod renderer; // the engine's reports as the console shows them
pub use renderer::{write_table_body, write_table_with_layout};
pub use table::TableLayout;
mod settings_reset;
mod table; // the console's tables

use std::io::{Write, stdin};
use std::sync::Arc;

use env_logger::Builder;
use tmr::frontend::RunStatus;
use tmr::language::{Language, LanguagePreference, Phrase, system_language};
use tmr::session::SessionEnd;

/// What the engine's reports and the CLI's renders return: the engine's `Result`
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

/// The CLI: a session on the console, `args` the command line (the exe's name first) less tmr.exe's own `--cli`/`--gui`. Returns the exit
/// status for scripts: 0 passed, 1 failed or found errors, 2 stopped before testing, 3 interrupted (`RunStatus::exit_code`). Any error
/// stops TMR before
/// testing, so it exits 2 like every other "stopped before testing" case (`RunStatus::NotRun`);
/// the console gets it once, the log file too. `tmr` alone is its help (`bare_is_help`).
pub fn main(mut args: Vec<String>) -> i32 {
    tmr::frontend::WindowsVersion::detect();
    tmr::runtime_versions::capture_vc();
    let requested = match LanguagePreference::take(&mut args) {
        Ok(language) => language,
        Err(e) => {
            crate::console::eprint(&format!("{e}\n"));
            return RunStatus::NotRun.exit_code();
        }
    };
    if args.iter().skip(1).any(|flag| flag == "--reset-settings") {
        return match settings_reset::run(&args[1..], &mut stdin().lock(), &mut console::stdout()) {
            Ok(status) => status.exit_code(),
            Err(error) => {
                console::eprint(&format!("{error}\n"));
                RunStatus::NotRun.exit_code()
            }
        };
    }
    let language = match requested.unwrap_or_else(LanguagePreference::saved) {
        LanguagePreference::Fixed(language) => language,
        LanguagePreference::System => system_language().unwrap_or_default(),
    };
    let args = bare_is_help(args);
    if args.get(1).is_some_and(|flag| flag == "--notifications") {
        return match notifications::run(&args[2..]) {
            Ok(text) => {
                crate::console::print(&text);
                RunStatus::Passed.exit_code()
            }
            Err(error) => {
                crate::console::eprint(&format!("{error}\n"));
                RunStatus::NotRun.exit_code()
            }
        };
    }
    let flags: Vec<_> = args
        .iter()
        .filter(|a| !matches!(a.as_str(), "--allow-admin" | "--quick-test" | "--cache-latency" | "--ram-latency"))
        .cloned()
        .collect();
    let command = tmr::commands::Command::parse(&flags);
    let log_file = match startup_log(command.as_ref(), tmr::logfile::wanted(&args), tmr::home::initialize, crate::console::eprint) {
        Ok(wanted) => wanted,
        Err(e) => {
            crate::console::eprint(&format!("{e}\n"));
            return RunStatus::NotRun.exit_code();
        }
    };
    // Initialize enhanced logging, with the log file for a session and the commands that change the system (`tmr::logfile::wanted`)
    let calibration = matches!(command, Some(tmr::commands::Command::Calibrate(_)));
    setup_logging(log_file.then(|| if calibration { tmr::logfile::calibration_path() } else { tmr::logfile::path() }));

    crate::console::print(&format!(
        "🚀 Test Memory R (TMR) v{} - {}\n{}\n",
        tmr::BUILD.version,
        if language == Language::English { "High-Performance Memory Testing Tool" } else { language.text(Phrase::Description) },
        "=".repeat(80)
    ));
    // A run's warning comes near its start and again at its end, where neither is missed; a command's help ends with it
    let run = tmr::commands::Command::parse(&args).is_none();
    if run {
        warn_if_classic();
    }

    let program = args.first().cloned().unwrap_or_default();
    let status = match tmr::session::run(args, Arc::new(crate::render::CliFrontend::new(language))) {
        Ok(end) => finish(&end, &program, language),
        Err(e) => {
            report_error(e.as_ref());
            RunStatus::NotRun.exit_code()
        }
    };
    if run {
        warn_if_classic();
    }
    status
}

/// Localized everyday commands precede the full reference, which also covers advanced switches.
fn localized_usage(language: Language) -> String {
    use std::fmt::Write as _;
    let mut output = format!("\n{}\n", language.text(Phrase::Usage));
    for (command, label) in [
        ("--gui", Phrase::GuiHelp),
        ("--gui --demo", Phrase::DemoHelp),
        ("plan=quick", Phrase::QuickHelp),
        ("config=plan.cfg", Phrase::ConfigHelp),
        ("memory=50%-target", Phrase::MemoryHelp),
        ("--show-results run.json", Phrase::ResultsHelp),
    ] {
        let _ = writeln!(output, "  tmr {command:<25} {}", language.text(label));
    }
    let _ = writeln!(output, "\n{}", language.text(Phrase::Reference));
    output
}

/// A privilege grant/removal can complete with console output alone if its usual log is unavailable.
fn startup_log(
    command: Option<&tmr::commands::Command>, wanted: bool, home: impl FnOnce() -> std::result::Result<(), String>, warn: impl FnOnce(&str),
) -> std::result::Result<bool, String> {
    use tmr::commands::Command;
    match command {
        Some(Command::Help(_) | Command::Version | Command::DebugTopology | Command::ShowTopology) => Ok(false),
        Some(Command::SetupLargePages(_) | Command::RemoveLargePages(_)) => {
            if wanted && let Err(e) = home() {
                warn(&format!("Large-page setup will continue without a log file. {e}\n"));
                return Ok(false);
            }
            Ok(wanted)
        }
        _ => home().map(|()| wanted),
    }
}

/// `tmr` alone is `tmr --help`, which exits 0 (TODO 121): a run takes a setting (`tmr plan=stability`), so typing the name, or a check
/// that runs the exe bare (winget's), starts nothing. The window, the engine's other caller, still runs the defaults on an empty box.
fn bare_is_help(mut args: Vec<String>) -> Vec<String> {
    if args.len() == 1 {
        args.push("--help".to_string());
    }
    args
}

/// What the classic console window is told (TODO 121): plain text, as it can't draw an emoji, with `WARNING:` in yellow
const CLASSIC_WARNING: &str = "\x1b[1;33mWARNING:\x1b[0m this is the classic Windows console, which shows TMR's emoji as boxes.
         For the best view, run TMR in Windows Terminal:
         winget install --id Microsoft.WindowsTerminal --source winget
         or https://github.com/microsoft/terminal
";

/// The classic console's warning (`CLASSIC_WARNING`), when stdout is that console (`console::is_classic`), set apart by a blank line. Not
/// blocking, and never in redirected output, which no console shows.
fn warn_if_classic() {
    if crate::console::is_classic() {
        crate::console::print(&format!("\n{CLASSIC_WARNING}\n"));
    }
}

/// The error that stopped a session, as the CLI reports it: `Error: ...` on the console once, and the error in the log file.
fn report_error(e: &dyn std::error::Error) {
    log::error!(target: tmr::logfile::FILE_ONLY_TARGET, "{e}");
    crate::console::eprint(&format!("Error: {e}\n"));
}

/// How the session ended, on the console (`program` the exe's name, for the help an unknown flag shows), and its exit status. A one-shot
/// command runs here.
fn finish(end: &SessionEnd, program: &str, language: Language) -> i32 {
    let status = match end {
        SessionEnd::Command(command) => {
            if let tmr::commands::Command::Help(_) = command
                && language != Language::English
            {
                crate::console::print(&localized_usage(language));
            }
            let status = run_command(command);
            if matches!(command, tmr::commands::Command::Help(_)) {
                warn_if_classic();
            }
            return status;
        }
        SessionEnd::Ran { status, .. } => *status,
        // Nothing ran, as the user chose
        SessionEnd::SignOutChosen => RunStatus::Passed,
        SessionEnd::Stopped(_) => RunStatus::NotRun,
    };
    if let SessionEnd::Ran { status, elapsed, plan_only: false } = end
        && language != Language::English
    {
        let verdict = match status {
            RunStatus::Passed => Phrase::Passed,
            RunStatus::Failed => Phrase::Failed,
            RunStatus::Interrupted => Phrase::Interrupted,
            RunStatus::NotRun => Phrase::NotRun,
        };
        crate::console::print(&format!("\n{}\n", language.verdict(verdict, &format!("{:.1}", elapsed.as_secs_f64()))));
        if *status == RunStatus::Interrupted {
            crate::console::print(&format!("{}\n", language.text(Phrase::StopHint)));
        }
    } else {
        crate::render::show_end(end, program);
    }
    status.exit_code()
}

/// A one-shot command on the console, which a calibration asks whether to save what it measured, and `--show-results` ends with the final
/// summary, the text the console showed at the run's end (`transcript`). Its exit status: 0 done, 2 failed.
fn run_command(command: &tmr::commands::Command) -> i32 {
    if matches!(command, tmr::commands::Command::Calibrate(_)) {
        install_ctrl_c(true);
    }
    let mut confirm = |question: &str| crate::prompts::confirm(&mut stdin().lock(), &mut crate::console::stdout(), question);
    match tmr::commands::run(command, &mut crate::console::stdout(), &mut confirm, &transcript) {
        Ok(status) => status.exit_code(),
        // The console can't be written to
        Err(e) => {
            report_error(&e);
            RunStatus::NotRun.exit_code()
        }
    }
}

/// Ctrl+C from the tests' start (`Setup::Starting`): a first press stops the run gracefully, a second exits. Once a process: a second
/// handler can't be set.
pub(crate) fn take_ctrl_c() {
    install_ctrl_c(false);
}

fn install_ctrl_c(calibrating: bool) {
    // Register CTRL+C handler for graceful shutdown
    // This allows tests to stop at next checkpoint and print final reports A flag of the handler's own, not the engine's
    // SHUTDOWN_REQUESTED: a halt sets that too, and the first CTRL+C after a halt must still be the graceful one.
    let mut pressed = false;
    ctrlc::set_handler(move || {
        if tmr::session::cancel_pending_power() {
            crate::console::print_above("\nPending system action cancelled.\n");
            return;
        }
        if pressed {
            // Second press: the graceful stop is stuck or too slow. Windows frees every page the process holds, large pages included, when
            // it exits. stderr rather than print_above, because a stuck shutdown may be one that is holding the console lock.
            crate::console::eprint(if calibrating {
                "\n\n🛑 CTRL+C again - exiting calibration immediately\n"
            } else {
                "\n\n🛑 CTRL+C again - exiting now, without the final report; the results file keeps only the cycles saved so far\n"
            });
            log::logger().flush();
            // The status Windows itself gives a process killed by CTRL+C, so a script can tell this apart from a run that finished.
            std::process::exit(windows::Win32::Foundation::STATUS_CONTROL_C_EXIT.0);
        }
        pressed = true;
        // Above the progress ticker, which this thread would otherwise print into the middle of.
        crate::console::print_above(if calibrating {
            "\n🛑 CTRL+C received - stopping calibration at the next checkpoint. Press CTRL+C again to exit immediately.\n"
        } else {
            "\n🛑 CTRL+C received - initiating graceful shutdown...\n\
			 \x20  Tests will stop at next checkpoint and print final report\n\
			 \x20  (Press CTRL+C again to exit immediately, without the report; the results file keeps only the cycles saved so far)\n\n"
        });
        tmr::request_stop();
    })
    .expect("Error setting CTRL+C handler");
}

/// The console's logging: whether stdout is a console, and its VT escape processing, then env_logger, each record above the ticker, in
/// colour on a console, and with `log_file` in the log file too (`tmr::logfile`).
fn setup_logging(log_filename: Option<std::path::PathBuf>) {
    // Whether stdout is a console, and its VT escape processing, for the log colours and the progress ticker (see console.rs).
    crate::console::init();

    // The records the log file gets and the ones the console shows, as the window's logger has them too
    let levels = tmr::logfile::levels();

    // Whether the log file is open, so the line below says so only when it is
    let opened = log_filename.as_ref().is_some_and(|log_filename| {
        // Create logs directory if it doesn't exist
        if let Err(e) = tmr::logfile::create_dir() {
            crate::console::eprint(&format!("Warning: Failed to create logs directory: {}\n", e));
        }
        // Initialize file logger for dual logging
        tmr::logfile::open(log_filename)
            .inspect_err(|e| crate::console::eprint(&format!("Warning: no log file, {}: {e}\n", log_filename.display())))
            .is_ok()
    });

    // Set up env_logger for console with original nice formatting (colors + module info)
    let (shown, most) = (levels.clone(), levels.most());
    Builder::new()
        .filter_level(most)
        .format(move |buf, record| {
            // Write to console with original env_logger format. `LogSink` below prints it above the progress ticker, so the two never
            // merge. A record the console doesn't show writes nothing here, and `LogSink` drops an empty write; one of the run's own
            // lines shows as its time and its text (TODO 105).
            let console_result = if tmr::logfile::is_shown_target(record.target()) {
                writeln!(buf, "{}", tmr::logfile::shown_line(record))
            } else if !shown.shows(record) {
                Ok(())
            } else {
                // Each line of a record its prefix (`tmr::logfile::prefixed`): a rescan's lines are one record (TODO 105)
                let prefix = format!(
                    "\x1b[{}m[{} {} {}]\x1b[0m",
                    match record.level() {
                        log::Level::Error => "31", // Red
                        log::Level::Warn => "33",  // Yellow
                        log::Level::Info => "32",  // Green
                        log::Level::Debug => "36", // Cyan
                        log::Level::Trace => "35", // Magenta
                    },
                    // Plain local time, no zone marker. This used to be `…%SZ` on a `Local::now()` — printing local while claiming UTC,
                    // which was the actual bug. A bare stamp claims nothing, which is both honest and easier to read; the zone is stated
                    // once in the log file's header for anything that gets archived. Matches the file format.
                    chrono::Local::now().format("%Y-%m-%d %H:%M:%S"),
                    record.level(),
                    record.module_path().unwrap_or("unknown")
                );
                buf.write_all(tmr::logfile::prefixed(&prefix, &record.args().to_string()).as_bytes())
            };

            // Also write to file without colors
            if shown.to_file(record) {
                tmr::logfile::write(record);
            }

            console_result
        })
        // Through the console module, so a log line can never land inside the progress ticker. A pipe target gets no colour detection of
        // its own (env_logger would strip the escapes above), so decide here, from the process's flag: colours on a console, none when
        // redirected.
        .target(env_logger::Target::Pipe(Box::new(crate::console::LogSink)))
        .write_style(if crate::console::is_console() { env_logger::WriteStyle::Always } else { env_logger::WriteStyle::Never })
        .init();

    // The banner says the version on the console; where the log is, the run's own output (TODO 105)
    log::info!(target: tmr::logfile::FILE_ONLY_TARGET, "TMR v{} started", tmr::BUILD.version);
    if let Some(log_filename) = log_filename.filter(|_| opened) {
        log::info!(target: tmr::logfile::SHOWN_TARGET, "📝 Log file: {} ({})", log_filename.display(), levels.described());
    }
}

#[cfg(test)]
mod tests {
    use tmr::commands::Command;

    use crate::golden::{capture, check, turn};

    #[test]
    fn privilege_commands_work_when_the_home_is_unavailable() {
        for command in [Command::SetupLargePages(vec![]), Command::RemoveLargePages(vec![])] {
            let mut text = String::new();
            assert_eq!(super::startup_log(Some(&command), true, || Err("storage unavailable".into()), |s| text.push_str(s)), Ok(false));
            assert!(text.contains("storage unavailable"));
            assert_eq!(super::startup_log(Some(&command), false, || panic!("no log requested"), |_| panic!()), Ok(false));
        }
        assert!(super::startup_log(None, false, || Err("storage unavailable".into()), |_| panic!()).is_err());
    }

    /// TODO 72: `--show-results` on the console, each case after a `## case` line with its exit status: a run that finished, by this build,
    /// one that never finished, by another, and one saved at the end of setup and not after (`tmr::test_support::results_file_*`), each its
    /// first lines and then the final summary as the console showed it at the run's end (the Reporter's test of the summary saved and
    /// loaded shows it the same text); and a file that doesn't load, with why. The first lines of every other ending are the engine's
    /// golden (`show_results_heads`), as are the usage and a file that isn't there (`commands`).
    #[test]
    fn show_results_prints_as_its_golden() {
        // The results files are built with this machine's detections, which log at their first use
        let _turn = turn();
        let (finished, never_finished) = (tmr::test_support::results_file_finished(), tmr::test_support::results_file_never_finished());
        let from_setup = tmr::test_support::results_file_from_setup();
        let unreadable = tmr::test_support::test_home().join("unreadable-result.json");
        std::fs::write(&unreadable, r#"{"metadata": {"tmr_version": "0.1.0"}}"#).expect("a temp file");
        let unreadable = unreadable.to_str().expect("a UTF-8 temp path").to_string();
        let cases = [
            ("a run that finished", &finished.path),
            ("a run that never finished", &never_finished.path),
            ("a run saved at the end of setup", &from_setup.path),
            ("a file that doesn't load", &unreadable),
        ];
        let mut text = String::new();
        for (case, path) in cases {
            let command = Command::ShowResults(["tmr.exe", "--show-results", path].map(String::from).to_vec());
            let (status, printed) = capture(|| crate::run_command(&command));
            text += &format!("## {case}: exit {status}\n{}", printed.replace(path.as_str(), "<file>"));
        }
        let _ = std::fs::remove_file(&unreadable);
        check("show_results", &text);
    }

    /// TODO 121: `tmr` alone is its help, which exits 0, so a check that runs the exe bare (winget's) sees nothing run and nothing fail;
    /// with any argument the command line is left as it is
    #[test]
    fn tmr_alone_is_its_help_which_exits_0() {
        let args = |args: &[&str]| args.iter().map(|arg| arg.to_string()).collect::<Vec<_>>();
        let bare = crate::bare_is_help(args(&["tmr.exe"]));
        assert_eq!(bare, args(&["tmr.exe", "--help"]));
        assert_eq!(crate::bare_is_help(args(&["tmr.exe", "plan=stability"])), args(&["tmr.exe", "plan=stability"]));
        let command = Command::parse(&bare).expect("--help is a command");
        let (status, printed) = capture(|| crate::run_command(&command));
        assert_eq!(status, 0);
        assert!(printed.contains("USAGE:"), "{printed}");
    }
}
