//! The one-shot commands (TODO 29): `--help`, `--version`, `--create-demo-configs`, `--compare-results`, `--show-results`, `--sanitize`,
//! `--sanitize-single`, `--debug-topology`, `--show-topology`, `--setup-large-pages`, `--remove-large-pages`, the calibrations and
//! `--show-calibration`, what they stored. A session that is handed one returns it (`session::SessionEnd::Command`), past the parameters
//! every session reads first (`core-priority=` types the topology the topology commands show); its caller runs it here, writing to a
//! writer of its own. The CLI does, on the console; the window doesn't offer them.
//!
//! A calibration asks whether to save what it measured over what tmr-cfg.json holds. That question is the caller's to put: it passes
//! `confirm`, which gets the question and says yes or no, unless the command line has answered it already (`--yes`, `--no-save`:
//! `SaveChoice`). `--show-results` ends with a run's final summary, a report whose tables the caller renders: it passes `text`, which gives
//! the text it shows for an event, as for a run's (TODO 72).

pub mod history;

use std::io::{self, Write};

use crate::frontend::{Event, Run};
use crate::progress::{ErrorCounts, RunOutcome};
use crate::reporting::models::FinalTestSummaryReport;
pub use crate::results::{ResultFileIdentity, has_run_id, result_file_identity};
use crate::results::{TestRunMetadata, TestRunResult};
use crate::runner::RunStatus;

/// A one-shot command, as the command line names it after the session's own parameters.
pub enum Command {
    /// `--create-demo-configs`: two demo configs in the configs folder in TMR's home
    DemoConfigs,
    /// `--check-config <settings|plan> <file> [unknown=accept|warn|halt]`: one JSON file, read only.
    CheckConfig(Vec<String>),
    ExportPlan(Vec<String>),
    /// `--compare-results <baseline.json> <current.json> [output.json]`: the command line, the exe's name first
    Compare(Vec<String>),
    /// `--show-results <results.json>`: the command line, the exe's name first
    ShowResults(Vec<String>),
    /// `--sanitize <results.json | log>`: copies of a run's results file and its log without its serials, accounts and names
    /// (`sanitize::sanitize`): the command line, the exe's name first
    Sanitize(Vec<String>),
    /// `--sanitize-single <results.json | log>`: a copy of that one file without them, its pair not looked for
    /// (`sanitize::sanitize_single`): the command line, the exe's name first
    SanitizeSingle(Vec<String>),
    /// `--debug-topology`: every topology detector, alone and as Auto's cascade
    DebugTopology,
    /// `--show-topology`: each core's type, scheduling class, NUMA node and CPUs
    ShowTopology,
    /// `--setup-large-pages [User:<name> | Group:<name>]`: grant the right large pages need, to the account TMR runs as or the user or
    /// group named, and check it (TODO 113): the command line, the exe's name first
    SetupLargePages(Vec<String>),
    /// `--remove-large-pages [User:<name> | Group:<name>]`: remove that right, from the account TMR runs as or the user or group named:
    /// the command line, the exe's name first
    RemoveLargePages(Vec<String>),
    /// `--calibrate-cache`, `--calibrate-seal`, `--calibrate-all`: the command line, the exe's name first, then
    /// the command
    Calibrate(Vec<String>),
    /// `--show-calibration`: the cache and seal calibrations tmr-cfg.json holds, and whether each is this machine's: the command line, the
    /// exe's name first
    ShowCalibration(Vec<String>),
    /// `--help`: the exe's name, as the usage lines give it
    Help(String),
    /// `--version`
    Version,
}

impl Command {
    /// The command `args` (the exe's name first) names with its first argument, if it names one. Public for the console, which tells a
    /// run from a one-shot command before the session starts (its classic-console warning, TODO 121).
    pub fn parse(args: &[String]) -> Option<Command> {
        if args.iter().skip(1).any(|arg| arg == "--export-plan") {
            return Some(Command::ExportPlan(args.to_vec()));
        }
        if args.len() > 1 {
            match args[1].as_str() {
                "--create-demo-configs" => return Some(Command::DemoConfigs),
                "--check-config" => return Some(Command::CheckConfig(args.to_vec())),
                "--compare-results" => return Some(Command::Compare(args.to_vec())),
                "--show-results" => return Some(Command::ShowResults(args.to_vec())),
                "--sanitize" => return Some(Command::Sanitize(args.to_vec())),
                "--sanitize-single" => return Some(Command::SanitizeSingle(args.to_vec())),
                "--debug-topology" => return Some(Command::DebugTopology),
                "--show-topology" => return Some(Command::ShowTopology),
                // --cache-latency and --ram-latency are no commands: they pick tests for the run
                "--setup-large-pages" => return Some(Command::SetupLargePages(args.to_vec())),
                "--remove-large-pages" => return Some(Command::RemoveLargePages(args.to_vec())),
                // The calibrations (TODO 99 adds the seal's width): each measures, shows what it found and saves it to tmr-cfg.json after a
                // prompt
                "--calibrate-cache" | "--calibrate-seal" | "--calibrate-all" | "--calibrate-curve" => {
                    return Some(Command::Calibrate(args.to_vec()));
                }
                "--show-calibration" => return Some(Command::ShowCalibration(args.to_vec())),
                "--help" | "-h" | "/?" | "-?" => return Some(Command::Help(args[0].clone())),
                "--version" | "-v" => return Some(Command::Version),
                _ => {}
            }
        }
        None
    }

    /// A command `args` names past the first argument, where `parse` doesn't look: the session refuses it rather than run the tests
    /// (`tmr memory=50% --help`)
    pub(crate) fn named_later(args: &[String]) -> Option<&str> {
        args.iter().skip(2).map(String::as_str).find(|arg| Self::parse(&[String::new(), arg.to_string()]).is_some())
    }
}

/// An idle GUI launch can publish an app-start event. Utility, preview and settings invocations must remain usable with hooks enabled.
pub fn allows_app_start(args: &[String]) -> bool {
    Command::parse(args).is_none()
        && Command::named_later(args).is_none()
        && !args.iter().skip(1).any(|arg| matches!(arg.as_str(), "--demo" | "--notifications" | "--reset-settings" | "--startup-debug"))
}

/// Runs `command`, writing what it shows to `out`; a calibration asks `confirm` whether to save what it measured, and `--show-results` has
/// `text` give the final summary's text, the text the caller shows for that event at a run's end (the CLI's `transcript`). Returns
/// `Passed` when it did what it was asked, `NotRun` when it failed: exit statuses 0 and 2 (`RunStatus::exit_code`), as `--help` gives them.
pub fn run(
    command: &Command, out: &mut dyn Write, confirm: &mut dyn FnMut(&str) -> bool, text: &dyn Fn(&Event) -> String,
) -> io::Result<RunStatus> {
    match command {
        Command::DemoConfigs => return demo_configs(out),
        Command::CheckConfig(args) => return crate::config_check::run(args, out),
        Command::ExportPlan(args) => {
            return match crate::manifest::export(args) {
                Ok(path) => {
                    writeln!(out, "Exported plan to {path}")?;
                    Ok(RunStatus::Passed)
                }
                Err(reason) => {
                    writeln!(out, "{reason}")?;
                    Ok(RunStatus::NotRun)
                }
            };
        }
        Command::Compare(args) => return compare(args, out),
        Command::ShowResults(args) => return show_results(args, out, text),
        Command::Sanitize(args) => return sanitize(args, false, out),
        Command::SanitizeSingle(args) => return sanitize(args, true, out),
        Command::DebugTopology => {
            writeln!(out, "🔍 Debugging CPU Topology Detection")?;
            crate::cpu_topology::debug_topology_detection(out)?;
        }
        Command::ShowTopology => {
            writeln!(out, "🔍 Complete CPU Topology Mapping")?;
            crate::cpu_topology::show_complete_topology_mapping(out)?;
        }
        // The command is the request: it grants (or removes) without asking, as a session doesn't (`session::run`)
        Command::SetupLargePages(args) => {
            use crate::memory::large_page_setup::{Change, ThisMachine, run};
            return run(Change::Grant, args, &mut ThisMachine::new(), out);
        }
        Command::RemoveLargePages(args) => {
            use crate::memory::large_page_setup::{Change, ThisMachine, run};
            return run(Change::Remove, args, &mut ThisMachine::new(), out);
        }
        Command::Calibrate(args) => {
            return calibrate(args, out, confirm, &std::sync::Arc::new(crate::progress::ProgressTracker::new()), None);
        }
        Command::ShowCalibration(args) => return show_calibration(args, out),
        Command::Help(program_name) => help(out, program_name)?,
        Command::Version => {
            writeln!(out, "Test Memory R (TMR) version {}", crate::BUILD.version)?;
            writeln!(out, "High-Performance Memory Testing Tool with TM5 Compatibility")?;
            writeln!(out, "Three-Stage Memory Architecture with Comprehensive Testing")?;
        }
    }
    Ok(RunStatus::Passed)
}

