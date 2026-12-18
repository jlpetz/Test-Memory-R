//! A session (TODO 29): a command line's setup, then its run, shown through a frontend. This is what the CLI did before the
//! engine/presentation split, with an event (`frontend::Setup`) where it printed and an end (`SessionEnd`) where it exited, so the CLI and
//! the window take the same parameters and the console shows what it did. The question it asks about large pages (a new sign-in, the right
//! granted first when TMR can grant it, or 4 KiB pages or quit when it can't) is the frontend's to answer (`Frontend::ask_large_pages`).
//!
//! Sessions one after another in a process (TODO 109: the window's Run again), `reset_run` readying it for the next. Within a session the
//! run settings it sets (the seed, the width, the topology's typing) are first-set-wins, so the command line's hold over a config's.

use std::collections::HashMap;
use std::env;
use std::sync::Arc;
use std::time::Duration;

use crate::commands::Command;
use crate::config::MemoryAllocationConfig;
use crate::cpu_selection::CpuSettings;
use crate::cpu_topology::{get_cpu_topology, is_hybrid_cpu};
use crate::frontend::{
    CacheCalibrationState, Candidate, Frontend, LargePageAnswer, LargePageQuestion, MeasureWhy, ParamNote, SealCalibrationState, Selection,
    Setup,
};
use crate::manifest::{Manifest, Resolved};
use crate::memory::allocation_strategy::EnhancedMemoryStrategy;
use crate::runner::{RunStatus, TestSuiteTiming, ThreadPriority, detect_runtime_capabilities, run_tests_with_layout_and_timing_filtered};
use crate::{ErrorMode, load_config, params};

/// `--ram-latency`: the 6 DRAM latency tests, DRAM-* and DRAMFull-* (TODO 92). DRAM's by name: plan=perf's Lat-DRAM-Read-Clean (TODO 119)
/// is no shortcut's
pub(crate) const RAM_LATENCY_FILTER: &str = "Lat-DRAM-Read,Lat-DRAM-Write,Lat-DRAM-Copy,Lat-DRAMFull-*";
/// `--cache-latency`: Read/Write/Copy at L1, L2, L3 and DRAM, 12 tests; DRAMFull is `--ram-latency`'s (TODO 92)
pub(crate) const CACHE_LATENCY_FILTER: &str =
    "Lat-L1-*,Lat-L2-*,Lat-L3-Read,Lat-L3-Write,Lat-L3-Copy,Lat-DRAM-Read,Lat-DRAM-Write,Lat-DRAM-Copy";

/// The effective test selection used both when previewing the first allocation and when dispatching the tests.
pub fn test_filter(args: &[String]) -> Option<&str> {
    if args.iter().any(|a| a == "--cache-latency") {
        Some(CACHE_LATENCY_FILTER)
    } else if args.iter().any(|a| a == "--ram-latency") {
        Some(RAM_LATENCY_FILTER)
    } else {
        args.iter().rev().find_map(|a| a.strip_prefix("test="))
    }
}

/// The flags that pick a mode's defaults, which `run` takes out before it looks for a one-shot command (`logfile::wanted` too)
pub(crate) const MODE_FLAGS: [&str; 3] = ["--ram-latency", "--cache-latency", "--quick-test"];
pub(crate) const RAM_DEFAULTS: &[(&str, &str)] = &[("memory", "10%-from-available"), ("cpus", "50%")];
pub(crate) const CACHE_DEFAULTS: &[(&str, &str)] = &[("memory", "10%-from-available"), ("cpus", "1")];
pub(crate) const QUICK_DEFAULTS: &[(&str, &str)] =
    &[("memory", "60%-from-available"), ("skip-cores", "1"), ("cpus", "100%"), ("plan", "quick")];
/// Every flag a session takes, exactly: any other is refused before anything runs (`Stopped::UnknownFlags`); `--help` names each
pub(crate) const KNOWN_FLAGS: [&str; 31] = [
    "--export-plan", "--ram-latency", "--cache-latency", "--quick-test", "--calibrate-cache", "--calibrate-curve", "--calibrate-seal",
    "--calibrate-all", "--show-calibration", "--output", "--yes", "--no-save", "--create-demo-configs", "--compare-results",
    "--show-results", "--sanitize", "--sanitize-single", "--check-config", "--debug-topology", "--show-topology", "--setup-large-pages",
    "--remove-large-pages", "--startup-debug", "--allow-admin", "--disable-pinning", "--serials", "--help", "-h", "-?", "--version", "-v",
];

/// How a session ended. An error that stops it is `run`'s `Err`.
pub enum SessionEnd {
    /// The run ran, or with `plan_only` (`--startup-debug`) showed its plan: its status, and the time from the end of setup
    Ran { status: RunStatus, elapsed: Duration, plan_only: bool },
    /// The user chose to sign out and back in (or restart Windows) for large pages (`LargePageAnswer::SignOut`), or the right was granted
    /// to their pick (`LargePageAnswer::Grant`), which a new sign-in brings: nothing ran
    SignOutChosen,
    /// Setup stopped it before testing
    Stopped(Stopped),
    /// The command line is a one-shot command, for the caller to run (`commands::run`): nothing ran
    Command(Command),
}

/// Why setup stopped a session.
pub enum Stopped {
    /// `-` flags it doesn't know
    UnknownFlags(Vec<String>),
    /// A parameter it can't take, and why (`params::parse_and_validate_args`)
    Invalid(String),
    /// The CPUs asked for can't be selected (`cpu_selection::choose`)
    CpuSelection(String),
    /// This sign-in lacks the right large pages need, the run's maxpage= allows them, and nothing said to take 4 KiB pages this time
    /// (TODO 113, the owner's rule): the user quit at the large-page question (`LargePageAnswer::Quit`), gave it no answer, or nobody
    /// could answer it, or the grant they picked failed (`Setup::LargePageGrant` said why). Nothing was allocated.
    NeedsLargePages,
}

/// Readies the process for another session (TODO 109): the run settings the last one set (the seed, the width, the bus beat, the topology's
/// typing, rescan, `patterns=`, the calibrations, the threads a core), its start stamp, which names its log and results files, and its run
/// ID, which both carry, and the stop flag, back to a new process's. A frontend running sessions one after another calls it before each,
/// and before the run's log file opens, which takes the stamp; the console runs one a process. Only between sessions: the last one's thread
/// has ended.
pub fn reset_run() {
    crate::run_notifications::next_run();
    crate::pattern::reset_run_settings();
    crate::simd::reset_width();
    crate::seal::reset_calibrated_width();
    crate::cpu_topology::reset_typing();
    crate::tests::reset_run_settings();
    crate::run_context::reset_run_stamp();
    crate::runner::clear_stop();
}

/// The cache calibration tmr-cfg.json holds, as the window shows it before a run (TODO 110): when it was measured, the CPU it was
/// measured on, and whether with the shared anchors (TODO 22). From the file alone: a run checks it against this machine at its setup,
/// and under `calibrate=auto` measures one first when it isn't this machine's or lacks the anchors.
#[derive(Debug, Clone, PartialEq)]
pub struct StoredCalibration {
    pub profile: crate::frontend::CalibrationSnapshot,
    pub at: chrono::DateTime<chrono::Utc>,
    pub cpu: String,
    pub shared: bool,
}

/// The cache calibration stored in TMR's home, if any (`StoredCalibration`)
pub fn stored_calibration() -> Option<StoredCalibration> {
    let config = crate::app_config::AppConfig::load(&crate::app_config::AppConfig::default_path());
    let cpu = config.machine_identity.as_ref().map_or_else(String::new, |identity| identity.cpu_brand.trim().to_string());
    config.calibration.map(|cal| StoredCalibration {
        profile: crate::frontend::CalibrationSnapshot::from_measurement(&cal),
        at: cal.timestamp,
        cpu,
        shared: cal.shared.is_some(),
    })
}

/// Consume the process flag before positional commands and config processing.
pub fn take_admin_flag(args: &mut Vec<String>) -> bool {
    let len = args.len();
    args.retain(|arg| arg != "--allow-admin");
    args.len() != len
}

/// The final consent check, shared by sessions and the window's standalone calibration.
pub fn authorize_run(allow_admin: bool, fe: &dyn Frontend) -> crate::Result<()> {
    crate::home::initialize()?;
    if crate::home::elevated() && !allow_admin && !fe.confirm_admin_run() {
        return Err("Administrator run declined. For an unattended elevated run, pass --allow-admin.".into());
    }
    Ok(())
}

/// A session: `command_line` (the exe's name first) set up, then run, its events to `fe`. Returns how it ended.
pub fn run(command_line: Vec<String>, fe: Arc<dyn Frontend>) -> crate::Result<SessionEnd> {
    run_with_applied_plan(command_line, fe, None, None)
}

pub use crate::notification_actions::NotificationGate;

/// The GUI supplies its live switch before Start so a toggle takes effect even while preflight or consent is pending.
pub fn run_with_notification_gate(command_line: Vec<String>, fe: Arc<dyn Frontend>, gate: NotificationGate) -> crate::Result<SessionEnd> {
    run_with_applied_plan(command_line, fe, Some(gate), None)
}

/// An unsaved GUI plan is an in-memory run input. Named plans and CLI sessions read the selected file at Start.
pub fn run_with_applied_plan(
    command_line: Vec<String>, fe: Arc<dyn Frontend>, gate: Option<NotificationGate>, applied: Option<Arc<Manifest>>,
) -> crate::Result<SessionEnd> {
    let mut notifications = None;
    let result = run_session(command_line, fe, &mut notifications, gate, applied);
    if let Some(notifications) = notifications {
        let status = match &result {
            Ok(SessionEnd::Ran { status, .. }) => *status,
            _ => RunStatus::NotRun,
        };
        notifications.finish(status);
    }
    result
}

pub use crate::run_notifications::{
    AppNotifications, app_started, cancel_pending_power, cancel_run_power, drain as drain_notifications, pending_power,
    take_action_messages,
};

/// An explicit plan or config replaces the GUI's in-memory selection. A test filter narrows the selected experiment.
pub fn has_plan_selector(args: &[String]) -> bool {
    args.iter().any(|arg| arg.starts_with("config=") || arg.starts_with("plan=") || arg == "--quick-test")
}

fn resolve_manifest(args: &[String], applied: Option<Arc<Manifest>>) -> Result<Option<Resolved>, String> {
    if Command::parse(args).is_some() {
        return Ok(None);
    }
    if let Some(config) = args.iter().rev().find_map(|a| a.strip_prefix("config=")) {
        return Resolved::open(config, args);
    }
    if let Some(recipe) = applied
        && !has_plan_selector(args)
    {
        return Resolved::from_recipe(Arc::unwrap_or_clone(recipe), args).map(Some);
    }
    Ok(None)
}

fn session_config(manifest: Option<&Resolved>, config_path: &str) -> Result<Option<crate::config::ModernConfig>, String> {
    match manifest {
        Some(m) => Ok(Some(m.setup.clone())),
        None if !config_path.is_empty() => load_config(config_path).map(Some),
        None => Ok(None),
    }
}

fn run_session(
    command_line: Vec<String>, fe: Arc<dyn Frontend>, notifications: &mut Option<crate::run_notifications::RunNotifications>,
    gate: Option<NotificationGate>, applied: Option<Arc<Manifest>>,
) -> crate::Result<SessionEnd> {
    // A frontend checks first (tmr.exe does), and this is for one that didn't: the kernels would fault on a CPU without them
    if let Some(refusal) = crate::cpu_check::refusal() {
        return Err(refusal.into());
    }
    // The command line as typed, for the results file (`RunConfigSnapshot::command_line`): `args` gains the defaults the modes below add
    let mut args = command_line.clone();
    let allow_admin = take_admin_flag(&mut args);
    // Export snapshots a plan's own limits. Parse it before test/plan defaults add execution-only arguments.
    if let Some(command @ Command::ExportPlan(_)) = Command::parse(&args) {
        return Ok(SessionEnd::Command(command));
    }
    // A recipe may provide run settings but cannot execute commands or grant consent. Explicit invocation settings take precedence.
    let mut manifest = resolve_manifest(&args, applied)?;
    if let Some(m) = &manifest {
        let defaults = m.first_args(&args);
        args.extend(defaults);
    }
    if args.iter().skip(1).any(|a| a == "--live-size" || a.starts_with("--live-size=")) {
        return Ok(SessionEnd::Stopped(Stopped::Invalid(
            "Live history now records the whole run. Remove --live-size or use live=off.".into(),
        )));
    }

    // core-priority= first: it decides how the topology is typed, which `--show-topology` and
    // `--debug-topology` print before any other parameter is read (TODO 96)
    if let Some(value) = args.iter().rev().find_map(|a| a.strip_prefix("core-priority=")) {
        crate::cpu_topology::set_core_priority(crate::cpu_topology::CorePriority::parse(value)?);
    }
    // The native patterns' run settings, before a config loads: patterns= decides how a .cfg's SimpleTests import. The last of each wins,
    // as for every parameter. width= too, before a config's can (TODO 99): a width this CPU lacks stops the run here.
    let mut seen_keys = std::collections::HashSet::new();
    for (key, value) in args.iter().rev().filter_map(|a| a.split_once('=')) {
        if !seen_keys.insert(key) {
            continue;
        }
        match key {
            "seed" => crate::pattern::set_run_seed(crate::pattern::parse_seed(value)?),
            "rescan" => crate::pattern::set_rescan(!value.eq_ignore_ascii_case("off")),
            "beat" => {
                if let Some(beat) = crate::pattern::parse_beat(value)? {
                    crate::pattern::set_beat_override(beat);
                }
            }
            "patterns" => crate::pattern::set_legacy_import(value.eq_ignore_ascii_case("legacy")),
            "width" => crate::simd::set_width(crate::simd::Width::parse(value)?, "width=")?,
            _ => {}
        }
    }

    // Handle test= parameter for filtering tests by pattern
    for arg in &args {
        if let Some(test_pattern) = arg.strip_prefix("test=") {
            fe.event(Setup::TestFilter { pattern: test_pattern.to_string() }.into());
        }
    }

    // A test= filter's runs are quick targeted ones: one cycle, unless cycles= or duration= limits the run
    if args.iter().any(|a| a.starts_with("test=")) {
        default_cycles(&mut args, 1);
    }

    // plan= (TODO 25): its cycles when neither cycles= nor duration= is given. --quick-test names it below; a run that
    // names no plan, config or filter takes the default when the tests are chosen.
    let mut plan_param: Option<&'static crate::plans::Plan> = None;
    for arg in &args {
        if let Some(name) = arg.strip_prefix("plan=") {
            plan_param = Some(crate::plans::find(name)?);
        }
    }
    if let Some(cycles) = plan_param.and_then(|p| p.cycles) {
        default_cycles(&mut args, cycles);
    }

    // Validate that all -- flags are recognized before processing
    // This catches typos and deprecated flags early with helpful error messages
    let unknown_flags: Vec<String> = args
        .iter()
        .filter(|arg| arg.starts_with("--") || arg.starts_with("-"))
        // Exactly: no flag takes a value (`--flag=value`), and a prefix let a typo through (`--quick-tests` ran the stability plan)
        .filter(|arg| !KNOWN_FLAGS.contains(&arg.as_str()))
        .cloned()
        .collect();

    if !unknown_flags.is_empty() {
        return Ok(SessionEnd::Stopped(Stopped::UnknownFlags(unknown_flags)));
    }

    // Handle --ram-latency: DRAM latency characterization with TLB analysis
    // Tests: Read/Write/Copy × (DRAM, DRAMFull) = 6 tests
    // Uses 50% CPUs for realistic multi-threaded DRAM behavior
    let ram_latency_idx = args.iter().position(|a| a == "--ram-latency");
    if ram_latency_idx.is_some() {
        args.retain(|a| a != "--ram-latency");

        // Inject ram-latency defaults
        for (key, default_value) in RAM_DEFAULTS {
            let param_prefix = format!("{}=", key);
            if !args.iter().any(|a| a.starts_with(&param_prefix)) {
                args.push(format!("{}={}", key, default_value));
            }
        }
        // Single cycle for quick latency measurement, unless cycles= or duration= limits the run
        default_cycles(&mut args, 1);
    }

    // Handle --cache-latency: Full cache hierarchy diagnostic (single-thread)
    // Tests: Read/Write/Copy × (L1, L2, L3, DRAM) = 12 tests
    // Uses 1 CPU for clean single-threaded measurements
    let cache_latency_idx = args.iter().position(|a| a == "--cache-latency");
    if cache_latency_idx.is_some() {
        args.retain(|a| a != "--cache-latency");

        // Inject cache-latency defaults: single thread for clean measurements
        for (key, default_value) in CACHE_DEFAULTS {
            let param_prefix = format!("{}=", key);
            if !args.iter().any(|a| a.starts_with(&param_prefix)) {
                args.push(format!("{}={}", key, default_value));
            }
        }
        // Single cycle for quick latency measurement, unless cycles= or duration= limits the run
        default_cycles(&mut args, 1);
    }

    // Handle --quick-test by injecting defaults BEFORE parameter parsing
    // This allows CLI overrides to work: --quick-test cycles=2 skip-cores=0
    let has_quick_test = args.iter().any(|a| a == "--quick-test");
    if has_quick_test {
        fe.event(Setup::QuickTest.into());

        // Inject quick-test defaults (only if not already specified)
        if !args.iter().any(|a| a.starts_with("plan=")) {
            plan_param = crate::plans::find("quick").ok();
        }

        // Only add defaults that aren't already specified on command line
        for (key, default_value) in QUICK_DEFAULTS {
            let param_prefix = format!("{}=", key);
            if !args.iter().any(|a| a.starts_with(&param_prefix)) {
                args.push(format!("{}={}", key, default_value));
            }
        }
        default_cycles(&mut args, 1);

        // Remove --quick-test flag (it's not a real parameter)
        args.retain(|a| a != "--quick-test");
    }

    // Check for special commands
    if let Some(command) = Command::parse(&args) {
        if matches!(command, Command::Calibrate(_)) {
            authorize_run(allow_admin, &*fe)?;
        }
        return Ok(SessionEnd::Command(command));
    }
    // One named later, where parse doesn't look, is refused, not dropped for a run of the tests (tmr memory=50% --help ran them)
    if let Some(flag) = Command::named_later(&args) {
        return Ok(SessionEnd::Stopped(Stopped::Invalid(format!(
            "❌ {flag} is a command: give it first, as in {} {flag}. Nothing was run.",
            args[0]
        ))));
    }
    // TMR's home and its folders, which a run writes its results and log to (TODO 104): one it can't write to stops it here, before it
    // allocates, rather than at the end with no results file
    crate::home::prepare()?;
    if let Some(e) = calibration_flag_without_calibration(&args) {
        return Ok(SessionEnd::Stopped(Stopped::Invalid(e)));
    }

    // Parse and validate ALL command-line arguments using centralized registry
    let validated_params = match params::parse_and_validate_args(&args[1..]) {
        Ok(params) => params,
        Err(e) => return Ok(SessionEnd::Stopped(Stopped::Invalid(e))),
    };

    let config = session_config(manifest.as_ref(), &params::get_string(&validated_params, "config", ""))?;
    let (mut enhanced_memory_strategy, mut error_mode, mut suite_timing, cpu, mut alloc_config, config_opt) = if let Some(config) = config {
        (
            config.to_memory_strategy(),
            config.to_error_mode(),
            config.to_test_suite_timing(),
            config.system.cpu_settings().overridden(&validated_params),
            config.system.memory_allocation.clone(), // Use the config's allocation settings
            Some(config),                            // Keep the full config for test sequence
        )
    } else {
        // Build config from validated command-line parameters
        let (enhanced_memory_strategy, error_mode, suite_timing, cpu, alloc_config) =
            build_config_from_validated_params(&validated_params, fe.as_ref());
        (enhanced_memory_strategy, error_mode, suite_timing, cpu, alloc_config, None)
    };

    // A config's SIMD width (TODO 99), unless width= gave one: a width this CPU lacks stops the run
    if let Some(width) = config_opt.as_ref().and_then(|c| c.system.width.as_deref()) {
        crate::simd::set_width(crate::simd::Width::parse(width)?, "the config's width")?;
    }

    // Apply CLI parameter overrides even when using a config file
    // This allows: tmr.exe config=test.json cycles=1 skip-cores=0 memory=4GiB cpus=50%
    if config_opt.is_some() {
        let registry = params::get_registry();

        // Apply overrides for each parameter (already validated)
        for (key, value) in &validated_params {
            // Only apply if this parameter can override config files
            if !registry.can_override_config(key) {
                continue;
            }

            // Apply the override based on parameter type
            match key.as_str() {
                "errors" => {
                    error_mode = error_mode_of(&validated_params);
                    log::debug!("CLI override: error_mode = {:?}", error_mode);
                }
                "cycles" => {
                    let cycles = params::get_u32(&validated_params, "cycles", 3);
                    suite_timing.global_cycles = Some(cycles);
                    log::debug!("CLI override: global_cycles = {}", cycles);
                }
                "duration" => {
                    let duration = params::get_u32(&validated_params, "duration", 0);
                    suite_timing.global_duration_secs = Some(duration);
                    log::debug!("CLI override: global_duration_secs = {}", duration);
                }
                "memory" => {
                    if let params::ParamValue::String(memory_str) = value {
                        enhanced_memory_strategy = parse_enhanced_memory_parameter(memory_str);
                        log::debug!("CLI override: enhanced_memory_strategy");
                    }
                }
                "cpus" | "cputype" | "skip-cores" | "cpu-stride" | "--disable-pinning" => log::debug!("CLI override: {key} = {value:?}"),
                "topology" => {
                    if let params::ParamValue::String(topology_str) = value {
                        use crate::cpu_topology::{TopologyDetectionMethod, set_topology_detection_method};
                        // Validated by the parameter's parser
                        let method = TopologyDetectionMethod::parse(topology_str).unwrap_or(TopologyDetectionMethod::Auto);
                        set_topology_detection_method(method);
                        log::debug!("CLI override: topology_detection_method = {:?}", method);
                    }
                }
                "minpage" => {
                    if let params::ParamValue::String(page_str) = value {
                        alloc_config.min_page_size = page_str.to_string();
                        log::debug!("CLI override: min_page_size = {}", page_str);
                    }
                }
                "maxpage" => {
                    if let params::ParamValue::String(page_str) = value {
                        alloc_config.max_page_size = page_str.to_string();
                        log::debug!("CLI override: max_page_size = {}", page_str);
                    }
                }
                "hugechunk" | "largechunk" | "largefloor" | "blkroundtarget" | "blkround" => {
                    if let params::ParamValue::String(v) = value {
                        alloc_config.set_block_param(key, v);
                        log::debug!("CLI override: {} = {}", key, v);
                    }
                }
                _ => {} // Ignore unknown overrides
            }
        }
    }

    // Display startup mode and parameters
    // Display build type (helps identify performance issues in logs)
    let build_type = if cfg!(debug_assertions) { "Debug (unoptimized)" } else { "Release (optimized)" };
    fe.event(Setup::StartupHeader { command_line: args.clone(), release: !cfg!(debug_assertions) }.into());
    log::info!("TMR v{} starting - {} build on {}", crate::BUILD.version, build_type, std::env::consts::ARCH);

    // Check environment variables
    // As the loggers read it (TODO 105): its value, or what the console and the log file take without it
    let levels = crate::logfile::levels();
    let rust_log = levels.rust_log.clone().unwrap_or_else(|| {
        format!(
            "not set: the console shows {}, the log file takes {}",
            levels.shown.as_str().to_lowercase(),
            levels.file.as_str().to_lowercase()
        )
    });

    let rust_backtrace = env::var("RUST_BACKTRACE").unwrap_or_else(|_| "not set".to_string());
    let rust_backtrace = (rust_backtrace != "not set").then_some(rust_backtrace);

    // Show which parameters were explicitly set vs defaults
    let mut explicit_params = Vec::new();
    let mut default_params = Vec::new();

    // Use centralized registry to check for recognized parameters
    let registry = params::get_registry();

    for arg in &args[1..] {
        // Check if it's a recognized parameter or flag
        let is_recognized = if arg.starts_with("--") {
            registry.all_keys().contains(&arg.as_str())
        } else if let Some(key) = arg.split('=').next() {
            registry.all_keys().contains(&key)
        } else {
            false
        };

        if is_recognized {
            explicit_params.push(arg.clone());
        }
    }

    // An experiment or standalone config supplies its own defaults.
    if config_opt.is_none() {
        if !args.iter().any(|a| a.starts_with("cputype=")) {
            default_params.push("cputype=threads (default)".to_string());
        }
        if !args.iter().any(|a| a.starts_with("cpus=")) {
            default_params.push("cpus=100% (default)".to_string());
        }
        if !args.iter().any(|a| a.starts_with("memory=")) {
            default_params.push("memory=10%-from-available (default)".to_string());
        }
        if !args.iter().any(|a| a.starts_with("errors=")) {
            default_params.push("errors=log (default)".to_string());
        }
        // duration= alone runs unlimited cycles until its clock
        if !args.iter().any(|a| a.starts_with("cycles=") || a.starts_with("duration=")) {
            default_params.push("cycles=3 (default)".to_string());
        }
    }

    fe.event(Setup::StartupParams { rust_log, rust_backtrace, explicit: explicit_params, defaults: default_params }.into());

    // The CPUs the threads take (TODO 108, `cpu_selection`): the cores ranked by Windows' priority within each L3 group, the groups in
    // turn; skip-cores= leaving out the end of that order (or a range of core numbers), cpus= taking from the front of the rest, or by
    // core number at cpu-stride='s spacing. Selected even when pinning is off: the list also decides which NUMA node each thread's
    // memory comes from, so a pinned/unpinned A/B differs in scheduling alone. The pool skips only the affinity call
    // (`RuntimeConfig.pin_threads`).
    let CpuSettings { cpu_type: cputype, cpus, pinning: pinning_config } = &cpu;
    let avoid_smt = cputype == "cores";
    fe.event(Setup::CpuType { cputype: cputype.clone(), avoid_smt }.into());
    let request = match cpu.request() {
        Ok(request) => request,
        Err(e) => return Ok(SessionEnd::Stopped(Stopped::Invalid(e))),
    };
    let skip = request.skip;
    let topology = get_cpu_topology();
    let cores = crate::cpu_selection::cores(topology);
    let choice = match crate::cpu_selection::choose(&cores, &request) {
        Ok(choice) => choice,
        // Never silently right-size the request: tell the user and stop
        Err(e) => return Ok(SessionEnd::Stopped(Stopped::CpuSelection(e))),
    };
    if let Ok(count) = cpus.parse::<usize>()
        && count > choice.available
    {
        log::warn!(
            "CPU count {count} exceeds the {} CPU(s) available after cputype={cputype} and skip-cores={skip}; using {} threads",
            choice.available,
            choice.cpu_list.len()
        );
    }
    let (order, skipped) = (&choice.order, &choice.skipped);
    match request.stride {
        None => log::info!("Core order: {order:?}, the threads from the front; skip-cores={skip} leaves out {skipped:?}"),
        Some(stride) => {
            log::info!("Core order: {order:?}; skip-cores={skip} leaves out {skipped:?}, cpu-stride={stride} takes the rest by core number")
        }
    }
    // `cpus=` is relative to the cores left: any value <= 100% is always valid, which keeps configs portable across 4/6/8/16-core
    // machines. The relative math made explicit, so `cpus=50%` after a skip isn't a surprise.
    if let Some(percent) = choice.percent {
        fe.event(Setup::CpuCount { percent, available: choice.available, threads: choice.threads }.into());
    }
    let cpu_list = choice.cpu_list.clone();
    let actual_threads = cpu_list.len();

    // The workers' priority, and the window's thread's, which the selection carries to the window
    let (thread_priority, window_priority) =
        priorities(&validated_params, config_opt.as_ref().and_then(|c| c.system.thread_priority.as_deref()))?;

    // Detect SIMD capabilities
    let simd_caps = crate::detect_simd_capabilities();
    fe.event(
        Setup::Selection(Box::new(Selection {
            error_mode,
            threads: actual_threads,
            available: choice.available,
            cputype: cputype.clone(),
            cpu_list: cpu_list.clone(),
            pinned: pinning_config.enable_pinning,
            skip,
            skipped: choice.skipped.clone(),
            avoid_smt_doubling: pinning_config.avoid_smt_doubling,
            cycles: suite_timing.global_cycles,
            duration_secs: suite_timing.global_duration_secs,
            simd: simd_caps.clone(),
            window_priority,
        }))
        .into(),
    );

    fe.event(Setup::LargePageCheck.into());

    // Without the privilege, a run whose maxpage= allows large pages (the default) is asked first (TODO 113, the owner's rule): it takes
    // 4 KiB pages only when told to, or with minpage=reg-page maxpage=reg-page, which asks nothing
    use crate::memory::allocator::PageSizeLevel;
    let wants_large = manifest.as_ref().map_or_else(
        || PageSizeLevel::from_config_str(&alloc_config.max_page_size) > PageSizeLevel::Regular,
        crate::manifest::Resolved::wants_large_pages,
    );
    match settle_large_pages(&*fe, crate::memory::large_page_question(wants_large), crate::memory::grant_large_pages) {
        // A run of 4 KiB pages (maxpage=reg-page) needs no right, so its check isn't shown, as after the question's "4 KiB pages this
        // time": without the right its lines read as faults when nothing is wrong (review)
        LargePages::Unasked if !wants_large => {}
        LargePages::Unasked => fe.event(Setup::LargePageDiagnostic { report: crate::memory::diagnose_large_pages() }.into()),
        LargePages::SignOut => return Ok(SessionEnd::SignOutChosen),
        // 4 KiB pages this time, both ends of the range (decision 5a), pageable: the default minpage needs large pages (TODO 88; its
        // locked 4 KiB pages are only a tail where they run short, TODO 131)
        LargePages::Regular => {
            if let Some(manifest) = manifest.as_mut() {
                manifest.regular_pages = true;
            }
            let pageable = crate::memory::allocator::RegularPages::Pageable.label();
            alloc_config.min_page_size = pageable.to_string();
            alloc_config.max_page_size = pageable.to_string();
        }
        // Before anything is allocated: the question's answer, or the grant's failure, said why
        LargePages::Quit => return Ok(SessionEnd::Stopped(Stopped::NeedsLargePages)),
    }

    let usable = crate::check_large_page_privilege().is_ok();
    // Without the privilege, a large minpage refuses the run at allocation, and so does reg-lock, the default: its 4 KiB pages are only
    // a tail where the large pages run short (TODO 131)
    let min_needs_large = PageSizeLevel::from_config_str(&alloc_config.min_page_size) > PageSizeLevel::Regular
        || crate::memory::allocator::RegularPages::from_config_str(&alloc_config.min_page_size)
            == crate::memory::allocator::RegularPages::Locked;
    let right_held = crate::memory::privileges::in_token();
    fe.event(Setup::LargePageStatus { usable, min_page: alloc_config.min_page_size.clone(), min_needs_large, right_held }.into());

    let plan_only = args.iter().any(|a| a == "--startup-debug");
    if !plan_only {
        authorize_run(allow_admin, &*fe)?;
        *notifications = crate::run_notifications::RunNotifications::for_account(gate);
    }

    // Serials out of what the run shows and keeps unless `--serials`, before SMBIOS is first read and logged (TODO 105)
    crate::smbios::hide_serials_unless_kept(&args);

    // Get system info for later use (formatted output comes via reporter below)
    let system_info = crate::tests::get_system_info();
    let cache_info = system_info.get_cache_info();

    // The threads that share a core's caches: the most the selection put on one core, so cputype=threads with one thread a core
    // (cpus=50% on 2-way SMT) doesn't halve the cache-sized extents (TODO 108)
    crate::set_active_threads_per_core(choice.threads_per_core);
    // And the threads that share an L3 group's: the most the selection put in one, which an L3-sized extent is shared by
    crate::tests::set_active_threads_per_l3(choice.threads_per_l3);

    // Detect SMBIOS data for identity validation
    let smbios = crate::smbios::get_smbios();

    // The cache calibration (TODO 22, `calibrate=`): auto takes this machine's from tmr-cfg.json, and the run measures one before its tests
    // when there is none with the shared anchors; recheck probes a stored one first (TODO 116); always measures each run; off takes none,
    // nor the seal's width
    let calibrate = args.iter().rev().find_map(|a| a.strip_prefix("calibrate=")).map_or("auto".to_string(), str::to_ascii_lowercase);
    let mut calibrate_first = None;
    if calibrate != "off" {
        let cfg_path = crate::app_config::AppConfig::default_path();
        // A file there but unread is said, one that isn't a config kept aside first, before the calibration measured is saved over it;
        // when its last good copy was taken, on a line of its own, and the run goes by the copy's calibrations
        let (app_config, unreadable) = crate::app_config::AppConfig::load_for_setup(&cfg_path);
        let unreadable = match unreadable {
            Some(restored) if *restored.last_good() == crate::frontend::LastGoodCopy::Taken => {
                fe.event(Setup::ConfigRestored(restored).into());
                None
            }
            unreadable => unreadable,
        };
        let valid = app_config.is_calibration_valid(system_info, smbios);
        let stored = app_config.calibration.as_ref().filter(|_| valid);
        // The one stored, until a new one is in
        crate::set_calibration_data(stored.cloned());
        let others = app_config.machine_id.is_some() && app_config.calibration.is_some();
        let (first, state) = cache_calibration_first(&calibrate, stored, others, unreadable);
        fe.event(Setup::CacheCalibration(state).into());
        calibrate_first = first;
        let seal = load_seal_calibration(&app_config, system_info, smbios, crate::seal::set_calibrated_width);
        fe.event(Setup::SealCalibration(seal).into());
    } else {
        fe.event(Setup::CacheCalibration(CacheCalibrationState::Disabled).into());
        crate::set_calibration_data(None);
    }

    let system = {
        use crate::reporting::system_info_builder::build_system_info_report;

        // With the cache calibration the run takes beside CPUID's sizes (`calibration_shown`)
        let stored = crate::tests::get_calibration_data();
        let report = build_system_info_report(system_info, &simd_caps, calibration_shown(calibrate_first, stored.as_deref()));
        // Every hypervisor CPUID reports, a VM's or the one VBS runs on a desktop, and what made it a VM (TODO 115)
        let hypervisor = (cache_info.is_virtual_machine || cache_info.hypervisor_name.is_some()).then(|| crate::frontend::Hypervisor {
            name: cache_info.hypervisor_name.clone().unwrap_or_else(|| "unidentified".to_string()),
            vm_signs: cache_info.vm_signs.clone(),
        });
        Setup::SystemInfo {
            report: Box::new(report),
            memory_modules: crate::smbios::shown_modules(&smbios.memory_modules),
            system: crate::smbios::shown_system(&smbios.system),
            bios: smbios.bios.clone(),
            hypervisor,
            os: crate::windows_version::WindowsVersion::detect().cloned().map(Box::new),
        }
    };
    let (report, smt_p_cores, e_cores_skipped_first) =
        crate::cpu_selection::startup_topology(&cores, &request, &choice, pinning_config.enable_pinning, is_hybrid_cpu(topology));
    show_the_machine(&*fe, system, Setup::CpuTopology { report: Box::new(report), smt_p_cores, e_cores_skipped_first });

    // Calculate memory layout using enhanced system
    // Checks the block sizes too, so a bad one stops the run before anything is allocated
    let share_rounding = alloc_config.share_rounding()?;
    let enhanced_layout = enhanced_memory_strategy.create_layout(actual_threads, share_rounding)?;

    fe.event(Setup::Starting.into());

    let mut runtime_config = detect_runtime_capabilities(&alloc_config);
    runtime_config.cpu_list = Some(cpu_list);
    runtime_config.pin_threads = pinning_config.enable_pinning;

    runtime_config.thread_priority = thread_priority;
    if runtime_config.thread_priority == crate::runner::ThreadPriority::Realtime
        && runtime_config.cpu_list.as_ref().is_some_and(|cpus| cpus.len() >= crate::cpu_topology::logical_cpu_ids().len())
    {
        fe.event(Setup::RealtimeOnEveryCpu.into());
    }
    runtime_config.enhanced_memory_strategy = enhanced_memory_strategy.clone();

    // Extract channels parameter if provided (overrides config default of 2)
    let channels_override = if params::has_param(&validated_params, "channels") {
        Some(params::get_usize(&validated_params, "channels", 2) as u32)
    } else {
        None
    };

    // The seal and its width, if given (the parser has validated them)
    let seal_override = params::has_param(&validated_params, "seal").then(|| params::get_string(&validated_params, "seal", "tmr"));
    let seal_width_override =
        params::has_param(&validated_params, "seal-width").then(|| params::get_string(&validated_params, "seal-width", "auto"));
    // What the run records (TODO 105), if given
    let record_override = params::has_param(&validated_params, "record").then(|| params::get_string(&validated_params, "record", "full"));

    // Extract the mirror override if provided (the parser has validated it)
    let mirror_override = if params::has_param(&validated_params, "mirror") {
        params::get_string(&validated_params, "mirror", "whole").parse::<crate::config::MirrorMode>().ok()
    } else {
        None
    };

    let (load_levels_override, load_pairs_override, load_window_ms_override) = load_overrides(&validated_params);
    let latency_override = latency_overrides(&validated_params);

    // Extract pattern-mode override if provided
    let pattern_mode_override = if params::has_param(&validated_params, "pattern-mode") {
        Some(params::get_u32(&validated_params, "pattern-mode", 0))
    } else {
        None
    };

    // Mem-Sequence's passes and order, if given (the parser has checked them)
    let sequence_override = params::has_param(&validated_params, "sequence").then(|| params::get_string(&validated_params, "sequence", ""));
    let order_override = params::has_param(&validated_params, "order").then(|| params::get_string(&validated_params, "order", "forward"));

    // Extract verify-reps override if provided
    let verify_reps_override =
        if params::has_param(&validated_params, "verify-reps") { Some(params::get_u32(&validated_params, "verify-reps", 1)) } else { None };

    // Extract test-reps override if provided
    let test_reps_override =
        if params::has_param(&validated_params, "test-reps") { Some(params::get_u32(&validated_params, "test-reps", 1)) } else { None };

    // Extract write-read-cycles override if provided
    let wrc_override = if params::has_param(&validated_params, "write-read-cycles") {
        Some(params::get_u32(&validated_params, "write-read-cycles", 1))
    } else {
        None
    };

    let start_time = std::time::Instant::now();

    let final_test_filter = test_filter(&command_line);

    let plan = crate::plans::resolve(plan_param, config_opt.is_some(), final_test_filter.is_some())?;
    if let Some(plan) = plan {
        fe.event(Setup::Plan { name: plan.name, about: plan.about, is_default: plan_param.is_none() }.into());
    }

    let status = run_tests_with_layout_and_timing_filtered(
        crate::runner::RunSetup {
            calibrate_first,
            layout: enhanced_layout,
            error_mode,
            suite_timing,
            runtime_config,
            config: config_opt.as_ref(),
            overrides: crate::runner::TestRunOverrides {
                manifest: manifest.as_ref(),
                single_test_filter: final_test_filter,
                plan,
                seal_override: seal_override.as_deref(),
                seal_width_override: seal_width_override.as_deref(),
                record_override: record_override.as_deref(),
                live_override: params::has_param(&validated_params, "live").then(|| params::get_bool(&validated_params, "live", true)),
                live_keep: crate::live_history::Retention::parse(&params::get_string(&validated_params, "live-keep", "")),
                mirror_override,
                load_levels_override: load_levels_override.as_deref(),
                load_pairs_override,
                load_window_ms_override,
                latency_override,
                pattern_mode_override,
                sequence_override: sequence_override.as_deref(),
                order_override: order_override.as_deref(),
                verify_reps_override,
                test_reps_override,
                wrc_override,
                channels_override,
                plan_only,
                command_line: &command_line,
            },
            cache_info,
        },
        &fe,
        notifications.as_mut(),
    );

    Ok(SessionEnd::Ran { status, elapsed: start_time.elapsed(), plan_only })
}