/// The complete help text, `program_name` the exe's name in its usage lines (`program_stem`): `--help`'s, and what follows an unknown
/// flag's error. No banner: the console prints its own before either. Every comment starts at one column (`entry`, TODO 121).
pub fn help(out: &mut dyn Write, program_name: &str) -> io::Result<()> {
    let program_name = program_stem(program_name);
    let cmd = |out: &mut dyn Write, args: &str, comment: &str| entry(out, format!("{program_name} {args}").trim_end(), comment);
    writeln!(out)?;
    writeln!(out, "USAGE:")?;
    cmd(out, "", "This help, in a console (a double-click opens the window)")?;
    cmd(out, "plan=stability", "Run the defaults: any setting starts a run")?;
    cmd(out, "--gui", "Open the window, any parameters given in its box; where it can't open, it says why")?;
    cmd(out, "--gui --start", "  ...and start the run as it opens")?;
    cmd(out, "--gui --demo", "Open the interactive demo with simulated test, seal and WHEA errors")?;
    cmd(out, "--language=system", &format!("Windows display language, or choose {}", crate::language::supported_list()))?;
    cmd(out, "--gui --no-update-check", "Skip the automatic release check on this launch")?;
    cmd(out, "--cli", "The console, not the window, as any setting gives; alone, this help")?;
    cmd(out, "config=test.json", "Load modern JSON config (v2.0)")?;
    cmd(out, "config=legacy.cfg", "Load legacy TestMem5 config (v1.0)")?;
    cmd(out, "--create-demo-configs", "Create demo configuration files")?;
    cmd(out, "--reset-settings [--yes]", "Restore preferences and keep a recoverable copy. Use --yes to skip confirmation.")?;
    cmd(out, "--notifications", "Show this account's notification switch and the actions for each event")?;
    cmd(out, "--notifications on|off", "Enable or mute the account's selected actions")?;
    cmd(out, "--notifications reset", "Restore default sounds, clear all other actions and turn notifications off")?;
    cmd(out, "--notifications capabilities", "Show available Windows power actions for this account and machine")?;
    writeln!(out, "  {program_name} --notifications <app-start|test-start|first-error|end> [sound=off|built-in|PATH] [command=off|PATH]")?;
    more(out, "Use an absolute local media path for sound or an EXE/PS1 path for a command. Quote paths containing spaces.")?;
    writeln!(out, "  {program_name} --notifications end [pass-sound=inherit|off|built-in|PATH] [fail-sound=inherit|off|built-in|PATH]")?;
    more(out, "Override the end sound for a pass or failure. Inherit uses the usual end sound, which also plays for a stop or no test.")?;
    writeln!(out, "  {program_name} --notifications <app-start|test-start> uefi=off|scoped|keep")?;
    more(out, "Enter UEFI on the next boot. Scoped clears TMR's request on orderly exit, keep leaves it armed.")?;
    writeln!(out, "  {program_name} --notifications first-error power=ACTION")?;
    writeln!(out, "  {program_name} --notifications end [pass-power=ACTION] [fail-power=ACTION]")?;
    more(out, "ACTION: off, shutdown, restart, sleep, hibernate or restart-uefi.")?;
    writeln!(out, "  {program_name} --check-config <settings|plan> <file> [unknown=accept|warn|halt]")?;
    more(out, "Check a JSON file without running tests or saving changes (default: accept)")?;
    cmd(out, "[plan=NAME | config=FILE] --export-plan FILE.tmrplan.json", "Save a portable plan without starting the tests")?;
    writeln!(out, "  {} --compare-results baseline.json current.json [output.json]", program_name)?;
    more(out, "Compare two test results (here, or in the results folder)")?;
    cmd(out, "--show-results results.json", "How a run ended, then its final summary (here, or in the results folder)")?;
    cmd(out, "--sanitize results.json", "Copies of a run's results file and its log, to post: no serials, UUID,")?;
    more(out, "  fingerprints, SIDs, or user, account and PC names; either file names the pair")?;
    cmd(out, "--sanitize-single x.log", "  ...or one file alone, a results file or a log, its pair not looked for: the")?;
    more(out, "  same, as far as that file shows them; it says what only the other file has")?;
    cmd(out, "--setup-large-pages", "Grant 'Lock pages in memory' to you (as administrator), then sign out and in")?;
    writeln!(out, "  {} --setup-large-pages Group:Administrators", program_name)?;
    more(out, "  ...or to a group or another user: Group:<name>, User:<name>")?;
    more(out, "  (DOMAIN\\name, or .\\name for this PC's; quote a name with spaces)")?;
    cmd(out, "--remove-large-pages", "Remove it from you, or from the Group:<name> or User:<name> given")?;
    cmd(out, "--calibrate-cache", "Measure the cache tiers' sizes, finer around each edge; saved to tmr-cfg.json after a prompt")?;
    cmd(out, "--calibrate-curve", "Check the calibration's curve: the L3 against it on k cores of each L3 (saves nothing)")?;
    more(out, "  (k: an L3 of up to 8 cores, every count; a larger one, 1-4, 6, 8, 12, 16, 24 ... all),")?;
    more(out, "  one thread a core, then both")?;
    cmd(out, "--calibrate-seal", "Time the seal's fill and check at each width, one thread; seal-width=auto")?;
    more(out, "  then runs the fastest (a narrower one if it is as fast)")?;
    cmd(out, "--calibrate-all", "--calibrate-cache, then --calibrate-seal (maxpage= sets both's page size)")?;
    cmd(out, "--calibrate-cache --yes", "  any calibration: --yes saves without asking, --no-save keeps what is")?;
    more(out, "  stored; with neither it asks, and saves if no answer can come")?;
    cmd(out, "--calibrate-all --output x.json", "  --calibrate-cache or -all: also writes the cache tiers it measured to x.json, here")?;
    cmd(out, "--show-calibration", "What the calibrations stored (the cache tiers, the seal's widths), and whether")?;
    more(out, "  each is this machine's, which a run takes")?;
    cmd(out, "--show-calibration <file.calibration.json>", "Inspect a saved working-set curve, its tier picks and every probe")?;
    cmd(out, "plan=stability", "The stability tests at the widest width (or width=): the default plan")?;
    cmd(out, "plan=quick", "The stability tests once")?;
    cmd(out, "plan=widths", "Every width of the tests that have them, side by side")?;
    cmd(out, "plan=perf", "Latency and bandwidth")?;
    cmd(out, "plan=all", "Every test in the suite; test= alone picks from it")?;
    cmd(out, "--quick-test", "plan=quick, reserving 60% of available memory")?;
    cmd(out, "--ram-latency", "Run DRAM latency tests (6 tests)")?;
    cmd(out, "--cache-latency", "Run full cache hierarchy latency tests (12 tests)")?;
    cmd(out, "test=Spd-*", "Run tests matching pattern (glob wildcards)")?;
    cmd(out, "test=Sleep", "Keep the recorder running with sleeping workers for 30 seconds per suite cycle")?;
    cmd(out, "test=Mem-Mirror*,Lat-L3-*", "Run multiple patterns (comma-separated)")?;
    cmd(out, "config=x.cfg --startup-debug", "Print the memory and test plan; allocate no test memory, run nothing")?;
    cmd(out, "--version", "Show version information")?;
    cmd(out, "--show-topology", "Show CPU Topology Mapping for debugging")?;
    cmd(out, "--debug-topology", "Runs multiple CPU Topology checks to debug if one works better")?;
    writeln!(out)?;
    writeln!(out, "COMMAND LINE PARAMETERS:")?;
    writeln!(out, "  Memory amounts below are before per-worker rounding.")?;
    entry(out, "memory=20%", "Keep 20% of currently available RAM free and test the other 80%")?;
    entry(out, "memory=8GiB", "Shorthand for memory=8GiB-from-available")?;
    entry(out, "memory=2048MB", "TM5 shorthand for memory=2GiB-from-available (2048 MiB)")?;
    entry(out, "memory=10%-from-available", "Keep 10% of currently available RAM free and test the other 90%")?;
    entry(out, "memory=8GiB-from-available", "Leave 8 GiB free in addition to RAM already in use")?;
    entry(out, "memory=8GiB-from-total", "Leave 8 GiB of installed RAM outside the test, including RAM already in use")?;
    entry(out, "memory=8GiB-target", "Test 8 GiB in total across all workers")?;
    entry(out, "cycles=5", "Run 5 complete test cycles")?;
    entry(out, "duration=600", "Maximum 10 minutes runtime")?;
    entry(out, "cpus=50%", "Use 50% of available CPUs, from the front of the core order:")?;
    more(out, "  each L3's cores by Windows' core priority, the L3s in turn")?;
    entry(out, "cpus=4", "  ...or a count of them")?;
    entry(out, "cputype=cores", "Use physical cores (vs threads/SMT)")?;
    entry(out, "skip-cores=1", "Leave out the last N cores in the core order, the weakest")?;
    more(out, "  (default: 1, for the system's responsiveness)")?;
    entry(out, "skip-cores=25%", "  ...or a share of the cores, from the end too (never every core)")?;
    entry(out, "skip-cores=0-7", "  ...or the cores numbered A-B (isolate a memory domain/CCD)")?;
    entry(out, "cpu-stride=2", "Take the cores by number instead of the core order, every Nth")?;
    entry(out, "cpu-stride=even", "  ...or the count spread evenly over them (1: packed); core types too")?;
    entry(out, "--disable-pinning", "Disable CPU thread pinning")?;
    entry(out, "priority=above-normal", "Worker priority: normal, above-normal (default), high, realtime")?;
    more(out, "  Overrides the plan priority, which overrides the saved worker priority.")?;
    more(out, "  realtime is THREAD_PRIORITY_TIME_CRITICAL, the top of the")?;
    more(out, "  normal range (not the realtime class); leave a core free with it")?;
    entry(out, "window-priority=high", "Window thread priority: normal, above-normal, high, realtime")?;
    more(out, "  GUI only. Overrides the saved window priority (default: follow workers).")?;
    entry(out, "hugechunk=1GiB", "First 1GB-page request size, halved on refusal (power of two, >= 1GiB)")?;
    entry(out, "largechunk=128MiB", "First 2MB-page request size, halved on refusal (default 128MiB)")?;
    entry(out, "largefloor=16MiB", "Smallest 2MB-page request (16MiB-1GiB)")?;
    let rounding = crate::memory::allocation_strategy::ShareRounding::default();
    entry(
        out,
        &format!("blkroundtarget={}MiB", rounding.step_bytes / crate::constants::BYTES_PER_MIB),
        "Per-worker rounding defaults to largefloor. Huge-only runs use whole GiB.",
    )?;
    more(out, "  Set a multiple of the applicable floor up to the largest chunk.")?;
    entry(out, &format!("blkround={}", rounding.direction), "Default rounding direction. Choose up, down or nearest (ties round up).")?;
    let cap = crate::memory::stitched::TAIL_PERCENT;
    entry(out, "minpage=large", "Smallest page the run takes: huge (1GB), large (2MB; a thread short")?;
    more(out, "  of them stops the run), reg-lock (the default: 4KB pages where the larger run short,")?;
    more(out, &format!("  locked in RAM, up to {cap}% of a thread; short by more, the run stops) or reg-page"))?;
    more(out, "  (4KB pages, pageable, for whatever the larger leave); 2MB and 1GB pages need the")?;
    more(out, "  large-page privilege")?;
    entry(out, "maxpage=large", "Largest page it asks for: reg-page, large or huge (the default)")?;
    more(out, "  (minpage=reg-page maxpage=reg-page: 4KB pages, without asking)")?;
    entry(out, "channels=2", "Memory channels, for TM5 SimpleTest's stride (channels x Parameter - 1")?;
    more(out, "  lines); default: the config's, else 2")?;
    entry(out, "record=compact", "What the run keeps: full (every thread's rows, indented; the default), compact (the erring")?;
    more(out, "  threads' rows only, unindented: long runs), off (no results file, no log file)")?;
    entry(
        out,
        "live=off",
        "Record the whole run in one JSONL file. Defaults on with full or compact. Use record=off live=on for history alone.",
    )?;
    entry(out, "live-keep=latest", "Keep logs/Live.jsonl (latest, default) or a separate file for each run (paired).")?;
    entry(out, "wait-for-feeds=on", "Wait for enabled feeds before allocation or calibration (on/off, default off).")?;
    entry(out, "sensor-scope=light", "Collect CPU and DIMM readings and selected rails (light), or all published sensors (full).")?;
    entry(out, "zen-transport=file", "Read ZenTimings via file (default) or named-pipe.")?;
    entry(out, "lhm-transport=http", "Read LibreHardwareMonitor via http (default) or named-pipe.")?;
    entry(out, "auto-detect=on", "Enable companion inputs (on/off). Choose each feed below.")?;
    entry(out, "zen-timings=on", "Read applied ZenTimings timings at run start (on/off).")?;
    entry(out, "zen-sensors=on", "Read live ZenTimings sensors (on/off).")?;
    entry(out, "lhm-sensors=on", "Read live LibreHardwareMonitor sensors (on/off).")?;
    entry(out, "zen-start=on", "Start ZenTimings if needed before feed discovery (default off).")?;
    entry(out, "lhm-start=on", "Start LibreHardwareMonitor if needed before feed discovery (default off).")?;
    entry(out, "zen-close-on-exit=on", "Close ZenTimings on exit if TMR started it (default on).")?;
    entry(out, "lhm-close-on-exit=on", "Close LibreHardwareMonitor on exit if TMR started it (default on).")?;
    entry(
        out,
        "zen-priority=tmr+1",
        "ZenTimings process class: normal, above-normal, high, realtime or tmr-2 through tmr+2 (default tmr+1).",
    )?;
    entry(out, "lhm-priority=tmr+1", "LHM process class: normal, above-normal, high, realtime or tmr-2 through tmr+2 (default tmr+1).")?;
    entry(out, "zen-interval-ms=match", "ZenTimings pipe refresh: match recorder cadence (default), or 1000 to 60000 milliseconds.")?;
    entry(out, "lhm-interval-ms=match", "Enhanced LHM launch interval: match (default), or 250, 500, 1000, 2000, 5000 or 10000 ms.")?;
    entry(out, "feed-wait-seconds=30", "Shared deadline in seconds for enabled feeds. Start as soon as they are ready.")?;
    entry(
        out,
        "fail-on-timeout=on",
        "With wait-for-feeds on, stop if a feed times out or the enabled recorder cannot start (default off).",
    )?;
    entry(out, "errors=halt", "Error handling (log/halt/panic)")?;
    entry(out, "errors=halt:100", "  ...or stop the run once it has found 100 errors, about: counted twice a second")?;
    entry(out, "seal=tmr", "Seal: check and reseal around every chunk (tmr, the default; tm5; off)")?;
    entry(out, "seal-width=auto", "Seal kernels' SIMD width (auto, 128, 256, 512); unset, width='s;")?;
    more(out, "  auto is --calibrate-seal's width on this machine, else 256")?;
    entry(out, "width=auto", "SIMD width of the tests that pick theirs at run time (the -Auto")?;
    more(out, "  tests, Mem-Sequence, the Bench pairs) and of the seal: auto (the")?;
    more(out, "  widest the CPU has; the seal its own auto), 128, 256 or 512")?;
    more(out, "  (refused if the CPU lacks it). Mem-Sequence has no 128 and runs")?;
    more(out, "  at 256; -128/-256/-512 tests keep theirs")?;
    entry(out, "mirror=whole", "Mirror tests: one mirror over each chunk (the default)")?;
    entry(out, "mirror=subblocks:4", "  ...each chunk in 2 or 4 parts, mirrored in lockstep")?;
    entry(out, "mirror=jump:510", "  ...128 B swaps every (N+1) x 128 B (TM5 MirrorMove128)")?;
    entry(out, "load-levels=25%,50%,75%", "Lat-Turnaround-DRAM's matched loads (the default): shares of")?;
    more(out, "  the lower flat-out peak, or MiB/s pinned, 1-8 of them; its report")?;
    more(out, "  prints the pin of a run's (load-levels=4029,8059,12088)")?;
    entry(out, "load-pairs=5", "The loaded latency tests' ABBA pairs at each load, 1-50 (default")?;
    more(out, "  3 for Lat-Loaded-DRAM, 5 for Lat-Turnaround-DRAM)")?;
    entry(out, "load-window-ms=1000", "Their timed window, each after a 0.2 s settle: 10-60000 ms")?;
    entry(out, "latency-threads=all", "Which threads measure the Lat-*-Read tests and the write latency:")?;
    more(out, "  all (the default; the -Clean ones and the write clean), clean (as")?;
    more(out, "  many to an L3 as keep its chase in the L3, one for DRAM; the rest")?;
    more(out, "  sit out), or a count")?;
    entry(out, "latency-hits=88%", "clean's target: the chase's estimated share in the L3")?;
    entry(out, "latency-cores=ranked", "Which cores measure first: ranked (the run's order), performance")?;
    more(out, "  or efficiency (as TMR types them; core-priority=hybrid on an 8500G)")?;
    entry(out, "pattern-mode=0", "Pattern mode: 0-2 (TM5's), 10, 11, 13, 20, 30 (TMR's), or a native")?;
    more(out, "  family alone on SimpleTest: 15 ident, 16 random, 17 linepair,")?;
    more(out, "  21 lines, 31 switch, 32 quiet, 33 header; unset, SimpleTest runs")?;
    more(out, "  native programs (doc/pattern_spec.md)")?;
    entry(out, "sequence=W,2R,RW,2R@random", "Mem-Sequence's passes: W writes, R reads, RW reads and writes each line;")?;
    more(out, "  a count before, an @order after (spaces or commas between)")?;
    entry(out, "order=random", "Mem-Sequence's order where a step names none: forward, reverse, random,")?;
    more(out, "  stride (TM5's, from a config entry's parameter)")?;
    entry(out, "patterns=legacy", "A TM5 .cfg's SimpleTest modes as TMR's numbered modes, not native")?;
    more(out, "  programs (default native), to compare the two")?;
    entry(out, "seed=0x1234", "The native patterns' run seed (default: from the clock, logged and")?;
    more(out, "  saved in the results), to replay a run's bytes")?;
    entry(out, "beat=32", "Transfer width the switch pattern flips at: auto (SMBIOS, the")?;
    more(out, "  default), 16 (LPDDR4/5/5X), 32 (DDR5), 64 (DDR4), or a memory")?;
    more(out, "  type (ddr4, ddr5, lpddr5, ...); 12 (lpddr6) and 24 (ddr6) are")?;
    more(out, "  models: TMR hasn't verified their packet maps")?;
    entry(out, "rescan=off", "A failed check isn't rescanned to name each bad word (default on;")?;
    more(out, "  off counts one error a failed check, for runs with many errors)")?;
    entry(out, "verify-reps=5", "Verify passes per write (TM5 retention stress: 5)")?;
    entry(out, "test-reps=3", "Test op repetitions per write (MirrorMove round-trips)")?;
    entry(out, "write-read-cycles=4", "Write+verify cycles per chunk (TM5 SimpleTest: 4)")?;
    entry(out, "topology=windowsv2", "Core types from one detector alone (default auto, the cascade):")?;
    more(out, "  windows efficiency class, windowsv2 Windows' core priority,")?;
    more(out, "  cpuid L3 size per core, amd AMD's CPUID core type")?;
    entry(out, "core-priority=hybrid", "Hybrid CPUs that report no core types (e.g. Ryzen 8500G):")?;
    more(out, "  Windows' higher-priority cores are P-cores (default: equal);")?;
    more(out, "  labels only: the core order is the priority's either way")?;
    entry(out, "calibrate=auto", "The cache calibration: measured before the tests when none is stored (default)")?;
    entry(out, "calibrate=recheck", "  ...and a stored one probed first, about 15 s, measured again if it has drifted")?;
    entry(out, "calibrate=always", "  ...measured before every run's tests")?;
    entry(out, "calibrate=off", "  ...none: sizes from CPUID, and the seal's width from its rule")?;
    entry(out, "--allow-admin", "Start an elevated test without the confirmation prompt (required for unattended runs)")?;
    entry(out, "--allow-unprotected", "Elevated, use locations other accounts can change: TMR's home, companions, scripts")?;
    more(out, "  WARNING: TMR runs as administrator what those accounts put there")?;
    entry(out, "--serials", "Keep the DIMMs' serials, the system's UUID and the machine's fingerprints in the")?;
    more(out, "  output, log and results (left out by default)")?;
    writeln!(out)?;
    writeln!(out, "CONFIG FILE OVERRIDES:")?;
    writeln!(out, "  All parameters can override config file values:")?;
    writeln!(out, "    {} config=test.json cycles=1 skip-cores=0 memory=4GiB", program_name)?;
    writeln!(out)?;
    writeln!(out, "LOGGING:")?;
    entry(out, "RUST_LOG=info", "What the console shows and the log file takes (error/warn/info/debug/trace)")?;
    more(out, "Without it: the console warnings (a debug build: info), the log file info")?;
    more(out, "The run's own lines (allocation, each step's start) show either way")?;
    more(out, "Use debug for detailed per-thread logs")?;
    writeln!(out, "  Logs saved to: logs\\TMR_YYYY-MM-DD_HH-MM-SS.log      (local time)")?;
    writeln!(out, "  Results saved to: results\\TMR_YYYY-MM-DD_HH-MM-SS.json (same name as the log)")?;
    writeln!(
        out,
        "  Ordinary runs: both beside tmr.exe, as are configs\\ and settings\\ (tmr-cfg.json, window.json); TMR_HOME=<folder> puts them there"
    )?;
    writeln!(out, "  Administrator runs: Program Files\\TMR Admin by default, or a protected absolute TMR_HOME.")?;
    writeln!(out)?;
    writeln!(out, "RESULT COMPARISON:")?;
    writeln!(out, "  Each run's results are saved as a JSON file in the results folder, as it goes")?;
    writeln!(out, "  Use --compare-results to analyze performance differences")?;
    writeln!(out, "  Use --show-results to see a run's final summary again, and how the run ended")?;
    writeln!(out, "  Useful for memory overclocking and timing optimization")?;
    writeln!(out)?;
    writeln!(out, "EXIT STATUS, for scripts:")?;
    entry(out, "0", "Passed, or a command done")?;
    entry(out, "1", "Tests failed or found errors")?;
    entry(out, "2", "Stopped before or instead of testing (a bad config, a failed command)")?;
    entry(out, "3", "Interrupted (Ctrl+C)")?;
    entry(out, "other", "Crashed or killed (errors=panic aborts on the first error)")?;
    writeln!(out)?;
    usage(out, program_name)
}