/// The loaded latency tests' settings, each if given (the parser has checked them): `load-levels=`, `load-pairs=`, `load-window-ms=`
/// (TODO 117)
fn load_overrides(validated: &HashMap<String, params::ParamValue>) -> (Option<Vec<crate::loaded::Level>>, Option<u32>, Option<u32>) {
    let levels = params::has_param(validated, "load-levels")
        .then(|| crate::loaded::Level::parse_list(&params::get_string(validated, "load-levels", "")).ok())
        .flatten();
    let pairs = params::has_param(validated, "load-pairs").then(|| params::get_u32(validated, "load-pairs", 0));
    let window_ms = params::has_param(validated, "load-window-ms").then(|| params::get_u32(validated, "load-window-ms", 0));
    (levels, pairs, window_ms)
}

/// The latency read tests' measuring threads, each if given (the parser has checked them): `latency-threads=`, `latency-hits=`,
/// `latency-cores=` (TODO 119)
fn latency_overrides(validated: &HashMap<String, params::ParamValue>) -> crate::measure::Overrides {
    let text = |key: &str| params::has_param(validated, key).then(|| params::get_string(validated, key, ""));
    crate::measure::Overrides {
        threads: text("latency-threads").and_then(|v| crate::measure::LatencyThreads::parse(&v).ok()),
        hits: text("latency-hits").and_then(|v| crate::measure::parse_hits(&v).ok()),
        cores: text("latency-cores").and_then(|v| crate::measure::LatencyCores::parse(&v).ok()),
    }
}

/// Gives `args` a mode's or a plan's `cycles=N` (`cycles`), unless they already limit the run: by `cycles=`, or by `duration=`, which a
/// cycle count would cut short (`test=Mem-* duration=3600` ran one cycle)
fn default_cycles(args: &mut Vec<String>, cycles: u32) {
    if !args.iter().any(|a| a.starts_with("cycles=") || a.starts_with("duration=")) {
        args.push(format!("cycles={cycles}"));
    }
}

/// Why `args` can't be run, if they give `--yes` or `--no-save` to anything but a calibration (`commands::Command::Calibrate` takes them
/// first): they answer its save question, which nothing else asks.
fn calibration_flag_without_calibration(args: &[String]) -> Option<String> {
    args.iter().find(|a| *a == "--yes" || *a == "--no-save").map(|flag| {
        format!(
            "{flag} answers a calibration's save question: give it with --calibrate-cache, \
         --calibrate-seal or --calibrate-all"
        )
    })
}

/// The workers' priority (TODO 77), `priority=` over the config's `thread_priority` (`config`), else High; and the window's thread's during
/// a run (`window-priority=`, the owner's, 2026-11-02), else the workers'. Their parsers have checked them, and the config's
/// `validate_system`.
fn priorities(validated: &HashMap<String, params::ParamValue>, config: Option<&str>) -> Result<(ThreadPriority, ThreadPriority), String> {
    let given = |key| params::has_param(validated, key).then(|| params::get_string(validated, key, ""));
    let workers = match given("priority").as_deref().or(config) {
        Some(priority) => priority.parse()?,
        None => ThreadPriority::default(),
    };
    let window = match given("window-priority") {
        Some(priority) => priority.parse()?,
        None => workers,
    };
    Ok((workers, window))
}