/// The column every comment in the help starts at, the settings' (`entry`, `more`)
const HELP_COLUMN: usize = 38;

/// A help line: `left` two spaces in, then its comment from `HELP_COLUMN`; a `left` that reaches the column has a line of its own, and
/// its comment the next
fn entry(out: &mut dyn Write, left: &str, comment: &str) -> io::Result<()> {
    let left = format!("  {left}");
    if left.chars().count() < HELP_COLUMN {
        writeln!(out, "{left:<width$}# {comment}", width = HELP_COLUMN)
    } else {
        writeln!(out, "{left}")?;
        more(out, comment)
    }
}

/// A comment's next line in the help, from `HELP_COLUMN`
fn more(out: &mut dyn Write, comment: &str) -> io::Result<()> {
    writeln!(out, "{:width$}# {comment}", "", width = HELP_COLUMN)
}

/// The exe as the help names it: its file name less `.exe`, as typed at a prompt (`tmr`), however it was started (a double-click's or
/// a shell's full path, TODO 121)
fn program_stem(program_name: &str) -> &str {
    std::path::Path::new(program_name).file_stem().and_then(|stem| stem.to_str()).unwrap_or(program_name)
}

/// Quick usage examples (the end of `--help`)
fn usage(out: &mut dyn Write, program_name: &str) -> io::Result<()> {
    let cmd = |out: &mut dyn Write, args: &str, comment: &str| entry(out, format!("{program_name} {args}").trim_end(), comment);
    writeln!(out, "Quick Usage Examples:")?;
    writeln!(out, "  Example PC: 32 GiB installed, 8 GiB in use, 24 GiB available. Test sizes are before per-worker rounding.")?;
    cmd(out, "memory=8GiB-from-available", "24 GiB available - 8 GiB = 16 GiB to test, leaving 8 GiB free")?;
    cmd(out, "memory=8GiB-from-total", "32 GiB installed - 8 GiB = 24 GiB to test, using all 24 GiB available")?;
    cmd(out, "memory=8GiB-target", "Test 8 GiB, leaving 16 GiB free")?;
    cmd(out, "memory=10%-from-available", "Keep 2.4 GiB free (10% of 24 GiB) and test 21.6 GiB")?;
    cmd(out, "memory=2048MB", "Keep 2 GiB free (2048 MiB) and test 22 GiB")?;
    cmd(out, "cycles=5 duration=600", "5 cycles OR 10 minutes max")?;
    cmd(out, "cpus=50% cputype=cores", "Use 50% of CPU cores (cores=avoid SMT)")?;
    cmd(out, "skip-cores=0", "Don't skip any core (default: leave out the weakest)")?;
    cmd(out, "skip-cores=0-7 cpus=100%", "Test ONLY cores 8+ (isolate a memory domain on multi-CCD parts)")?;
    cmd(out, "cpus=50%", "Half the cores, spread over the L3s (the memory domains) evenly")?;
    cmd(out, "cpus=50% cpu-stride=even", "Half the cores by core number, spaced (cores / threads) apart")?;
    cmd(out, "--disable-pinning", "Disable CPU pinning (default: enabled)")?;
    cmd(out, "errors=halt", "Stop on first error")?;
    cmd(out, "config=test.json", "Load comprehensive JSON config")?;
    cmd(out, "config=legacy.cfg", "Run a TM5 config: its own tests, Test0 as the seal")?;
    cmd(out, "--create-demo-configs", "Create demo configurations")?;
    cmd(out, "--compare-results old.json new.json", "Compare two runs' results (here, or in the results folder)")?;
    Ok(())
}

/// `--create-demo-configs`: writes the two demo configs to the configs folder in TMR's home, then says what each is.
fn demo_configs(out: &mut dyn Write) -> io::Result<RunStatus> {
    if let Err(e) = save_demo_configs() {
        writeln!(out, "❌ Failed to create demo configs: {}", e)?;
        return Ok(RunStatus::NotRun);
    }
    writeln!(out, "In {}:", crate::home::configs().display())?;
    writeln!(out, "✅ Created demo_comprehensive_test.json - Modern comprehensive memory testing")?;
    writeln!(out, "   Features: Full memory stuck bit test + timed stress tests")?;
    writeln!(out, "   Timing: 1 cycle, each step once")?;
    writeln!(out, "   Memory: Uses full allocation for critical tests, optimized windows for others")?;
    writeln!(out)?;
    writeln!(out, "✅ Created demo_tm5_compatible.json - TM5-compatible configuration")?;
    writeln!(out, "   Features: TM5-style allocation with modern stuck bit test added")?;
    writeln!(out, "   Timing: 3 cycles, faster execution for compatibility")?;
    writeln!(out, "   Memory: Maximum allocation minus 128MB reserve, every test over all of it")?;
    writeln!(out)?;
    writeln!(out, "Configuration Architecture Summary:")?;
    writeln!(out, "  Stage 1: Memory Allocation - Maximum available memory per thread")?;
    writeln!(out, "  Stage 2: Extent - how much of the allocation each test covers")?;
    writeln!(out, "  Stage 3: Block/Chunk Size - Auto-optimized per test with alignment")?;
    writeln!(out, "  Timing: Per-test cycles/duration limits + global suite limits")?;
    writeln!(out, "  Critical: Mem-StuckBitAuto ensures full memory coverage for bit errors")?;
    Ok(RunStatus::Passed)
}

/// The two demo configs, saved where a relative `config=` finds them.
fn save_demo_configs() -> Result<(), String> {
    use crate::config::ModernConfig;
    let configs = crate::home::configs();
    std::fs::create_dir_all(&configs).map_err(|e| format!("{}: {e}", configs.display()))?;
    let in_configs = |name: &str| configs.join(name).display().to_string();
    // Create modern comprehensive config
    let modern_config = ModernConfig::create_demo_config();
    modern_config.save_to_file(&in_configs("demo_comprehensive_test.json"))?;

    // Create TM5-compatible config
    let tm5_config = ModernConfig::create_tm5_compatible_config();
    tm5_config.save_to_file(&in_configs("demo_tm5_compatible.json"))
}

/// Two results files compared, for the window's Compare tab (TODO 109): `--compare-results`' text but for its steps' lines, which come as a
/// table, each step both plans have with its changes in its time, speed and errors. The text has what differs between the runs, the
/// plans' changes (the steps only one has, the settings that differ of those both have) and the overall changes (TODO 72).
#[derive(Clone, Debug)]
pub struct ResultsComparison {
    pub text: String,
    pub per_test: crate::reporting::models::TableData,
    /// Baseline then current, in the same order as the file picker.
    pub charts: [ChartRun; 2],
    pub timing_changes: Vec<String>,
}

/// One target compared with the common baseline in the window's multi-run report.
#[derive(Debug)]
pub struct ComparisonReport {
    pub text: String,
    pub per_test: crate::reporting::models::TableData,
    pub timing_changes: Vec<String>,
}

impl ComparisonReport {
    fn between(baseline: &TestRunResult, current: &TestRunResult) -> Self {
        let comparison = crate::results::TestComparison::between(baseline, current);
        let timing_changes = comparison
            .run_differences
            .iter()
            .filter(|d| d.field.starts_with("ZenTimings"))
            .map(|d| format!("{} · {} → {}", d.field, d.baseline, d.current))
            .collect();
        Self { text: comparison.head_text(), per_test: comparison.per_test_table(), timing_changes }
    }
}

pub use crate::reporting::perf::charts::{ChartPanel, ChartPoint, ChartRun, ChartValue, MeasurementMethod, SweepSample};