/// The seal's width under `auto`, at startup (TODO 99): this machine's seal calibration (`AppConfig::valid_seal_calibration`), whose width
/// `set` makes the one `auto` resolves to (`seal::set_calibrated_width` in a run), else none, so the rule; and which it was.
fn load_seal_calibration(
    app_config: &crate::app_config::AppConfig, system_info: &crate::SystemInfo, smbios: &crate::smbios::SmbiosData,
    set: impl FnOnce(crate::seal::SealWidth),
) -> SealCalibrationState {
    let seal = app_config.valid_seal_calibration(system_info, smbios).and_then(|s| s.width().map(|w| (s, w)));
    match (seal, &app_config.seal_calibration) {
        (Some((seal, width)), _) => {
            set(width);
            SealCalibrationState::Loaded { bits: seal.width_bits, at: seal.timestamp }
        }
        (None, Some(_)) => SealCalibrationState::Stale,
        (None, None) => SealCalibrationState::None,
    }
}

/// What a run does with the cache calibration before its tests under `calibrate` (not off), and what the setup says of it: `stored`,
/// tmr-cfg.json's when it is this machine's; `others`, whether it holds one that isn't; `unreadable`, what was wrong with a file there but
/// unread whose last good copy wasn't taken (`AppConfig::load_for_setup`), which holds none the run can take, whatever `calibrate` says
fn cache_calibration_first(
    calibrate: &str, stored: Option<&crate::calibration::CalibrationResults>, others: bool,
    unreadable: Option<crate::frontend::UnreadableConfig>,
) -> (Option<crate::runner::CalibrateFirst>, CacheCalibrationState) {
    use crate::runner::CalibrateFirst;
    let measure = |why| (Some(CalibrateFirst::Measure), CacheCalibrationState::Measuring(why));
    match (stored, unreadable) {
        (_, Some(unreadable)) => measure(MeasureWhy::Unreadable(unreadable)),
        _ if calibrate == "always" => measure(MeasureWhy::Always),
        (Some(cal), None) if cal.shared.is_some() && calibrate == "recheck" => {
            (Some(CalibrateFirst::Recheck), CacheCalibrationState::Rechecking { at: cal.timestamp })
        }
        (Some(cal), None) if cal.shared.is_some() => (None, CacheCalibrationState::Loaded { at: cal.timestamp }),
        (Some(_), None) => measure(MeasureWhy::OneThreadOnly),
        (None, None) if others => measure(MeasureWhy::OtherHardware),
        (None, None) => measure(MeasureWhy::NoneStored),
    }
}

/// The cache calibration the setup's cache table shows beside CPUID's sizes: the stored one the run takes, `calibrate=auto`'s or
/// recheck's (which keeps it unless its probes find it has drifted); none when the run measures one before its tests (calibrate=always,
/// or one thread alone measured the one stored), whose own table shows it after allocation
fn calibration_shown(
    first: Option<crate::runner::CalibrateFirst>, stored: Option<&crate::calibration::CalibrationResults>,
) -> Option<&crate::calibration::CalibrationResults> {
    use crate::runner::CalibrateFirst;
    match first {
        None | Some(CalibrateFirst::Recheck) => stored,
        Some(CalibrateFirst::Measure) => None,
    }
}

/// The machine's sections, in the setup's order (the owner, 0.1.1), none needing another's: System Information (`system`), then Windows'
/// memory, then the CPUs the threads take (`topology`)
fn show_the_machine(fe: &dyn Frontend, system: Setup, topology: Setup) {
    fe.event(system.into());
    fe.event(Setup::MemoryStatus(crate::runner::memory_status()).into());
    fe.event(topology.into());
}

/// Parsed configuration bundle produced from validated CLI parameters:
/// `(memory_strategy, error_mode, suite_timing, cpu selection, alloc)`.
type ParsedRunConfig = (EnhancedMemoryStrategy, ErrorMode, TestSuiteTiming, CpuSettings, MemoryAllocationConfig);

/// Build configuration from validated parameters (using centralized registry). What the allocation and pinning parameters set goes to `fe`,
/// once they are read.
/// `errors=` as the run takes it, `log` without one: by `ErrorMode::parse`, which its parameter was validated with, so `halt:N` is
/// `HaltAfter(N)` (it used to fall to `Log` here: only a JSON config's `error_mode` reached halt:N)
fn error_mode_of(validated: &HashMap<String, params::ParamValue>) -> ErrorMode {
    ErrorMode::parse(&params::get_string(validated, "errors", "log")).unwrap_or(ErrorMode::Log)
}

fn build_config_from_validated_params(validated: &HashMap<String, params::ParamValue>, fe: &dyn Frontend) -> ParsedRunConfig {
    let cpu = CpuSettings::default().overridden(validated);

    let error_mode = error_mode_of(validated);

    // The suite's limits: cycles=, duration= or both, whichever is reached first (the runner checks each between cycles), else 3 cycles
    let (cycles, duration) = (params::has_param(validated, "cycles"), params::has_param(validated, "duration"));
    let suite_timing = if cycles || duration {
        TestSuiteTiming {
            global_cycles: cycles.then(|| params::get_u32(validated, "cycles", 3)),
            global_duration_secs: duration.then(|| params::get_u32(validated, "duration", 0)),
        }
    } else {
        TestSuiteTiming::default()
    };

    // Build memory strategy (requires special parsing)
    let enhanced_memory_strategy = if let Some(params::ParamValue::String(memory_str)) = validated.get("memory") {
        parse_enhanced_memory_parameter(memory_str)
    } else {
        EnhancedMemoryStrategy::default()
    };

    // Build memory allocation config
    let mut alloc_config = MemoryAllocationConfig::default();
    let mut notes = Vec::new();

    // Handle page size overrides
    if let Some(params::ParamValue::String(page_str)) = validated.get("minpage") {
        alloc_config.min_page_size = page_str.to_string();
        notes.push(ParamNote::MinPage(page_str.to_string()));
    }
    if let Some(params::ParamValue::String(page_str)) = validated.get("maxpage") {
        alloc_config.max_page_size = page_str.to_string();
        notes.push(ParamNote::MaxPage(page_str.to_string()));
    }
    for key in MemoryAllocationConfig::BLOCK_PARAMS {
        if let Some(params::ParamValue::String(v)) = validated.get(key) {
            alloc_config.set_block_param(key, v);
            notes.push(ParamNote::Block(key, v.to_string()));
        }
    }

    // Handle topology (has side effect of setting global state)
    if let Some(params::ParamValue::String(topology_str)) = validated.get("topology") {
        use crate::cpu_topology::{TopologyDetectionMethod, set_topology_detection_method};
        // Validated by the parameter's parser
        let method = TopologyDetectionMethod::parse(topology_str).unwrap_or(TopologyDetectionMethod::Auto);
        set_topology_detection_method(method);
        notes.push(ParamNote::Topology(method.name()));
    }

    // Note skip-cores if specified: as given, which the selection resolves later (TODO 108: the count it noted was the default's)
    if params::has_param(validated, "skip-cores") {
        notes.push(ParamNote::SkipCores(cpu.pinning.skip_spec.clone()));
    }
    if !cpu.pinning.enable_pinning {
        notes.push(ParamNote::PinningOff);
    }
    if !notes.is_empty() {
        fe.event(Setup::ParamNotes(notes).into());
    }

    (enhanced_memory_strategy, error_mode, suite_timing, cpu, alloc_config)
}