fn load_result(file: &str) -> Result<TestRunResult, String> {
    let found =
        crate::home::find(file, &crate::home::results()).map_err(|looked| format!("Test result file does not exist: {file} ({looked})"))?;
    TestRunResult::load_from_file(&found.to_string_lossy()).map_err(|e| format!("{}: {e}", found.display()))
}

/// Compares the results files `baseline` and `current`, each found as `--compare-results` finds it: as given, or by its name in TMR's
/// home's `results\` (`home::find`). Why it couldn't, otherwise.
pub fn compare_results(baseline: &str, current: &str) -> Result<ResultsComparison, String> {
    let baseline = load_result(baseline)?;
    let current = load_result(current)?;
    let charts = [ChartRun::saved(&baseline), ChartRun::saved(&current)];
    let ComparisonReport { text, per_test, timing_changes } = ComparisonReport::between(&baseline, &current);
    Ok(ResultsComparison { text, per_test, charts, timing_changes })
}

/// Read the baseline once; each subsequent file provides one chart and one report against that same snapshot.
pub fn compare_result_files<'a>(
    baseline: &str, others: impl Iterator<Item = &'a str>,
) -> Result<(Vec<ChartRun>, Vec<ComparisonReport>), String> {
    let baseline = load_result(baseline)?;
    let mut charts = vec![ChartRun::saved(&baseline)];
    let mut comparisons = Vec::new();
    for file in others {
        let current = load_result(file)?;
        charts.push(ChartRun::saved(&current));
        comparisons.push(ComparisonReport::between(&baseline, &current));
    }
    Ok((charts, comparisons))
}

/// `--compare-results <baseline.json> <current.json> [output.json]`, `args` the command line: the comparison of two results files, saved to
/// the third file when one is given.
fn compare(args: &[String], out: &mut dyn Write) -> io::Result<RunStatus> {
    if args.len() < 4 {
        writeln!(out, "❌ Usage: {} --compare-results <baseline.json> <current.json> [output.json]", args[0])?;
        return Ok(RunStatus::NotRun);
    }
    // Each as typed, from the current folder, or a results file in TMR's home by its name (`home::find`, TODO 104). The output is as
    // typed: from the current folder.
    let mut files = Vec::new();
    for path in &args[2..4] {
        match crate::home::find(path, &crate::home::results()) {
            Ok(found) => files.push(found.display().to_string()),
            Err(looked) => {
                writeln!(out, "❌ Comparison failed: Test result file does not exist: {path} ({looked})")?;
                return Ok(RunStatus::NotRun);
            }
        }
    }
    let (baseline, current) = (&files[0], &files[1]);
    let output = args.get(4).map(|s| s.as_str());

    let comparison = match crate::results::compare_test_results(baseline, current) {
        Ok(comparison) => comparison,
        Err(e) => {
            writeln!(out, "❌ Comparison failed: {}", e)?;
            return Ok(RunStatus::NotRun);
        }
    };

    writeln!(out, "{}", comparison.to_text_report())?;

    if let Some(output) = output {
        if let Err(e) = comparison.save_to_file(output) {
            writeln!(out, "❌ Comparison failed: {}", e)?;
            return Ok(RunStatus::NotRun);
        }
        writeln!(out, "\nComparison saved to: {}", output)?;
    }

    writeln!(out, "✅ Comparison completed successfully")?;
    Ok(RunStatus::Passed)
}

/// A results file as `--show-results` shows it (TODO 72): how its run ended and which run it was, then the final summary the console
/// showed at the run's end, from the file's figures, for a frontend to render as it renders a run's (`Run::FinalSummary`).
#[derive(Clone, Debug)]
pub struct SavedRun {
    /// The lines before the summary: how the run ended (`ending`), then which run it was (`which_run`)
    pub head: String,
    pub summary: FinalTestSummaryReport,
    /// A verdict is authoritative only for a final save with a recognized outcome and status.
    pub status: Option<RunStatus>,
    pub in_progress: bool,
    pub compact: bool,
    /// The run's work by thread, CPU and core, summed from its steps' thread records as the run summed them (TODO 7); `None` for a file
    /// with no thread records (before TODO 72)
    pub work: Option<crate::frontend::CpuPerformanceSummary>,
}

/// The results file `file`, found as `--compare-results` finds one (as given, or by its name in TMR's home's `results\`, `home::find`), as
/// `--show-results` shows it. Why it couldn't be read, otherwise.
pub fn saved_run(file: &str) -> Result<SavedRun, String> {
    let result = load_result(file)?;
    Ok(summarize(&result))
}

fn summarize(result: &TestRunResult) -> SavedRun {
    let summary = crate::reporting::converters::create_overall_stats_summary_report(result);
    let stats = &result.overall_stats;
    let status = crate::results::saved_status(stats.in_progress, stats.outcome.as_deref(), stats.status.as_deref());
    SavedRun {
        head: head(result, &summary),
        summary,
        status,
        in_progress: stats.in_progress,
        compact: result.metadata.record == crate::results::Record::Compact,
        work: saved_work(result),
    }
}

/// The run's work by thread, CPU and core from `result`'s thread records, summed over every step as the live run sums them (its
/// timed milliseconds, bytes and errors), a thread with no CPU left out as there; the run's WHEA and pinning from the file
fn saved_work(result: &TestRunResult) -> Option<crate::frontend::CpuPerformanceSummary> {
    use crate::reporting::models::ThreadPerformance;
    /// Work from steps executed on the same worker placement.
    #[derive(Default)]
    struct Sums {
        bytes: u64,
        ms: f64,
        errors: u64,
    }
    let mut by_placement = std::collections::BTreeMap::new();
    for record in result.cycles.iter().flat_map(|cycle| &cycle.tests).flat_map(|test| &test.threads) {
        let Some(cpu) = record.cpu else { continue };
        let placement = (record.thread, cpu, record.core.unwrap_or(cpu), record.node.unwrap_or(0));
        let sums = by_placement.entry(placement).or_insert_with(Sums::default);
        (sums.bytes, sums.ms, sums.errors) = (sums.bytes + record.bytes, sums.ms + record.ms, sums.errors + record.errors);
    }
    let threads: Vec<ThreadPerformance> = by_placement
        .into_iter()
        .map(|((thread_id, cpu_id, physical_core_id, numa_node), sums)| {
            let throughput_mib_s = if sums.ms > 0.0 { (sums.bytes as f64 / (1024.0 * 1024.0)) / (sums.ms / 1000.0) } else { 0.0 };
            ThreadPerformance {
                thread_id,
                cpu_id,
                physical_core_id,
                numa_node,
                total_time_ms: sums.ms as u128,
                total_bytes: sums.bytes,
                throughput_mib_s,
                total_errors: sums.errors,
            }
        })
        .collect();
    if threads.is_empty() {
        return None;
    }
    let whea = crate::whea::WheaCounts { total: result.overall_stats.whea_total, corrected: result.overall_stats.whea_corrected };
    let pinned = result.run_config.threads.pinned && result.allocations.iter().all(|a| a.config.threads.pinned);
    Some(crate::runner::cpu_performance_of(threads, whea, pinned))
}

/// `--show-results`' lines before the summary, `summary` the run's
fn head(result: &TestRunResult, summary: &FinalTestSummaryReport) -> String {
    format!("{}\n{}", ending(result, summary.errors()), which_run(&result.metadata))
}

/// `--show-results <results.json>`, `args` the command line: how the run ended and which run it was, then its work by thread, CPU and
/// core, and its final summary, `text`'s text of them, as a run's end shows them.
fn show_results(args: &[String], out: &mut dyn Write, text: &dyn Fn(&Event) -> String) -> io::Result<RunStatus> {
    let [_, _, file] = args else {
        writeln!(out, "❌ Usage: {} --show-results <results.json>", args[0])?;
        return Ok(RunStatus::NotRun);
    };
    match saved_run(file) {
        Ok(saved) => {
            out.write_all(saved.head.as_bytes())?;
            if let Some(work) = saved.work {
                out.write_all(text(&Run::CpuPerformance(Box::new(work)).into()).as_bytes())?;
            }
            out.write_all(text(&Run::FinalSummary(Box::new(saved.summary)).into()).as_bytes())?;
            Ok(RunStatus::Passed)
        }
        Err(e) => {
            writeln!(out, "❌ Couldn't show the results: {e}")?;
            Ok(RunStatus::NotRun)
        }
    }
}

/// `--sanitize <results.json | log>`, `args` the command line: sanitized copies of the run's results file and its log, beside them
/// (`sanitize::sanitize`), and what was replaced; or why not, with nothing written. With `single`, `--sanitize-single`'s: a copy of
/// that one file alone (`sanitize::sanitize_single`).
fn sanitize(args: &[String], single: bool, out: &mut dyn Write) -> io::Result<RunStatus> {
    let [_, _, file] = args else {
        let flag = if single { "--sanitize-single" } else { "--sanitize" };
        writeln!(out, "❌ Usage: {} {flag} <results.json | log>", args[0])?;
        return Ok(RunStatus::NotRun);
    };
    let sanitized = if single { crate::sanitize::sanitize_single(file) } else { crate::sanitize::sanitize(file) };
    match sanitized {
        Ok(done) => {
            out.write_all(done.text().as_bytes())?;
            Ok(RunStatus::Passed)
        }
        Err(e) => {
            writeln!(out, "❌ Not sanitized, nothing written: {e}")?;
            Ok(RunStatus::NotRun)
        }
    }
}

/// How the run ended, `--show-results`' first line (TODO 72): from its final save, the outcome and the verdict, with `errors` when it
/// failed or was interrupted, and its cycles, the last one cut short when it stopped partway (`CycleResult::partial`); or, the file still
/// marked in progress, that it never finished, its figures those of its last saved cycle, or none when it has no cycle: saved at the end
/// of setup and not after, or (Ctrl+C twice) by a first cycle stopped before its first step. A file from before the outcome was saved
/// says only that it ended, and one whose keys this build doesn't know quotes them.
fn ending(result: &TestRunResult, errors: ErrorCounts) -> String {
    let stats = &result.overall_stats;
    let cut_short = result.cycles.last().is_some_and(|cycle| cycle.partial);
    let n = stats.cycles_completed;
    if stats.in_progress {
        let saved = match n {
            0 => "its file has no cycle, so no figures (it is from the end of setup, or from a first cycle stopped before its first \
                  step)"
                .to_string(),
            n if cut_short => format!("its figures are up to its last saved cycle, {n}, which was cut short"),
            n => format!("its figures are up to its last saved cycle, {n}"),
        };
        return format!("⚠️  The run never finished: it was killed or crashed, unless it is still running; {saved}");
    }
    let cycles = match n {
        0 => "0 cycles".to_string(),
        1 if cut_short => "1 cycle, cut short".to_string(),
        n if cut_short => format!("{n} cycles, the last cut short"),
        1 => "1 cycle".to_string(),
        n => format!("{n} cycles"),
    };
    if let Some(reason) = &result.manifest_setup_failure {
        return format!("❌ The run failed during manifest setup: {reason} ({cycles}, {errors})");
    }
    let (outcome, status) = (stats.outcome.as_deref(), stats.status.as_deref());
    let (how, verdict) = match (outcome.and_then(RunOutcome::from_key), status.and_then(RunStatus::from_key)) {
        (Some(how), Some(verdict)) => (how, verdict),
        _ if outcome.is_none() && status.is_none() => {
            return format!("ℹ  The run ended, {cycles}: a results file this old doesn't say how, or its verdict");
        }
        _ => {
            let given = |key: Option<&str>| key.map_or("none".to_string(), |key| format!("'{key}'"));
            return format!(
                "ℹ  The run ended, {cycles}, but this build can't say how: its file gives outcome {} and verdict {}",
                given(outcome),
                given(status)
            );
        }
    };
    let how = match how {
        RunOutcome::Completed => "finished",
        RunOutcome::TimeLimit => "ended at its time limit",
        RunOutcome::Interrupted => "was stopped (Ctrl+C, or the window's Stop)",
        RunOutcome::Halted => "halted on errors (errors=halt or halt:N)",
    };
    let (icon, verdict) = match verdict {
        RunStatus::Passed => ("✅ ", "passed".to_string()),
        RunStatus::Failed => ("❌ ", format!("failed, {errors}")),
        RunStatus::NotRun => ("⚠️  ", "no test ran".to_string()),
        RunStatus::Interrupted => ("⚠️  ", format!("interrupted, {errors}")),
    };
    format!("{icon}The run {how}: {verdict}, {cycles}")
}

/// Which run the file is, `--show-results`' line after the first: its stem, which its log file's name shares, its start, its run ID and
/// that this build wrote it; or, when another build did, two lines more: that build, and that the summary is laid out as this one lays it
/// out.
fn which_run(metadata: &TestRunMetadata) -> String {
    let stem = std::path::Path::new(&metadata.filename).file_stem().and_then(|stem| stem.to_str()).unwrap_or(&metadata.filename);
    let id = metadata.run_id.as_deref().map_or("no run ID".to_string(), |id| format!("run ID {id}"));
    let this_build = crate::results::BuildRecord::from(crate::BUILD);
    let mut text = format!("📄 {stem}, started {}, {id}", metadata.start_time_local);
    if metadata.tmr_version == crate::BUILD.version && metadata.build.as_ref() == Some(&this_build) {
        text += ", by this build\n";
        return text;
    }
    let build = match &metadata.build {
        Some(build) => build.describe(),
        None => "from before results files recorded their build".to_string(),
    };
    text += &format!("\n⚠️  Not this build: TMR {}, {build}\n", metadata.tmr_version);
    text += "   The summary below is laid out as this build lays it out, which may not be how that run's console showed it\n";
    text
}

/// What a calibration does with what it measured, from its command line: asks (`confirm`), or, without asking, saves (`--yes`) or keeps
/// what tmr-cfg.json holds (`--no-save`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SaveChoice {
    Ask,
    Save,
    Keep,
}

impl SaveChoice {
    /// The command line's choice, or why there is none: `--yes` and `--no-save` together.
    fn of(args: &[String]) -> Result<Self, &'static str> {
        let given = |flag: &str| args.iter().any(|a| a == flag);
        match (given("--yes"), given("--no-save")) {
            (true, true) => Err("--yes and --no-save contradict each other: give one"),
            (true, false) => Ok(SaveChoice::Save),
            (false, true) => Ok(SaveChoice::Keep),
            (false, false) => Ok(SaveChoice::Ask),
        }
    }
}

/// A calibration's save question, answered by the command line (`SaveChoice`) or, when that leaves it open, by `confirm`.
struct Save<'a> {
    choice: SaveChoice,
    confirm: &'a mut dyn FnMut(&str) -> bool,
}

impl Save<'_> {
    /// Whether to save over what is stored: `confirm`'s answer to `question`, or the command line's, which `out` then shows after the
    /// question.
    fn answer(&mut self, question: &str, out: &mut dyn Write) -> io::Result<bool> {
        match self.choice {
            SaveChoice::Ask => Ok((self.confirm)(question)),
            SaveChoice::Save => {
                writeln!(out, "\n{question} yes (--yes)")?;
                Ok(true)
            }
            SaveChoice::Keep => {
                writeln!(out, "\n{question} no (--no-save)")?;
                Ok(false)
            }
        }
    }

    /// Whether to save when nothing is stored yet: without a question, unless `--no-save`.
    fn first(&self) -> bool {
        self.choice != SaveChoice::Keep
    }
}

/// Whether calibration `command` checks it can write tmr-cfg.json before it measures: unless it won't save, by `--no-save` (`choice`) or as
/// the curve check (`--calibrate-curve`), which saves nothing and ran only where the file could be written
fn checks_the_save(command: &str, choice: SaveChoice) -> bool {
    command != "--calibrate-curve" && choice != SaveChoice::Keep
}

/// The calibration commands: `--calibrate-cache` (the cache tiers), `--calibrate-seal` (the seal's width, TODO
/// 99) and `--calibrate-all` (the cache tiers as `--calibrate-cache` measures them, then the seal's width). Each part measures, shows what
/// it found and saves it to tmr-cfg.json if `confirm` (or `--yes` / `--no-save`) says to; a failure stops it before any more runs.
/// `maxpage=` sets the page size both ask for.
pub fn calibrate(
    args: &[String], out: &mut dyn Write, confirm: &mut dyn FnMut(&str) -> bool,
    progress: &std::sync::Arc<crate::frontend::ProgressTracker>, window_closed: Option<&'static std::sync::atomic::AtomicBool>,
) -> io::Result<RunStatus> {
    // Serials out of what it shows and logs unless `--serials`, before SMBIOS is first read and logged, as a session has it (TODO 105)
    crate::smbios::hide_serials_unless_kept(args);
    let mut save = match SaveChoice::of(args) {
        Ok(choice) => Save { choice, confirm },
        Err(e) => {
            writeln!(out, "❌ {e}")?;
            return Ok(RunStatus::NotRun);
        }
    };
    let Some(command @ ("--calibrate-cache" | "--calibrate-seal" | "--calibrate-all" | "--calibrate-curve")) =
        args.get(1).map(String::as_str)
    else {
        writeln!(out, "Expected a calibration command.")?;
        return Ok(RunStatus::NotRun);
    };
    // Where it saves (tmr-cfg.json, in TMR's home), checked before it measures, unless it won't save (TODO 104): not found out after
    if checks_the_save(command, save.choice)
        && let Err(e) = {
            let path = crate::app_config::AppConfig::default_path();
            crate::settings_file::lock(&path).and_then(|_held| crate::home::can_save(&path))
        }
    {
        writeln!(out, "❌ {e}")?;
        return Ok(RunStatus::NotRun);
    }
    let mut output = Ok(());
    let recorder = crate::live_history::Recorder::calibration(args, command, progress, window_closed, |message| {
        if output.is_ok() {
            output = writeln!(out, "{message}").and_then(|()| out.flush());
        }
    });
    if let Err(error) = output {
        if let Ok((Some(recorder), _companions)) = recorder {
            recorder.finish();
        }
        progress.finish();
        return Err(error);
    }
    let (recorder, _companions) = match recorder {
        Ok(started) => started,
        Err(error) => {
            writeln!(out, "{error}")?;
            return Ok(if crate::runner::startup_cancelled(window_closed) { RunStatus::Interrupted } else { RunStatus::NotRun });
        }
    };
    let result = measure_calibration(args, command, progress, out, &mut save);
    if let Some(recorder) = recorder {
        recorder.finish();
    }
    progress.finish();
    result
}

fn measure_calibration(
    args: &[String], command: &str, progress: &crate::frontend::ProgressTracker, out: &mut dyn Write, save: &mut Save,
) -> io::Result<RunStatus> {
    // TODO 22's curve check: the calibration, then the L3 with k of each group's cores running (`curve_counts`), one thread a core and then
    // both, against its curve; it saves nothing
    if command == "--calibrate-curve" {
        writeln!(out, "🔬 TMR Calibration Curve Check (saves nothing)")?;
        writeln!(out, "=============================================\n")?;
        let system_info = crate::SystemInfo::detect();
        let test = crate::calibration::CalibrationTest::with_config(system_info.get_cache_info().clone(), Default::default());
        return match test.run_curve() {
            Ok((results, points)) => {
                crate::calibration::CalibrationTest::display_results(&results, system_info.get_cache_info(), out)?;
                crate::calibration::display_curve(&results, &points, out)?;
                Ok(RunStatus::Passed)
            }
            Err(e) => calibration_error(out, "Calibration", &e),
        };
    }
    let (cache, seal) = match command {
        "--calibrate-cache" => (true, false),
        "--calibrate-seal" => (false, true),
        _ => (true, true),
    };
    match command {
        "--calibrate-cache" => {
            writeln!(out, "🔬 TMR Adaptive Cache Calibration")?;
            writeln!(out, "==================================\n")?;
        }
        "--calibrate-seal" => {
            writeln!(out, "🔬 TMR Seal Width Calibration")?;
            writeln!(out, "==============================\n")?;
        }
        _ => {
            writeln!(out, "🔬 TMR Calibration: Cache Tiers and Seal Width")?;
            writeln!(out, "===============================================\n")?;
        }
    }

    // Detect system info once (includes cache info, TSC, hypervisor)
    let system_info = crate::SystemInfo::detect();
    let cache_info = system_info.get_cache_info().clone();
    cache_info.print_info();
    let smbios = crate::smbios::get_smbios();
    writeln!(out)?;

    // Check for maxpage= override in remaining args
    let mut config = crate::calibration::CalibrationConfig::default();
    for arg in &args[2..] {
        if let Some(page_str) = arg.strip_prefix("maxpage=") {
            config.page_size = page_str.to_lowercase();
            writeln!(out, "📄 Page size override: {}\n", config.page_size)?;
        }
    }
    let page_size = config.page_size.clone();

    if cache {
        let status = calibrate_cache(args, config, &system_info, smbios, out, save)?;
        if status != RunStatus::Passed {
            return Ok(status);
        }
    }
    if seal {
        if cache {
            progress.start_test(2, "Seal calibration", std::time::Instant::now(), None, false);
        }
        return calibrate_seal(&page_size, &system_info, smbios, out, save);
    }
    Ok(RunStatus::Passed)
}

fn calibration_error(out: &mut dyn Write, stage: &str, error: &str) -> io::Result<RunStatus> {
    if error == crate::calibration::STOPPED {
        writeln!(out, "{stage} {error}.")?;
        Ok(RunStatus::Interrupted)
    } else {
        writeln!(out, "{stage} failed: {error}")?;
        Ok(RunStatus::NotRun)
    }
}

/// tmr-cfg.json at `path`, which a calibration is compared with and may be saved into (`AppConfig::load_to_save`): one that can't be read
/// is the error, before the question, so the save never starts from defaults standing in for it; with `--no-save`, which saves nothing,
/// it is the defaults (`AppConfig::load`)
fn stored_config(path: &std::path::Path, save: &Save) -> Result<crate::app_config::AppConfig, String> {
    if save.first() { crate::app_config::AppConfig::load_to_save(path) } else { Ok(crate::app_config::AppConfig::load(path)) }
}

/// `--calibrate-cache`: the cache tiers, shown, saved if `save` says to and written to `--output`'s
/// file when given.
fn calibrate_cache(
    args: &[String], config: crate::calibration::CalibrationConfig, system_info: &crate::SystemInfo, smbios: &crate::smbios::SmbiosData,
    out: &mut dyn Write, save: &mut Save,
) -> io::Result<RunStatus> {
    let cache_info = system_info.get_cache_info();
    // The sweep, then a finer one around each edge
    let calibration_test =
        crate::calibration::CalibrationTest::with_config(cache_info.clone(), config).record_probes(save.choice != SaveChoice::Keep);
    let measured = calibration_test.run();
    let what = "Calibration";
    match measured {
        Ok(results) => {
            crate::calibration::CalibrationTest::display_results(&results, cache_info, out)?;

            // Save to tmr-cfg.json — compare with existing if present
            let cfg_path = crate::app_config::AppConfig::default_path();
            let app_config = match stored_config(&cfg_path, save) {
                Ok(config) => config,
                Err(e) => {
                    writeln!(out, "❌ Failed to save calibration: {}", e)?;
                    return Ok(RunStatus::NotRun);
                }
            };
            let stored = app_config.calibration.is_some();
            let should_save = prompt_calibration_save(&app_config.calibration, &results, "cache", out, save)?;
            if crate::calibration::stopped() {
                return calibration_error(out, what, crate::calibration::STOPPED);
            }
            if should_save {
                if let Err(e) = crate::app_config::AppConfig::update(&cfg_path, |stored| {
                    stored.update_machine_id(system_info, smbios);
                    stored.calibration = Some(results.clone());
                }) {
                    writeln!(out, "❌ Failed to save calibration: {}", e)?;
                    return Ok(RunStatus::NotRun);
                }
                writeln!(out, "{} saved to {}", what, cfg_path.display())?;
            } else if stored {
                writeln!(out, "Calibration not saved (kept existing).")?;
            } else {
                writeln!(out, "Calibration not saved.")?;
            }

            // Check for --output flag to save results
            if let Some(output_idx) = args.iter().position(|a| a == "--output") {
                if let Some(output_path) = args.get(output_idx + 1) {
                    match serde_json::to_string_pretty(&results) {
                        Ok(json) => match std::fs::write(output_path, json) {
                            Ok(()) => writeln!(out, "Results saved to: {}", output_path)?,
                            Err(e) => writeln!(out, "Failed to write results: {}", e)?,
                        },
                        Err(e) => writeln!(out, "Failed to serialize results: {}", e)?,
                    }
                } else {
                    writeln!(out, "--output requires a file path")?;
                }
            }
            Ok(RunStatus::Passed)
        }
        Err(e) => calibration_error(out, what, &e),
    }
}

/// `--calibrate-seal`, and `--calibrate-all`'s second part (TODO 99): the seal's fill and check at every width the CPU has, on one thread
/// (`calibration::calibrate_seal`), shown, and saved if `save` says to as what `seal-width=auto` runs on this machine.
fn calibrate_seal(
    page_size: &str, system_info: &crate::SystemInfo, smbios: &crate::smbios::SmbiosData, out: &mut dyn Write, save: &mut Save,
) -> io::Result<RunStatus> {
    let cache_info = system_info.get_cache_info();
    match crate::calibration::calibrate_seal(cache_info, page_size) {
        Ok(seal) => {
            crate::calibration::display_seal_calibration(&seal, cache_info, out)?;
            let cfg_path = crate::app_config::AppConfig::default_path();
            let app_config = match stored_config(&cfg_path, save) {
                Ok(config) => config,
                Err(e) => {
                    writeln!(out, "❌ Failed to save seal calibration: {}", e)?;
                    return Ok(RunStatus::NotRun);
                }
            };
            let stored = app_config.seal_calibration.is_some();
            let should_save = prompt_seal_calibration_save(&app_config.seal_calibration, &seal, out, save)?;
            if crate::calibration::stopped() {
                return calibration_error(out, "Seal calibration", crate::calibration::STOPPED);
            }
            if should_save {
                if let Err(e) =
                    crate::app_config::AppConfig::update(&cfg_path, |stored| stored.set_seal_calibration(seal, system_info, smbios))
                {
                    writeln!(out, "❌ Failed to save seal calibration: {}", e)?;
                    return Ok(RunStatus::NotRun);
                }
                writeln!(out, "Seal calibration saved to {}", cfg_path.display())?;
            } else if stored {
                writeln!(out, "Seal calibration not saved (kept existing).")?;
            } else {
                writeln!(out, "Seal calibration not saved.")?;
            }
            Ok(RunStatus::Passed)
        }
        Err(e) => calibration_error(out, "Seal calibration", &e),
    }
}