/// What the large-page question decided (`settle_large_pages`).
#[derive(Debug, PartialEq, Eq)]
enum LargePages {
    /// There was none to ask: the diagnostic says how they stand
    Unasked,
    /// End the session, for a new sign-in: the right is in the policy, from before or granted now
    SignOut,
    /// This run on 4 KiB pages, as the user said, the right left as it is
    Regular,
    /// End the session before allocating: the user quit, or didn't answer, or the grant they picked failed (`Setup::LargePageGrant` says
    /// why), and nothing runs on 4 KiB pages unasked
    Quit,
}

/// Puts `question`, the large-page check's (`memory::large_page_question`), to `fe`, and says what the answer decides, from the session's
/// own copy of the question, so a frontend can't change whom a grant goes to. `grant` is called, with the candidate picked, only when the
/// question offered the grant and the answer picked one of its candidates; its outcome goes to `fe`, and a failed one quits. An answer
/// that isn't the question's (a grant to the sign-in's question, an index past the list) changes nothing and quits. The owner's rule on
/// large pages (2026-09-14, and TODO 113's decision 5a): pause and warn, the user decides on 4 KiB pages, nothing changes the system
/// unasked, and nothing runs on 4 KiB pages unasked.
fn settle_large_pages(
    fe: &dyn Frontend, question: Option<LargePageQuestion>, grant: impl FnOnce(&Candidate) -> Result<(), String>,
) -> LargePages {
    let Some(question) = question else {
        return LargePages::Unasked;
    };
    match (fe.ask_large_pages(&question), question) {
        (LargePageAnswer::Regular, _) => LargePages::Regular,
        (LargePageAnswer::Quit, _) => LargePages::Quit,
        (LargePageAnswer::SignOut, LargePageQuestion::SignIn { .. }) => LargePages::SignOut,
        (LargePageAnswer::Grant(i), LargePageQuestion::Grant { mut candidates, .. }) if i < candidates.len() => {
            let candidate = candidates.swap_remove(i);
            let outcome = grant(&candidate);
            let granted = outcome.is_ok();
            fe.event(Setup::LargePageGrant { account: candidate.name, outcome }.into());
            if granted { LargePages::SignOut } else { LargePages::Quit }
        }
        (answer, question) => {
            log::warn!("The large-page answer {answer:?} isn't one to {question:?}: TMR quits, granting nothing and running nothing");
            LargePages::Quit
        }
    }
}

fn parse_enhanced_memory_parameter(param: &str) -> EnhancedMemoryStrategy {
    let allocation_mode = crate::memory::allocation_strategy::AllocationMode::parse(param).expect("memory= is checked when it is parsed");
    EnhancedMemoryStrategy { allocation_mode }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn applied_gui_plan_is_the_run_configuration_without_a_file_or_default_stability_plan() {
        let _width = crate::simd::TestWidth::set(Some(crate::simd::Width::W256));
        let mut recipe = Manifest::new("In memory".into());
        recipe.add_preset("perf").unwrap();
        let recipe = Arc::new(recipe);
        let mut args = vec!["tmr".into(), "cycles=3".into(), "test=Lat-DRAM-Read".into()];
        let selected = resolve_manifest(&args, Some(Arc::clone(&recipe))).unwrap().unwrap();
        let config = session_config(Some(&selected), "").unwrap().unwrap();
        assert_eq!(config.metadata.name, recipe.name);
        assert_eq!(config.to_test_suite_timing().global_cycles, Some(3));
        struct PlanReport(std::sync::Mutex<Option<Box<crate::reporting::models::TestConfigurationReport>>>);
        impl Frontend for PlanReport {
            fn event(&self, event: crate::frontend::Event) {
                if let crate::frontend::Event::Run(crate::frontend::Run::TestPlan(plan)) = event {
                    *self.0.lock().unwrap() = Some(plan);
                }
            }
            fn ask_large_pages(&self, _: &LargePageQuestion) -> LargePageAnswer {
                LargePageAnswer::Quit
            }
        }
        let report = Arc::new(PlanReport(Default::default()));
        let fe: Arc<dyn Frontend> = report.clone();
        let (layout, runtime_config) = crate::runner::test_support::golden_layout();
        // The normal runner's plan-only path stops before allocation. It must publish exactly the filtered step and the experiment's notes.
        let config = Some(&config);
        assert!(crate::plans::resolve(None, config.is_some(), false).unwrap().is_none());
        let run = crate::runner::RunSetup {
            calibrate_first: None,
            layout,
            runtime_config,
            error_mode: ErrorMode::Log,
            suite_timing: selected.setup.to_test_suite_timing(),
            config,
            cache_info: &crate::cache::CacheInfo::default(),
            overrides: crate::runner::TestRunOverrides {
                manifest: Some(&selected),
                single_test_filter: test_filter(&args),
                plan_only: true,
                ..Default::default()
            },
        };
        assert_eq!(run_tests_with_layout_and_timing_filtered(run, &fe, None), RunStatus::Passed);
        let report = report.0.lock().unwrap().take().unwrap();
        assert_eq!(report.tests.len(), 1);
        assert_eq!(report.tests[0].name, "Lat-DRAM-Read (b0.5:Lat-DRAM-Read)");
        assert!(report.notes.iter().any(|n| n.contains("In memory · 3 outer cycle(s)")));
        assert!(resolve_manifest(&args, None).unwrap().is_none());
        args[2] = "test=nonexistent-step".into();
        assert!(resolve_manifest(&args, Some(Arc::clone(&recipe))).is_err_and(|e| e.contains("nonexistent-step")));

        let dir = crate::results::TempDir::new("named-run-plan");
        let path = dir.file("Named.tmrplan.json");
        let mut named = Manifest::new("Named".into());
        named.add_preset("quick").unwrap();
        named.save(std::path::Path::new(&path)).unwrap();
        let from_file = vec!["tmr".into(), format!("config={path}")];
        for applied in [None, Some(Arc::clone(&recipe))] {
            assert_eq!(resolve_manifest(&from_file, applied).unwrap().unwrap().recipe.name, named.name);
        }
        for selector in ["plan=quick", "--quick-test", "--help"] {
            assert!(resolve_manifest(&["tmr".into(), selector.into()], Some(Arc::clone(&recipe))).unwrap().is_none());
        }
    }

    /// `--yes` and `--no-save` go with a calibration, which takes them before this check; a run that gives either is stopped with what they
    /// are for.
    #[test]
    fn the_save_flags_go_only_with_a_calibration() {
        let args = |line: &[&str]| line.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(calibration_flag_without_calibration(&args(&["tmr", "memory=50%"])), None);
        for flag in ["--yes", "--no-save"] {
            let e = calibration_flag_without_calibration(&args(&["tmr", "memory=50%", flag])).expect(flag);
            assert!(e.starts_with(flag) && e.contains("--calibrate-all"), "{e}");
        }
        assert!(matches!(Command::parse(&args(&["tmr", "--calibrate-seal", "--yes"])), Some(Command::Calibrate(_))));
    }

    /// A frontend that shows nothing and answers the large-page question with quit
    struct Quiet;
    impl Frontend for Quiet {
        fn event(&self, _: crate::frontend::Event) {}
        fn ask_large_pages(&self, _: &LargePageQuestion) -> LargePageAnswer {
            LargePageAnswer::Quit
        }
    }

    #[test]
    fn unattended_elevated_calibration_needs_the_process_flag_but_setup_does_not() {
        let session = |tail: &[&str]| run(std::iter::once("tmr").chain(tail.iter().copied()).map(str::to_owned).collect(), Arc::new(Quiet));
        // Session setup dispatches these commands; the test never executes them or changes an account right.
        for command in ["--setup-large-pages", "--remove-large-pages"] {
            assert!(matches!(session(&[command]), Ok(SessionEnd::Command(_))));
        }
        if crate::home::elevated() {
            assert!(session(&["--calibrate-seal", "--yes"]).is_err_and(|e| e.to_string().contains("--allow-admin")));
        }
        assert!(matches!(session(&["--calibrate-seal", "--allow-admin"]), Ok(SessionEnd::Command(Command::Calibrate(_)))));
    }

    /// errors= on the command line (and so the window's) takes every form `ErrorMode::parse` does: halt:N stops after N errors, as a JSON
    /// config's error_mode always did
    #[test]
    fn errors_from_the_command_line_take_halt_after_n() {
        let mode = |line: &[&str]| {
            let args: Vec<String> = line.iter().map(|s| s.to_string()).collect();
            let validated = params::parse_and_validate_args(&args).unwrap();
            let (_, from_params, ..) = build_config_from_validated_params(&validated, &Quiet);
            assert_eq!(from_params, error_mode_of(&validated), "both paths agree");
            from_params
        };
        assert_eq!(mode(&["errors=halt:8"]), ErrorMode::HaltAfter(8));
        assert_eq!(mode(&["errors=HALT:100"]), ErrorMode::HaltAfter(100));
        assert_eq!(mode(&["errors=halt"]), ErrorMode::Halt);
        assert_eq!(mode(&["errors=stop"]), ErrorMode::Halt);
        assert_eq!(mode(&["errors=panic"]), ErrorMode::Panic);
        assert_eq!(mode(&["errors=log"]), ErrorMode::Log);
        assert_eq!(mode(&[]), ErrorMode::Log, "the default");
        assert!(params::parse_and_validate_args(&["errors=halt:0".into()]).is_err(), "zero cannot be a halt threshold");
    }

    /// cycles= and duration= together limit a run to whichever is reached first, as a config's timing does (`cycles=5 duration=600` ran
    /// 5 cycles, the clock dropped); duration= alone runs unlimited cycles, and neither 3. A mode's or a plan's cycle count (test=,
    /// plan=quick, --quick-test, --ram-latency, --cache-latency) is added only when neither is given: `test=Mem-* duration=3600` ran one
    /// cycle.
    #[test]
    fn cycles_and_duration_limit_a_run_together() {
        let args = |line: &[&str]| line.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let timing = |line: &[&str]| {
            let (_, _, timing, ..) = build_config_from_validated_params(&params::parse_and_validate_args(&args(line)).unwrap(), &Quiet);
            (timing.global_cycles, timing.global_duration_secs)
        };
        assert_eq!(timing(&["cycles=5", "duration=600"]), (Some(5), Some(600)), "both, whichever first");
        assert_eq!(timing(&["duration=60"]), (None, Some(60)), "the clock alone");
        assert_eq!(timing(&["cycles=2"]), (Some(2), None), "cycles alone");
        assert_eq!(timing(&[]), (Some(3), None), "neither");

        let defaulted = |line: &[&str]| {
            let mut line = args(line);
            default_cycles(&mut line, 1);
            line
        };
        assert_eq!(defaulted(&["tmr", "test=Mem-*"]), args(&["tmr", "test=Mem-*", "cycles=1"]));
        assert_eq!(defaulted(&["tmr", "test=Mem-*", "duration=60"]), args(&["tmr", "test=Mem-*", "duration=60"]), "the clock limits it");
        assert_eq!(defaulted(&["tmr", "cycles=5"]), args(&["tmr", "cycles=5"]));
    }

    /// TODO 117: the command line's load-levels=, load-pairs= and load-window-ms= reach the run's overrides as given, each alone, and
    /// none of them unless given
    #[test]
    fn the_load_settings_reach_the_runs_overrides() {
        use crate::loaded::Level;
        let overrides = |line: &[&str]| {
            let args: Vec<String> = line.iter().map(|s| s.to_string()).collect();
            load_overrides(&params::parse_and_validate_args(&args).unwrap())
        };
        let all = overrides(&["load-levels=4029,60%", "load-pairs=2", "load-window-ms=250"]);
        assert_eq!(all, (Some(vec![Level::MiBs(4029.0), Level::Percent(60.0)]), Some(2), Some(250)));
        assert_eq!(overrides(&["load-pairs=20"]), (None, Some(20), None));
        assert_eq!(overrides(&["load-window-ms=3000"]), (None, None, Some(3000)));
        assert_eq!(overrides(&["cycles=1"]), (None, None, None));
    }

    /// A command past the first argument, a misspelled flag and a flag nothing reads each stop the session before anything runs: they were
    /// dropped and the tests ran (`tmr memory=50% --help` ran the stability plan, as `--quick-tests` did, not the quick one), or, for
    /// `--calibration-file`, passed and were ignored. Each stops before TMR's home is prepared or anything is allocated.
    #[test]
    fn a_misplaced_command_or_an_unknown_flag_runs_nothing() {
        let session = |line: &[&str]| run(line.iter().map(|s| s.to_string()).collect(), Arc::new(Quiet)).unwrap();
        // Each a parameter or flag, then the command
        for (first, command) in [
            ("cycles=1", "--help"),
            ("memory=50%", "--setup-large-pages"),
            ("config=x.cfg", "--version"),
            ("--startup-debug", "--show-topology"),
        ] {
            let refused = |e: &str| e.contains(&format!("{command} is a command: give it first"));
            assert!(
                matches!(session(&["tmr", first, command]), SessionEnd::Stopped(Stopped::Invalid(e)) if refused(&e)),
                "{first} {command}"
            );
        }
        // --no-serials is gone: leaving them out is the default, and --serials keeps them (the owner, 2026-11-23)
        for flag in ["--helpme", "--versions", "--quick-tests", "--no-serials"] {
            assert!(matches!(session(&["tmr", flag]), SessionEnd::Stopped(Stopped::UnknownFlags(f)) if f == [flag]), "{flag}");
        }
        for line in [vec!["tmr", "--live-size=128"], vec!["tmr", "--live-size", "128"]] {
            assert!(matches!(session(&line), SessionEnd::Stopped(Stopped::Invalid(e)) if e.contains("live=off")));
        }
        let line = ["tmr", "--calibrate-cache", "--calibration-file", "my.json"];
        assert!(matches!(session(&line), SessionEnd::Stopped(Stopped::UnknownFlags(f)) if f == ["--calibration-file"]));
        let edit = ["tmr", "--notifications", "end", r"command=C:\notify.exe"];
        assert!(matches!(session(&edit), SessionEnd::Stopped(Stopped::UnknownFlags(f)) if f == ["--notifications"]));
        assert!(matches!(
            session(&["tmr", "--allow-admin", "--calibrate-cache", "--output", "x.json"]),
            SessionEnd::Command(Command::Calibrate(_))
        ));
        // A command is a flag the session takes: --sanitize wasn't one, and the console refused it as unknown before it was parsed
        assert!(matches!(session(&["tmr", "--sanitize", "x.json"]), SessionEnd::Command(Command::Sanitize(_))));
    }

    /// The workers' priority is `priority=`'s, else the config's, else High, and the window's is `window-priority=`'s, else the workers'
    /// (the owner, 2026-11-02): given, from `priority=`, from the config, and from neither
    #[test]
    fn the_window_takes_the_workers_priority_unless_given_its_own() {
        use ThreadPriority::{High, Normal, Realtime};
        let resolve = |line: &[&str], config: Option<&str>| {
            let args: Vec<String> = line.iter().map(|s| s.to_string()).collect();
            priorities(&params::parse_and_validate_args(&args).unwrap(), config).unwrap()
        };
        assert_eq!(resolve(&[], None), (High, High), "neither");
        assert_eq!(resolve(&["window-priority=normal"], None), (High, Normal), "given");
        assert_eq!(resolve(&["window-priority=Realtime", "priority=normal"], Some("high")), (Normal, Realtime), "given, over the workers'");
        assert_eq!(resolve(&["priority=realtime"], None), (Realtime, Realtime), "from priority=");
        assert_eq!(resolve(&["priority=normal"], Some("realtime")), (Normal, Normal), "from priority=, over the config's");
        assert_eq!(resolve(&[], Some("normal")), (Normal, Normal), "from the config");
        assert_eq!(resolve(&["window-priority=high"], Some("normal")), (Normal, High), "given, with the config's workers'");
    }

    /// Bug 4 (TODO 108): a given skip-cores= is noted as given (the note showed the count before it was resolved, the default's: "Skipping
    /// first 1 CPU(s)" for skip-cores=0), and the selection resolves it. cpu-stride= is the selection's only when given: without it the
    /// ranked order stands.
    #[test]
    fn skip_cores_is_noted_as_given_and_a_stride_only_when_given() {
        use std::sync::Mutex;

        use crate::frontend::Event;

        /// Keeps the skip-cores= notes it was shown
        struct Notes(Mutex<Vec<String>>);
        impl Frontend for Notes {
            fn event(&self, event: Event) {
                if let Event::Setup(Setup::ParamNotes(notes)) = event {
                    let skips = notes.into_iter().filter_map(|note| if let ParamNote::SkipCores(spec) = note { Some(spec) } else { None });
                    self.0.lock().unwrap().extend(skips);
                }
            }
            fn ask_large_pages(&self, _: &LargePageQuestion) -> LargePageAnswer {
                LargePageAnswer::Quit
            }
        }
        let pinning = |line: &[&str]| {
            let args: Vec<String> = line.iter().map(|s| s.to_string()).collect();
            let fe = Notes(Mutex::default());
            let (.., cpu, _) = build_config_from_validated_params(&params::parse_and_validate_args(&args).unwrap(), &fe);
            let pinning = cpu.pinning;
            (pinning.skip_spec, pinning.stride_spec, fe.0.into_inner().unwrap())
        };
        for spec in ["0", "25%", "0-7"] {
            assert_eq!(pinning(&[&format!("skip-cores={spec}")]), (spec.to_string(), None, vec![spec.to_string()]));
        }
        assert_eq!(pinning(&[]), ("1".to_string(), None, vec![]), "the default, not noted");
        assert_eq!(pinning(&["cpu-stride=1"]).1.as_deref(), Some("1"), "given, by core number");
    }

    /// The large-page question (TODO 113): none asked when the check has none; the sign-in's yes ends the session, granting nothing; the
    /// grant made only to the candidate picked, from the session's copy of the question, its outcome shown, a failed one quitting; each
    /// question's 4 KiB pages taken only when answered so, and its quit quitting; an answer that isn't the question's (a grant to the
    /// sign-in's, an index past the list, a sign-out to the grant's or the administrator's) changes nothing and quits (decision 5a: nothing
    /// runs on 4 KiB pages unasked). The grant here is a stand-in: no test touches the security policy.
    #[test]
    fn large_pages_are_granted_only_to_the_candidate_picked() {
        use std::sync::Mutex;

        use crate::frontend::{Event, Reach, Sid};

        /// Gives `answer`, and keeps the questions and the grants' outcomes it was shown
        struct Answers {
            answer: LargePageAnswer,
            asked: Mutex<Vec<LargePageQuestion>>,
            shown: Mutex<Vec<(String, Result<(), String>)>>,
        }
        impl Frontend for Answers {
            fn event(&self, event: Event) {
                let Event::Setup(Setup::LargePageGrant { account, outcome }) = event else {
                    panic!("the question sends only the grant's outcome");
                };
                self.shown.lock().unwrap().push((account, outcome));
            }
            fn ask_large_pages(&self, question: &LargePageQuestion) -> LargePageAnswer {
                self.asked.lock().unwrap().push(question.clone());
                self.answer
            }
        }
        // What the question settles to, the questions put, the grants made (the stand-in's calls, by SID) and the outcomes shown
        let settle = |question: &LargePageQuestion, answer, outcome: Result<(), String>| {
            let fe = Answers { answer, asked: Mutex::default(), shown: Mutex::default() };
            let mut granted = Vec::new();
            let decided = settle_large_pages(&fe, Some(question.clone()), |candidate| {
                granted.push(candidate.sid().to_string());
                outcome
            });
            assert_eq!(fe.asked.into_inner().unwrap(), std::slice::from_ref(question), "asked once, the session's question");
            (decided, granted, fe.shown.into_inner().unwrap())
        };
        let candidate = |name: &str, reach, sid: &str| Candidate::new(name, reach, sid.parse::<Sid>().unwrap());
        let candidates = vec![
            candidate(r"PC\owner", Reach::You, "S-1-5-21-1-2-3-1001"),
            candidate(r"BUILTIN\Administrators", Reach::Group, "S-1-5-32-544"),
            candidate("Everyone", Reach::Automatic, "S-1-1-0"),
        ];
        let grant = LargePageQuestion::Grant { candidates, uac: false, domain: false };
        let sign_in = LargePageQuestion::SignIn { account: r"PC\owner".to_string(), via: None, uac: false, domain: false };
        let needs = LargePageQuestion::NeedsAdministrator { account: r"PC\owner".to_string(), uac: true };
        use LargePageAnswer::{Quit, Regular, SignOut};

        let fe = Answers { answer: SignOut, asked: Mutex::default(), shown: Mutex::default() };
        assert_eq!(settle_large_pages(&fe, None, |_| panic!("granted")), LargePages::Unasked, "nothing to ask");
        assert!(fe.asked.into_inner().unwrap().is_empty());

        assert_eq!(settle(&sign_in, SignOut, Ok(())), (LargePages::SignOut, vec![], vec![]), "the sign-in's yes");
        assert_eq!(settle(&sign_in, Regular, Ok(())), (LargePages::Regular, vec![], vec![]));
        assert_eq!(settle(&sign_in, LargePageAnswer::Grant(0), Ok(())), (LargePages::Quit, vec![], vec![]), "no grant offered");
        assert_eq!(settle(&sign_in, Quit, Ok(())), (LargePages::Quit, vec![], vec![]), "no answer, or quit");
        assert_eq!(
            settle(&grant, LargePageAnswer::Grant(0), Ok(())),
            (LargePages::SignOut, vec!["S-1-5-21-1-2-3-1001".to_string()], vec![(r"PC\owner".to_string(), Ok(()))]),
            "granted to the account"
        );
        assert_eq!(
            settle(&grant, LargePageAnswer::Grant(2), Ok(())),
            (LargePages::SignOut, vec!["S-1-1-0".to_string()], vec![("Everyone".to_string(), Ok(()))]),
            "granted to the candidate picked"
        );
        assert_eq!(settle(&grant, LargePageAnswer::Grant(9), Ok(())), (LargePages::Quit, vec![], vec![]), "past the list");
        assert_eq!(settle(&grant, SignOut, Ok(())), (LargePages::Quit, vec![], vec![]), "a sign-out, nothing picked");
        assert_eq!(settle(&grant, Regular, Ok(())), (LargePages::Regular, vec![], vec![]), "4 KiB pages grant nothing");
        assert_eq!(settle(&grant, Quit, Ok(())), (LargePages::Quit, vec![], vec![]), "quit, granting nothing");
        let refused = Err("LsaAddAccountRights: Access is denied. (5, NTSTATUS 0xC0000022)".to_string());
        assert_eq!(
            settle(&grant, LargePageAnswer::Grant(1), refused.clone()),
            (LargePages::Quit, vec!["S-1-5-32-544".to_string()], vec![(r"BUILTIN\Administrators".to_string(), refused)]),
            "the grant failed: nothing runs on 4 KiB pages unasked"
        );
        assert_eq!(settle(&needs, Quit, Ok(())), (LargePages::Quit, vec![], vec![]), "quit, to run as administrator");
        assert_eq!(settle(&needs, Regular, Ok(())), (LargePages::Regular, vec![], vec![]), "4 KiB pages this time");
        assert_eq!(settle(&needs, SignOut, Ok(())), (LargePages::Quit, vec![], vec![]), "not its answer");
        assert_eq!(settle(&needs, LargePageAnswer::Grant(0), Ok(())), (LargePages::Quit, vec![], vec![]), "no grant offered");
    }

    /// TODO 99: at startup, a seal calibration measured on this machine gives `auto` its width (`set`, `seal::set_calibrated_width` in a
    /// run), which the run's seal then resolves to, and is Loaded; one from other hardware gives it none and is Stale; with none, None. The
    /// line each shows is the CLI's (`render::setup`, crates/tmr-cli).
    #[test]
    fn startup_gives_auto_this_machines_seal_calibration() {
        use crate::seal::{SealWidth, SealWidthSource, TestCalibratedWidth};
        let (system_info, smbios) = (crate::tests::get_system_info(), crate::smbios::get_smbios());
        let load = |config: &crate::app_config::AppConfig| {
            let mut set = Vec::new();
            let state = load_seal_calibration(config, system_info, smbios, |width| set.push(width));
            (state, set)
        };
        let mut config = crate::app_config::AppConfig::default();
        config.set_seal_calibration(crate::calibration::test_seal_calibration(128), system_info, smbios);
        let at = config.seal_calibration.as_ref().unwrap().timestamp;
        let (state, set) = load(&config);
        assert_eq!(state, SealCalibrationState::Loaded { bits: 128, at });
        assert_eq!(set, [SealWidth::W128]);
        let _calibrated = TestCalibratedWidth::set(set.first().copied());
        assert_eq!(SealWidth::Auto.resolve_from("seal-width="), Ok((SealWidth::W128, SealWidthSource::Calibrated)));

        config.seal_calibration.as_mut().unwrap().fingerprint.machine_id = Some("another machine".to_string());
        assert_eq!(load(&config), (SealCalibrationState::Stale, vec![]));
        config.seal_calibration = None;
        assert_eq!(load(&config), (SealCalibrationState::None, vec![]));
    }

    /// The setup's cache table shows the stored calibration only when the run takes it, as stored or rechecked (a recheck keeps it unless
    /// it has drifted); not when the run measures one before its tests, calibrate=always or one thread alone having measured the one stored
    #[test]
    fn the_cache_table_shows_only_a_calibration_the_run_takes() {
        use crate::runner::CalibrateFirst;
        let stored = crate::test_support::cache_calibration();
        let shown = |first| calibration_shown(first, Some(&stored)).is_some();
        assert!(shown(None), "calibrate=auto takes the one stored");
        assert!(shown(Some(CalibrateFirst::Recheck)), "calibrate=recheck");
        assert!(!shown(Some(CalibrateFirst::Measure)), "calibrate=always, or one thread alone");
        assert!(calibration_shown(None, None).is_none(), "none stored, or calibrate=off");
    }

    /// What the run does with the cache calibration, by `calibrate=` and what tmr-cfg.json holds, and why it measures one: a file there
    /// but unread is said whatever `calibrate=` (not off) says, as it holds none the run can take
    #[test]
    fn the_cache_calibration_is_taken_rechecked_or_measured_and_why() {
        use crate::frontend::UnreadableConfig;
        use crate::runner::CalibrateFirst::{Measure, Recheck};
        let shared = crate::test_support::cache_calibration();
        let one_thread = crate::calibration::CalibrationResults { shared: None, ..shared.clone() };
        let unreadable = UnreadableConfig::NotAConfig {
            path: "tmr-cfg.json".into(),
            why: "EOF while parsing an object at line 9 column 0".to_string(),
            kept: Ok("tmr-cfg.json.unreadable".into()),
            last_good: crate::frontend::LastGoodCopy::Absent,
        };
        let first = |calibrate, stored, others, unreadable| match cache_calibration_first(calibrate, stored, others, unreadable) {
            (Some(Measure), CacheCalibrationState::Measuring(why)) => format!("measure: {why:?}"),
            (Some(Recheck), CacheCalibrationState::Rechecking { at }) if at == shared.timestamp => "recheck".to_string(),
            (None, CacheCalibrationState::Loaded { at }) if at == shared.timestamp => "take".to_string(),
            _ => "a state that doesn't go with what it does".to_string(),
        };
        assert_eq!(first("auto", Some(&shared), true, None), "take");
        assert_eq!(first("recheck", Some(&shared), true, None), "recheck");
        assert_eq!(first("always", Some(&shared), true, None), "measure: Always");
        assert_eq!(first("auto", Some(&one_thread), true, None), "measure: OneThreadOnly");
        assert_eq!(first("recheck", None, true, None), "measure: OtherHardware");
        assert_eq!(first("auto", None, false, None), "measure: NoneStored");
        for calibrate in ["auto", "recheck", "always"] {
            assert_eq!(
                first(calibrate, None, false, Some(unreadable.clone())),
                format!("measure: {:?}", MeasureWhy::Unreadable(unreadable.clone()))
            );
        }
    }

    /// The machine's sections in the owner's order (0.1.1): System Information, then Windows' memory, then the CPUs the threads take
    #[test]
    fn the_machine_shows_its_sections_in_the_owners_order() {
        use std::sync::Mutex;

        use crate::frontend::Event;

        /// The setup's sections it was shown, by their headings
        struct Sections(Mutex<Vec<&'static str>>);
        impl Frontend for Sections {
            fn event(&self, event: Event) {
                let heading = match event {
                    Event::Setup(Setup::SystemInfo { .. }) => "System Information",
                    Event::Setup(Setup::MemoryStatus(_)) => "Current System Memory Status",
                    Event::Setup(Setup::CpuTopology { .. }) => "CPU Topology and Thread Assignment",
                    _ => "another",
                };
                self.0.lock().unwrap().push(heading);
            }
            fn ask_large_pages(&self, _: &LargePageQuestion) -> LargePageAnswer {
                LargePageAnswer::Quit
            }
        }
        let report = crate::reporting::system_info_builder::build_system_info_report(crate::tests::get_system_info(), "AVX2", None);
        let system = Setup::SystemInfo {
            report: Box::new(report),
            memory_modules: Vec::new(),
            system: Default::default(),
            bios: Default::default(),
            hypervisor: None,
            os: None,
        };
        let topology = Setup::CpuTopology {
            report: Box::new(crate::test_support::hybrid_cpu_topology_report()),
            smt_p_cores: None,
            e_cores_skipped_first: false,
        };
        let fe = Sections(Mutex::default());
        show_the_machine(&fe, system, topology);
        assert_eq!(fe.0.into_inner().unwrap(), [
            "System Information", "Current System Memory Status", "CPU Topology and Thread Assignment"
        ]);
    }
}