/// `--show-calibration`, `args` the command line: the calibrations tmr-cfg.json holds (`write_calibrations`), each checked against this
/// machine as a run checks it (`AppConfig::is_calibration_valid`, `valid_seal_calibration`). It reads CPUID, the TSC's rate and SMBIOS,
/// which the check compares, and measures nothing.
fn show_calibration(args: &[String], out: &mut dyn Write) -> io::Result<RunStatus> {
    if let Some(file) = args.iter().skip(2).find(|arg| !arg.starts_with("--")) {
        let curve = crate::home::find(file, &crate::home::results())
            .map_err(|looked| format!("Could not find {file} ({looked})"))
            .and_then(|path| crate::calibration::curve::Capture::load(&path));
        return match curve {
            Ok(curve) => {
                curve.write_report(out)?;
                Ok(RunStatus::Passed)
            }
            Err(error) => {
                writeln!(out, "{error}")?;
                Ok(RunStatus::NotRun)
            }
        };
    }
    // Serials out of what it logs unless `--serials`, before SMBIOS is first read and logged, as a session has it (TODO 105)
    crate::smbios::hide_serials_unless_kept(args);
    // From its last good copy when the file is damaged, which the header names
    let (config, path) = crate::app_config::AppConfig::load_with_source(&crate::app_config::AppConfig::default_path());
    let (system_info, smbios) = (crate::tests::get_system_info(), crate::smbios::get_smbios());
    // Each checked only when there is one: the check logs what differs
    let ours = Ours {
        cache: config.calibration.is_some() && config.is_calibration_valid(system_info, smbios),
        seal: config.valid_seal_calibration(system_info, smbios).is_some(),
    };
    write_calibrations(&config, &path.display().to_string(), system_info.get_cache_info(), ours, out)?;
    Ok(RunStatus::Passed)
}

/// Whether each calibration stored is this machine's
#[derive(Clone, Copy)]
struct Ours {
    cache: bool,
    seal: bool,
}

/// What `--show-calibration` writes of `config`, the tmr-cfg.json at `path`, on a machine whose caches CPUID gives as `cache_info`: for
/// each calibration, whether it is this machine's (`ours`) and what a run does with it, then its table as its calibration showed it
/// (`CalibrationTest::display_results`, which gives a stored one's date and pages in place of its time; `display_seal_calibration`); or,
/// with none stored, what measures one.
fn write_calibrations(
    config: &crate::app_config::AppConfig, path: &str, cache_info: &crate::cache::CacheInfo, ours: Ours, out: &mut dyn Write,
) -> io::Result<()> {
    use crate::cache::CacheInfo;
    writeln!(out, "🔍 TMR's Calibrations, from {path}")?;
    writeln!(out, "===============================================\n")?;
    let measure = "a run measures one before its tests (calibrate=auto, the default; about 2 minutes), or tmr.exe --calibrate-cache \
                   measures it now";
    match &config.calibration {
        // A blank line after it, as after a table
        None => writeln!(out, "Cache calibration: none stored: {measure}\n")?,
        Some(cal) => {
            let (line, sizes) = match (ours.cache, cal.shared.is_some()) {
                (true, true) => ("this machine's: a run's cache-sized extents take their sizes from it".to_string(), cache_info.clone()),
                (true, false) => (
                    format!(
                        "this machine's, but measured by one thread alone, before TMR measured two threads a core and every CPU at \
                         once, so {measure}"
                    ),
                    cache_info.clone(),
                ),
                // Beside the sizes CPUID gave where it was measured, which it records
                (false, _) => (
                    format!(
                        "not this machine's: measured on {}, and the CPU, its BIOS, the memory or the TSC's rate differs here, so \
                         {measure}. CPU Size is that machine's",
                        cal.cpu_signature.brand.trim()
                    ),
                    CacheInfo {
                        per_core_l1d: cal.cpu_signature.l1d_size,
                        per_core_l2: cal.cpu_signature.l2_size,
                        l3_cache: cal.cpu_signature.l3_size,
                        ..Default::default()
                    },
                ),
            };
            writeln!(out, "Cache calibration: {line}")?;
            if let Some(id) = &cal.calibration_id
                && let Ok(file) = crate::calibration::curve::Capture::path_for_id(id)
            {
                writeln!(out, "Probe curve: {}", file.display())?;
            }
            crate::calibration::CalibrationTest::display_results(cal, &sizes, out)?;
        }
    }
    let rule = "the rule's width (256 bits with AVX2, else 128)";
    match &config.seal_calibration {
        None => writeln!(
            out,
            "Seal calibration: none stored: seal-width=auto runs {rule} until tmr.exe --calibrate-seal measures one (--calibrate-all \
             measures both)"
        )?,
        Some(seal) => {
            let at = seal.timestamp.format("%Y-%m-%d %H:%M UTC");
            // Its buffer as a multiple of this machine's L3 only when it was measured here: an L3 of 0 leaves the multiple out, where
            // CacheInfo's default would give one of its made-up 8 MB
            let (line, l3) = if ours.seal {
                (format!("this machine's, measured {at}: seal-width=auto runs its {} bits", seal.width_bits), cache_info.clone())
            } else {
                let line = format!(
                    "not this machine's: measured {at} on hardware that has changed since, so seal-width=auto runs {rule} until \
                     tmr.exe --calibrate-seal measures it again"
                );
                (line, CacheInfo { l3_cache: 0, ..Default::default() })
            };
            writeln!(out, "Seal calibration: {line}")?;
            crate::calibration::display_seal_calibration(seal, &l3, out)?;
        }
    }
    Ok(())
}

/// Compare new calibration results with existing and ask `save` whether to save them.
/// Returns true if the new results should be saved.
/// If no existing results, saves automatically (no question), unless `--no-save`.
fn prompt_calibration_save(
    existing: &Option<crate::calibration::CalibrationResults>, new_results: &crate::calibration::CalibrationResults, cal_type: &str,
    out: &mut dyn Write, save: &mut Save,
) -> io::Result<bool> {
    let existing = match existing {
        Some(e) => e,
        None if save.first() => {
            writeln!(out, "\nNo existing {} calibration — saving new results.", cal_type)?;
            return Ok(true);
        }
        None => {
            writeln!(out, "\nNo existing {} calibration; --no-save keeps it that way.", cal_type)?;
            return Ok(false);
        }
    };

    // Show comparison table
    writeln!(out, "\n📊 Calibration Comparison (existing vs new)")?;
    writeln!(out, "───────────────────────────────────────────────────────────────────────────")?;
    writeln!(
        out,
        "{:<10} {:>12} {:>12} {:>8}  {:>10} {:>10} {:>8}",
        "Tier", "Old Size", "New Size", "Delta", "Old Lat", "New Lat", "Delta"
    )?;
    writeln!(out, "───────────────────────────────────────────────────────────────────────────")?;

    for tier in crate::calibration::CacheTier::all_tiers() {
        let old_tier = existing.tiers.get(tier);
        let new_tier = new_results.tiers.get(tier);

        match (old_tier, new_tier) {
            (Some(old), Some(new)) => {
                let size_pct = if old.optimal_size > 0 { ((new.optimal_size as f64 / old.optimal_size as f64) - 1.0) * 100.0 } else { 0.0 };
                let lat_pct =
                    if old.median_latency_ns > 0.0 { ((new.median_latency_ns / old.median_latency_ns) - 1.0) * 100.0 } else { 0.0 };

                writeln!(
                    out,
                    "{:<10} {:>12} {:>12} {:>+7.1}%  {:>9.1}ns {:>9.1}ns {:>+7.1}%",
                    tier.name(),
                    format_calibration_size(old.optimal_size),
                    format_calibration_size(new.optimal_size),
                    size_pct,
                    old.median_latency_ns,
                    new.median_latency_ns,
                    lat_pct,
                )?;
            }
            (None, Some(new)) => {
                writeln!(
                    out,
                    "{:<10} {:>12} {:>12} {:>8}  {:>10} {:>9.1}ns {:>8}",
                    tier.name(),
                    "-",
                    format_calibration_size(new.optimal_size),
                    "new",
                    "-",
                    new.median_latency_ns,
                    "new"
                )?;
            }
            (Some(old), None) => {
                writeln!(
                    out,
                    "{:<10} {:>12} {:>12} {:>8}  {:>9.1}ns {:>10} {:>8}",
                    tier.name(),
                    format_calibration_size(old.optimal_size),
                    "-",
                    "gone",
                    old.median_latency_ns,
                    "-",
                    "gone"
                )?;
            }
            (None, None) => {}
        }
    }
    writeln!(out, "───────────────────────────────────────────────────────────────────────────")?;
    writeln!(out, "  Existing: {} ({})", existing.timestamp.format("%Y-%m-%d %H:%M"), existing.page_size)?;
    writeln!(out, "  New:      {} ({})", new_results.timestamp.format("%Y-%m-%d %H:%M"), new_results.page_size)?;

    save.answer(&format!("Save new {} calibration?", cal_type), out)
}

/// The seal calibration's save prompt (TODO 99), as `prompt_calibration_save`'s: with none stored it saves (unless `--no-save`); otherwise
/// it shows each width's fill + check, old and new, and the width each chose, and asks `save`.
fn prompt_seal_calibration_save(
    existing: &Option<crate::calibration::SealCalibration>, new: &crate::calibration::SealCalibration, out: &mut dyn Write, save: &mut Save,
) -> io::Result<bool> {
    let Some(existing) = existing else {
        if !save.first() {
            writeln!(out, "\nNo existing seal calibration; --no-save keeps it that way.")?;
            return Ok(false);
        }
        writeln!(out, "\nNo existing seal calibration — saving new results.")?;
        return Ok(true);
    };
    writeln!(out, "\n📊 Seal Calibration Comparison (existing vs new, fill + check)")?;
    writeln!(out, "───────────────────────────────────────────────────────────────────────────")?;
    writeln!(out, "{:<10} {:>12} {:>12} {:>8}", "Width", "Old", "New", "Delta")?;
    writeln!(out, "───────────────────────────────────────────────────────────────────────────")?;
    let ms = |seal: &crate::calibration::SealCalibration, bits: u32| seal.widths.iter().find(|w| w.bits == bits).map(|w| w.ms);
    for bits in [128, 256, 512] {
        match (ms(existing, bits), ms(new, bits)) {
            (Some(old), Some(new)) => {
                let pct = if old > 0.0 { (new / old - 1.0) * 100.0 } else { 0.0 };
                writeln!(out, "{:<10} {:>9.1} ms {:>9.1} ms {:>+7.1}%", bits, old, new, pct)?;
            }
            (None, Some(new)) => writeln!(out, "{:<10} {:>12} {:>9.1} ms {:>8}", bits, "-", new, "new")?,
            (Some(old), None) => writeln!(out, "{:<10} {:>9.1} ms {:>12} {:>8}", bits, old, "-", "gone")?,
            (None, None) => {}
        }
    }
    writeln!(out, "───────────────────────────────────────────────────────────────────────────")?;
    let line = |seal: &crate::calibration::SealCalibration| {
        format!("{} ({}, {} bits)", seal.timestamp.format("%Y-%m-%d %H:%M"), seal.page_size, seal.width_bits)
    };
    writeln!(out, "  Existing: {}", line(existing))?;
    writeln!(out, "  New:      {}", line(new))?;

    save.answer("Save new seal calibration?", out)
}

fn format_calibration_size(bytes: usize) -> String {
    if bytes >= 1024 * 1024 * 1024 {
        format!("{:.1} GB", bytes as f64 / (1024.0 * 1024.0 * 1024.0))
    } else if bytes >= 1024 * 1024 {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    } else if bytes >= 1024 {
        format!("{:.1} KB", bytes as f64 / 1024.0)
    } else {
        format!("{} B", bytes)
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn only_a_normal_gui_launch_can_fire_app_start() {
        for (tail, allowed) in [
            (vec![], true),
            (vec!["--start", "plan=stability"], true),
            (vec!["--demo"], false),
            (vec!["plan=quick", "--startup-debug"], false),
            (vec!["--help"], false),
            (vec!["--notifications", "off"], false),
            (vec!["--reset-settings"], false),
            (vec!["--calibrate-all"], false),
            (vec!["--show-results", "run.json"], false),
            (vec!["--start", "--show-topology"], false),
        ] {
            let args = std::iter::once("tmr").chain(tail).map(str::to_owned).collect::<Vec<_>>();
            assert_eq!(super::allows_app_start(&args), allowed, "{args:?}");
        }
    }

    use super::*;

    /// TODO 7: `--show-results` sums each thread's records over every step, as the live run sums its totals (bytes, timed ms, errors), its
    /// CPU, core and node from the records; a thread with no CPU isn't in the tables, as in the live run's; WHEA and pinning from the file;
    /// and a file with no records has no tables
    #[test]
    fn a_saved_run_has_its_work_by_thread() {
        use crate::results::ThreadStepRecord;
        let mut run = crate::test_support::run_with_errors();
        for test in run.cycles.iter_mut().flat_map(|cycle| &mut cycle.tests) {
            test.threads.clear();
        }
        assert!(saved_work(&run).is_none(), "no records, no tables");
        let record = |thread, cpu: Option<usize>, bytes, ms, errors| ThreadStepRecord {
            thread,
            cpu,
            core: cpu.map(|cpu| cpu / 2),
            node: cpu.map(|_| 0),
            bytes,
            ms,
            errors,
            ..Default::default()
        };
        for test in run.cycles.iter_mut().flat_map(|cycle| &mut cycle.tests) {
            test.threads =
                vec![record(0, Some(0), 1 << 30, 1000.0, 1), record(1, Some(2), 2 << 30, 500.0, 0), record(2, None, 1 << 30, 9.0, 0)];
        }
        let steps = run.cycles.iter().map(|cycle| cycle.tests.len()).sum::<usize>() as u64;
        (run.overall_stats.whea_total, run.overall_stats.whea_corrected, run.run_config.threads.pinned) = (3, 2, false);
        let work = saved_work(&run).expect("records");
        let threads = &work.by_thread.threads;
        let rows: Vec<_> =
            threads.iter().map(|t| (t.thread_id, t.cpu_id, t.physical_core_id, t.total_bytes, t.total_time_ms, t.total_errors)).collect();
        assert_eq!(rows, [(0, 0, 0, steps << 30, 1000 * steps as u128, steps), (1, 2, 1, (2 * steps) << 30, 500 * steps as u128, 0)]);
        assert!((threads[1].throughput_mib_s - 4096.0).abs() < 1e-6, "2 GiB a step in 0.5 s: {}", threads[1].throughput_mib_s);
        assert_eq!((work.by_cpu.cpus.len(), work.by_core.cores.len()), (2, 2));
        assert_eq!((work.by_thread.whea.total, work.by_thread.whea.corrected, work.by_thread.pinned), (3, 2, false));
    }

    #[test]
    fn saved_work_preserves_reassigned_worker_placement() {
        use crate::results::ThreadStepRecord;
        let mut run = crate::test_support::run_with_errors();
        for cycle in &mut run.cycles {
            for step in &mut cycle.tests {
                step.threads.clear();
            }
        }
        let placement = |cpu, core, node, bytes| ThreadStepRecord {
            thread: 0,
            cpu: Some(cpu),
            core: Some(core),
            node: Some(node),
            bytes,
            ..Default::default()
        };
        run.cycles[0].tests[0].threads.push(placement(2, 1, 0, 100));
        run.cycles[1].tests[0].threads.push(placement(6, 3, 1, 200));
        run.cycles[1].tests[1].threads.push(placement(6, 3, 1, 400));
        let work = saved_work(&run).unwrap();
        let places: Vec<_> =
            work.by_thread.threads.iter().map(|t| (t.thread_id, t.cpu_id, t.physical_core_id, t.numa_node, t.total_bytes)).collect();
        assert_eq!(places, [(0, 2, 1, 0, 100), (0, 6, 3, 1, 600)]);
        assert_eq!(work.by_cpu.cpus.iter().map(|c| (c.cpu_id, c.total_bytes)).collect::<Vec<_>>(), [(2, 100), (6, 600)]);
    }

    /// `--help` has a line for every parameter and flag a run takes, as the guide and the README say it does: minpage=, maxpage= and
    /// channels=, which the large-page warnings and a .cfg's stride send users to, had none
    #[test]
    fn every_parameter_has_a_help_line() {
        let mut out = Vec::new();
        help(&mut out, "tmr.exe").unwrap();
        let text = String::from_utf8(out).unwrap();
        // The help names the exe by its stem, as typed (`program_stem`)
        let starts: Vec<&str> = text.lines().map(str::trim_start).map(|line| line.strip_prefix("tmr ").unwrap_or(line)).collect();
        for key in crate::params::get_registry().all_keys() {
            let named = if key.starts_with("--") { format!("{key} ") } else { format!("{key}=") };
            assert!(starts.iter().any(|line| line.starts_with(&named)), "--help has no line for {key}");
        }
        // And every flag a session takes, and the frontends' (`--gui` and `--cli`, tmr-app's launch.rs; `--start`, the window's; and the
        // process's `--allow-unprotected`, which tmr.exe takes first), each named on a line, but --help itself and the short forms of it
        // and of --version
        let words: Vec<&str> = text.split(|c: char| c.is_whitespace() || ",;:()".contains(c)).collect();
        let flags: Vec<&str> = crate::session::KNOWN_FLAGS
            .into_iter()
            .chain(["--gui", "--cli", "--start", "--demo", "--no-update-check", "--notifications", "--reset-settings"])
            .chain([crate::home::UNPROTECTED_FLAG])
            .collect();
        for flag in flags.iter().filter(|flag| !["--help", "-h", "-?", "-v"].contains(flag)) {
            assert!(words.contains(flag), "--help names no {flag}");
        }
        // And the other way round: a flag it names is one a session or a frontend takes (it named --sanitize, which the session refused)
        for word in words.iter().filter(|word| word.starts_with("--")) {
            // The flag, without what follows it in a sentence (`--calibrate-seal's`)
            let flag = word.split(|c: char| !(c.is_ascii_lowercase() || c == '-')).next().unwrap_or_default();
            assert!(flags.contains(&flag) || word.starts_with("--language="), "--help names {flag}, which no session takes");
        }
    }

    fn args(args: &[&str]) -> Vec<String> {
        args.iter().map(|a| a.to_string()).collect()
    }

    /// TODO 109: the window's comparison is the command's text but for its steps' lines, which are a table, a row a step; the plans'
    /// changes are in the text (TODO 72); a file that isn't there says so
    #[test]
    fn a_comparison_for_the_window_has_its_steps_as_a_table() {
        let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata").join("result_files").join("before_todo_72.json");
        let fixture = fixture.to_str().unwrap();
        let comparison = compare_results(fixture, fixture).expect("a run with itself");
        assert!(comparison.text.starts_with("=== TMR Test Result Comparison ==="), "{}", comparison.text);
        assert!(comparison.text.contains("\nPlan Changes: none, the same 3 steps in both\n"), "{}", comparison.text);
        assert!(!comparison.text.contains("Per-Test Performance Changes"), "the steps are the table's: {}", comparison.text);
        assert_eq!(comparison.per_test.rows.len(), 3, "a row a step");
        let unchanged = |row: &Vec<String>| row[2] == "+0.0 s" && row[7] == "+0" && row[8].is_empty();
        assert!(comparison.per_test.rows.iter().all(unchanged), "{:?}", comparison.per_test.rows);
        assert_eq!(comparison.per_test.rows.iter().map(|row| row[6].as_str()).collect::<Vec<_>>(), ["-", "+0.00", "-"]);
        let missing = compare_results("nowhere.json", fixture).expect_err("no such file");
        assert!(missing.starts_with("Test result file does not exist: nowhere.json"), "{missing}");
    }

    #[test]
    fn eight_file_comparison_uses_the_same_baseline_for_each_target() {
        let dir = crate::results::TempDir::new("eight-file-comparison");
        let mut run = crate::test_support::perf_run();
        let slots = ["A", "B", "C", "D", "E", "F", "G", "H"];
        let paths = slots.map(|name| {
            let path = dir.file(&format!("{name}.json"));
            run.metadata.filename = format!("recorded-{name}.json");
            run.identity.machine.cpu_brand = format!("CPU {name}");
            run.save_atomic(&path).unwrap();
            path
        });
        let (charts, comparisons) = compare_result_files(&paths[0], paths[1..].iter().map(String::as_str)).unwrap();
        assert_eq!(charts.iter().map(|c| &c.cpu).collect::<Vec<_>>(), slots.map(|name| format!("CPU {name}")).each_ref());
        assert_eq!(comparisons.len(), slots.len() - 1);
        for (report, slot) in comparisons.iter().zip(&slots[1..]) {
            assert!(report.text.lines().any(|line| line.starts_with("Baseline:") && line.ends_with("(recorded-A.json)")));
            assert!(report.text.lines().any(|line| line.starts_with("Current:") && line.ends_with(&format!("(recorded-{slot}.json)"))));
            assert!(!report.per_test.rows.is_empty());
        }
    }

    /// The commands that read and change nothing on this machine, as they write, each after a `## case` line with how it ended (TODO 29):
    /// `--version`, `--help`, `--compare-results` without its files, of one that isn't there, and of a results file with itself (its time
    /// masked, and TMR's home, which is the test binary's folder), `--show-results` without its file, with two, and of one that isn't
    /// there (TODO 72; the CLI's golden has one shown), `--sanitize`'s and `--sanitize-single`'s refusals before they read anything, and
    /// the large-page commands' refusals of their target (TODO 113), which come before anything is read. None asks a question, nor has an
    /// event rendered.
    #[test]
    fn commands_write_as_their_golden() {
        let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata").join("result_files").join("before_todo_72.json");
        let fixture = fixture.to_str().unwrap();
        let cases = [
            ("--version", Command::Version),
            ("--help", Command::Help("tmr.exe".to_string())),
            ("--compare-results without its files", Command::Compare(args(&["tmr.exe", "--compare-results", "a.json"]))),
            (
                "--compare-results of a file that isn't there",
                Command::Compare(args(&["tmr.exe", "--compare-results", "nowhere.json", fixture])),
            ),
            ("--compare-results of a run with itself", Command::Compare(args(&["tmr.exe", "--compare-results", fixture, fixture]))),
            ("--show-results without its file", Command::ShowResults(args(&["tmr.exe", "--show-results"]))),
            ("--show-results of two files", Command::ShowResults(args(&["tmr.exe", "--show-results", fixture, fixture]))),
            ("--show-results of a file that isn't there", Command::ShowResults(args(&["tmr.exe", "--show-results", "nowhere.json"]))),
            // The owner, 2026-11-23: refused before anything is read (its pairs are `sanitize::tests`')
            ("--sanitize without its file", Command::Sanitize(args(&["tmr.exe", "--sanitize"]))),
            ("--sanitize of a file that isn't there", Command::Sanitize(args(&["tmr.exe", "--sanitize", "nowhere.json"]))),
            ("--sanitize of a file neither kind", Command::Sanitize(args(&["tmr.exe", "--sanitize", "notes.txt"]))),
            ("--sanitize-single without its file", Command::SanitizeSingle(args(&["tmr.exe", "--sanitize-single"]))),
            (
                "--sanitize-single of a file that isn't there",
                Command::SanitizeSingle(args(&["tmr.exe", "--sanitize-single", "nowhere.log"])),
            ),
            ("--sanitize-single of a file neither kind", Command::SanitizeSingle(args(&["tmr.exe", "--sanitize-single", "notes.txt"]))),
            // TODO 113: each refusal before anything is looked up, the target's type missing, unknown or with no name, or two targets
            ("--setup-large-pages without a type", Command::SetupLargePages(args(&["tmr.exe", "--setup-large-pages", "witches"]))),
            ("--setup-large-pages with an unknown type", Command::SetupLargePages(args(&["tmr.exe", "--setup-large-pages", "Team:x"]))),
            ("--setup-large-pages with no name", Command::SetupLargePages(args(&["tmr.exe", "--setup-large-pages", "Group:"]))),
            (
                "--setup-large-pages with two targets",
                Command::SetupLargePages(args(&["tmr.exe", "--setup-large-pages", "Group:Remote", "Desktop Users"])),
            ),
            ("--remove-large-pages without a type", Command::RemoveLargePages(args(&["tmr.exe", "--remove-large-pages", "Everyone"]))),
        ];
        let mut no_question = |question: &str| -> bool { panic!("asked: {question}") };
        let no_text = |_: &Event| -> String { panic!("an event rendered") };
        let mut text = String::new();
        for (case, command) in cases {
            let mut out = Vec::new();
            let status = run(&command, &mut out, &mut no_question, &no_text).unwrap();
            let written = String::from_utf8(out).unwrap().replace(&crate::home::dir().display().to_string(), "<home>");
            let written: String = written
                .split_inclusive('\n')
                .map(|line| if line.starts_with("Comparison Time: ") { "Comparison Time: <time>\n" } else { line })
                .collect();
            text += &format!("## {case}: {status:?}\n{written}");
        }
        crate::test_support::check("commands", &text);
    }

    /// `--show-calibration`'s text, each case after a `## case` line: none stored, and what measures each; this machine's cache
    /// calibration (`test_support::cache_calibration`), its date and pages in place of its time, and its seal calibration; this machine's
    /// measured by one thread alone, before anchors B and C, which a run measures again; and another machine's of each, the cache
    /// calibration beside the sizes CPUID gave there, the seal's buffer not as a multiple of this machine's L3
    #[test]
    fn the_stored_calibrations_show_as_their_golden() {
        use chrono::TimeZone;

        use crate::app_config::AppConfig;
        const MIB: usize = 1 << 20;
        let here = crate::cache::CacheInfo { per_core_l1d: 32 << 10, per_core_l2: MIB, l3_cache: 16 * MIB, ..Default::default() };
        let mut seal = crate::calibration::test_seal_calibration(128);
        seal.timestamp = chrono::Utc.with_ymd_and_hms(2026, 11, 3, 14, 31, 0).unwrap();
        let both =
            AppConfig { calibration: Some(crate::test_support::cache_calibration()), seal_calibration: Some(seal), ..Default::default() };
        let mut one_thread = AppConfig { seal_calibration: None, ..both.clone() };
        if let Some(calibration) = &mut one_thread.calibration {
            calibration.shared = None;
        }
        // Measured on a Ryzen 7 5700X: 512 KiB of L2 a core and 32 MiB of L3
        let mut elsewhere = both.clone();
        if let Some(calibration) = &mut elsewhere.calibration {
            let signature = &mut calibration.cpu_signature;
            (signature.brand, signature.l2_size, signature.l3_size) = ("AMD Ryzen 7 5700X 8-Core Processor".to_string(), MIB / 2, 32 * MIB);
        }
        let cases = [
            ("none stored", AppConfig::default(), Ours { cache: false, seal: false }),
            ("this machine's", both, Ours { cache: true, seal: true }),
            ("this machine's by one thread alone, no seal calibration", one_thread, Ours { cache: true, seal: false }),
            ("another machine's", elsewhere, Ours { cache: false, seal: false }),
        ];
        let mut text = String::new();
        for (case, config, ours) in cases {
            let mut out = Vec::new();
            write_calibrations(&config, r"<home>\settings\tmr-cfg.json", &here, ours, &mut out).unwrap();
            text += &format!("## {case}\n{}", String::from_utf8(out).unwrap());
        }
        crate::test_support::check("show_calibration", &text);
    }

    /// TODO 72: `--show-results`' lines before the summary, each case's after a `## case` line: how the run ended, each outcome with each
    /// verdict it has, a last cycle cut short, a file saved mid-run, a file older than the outcome's record (the pre-TODO 72 fixture, which
    /// has no build or run ID either), and keys this build doesn't know; then which run it was, by this build or not.
    #[test]
    fn the_first_lines_say_how_the_run_ended() {
        use RunOutcome::{Completed, Halted, Interrupted, TimeLimit};

        use crate::reporting::converters::create_overall_stats_summary_report;
        use crate::test_support::{another_build, run_with_errors, stamped, summary};
        // `cycles` sealed cycles of a clean step each
        let clean = |cycles: u32| {
            let mut result = TestRunResult::new(Default::default());
            for cycle in 1..=cycles {
                result.add_cycle(cycle, 30, vec![summary(1, 30_000, 30 << 30, 0)], Some(Default::default()), false);
            }
            result.finalize(std::time::Duration::from_secs(30 * u64::from(cycles)));
            result
        };
        // `result` by this build, its last cycle cut short or not, saved at its end with how it `ended`, or, with none, mid-run
        let saved = |mut result: TestRunResult, cut_short: bool, ended: Option<(RunOutcome, RunStatus)>| {
            stamped(&mut result);
            if let Some(last) = result.cycles.last_mut() {
                last.partial = cut_short;
            }
            let stats = &mut result.overall_stats;
            match ended {
                Some((outcome, status)) => (stats.outcome, stats.status) = (Some(outcome.key().into()), Some(status.key().into())),
                None => stats.in_progress = true,
            }
            result
        };
        let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata").join("result_files").join("before_todo_72.json");
        let older = TestRunResult::load_from_file(fixture.to_str().unwrap()).unwrap();
        let mut by_another = saved(clean(2), false, None);
        by_another.metadata.build = Some(another_build());
        let mut unknown = saved(clean(2), false, None);
        (unknown.overall_stats.in_progress, unknown.overall_stats.outcome) = (false, Some("aborted".into()));
        let cases = [
            ("finished, passed", saved(clean(3), false, Some((Completed, RunStatus::Passed)))),
            ("finished, failed", saved(run_with_errors(), false, Some((Completed, RunStatus::Failed)))),
            ("finished, a cycle limit of 0", saved(clean(0), false, Some((Completed, RunStatus::NotRun)))),
            ("at its time limit, one cycle", saved(clean(1), false, Some((TimeLimit, RunStatus::Passed)))),
            ("at its time limit, failed", saved(run_with_errors(), false, Some((TimeLimit, RunStatus::Failed)))),
            ("at a time limit of 0", saved(clean(0), false, Some((TimeLimit, RunStatus::NotRun)))),
            ("stopped in its fourth cycle", saved(clean(4), true, Some((Interrupted, RunStatus::Interrupted)))),
            ("stopped in its first cycle", saved(clean(1), true, Some((Interrupted, RunStatus::Interrupted)))),
            ("stopped, with errors", saved(run_with_errors(), true, Some((Interrupted, RunStatus::Failed)))),
            ("stopped before a test ran", saved(clean(0), false, Some((Interrupted, RunStatus::NotRun)))),
            ("halted in its second cycle", saved(run_with_errors(), true, Some((Halted, RunStatus::Failed)))),
            ("halted by its final seal check", saved(run_with_errors(), false, Some((Halted, RunStatus::Failed)))),
            ("never finished, by another build", by_another),
            ("never finished, its last saved cycle cut short", saved(run_with_errors(), true, None)),
            ("older than the outcome's record", older),
            ("keys this build doesn't know", unknown),
        ];
        let mut text = String::new();
        for (case, result) in cases {
            text += &format!("## {case}\n{}", head(&result, &create_overall_stats_summary_report(&result)));
        }
        crate::test_support::check("show_results_heads", &text);
    }

    /// A command is the first argument: each of its spellings names it, it takes the command line it needs, and anything else (a parameter,
    /// a run mode like `--ram-latency`, no argument) is none. One named later is found, for the session to refuse.
    #[test]
    fn the_first_argument_names_the_command() {
        let parse = |line: &[&str]| Command::parse(&args(line));
        for help in ["--help", "-h", "/?", "-?"] {
            assert!(matches!(parse(&["tmr.exe", help]), Some(Command::Help(program)) if program == "tmr.exe"), "{help}");
        }
        assert!(matches!(parse(&["tmr.exe", "-v"]), Some(Command::Version)));
        assert!(matches!(parse(&["tmr.exe", "--create-demo-configs"]), Some(Command::DemoConfigs)));
        assert!(matches!(parse(&["tmr.exe", "--debug-topology"]), Some(Command::DebugTopology)));
        assert!(matches!(parse(&["tmr.exe", "--show-topology"]), Some(Command::ShowTopology)));
        let line = ["tmr.exe", "--setup-large-pages"];
        assert!(matches!(parse(&line), Some(Command::SetupLargePages(given)) if given == args(&line)));
        let line = ["tmr.exe", "--setup-large-pages", "Group:Administrators"];
        assert!(matches!(parse(&line), Some(Command::SetupLargePages(given)) if given == args(&line)), "with a target");
        assert!(crate::logfile::wanted(&args(&line)), "--setup-large-pages keeps a log file");
        let line = ["tmr.exe", "--remove-large-pages", r"User:.\alex"];
        assert!(matches!(parse(&line), Some(Command::RemoveLargePages(given)) if given == args(&line)));
        assert!(crate::logfile::wanted(&args(&line)), "--remove-large-pages keeps a log file");
        let line = ["tmr.exe", "--calibrate-all", "maxpage=reg-page"];
        assert!(matches!(parse(&line), Some(Command::Calibrate(given)) if given == args(&line)));
        let line = ["tmr.exe", "--show-calibration", "--serials"];
        assert!(matches!(parse(&line), Some(Command::ShowCalibration(given)) if given == args(&line)));
        assert!(!crate::logfile::wanted(&args(&line)), "--show-calibration keeps no log file: it changes nothing");
        let line = ["tmr.exe", "--compare-results", "a.json", "b.json"];
        assert!(matches!(parse(&line), Some(Command::Compare(given)) if given == args(&line)));
        let line = ["tmr.exe", "--show-results", "a.json"];
        assert!(matches!(parse(&line), Some(Command::ShowResults(given)) if given == args(&line)));
        assert!(!crate::logfile::wanted(&args(&line)), "--show-results keeps no log file, as --compare-results");
        let line = ["tmr.exe", "--sanitize", r"logs.log"];
        assert!(matches!(parse(&line), Some(Command::Sanitize(given)) if given == args(&line)));
        assert!(!crate::logfile::wanted(&args(&line)), "--sanitize keeps no log file: it would have the paths it leaves out");
        // The owner, 2026-11-23: a flag the session takes, or the console refuses it as unknown before it is parsed
        let line = ["tmr.exe", "--sanitize-single", r"results.json"];
        assert!(matches!(parse(&line), Some(Command::SanitizeSingle(given)) if given == args(&line)));
        assert!(crate::session::KNOWN_FLAGS.contains(&"--sanitize-single"));
        assert!(!crate::logfile::wanted(&args(&line)), "--sanitize-single keeps no log file, as --sanitize");
        for none in [&["tmr.exe"][..], &["tmr.exe", "memory=50%", "--help"], &["tmr.exe", "--startup-debug"]] {
            assert!(parse(none).is_none(), "{none:?}");
        }
        assert_eq!(Command::named_later(&args(&["tmr.exe", "memory=50%", "--help"])), Some("--help"));
        assert_eq!(Command::named_later(&args(&["tmr.exe", "--startup-debug", "--show-topology"])), Some("--show-topology"));
        assert_eq!(Command::named_later(&args(&["tmr.exe", "memory=50%", "--ram-latency"])), None, "a run mode is no command");
        assert_eq!(Command::named_later(&args(&["tmr.exe", "memory=50%"])), None);
        assert_eq!(Command::named_later(&args(&["tmr.exe", "--help"])), None, "the first argument is parse's");
    }

    /// A calibration's save: `--yes` saves and `--no-save` keeps, each without asking and saying so after the question; with neither,
    /// `confirm` answers it. Both together are refused. With nothing stored yet it saves without a question, unless `--no-save`. Where it
    /// saves is checked first unless it won't save: `--no-save`, or the curve check, which saves nothing.
    #[test]
    fn a_calibrations_save_takes_the_command_lines_answer() {
        let choice = |line: &[&str]| SaveChoice::of(&args(line));
        assert_eq!(choice(&["tmr.exe", "--calibrate-seal"]), Ok(SaveChoice::Ask));
        assert_eq!(choice(&["tmr.exe", "--calibrate-seal", "--yes"]), Ok(SaveChoice::Save));
        assert_eq!(choice(&["tmr.exe", "--calibrate-all", "maxpage=reg-page", "--no-save"]), Ok(SaveChoice::Keep));
        assert!(choice(&["tmr.exe", "--calibrate-cache", "--yes", "--no-save"]).is_err());
        // Whether it checks tmr-cfg.json can be written before measuring: not for --no-save, nor for the curve check, which saves nothing
        assert!(!checks_the_save("--calibrate-curve", SaveChoice::Ask));
        assert!(!checks_the_save("--calibrate-curve", SaveChoice::Save));
        assert!(checks_the_save("--calibrate-cache", SaveChoice::Ask));
        assert!(checks_the_save("--calibrate-seal", SaveChoice::Save));
        assert!(!checks_the_save("--calibrate-all", SaveChoice::Keep));

        for (choice, confirms, answer, shown) in [
            (SaveChoice::Ask, true, true, ""),
            (SaveChoice::Ask, false, false, ""),
            (SaveChoice::Save, false, true, "\nSave new seal calibration? yes (--yes)\n"),
            (SaveChoice::Keep, true, false, "\nSave new seal calibration? no (--no-save)\n"),
        ] {
            let mut asked = Vec::new();
            let mut confirm = |question: &str| {
                asked.push(question.to_string());
                confirms
            };
            let mut save = Save { choice, confirm: &mut confirm };
            let mut out = Vec::new();
            assert_eq!(save.answer("Save new seal calibration?", &mut out).unwrap(), answer, "{choice:?}");
            assert_eq!(save.first(), choice != SaveChoice::Keep, "{choice:?}");
            assert_eq!(String::from_utf8(out).unwrap(), shown, "{choice:?}");
            assert_eq!(asked.len(), usize::from(choice == SaveChoice::Ask), "{choice:?}: confirm asked {asked:?}");
        }
    }
}
