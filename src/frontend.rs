//! The engine's one interface to whoever shows a run (TODO 29): the CLI (`crates/tmr-cli`) and the window (`crates/tmr-gui`). Where the
//! engine printed text it hands the frontend a plain value, at the same moment, and the frontend formats it. The fast figures (progress,
//! bytes, rates, live errors) don't travel: they are already shared, and a frontend reads them off the `ProgressTracker` on its own timer,
//! the CLI on the engine's monitor thread (`Frontend::tick`).
//!
//! One event replaces one run of prints with no engine call between them, where that run printed, and no event spans a log call. So a
//! frontend that renders an event before `event` returns keeps the console's order against the log records, which go through the logger as
//! before. The CLI renders that way and must not become asynchronous: the 'Halting test suite' record logged right after a step's report
//! (`execute_test_cycle`) would then overtake the report.
//!
//! A session has two kinds: its setup's (`Setup`, from `session::run`: the parameters, the CPUs chosen, large pages, the machine) and its
//! run's (`Run`, from the memory plan to the results file). It asks one question, during setup, when this sign-in lacks the right large
//! pages need and maxpage= allows them: a new sign-in when the security policy gives it already, whom to grant it to when TMR can grant
//! it, or, when it can't, 4 KiB pages or quit (`Frontend::ask_large_pages`); the one-shot commands' question, whether to save a
//! calibration, is the CLI's alone (the `confirm` that `commands::run` takes).
//!
//! The types the events carry that a frontend outside the engine names are re-exported here, and only those: the CLI's (`crates/tmr-cli`)
//! and the GUI's, their tests' included, and the reports' tables, which a frontend renders through a `Renderer` of its own (the CLI's
//! `ConsoleRenderer`). The rest of the engine stays private, so `dead_code` still checks it. A type an event carries is reachable from
//! outside even when it isn't re-exported, and so are its `pub` methods, which are then exported: compiled as such, their callers change
//! too (S3 found two rescans' error paths changed by `FailingBits`'). So a payload's methods that only the engine calls are `pub(crate)`
//! where it matters: `FailingBits`' recording ones, which the rescans call, and `ProgressTracker`'s bookkeeping, as a frontend holds the
//! live tracker and must only read it (`snapshot`, `take_whea_descriptions`). Other payloads' accessors that the engine alone calls (a
//! `key`, a `detail`) are still `pub`: narrow one when its callers' asm moves, as `FailingBits`' did.

use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};

pub use crate::ErrorMode;
pub use crate::calibration::{CacheTier, CalibrationResults, Recheck, RecheckProbe, curve as calibration_curve};
pub use crate::cpu_selection::{SkipSpec, core_list};
pub use crate::failing_bits::FailingBits;
pub use crate::hardware::zen::recorded_zen_dimm_label;
pub use crate::hardware::{
    Companion, CompanionClass, CompanionPriority, CpuTemperature, FeedReliability, FeedStatus, HardwareView, HistoryStatus, Integrations,
    LhmTransport, SensorScope, ZenTransport,
};
// `Selection`'s skip, and the words for its cores, which both frontends' skip lines use
pub use crate::run_context::{CalibrationSnapshot, run_id};
pub mod demo;
pub mod preflight;
pub fn plan_names() -> impl Iterator<Item = &'static str> {
    crate::plans::PLANS.iter().map(|p| p.name)
}
// A loaded latency test's latencies, a step's (`TestSummary::loaded`, TODO 117)
pub use crate::loaded::LoadedSummary;
pub use crate::memory::allocator::PageSizeLevel;
pub use crate::memory::lsa::Sid;
pub use crate::memory::privileges::{BROAD_CAUTION, BROAD_MARK, BROAD_RISK, Candidate, LargePageQuestion, Reach, broad_legend};
pub use crate::notification_actions::{play_notification_chime, preview_notification_sound};
pub use crate::priorities::Priorities;
pub use crate::progress::{ErrorCounts, LiveFigures, ProgressSnapshot, ProgressTracker, RunOutcome, TestSnapshot, TestSummary, WaitLeft};
pub use crate::reporting::models::{
    AllocationReport, AllocationThread, CacheInfo, ColumnAlignment, ConsolidatedMemoryReport, CpuInfo, CpuPerformance, CpuTopologyEntry,
    CpuTopologyReport, FinalTestSummaryReport, LatencyLevelSummary, LatencyPercentiles, LatencyTestSummaryReport, LatencyThreadResult,
    PerformanceByCpuReport, PerformanceByPhysicalCoreReport, PerformanceByThreadReport, PhysicalCorePerformance, SystemInfoReport,
    TableData, TestConfigurationReport, ThreadPerformance, ThreadTiming, ThreadTimingReport, TopologySummary, TscCalibrationInfo,
};
pub use crate::reporting::renderers::Renderer;
// The reports as tables, for a frontend to render: the default formatting's, through its renderer
pub use crate::reporting::{PerfTables, Reporter};
pub use crate::runner::{CalibrateFirst, RunStatus, ThreadPriority};
pub use crate::smbios::{BiosInfo, MemoryModule, SystemIdentity, memory_type_name, serials_hidden};
pub use crate::tests::Stage;
pub use crate::thread_pool::{SealOp, WorkerStart};
pub use crate::whea::WheaCounts;
pub use crate::windows_version::WindowsVersion;

/// Whoever shows a run. Two engine threads call it, so it is `Send + Sync` and takes `&self`: the thread that runs the suite sends the
/// events, and the monitor thread ticks.
pub trait Frontend: Send + Sync {
    /// A low-rate fact, on the engine thread that printed it before. The CLI renders it before returning: the console's order against the
    /// log records depends on it.
    fn event(&self, event: Event);
    /// Every 500 ms while a suite runs, from the engine's monitor thread, after its WHEA poll.
    fn tick(&self, _progress: &ProgressTracker) {}
    /// The suite is over: the monitor thread's last call.
    fn ticks_done(&self, _progress: &ProgressTracker) {}
    /// A window can close before its engine finishes stopping. Its live history can record an orderly close during that interval.
    fn window_close_signal(&self) -> Option<&'static std::sync::atomic::AtomicBool> {
        None
    }
    /// This sign-in lacks the right large pages need, the run's maxpage= allows them, and the user decides (`Setup::LargePageCheck` came
    /// first). `question` says why: the security policy gives it already and a new sign-in brings it (`SignIn`); TMR, run as
    /// administrator, can grant it, and asks to whom (`Grant`, a broad pick asked again, No the default); or it can't
    /// (`NeedsAdministrator`). Each answer belongs to one question (`LargePageAnswer`), and the session acts on its own copy of the
    /// question, so a grant goes only to a candidate it offered. Blocks the session's thread, idle then, until answered. A frontend that
    /// can't ask answers `Quit`, as an empty answer does (TODO 113, decision 5a): nothing is granted, and nothing runs on 4 KiB pages
    /// unasked.
    fn ask_large_pages(&self, question: &LargePageQuestion) -> LargePageAnswer;
    /// Explicit consent to start a workload in an elevated process. Unattended frontends decline by default.
    fn confirm_admin_run(&self) -> bool {
        false
    }
}

/// The answer to `Frontend::ask_large_pages`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LargePageAnswer {
    /// `SignIn`'s yes: end the session, to sign out and back in (`session::SessionEnd::SignOutChosen`)
    SignOut,
    /// `Grant`'s yes: grant the right to `candidates[i]`, then end the session for the sign-in it takes (`Setup::LargePageGrant`); a
    /// grant that fails ends it too, before allocating (`session::Stopped::NeedsLargePages`)
    Grant(usize),
    /// Any question's "4 KiB pages this time": the session sets `minpage=reg-page maxpage=reg-page` for this run, and changes nothing
    Regular,
    /// Any question's quit, and no answer's: end the session before allocating, granting nothing (`session::Stopped::NeedsLargePages`);
    /// `NeedsAdministrator`'s yes, to start TMR as administrator
    Quit,
}

/// What the engine tells a frontend.
pub enum Event {
    /// A session's setup facts, before its run
    Setup(Setup),
    /// A run's facts, from its memory plan to its results file
    Run(Run),
}

impl From<Setup> for Event {
    fn from(setup: Setup) -> Self {
        Event::Setup(setup)
    }
}

impl From<Run> for Event {
    fn from(run: Run) -> Self {
        Event::Run(run)
    }
}

/// The hypervisor CPUID reports (TODO 115): its name (or `unidentified`), and what says TMR runs in a VM above it, none for the PC's
/// own Windows above the one VBS runs on a desktop (`cache::vm_signs`)
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hypervisor {
    pub name: String,
    pub vm_signs: Vec<&'static str>,
}

/// A session's setup facts, in the order a session has them (`session::run`). The large ones are boxed, so the enum stays small.
pub enum Setup {
    /// `test=` picks the tests `pattern` matches, once each unless `cycles=` says otherwise. One for
    /// each `test=` given.
    TestFilter { pattern: String },
    /// `--quick-test`: plan=quick, with its defaults
    QuickTest,
    /// What the allocation and pinning parameters set, without a config. Never empty.
    ParamNotes(Vec<ParamNote>),
    /// The command line, with the defaults the modes added, and whether this is a release build. Its own event, because the build's record
    /// is logged between it and `StartupParams`.
    StartupHeader { command_line: Vec<String>, release: bool },
    /// The logging environment (`RUST_LOG`, and `RUST_BACKTRACE` when set), and which parameters were given and which defaults stand (none
    /// with a config)
    StartupParams { rust_log: String, rust_backtrace: Option<String>, explicit: Vec<String>, defaults: Vec<String> },
    /// Whether the run counts logical CPUs or physical cores (`cputype=`), avoiding SMT for cores
    CpuType { cputype: String, avoid_smt: bool },
    /// `cpus=` as a share: of how many available, and the threads it gives
    CpuCount { percent: u32, available: usize, threads: usize },
    /// The CPUs chosen, and the run's error mode, limits and SIMD
    Selection(Box<Selection>),
    /// Large pages are checked next: `Frontend::ask_large_pages` follows when this sign-in lacks the right they need and there is a
    /// question to ask, `LargePageDiagnostic` otherwise
    LargePageCheck,
    /// The right large pages need, granted to `account`, the candidate the user picked (`Frontend::ask_large_pages`), or why it couldn't
    /// be. On a grant the session ends next, for a new sign-in (`session::SessionEnd::SignOutChosen`); on a failure it ends before
    /// allocating, as no answer does (`session::Stopped::NeedsLargePages`).
    LargePageGrant { account: String, outcome: Result<(), String> },
    /// What the large-page check found (`memory::diagnose_large_pages`), which never grants the right
    LargePageDiagnostic { report: String },
    /// Whether this run can take large pages, and its `minpage=`, which stops the run before it allocates when it needs them
    /// (`min_needs_large`) and they aren't usable; and whether this sign-in has the right they need (`right_held`, on or off), which
    /// tells why they aren't: with it, its check failed (most often no 2 MiB page from Windows), and setting the right up again won't help
    LargePageStatus { usable: bool, min_page: String, min_needs_large: bool, right_held: bool },
    /// tmr-cfg.json was there but unreadable, and the run takes its last good copy, tmr-cfg.json.bak, in its place
    /// (`LastGoodCopy::Taken`): what the setup says before the calibrations, which are the copy's
    ConfigRestored(UnreadableConfig),
    /// The cache calibration the tests' sizes take, from tmr-cfg.json
    CacheCalibration(CacheCalibrationState),
    /// The seal calibration `seal-width=auto` takes. Its own event, because checking it against this machine logs
    /// (`AppConfig::valid_seal_calibration`).
    SealCalibration(SealCalibrationState),
    /// The CPU, its caches and TSC, and the memory modules SMBIOS lists
    SystemInfo {
        report: Box<SystemInfoReport>,
        /// The DIMMs SMBIOS lists, and the system and its BIOS, as the run shows and keeps them: without serials unless `--serials`
        memory_modules: Vec<MemoryModule>,
        system: SystemIdentity,
        bios: BiosInfo,
        /// The hypervisor, when CPUID says one runs: a VM's, or the one Windows' VBS runs on a desktop (TODO 115)
        hypervisor: Option<Hypervisor>,
        /// Windows' version, its build and revision, `None` when the registry doesn't say (TODO 123). Boxed, as the report is: this is the
        /// largest event, which sizes every one
        os: Option<Box<WindowsVersion>>,
    },
    /// The system's memory now, `None` when Windows doesn't say
    MemoryStatus(Option<MemoryStatus>),
    /// The CPUs and the threads assigned them, with each core's priority and L3 group, which order them (TODO 108); on a hybrid CPU, how
    /// many of its P-cores have SMT (`None` on one that isn't), and whether skip-cores= skipped E-cores first
    CpuTopology { report: Box<CpuTopologyReport>, smt_p_cores: Option<usize>, e_cores_skipped_first: bool },
    /// The tests are about to start (the CLI takes Ctrl+C from here)
    Starting,
    /// `priority=realtime` with a worker on every logical CPU, which can freeze the console and input
    RealtimeOnEveryCpu,
    /// The built-in plan the run takes; `is_default` when none was named
    Plan { name: &'static str, about: &'static str, is_default: bool },
}

/// What a parameter set, as `Setup::ParamNotes` lists it.
pub enum ParamNote {
    /// `minpage=`, `maxpage=`
    MinPage(String),
    MaxPage(String),
    /// A block-sizing parameter (`hugechunk=`, `blkround=`, ...) and its value
    Block(&'static str, String),
    /// `topology=`: the detector it names
    Topology(&'static str),
    /// `skip-cores=` was given: its value, which setup resolves against the cores later (`Selection::skipped`)
    SkipCores(String),
    /// `--disable-pinning`
    PinningOff,
}

/// The CPUs a run takes and how it runs, as setup chose them.
pub struct Selection {
    pub error_mode: ErrorMode,
    /// Threads, of the CPUs (or cores, `cputype`) available after skip-cores=
    pub threads: usize,
    pub available: usize,
    pub cputype: String,
    /// Each thread's CPU, in thread order
    pub cpu_list: Vec<usize>,
    /// Pinned to them; otherwise the list only places each thread's memory (its NUMA node)
    pub pinned: bool,
    /// `skip-cores=`, and the cores it left out, ascending: the last in the core order for a count or share, else a range's (TODO 108)
    pub skip: SkipSpec,
    pub skipped: Vec<usize>,
    pub avoid_smt_doubling: bool,
    /// The suite's limits: cycles, seconds
    pub cycles: Option<u32>,
    pub duration_secs: Option<u32>,
    /// The SIMD extensions the CPU has (`simd::detect_simd_capabilities`)
    pub simd: String,
    /// The window's thread priority during the session, from `window-priority=` or the saved preference. By default it follows the
    /// effective worker priority. The window applies it on its UI thread.
    pub window_priority: ThreadPriority,
}

/// The cache calibration at startup (`Setup::CacheCalibration`).
pub enum CacheCalibrationState {
    /// This machine's, measured `at`
    Loaded { at: DateTime<Utc> },
    /// The run measures one before its tests (`calibrate=`, TODO 22), for this
    Measuring(MeasureWhy),
    /// This machine's, measured `at`, which the run rechecks before its tests (`calibrate=recheck`, TODO 116), measuring it again if it
    /// has drifted
    Rechecking { at: DateTime<Utc> },
    /// `calibrate=off`
    Disabled,
}

/// Why a run measures the cache calibration before its tests (`calibrate=`, TODO 22)
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MeasureWhy {
    /// tmr-cfg.json is there but couldn't be read, or isn't a config, and its last good copy didn't read either: under any `calibrate=`
    /// but off, as it holds none the run can take
    Unreadable(UnreadableConfig),
    /// `calibrate=auto` or `recheck`, and none stored
    NoneStored,
    /// `calibrate=auto` or `recheck`, and the one stored is another machine's
    OtherHardware,
    /// `calibrate=auto` or `recheck`, and the one stored was measured one thread only, before the shared anchors: used until the new one
    /// is in
    OneThreadOnly,
    /// `calibrate=always`
    Always,
}

/// tmr-cfg.json there at a run's setup but not read (`AppConfig::load_for_setup`), and what became of its last good copy,
/// tmr-cfg.json.bak (`settings_file`): taken, the run has the copy's calibrations (`Setup::ConfigRestored`); else it takes none, and
/// measures the cache's again (`MeasureWhy::Unreadable`)
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UnreadableConfig {
    /// It couldn't be read (access denied, another program holding it), `why`: left as it is, and not saved over
    Unread { path: std::path::PathBuf, why: String, last_good: LastGoodCopy },
    /// It isn't a config, `why`, as an edit gone wrong leaves one, or a crash while it was written in place (before TMR wrote it whole,
    /// or where it can't, `atomic_file`): copied to `<file>.unreadable`, over an older one, before anything is saved over it, `kept`; or
    /// why it couldn't be, as where its folder takes no new file (`settings_file::keep_aside`), and then it is saved over
    NotAConfig { path: std::path::PathBuf, why: String, kept: Result<std::path::PathBuf, String>, last_good: LastGoodCopy },
}

/// A settings file's last good copy (`settings_file::backup_of`), looked to when the file is there but unreadable
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LastGoodCopy {
    /// There is none
    Absent,
    /// It is no good either: it couldn't be read, or isn't a config, `why`
    Bad(String),
    /// It read, and is taken in the file's place
    Taken,
}

impl UnreadableConfig {
    /// What became of its last good copy
    pub fn last_good(&self) -> &LastGoodCopy {
        match self {
            Self::Unread { last_good, .. } | Self::NotAConfig { last_good, .. } => last_good,
        }
    }

    /// What became of the file and its last good copy, as the console and the window say it: before their "measured before the tests"
    /// when the copy wasn't taken ("tmr-cfg.json was unreadable (<why>), so its calibrations are lost; it is kept as
    /// tmr-cfg.json.unreadable"), on its own line when it was ("tmr-cfg.json was unreadable (<why>), so its calibrations are taken
    /// from its last good copy, tmr-cfg.json.bak; it is kept as tmr-cfg.json.unreadable")
    pub fn text(&self) -> String {
        let name = |path: &std::path::Path| path.file_name().map_or_else(|| path.display().to_string(), |name| name.display().to_string());
        let (path, last_good) = match self {
            Self::Unread { path, last_good, .. } | Self::NotAConfig { path, last_good, .. } => (path, last_good),
        };
        let (file, copy) = (name(path), name(&crate::settings_file::backup_of(path)));
        let taken = format!("so its calibrations are taken from its last good copy, {copy}");
        let no_good = |bad: &str| format!("and its last good copy, {copy}, is no good either ({bad})");
        match self {
            Self::Unread { why, .. } => match last_good {
                LastGoodCopy::Absent => format!("{file} couldn't be read ({why}), so the new one isn't saved over it"),
                LastGoodCopy::Bad(bad) => format!("{file} couldn't be read ({why}), {}, so the new one isn't saved over it", no_good(bad)),
                LastGoodCopy::Taken => format!("{file} couldn't be read ({why}), {taken}, and none measured is saved over it"),
            },
            Self::NotAConfig { why, kept, .. } => {
                let calibrations = match last_good {
                    LastGoodCopy::Absent => "so its calibrations are lost".to_string(),
                    LastGoodCopy::Bad(bad) => format!("{}, so its calibrations are lost", no_good(bad)),
                    LastGoodCopy::Taken => taken,
                };
                match kept {
                    Ok(kept) => format!("{file} was unreadable ({why}), {calibrations}; it is kept as {}", name(kept)),
                    Err(e) => {
                        let over =
                            if *last_good == LastGoodCopy::Taken { "the next save writes over it" } else { "the new one is saved over it" };
                        format!("{file} is unreadable ({why}), {calibrations}; it couldn't be kept aside ({e}), so {over}")
                    }
                }
            }
        }
    }
}

/// A cache calibration a run couldn't measure (`Run::Calibrated`): why, and what its tests size from instead
#[derive(Debug, Clone, PartialEq)]
pub struct CalibrationFailed {
    /// Why it couldn't measure: stopped, too little memory on its node, its buffer
    pub why: String,
    /// The stored calibration the tests size from instead, by its date: this machine's, unless a recheck had just found it drifted;
    /// `None`, CPUID's sizes
    pub sizes_from: Option<chrono::DateTime<chrono::Utc>>,
}

impl CalibrationFailed {
    /// What the tests size from, as the console and the window say it: "the stored calibration of <date> UTC", or "CPUID"
    pub fn sizes_from_text(&self) -> String {
        self.sizes_from.map_or_else(|| "CPUID".to_string(), |at| format!("the stored calibration of {}", at.format("%Y-%m-%d %H:%M UTC")))
    }
}

/// The cache calibration a run measured before its tests (`Run::Calibrated`, TODO 22), and where it was saved, or why not
#[derive(Debug)]
pub struct CalibratedNow {
    pub results: crate::calibration::CalibrationResults,
    /// Its table, as `--calibrate-cache` shows it
    pub table: String,
    pub saved: Result<std::path::PathBuf, String>,
}

/// The seal calibration at startup (`Setup::SealCalibration`).
#[derive(Debug, PartialEq)]
pub enum SealCalibrationState {
    /// This machine's, measured `at`: `seal-width=auto` takes its width, `bits`
    Loaded { bits: u32, at: DateTime<Utc> },
    /// One measured on other hardware: `auto` takes the rule's width
    Stale,
    /// None stored
    None,
}

/// The system's memory, in bytes (`GlobalMemoryStatusEx`).
pub struct MemoryStatus {
    pub total_phys: u64,
    pub avail_phys: u64,
    pub total_page_file: u64,
    pub avail_page_file: u64,
}

/// The workers as they started (`Run::Workers`): the priority asked of each, whether pinning is on (`--disable-pinning` turns it off),
/// and each one's start (`WorkerStart`), in thread order
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkersReport {
    pub priority: ThreadPriority,
    pub pinning: bool,
    pub starts: Vec<WorkerStart>,
}

/// A run's facts, in the order a run has them (`run_tests_with_layout_and_timing_filtered`). The large ones are boxed, so the enum stays
/// small.
pub enum Run {
    /// The memory status and the allocation plan, the run's first fact (`layout.rs`)
    MemoryPlan(Box<ConsolidatedMemoryReport>),
    /// The run stops before testing, and why. Each config error is one: each is logged after it.
    NotRun(NotRun),
    /// Startup progress for the selected companion feeds and recorder.
    StartupReadiness { message: String, feeds: Box<HardwareView> },
    /// What a filter that matched no test could have matched, right after its `NotRun::NoTestMatches`: the named plan's tests, or the whole
    /// suite's. Its own event, because collecting them logs (each auto-dispatch test's width, at debug level).
    Matchable { tests: Vec<String> },
    /// The tests this CPU can't run, left out of the run: each one's name and what the CPU lacks. Never empty.
    LeftOut { tests: Vec<(String, String)> },
    /// The channel count the stride formulas take, and the cache line: the test plan's first line. Its own event, sent before the plan is
    /// built, because building it logs (each extent and chunk it resolves, at debug level).
    Channels { channels: u32, cache_line: usize },
    /// The test plan, right after `Channels`
    TestPlan(Box<TestConfigurationReport>),
    /// The workers as they started (TODO 7): their priority, whether pinning is on, and how each one's pinning and priority went
    Workers(Box<WorkersReport>),
    /// Whether WHEA is monitored, or why not
    WheaMonitoring(Result<(), String>),
    /// Allocation starts, between these page sizes (`minpage=`, `maxpage=`)
    AllocationStarting { min: PageSizeLevel, max: PageSizeLevel },
    /// What allocation got (TODO 81)
    Allocated(Box<AllocationReport>),
    /// The first allocation is ready and its cache measurement is starting. Periodic sensor collection and recording start afterwards.
    StartupCalibration { kind: CalibrateFirst, feeds: Box<HardwareView>, recording: bool },
    /// The cache calibration the run measured on its memory before its tests (`calibrate=`, TODO 22), or why it couldn't and what the
    /// tests size from instead
    Calibrated(Result<Box<CalibratedNow>, CalibrationFailed>),
    /// The stored cache calibration rechecked on the run's memory (`calibrate=recheck`, TODO 116): each probe and whether it holds, or
    /// why it couldn't recheck. When it doesn't hold, `Calibrated` comes next.
    Rechecked(Result<Box<Recheck>, String>),
    /// None of the run's memory is on `node`, the cache calibration's NUMA node (`cpus=` or `skip-cores=` left its CPUs out, or a node
    /// with no memory of its own, its threads' spans starting on another node's pages: `runner::calibration_span`), so the run neither
    /// measures nor rechecks one, which on another node's memory would read a remote node's latencies (TODO 22): its tests size from the
    /// stored one (`stored`), else from CPUID. `--calibrate-cache` measures one. In place of `Rechecked` and `Calibrated`.
    NoMemoryOnCalibrationNode { node: u32, stored: bool },
    /// The suite's clock started: where it stands from now on, for a frontend that reads it on its own timer (the GUI; the CLI reads it on
    /// `tick`), the native patterns' seed, and the transfer width they take and where it came from, `None` when it is unknown
    SuiteStarted { progress: Arc<ProgressTracker>, seed: u64, transfer_bits: Option<u32>, transfer_source: String, rescan: bool },
    /// A cycle starts, of `limit` when there is one
    CycleStarted { cycle: u32, limit: Option<u32> },
    /// A cycle is over, after its results were saved when a save was due: `partial` when it stopped before its end (Ctrl+C, Stop, or a halt
    /// on a step's errors), its last steps and its final seal check not run, as its results record it. One whose final seal check halts the
    /// run ran to its end, and isn't.
    CycleFinished { cycle: u32, partial: bool },
    /// A seal stage ended (TODO 74): the seal's kernel, the bytes, the errors a final check found and their bits, and the stage's wall time
    SealStage { op: SealOp, kernel: String, bytes: u64, errors: u64, bits: FailingBits, duration: Duration },
    /// A step ended
    StepFinished(Box<StepReport>),
    /// What WHEA reported after the monitor's last tick, one line each. Never empty.
    LateWhea(Vec<String>),
    /// What each thread, CPU and physical core did over the whole run
    CpuPerformance(Box<CpuPerformanceSummary>),
    /// The suite ended: how, the verdict, and the run's errors (`status` is `Failed` exactly when the run failed)
    SuiteEnded { outcome: RunOutcome, status: RunStatus, errors: ErrorCounts },
    /// The final summary of the run
    FinalSummary(Box<FinalTestSummaryReport>),
    /// The results file was saved, at the end of the run: once, after the final save. The saves between cycles are silent.
    ResultsSaved { path: String },
}

/// What `Run::NoMemoryOnCalibrationNode` says, on the console and in the window
pub fn no_memory_on_calibration_node(node: u32, stored: bool) -> String {
    let kept = if stored { "the stored one is kept" } else { "the tests size from CPUID" };
    format!(
        "No cache calibration on the run's memory: none of it is on NUMA node {node}, the calibration's, so {kept} (--calibrate-cache \
         measures one)"
    )
}

/// Why a run stops before testing.
pub enum NotRun {
    /// An enabled startup failure policy stopped the run before the workload.
    Telemetry { reason: String, feeds: Box<HardwareView> },
    /// A config error: the config's, an override's, a test parameter's, the seal's, or a step's in the plan (`step N: ...`)
    Config(String),
    /// The built-in plan can't be taken from the suite
    Plan(String),
    /// No test matches `filter`: of the named `plan` that picked the tests, or of the whole suite. `Run::Matchable` follows, with what it
    /// could have matched.
    NoTestMatches { filter: String, plan: Option<&'static str> },
    /// Every test was left out (`Run::LeftOut`)
    NothingLeftToRun,
    /// Allocation failed
    Allocation(String),
}

/// A step as it ended: what its report shows.
pub struct StepReport {
    /// The suite's cycle it ran in
    pub cycle: u64,
    /// The step as the results file gets it, its threads' parts too
    pub summary: TestSummary,
    /// Its wall time, without the seal's work before it, and its test's own time, its slowest thread's (TODO 90), which its speed divides
    /// by
    pub wall: Duration,
    pub timed_secs: f64,
    /// Its cycle limit, and whether its time limit stopped a thread
    pub cycle_limit: Option<u32>,
    pub stopped_by_time: bool,
    /// The run is sealed: the step's seal errors are part of its verdict
    pub sealed: bool,
    pub config: StepConfigLine,
    /// Each thread's time, bytes and errors against the others'
    pub threads: ThreadTimingReport,
    /// A latency step's latencies, by thread
    pub latency: Option<LatencyTestSummaryReport>,
    /// Where the suite stood as the step ended, its results in
    pub stamp: Option<ProgressSnapshot>,
}

impl StepReport {
    /// Its errors, its test's, in a sealed run the seal's (what the checks before it and its chunks found), and the WHEA events while it
    /// ran (TODO 109)
    pub fn errors(&self) -> ErrorCounts {
        let s = &self.summary;
        let whea = WheaCounts { total: s.whea_total, corrected: s.whea_corrected };
        ErrorCounts { test: s.errors, seal: s.seal_errors, whea, sealed: self.sealed }
    }

    /// `Failing bits: test (bits 12, 31), seal (bit 5)`, each part that has any, a line of its own under the step's headline (TODO 109:
    /// after each count they cluttered it); `None` when no bit failed
    pub fn failing_bits_line(&self) -> Option<String> {
        let s = &self.summary;
        let parts: Vec<String> = [("test", &s.failing_bits), ("seal", &s.seal_failing_bits)]
            .into_iter()
            .filter(|(_, bits)| !bits.is_empty())
            .map(|(part, bits)| format!("{part}{}", bits.brief()))
            .collect();
        (!parts.is_empty()).then(|| format!("Failing bits: {}", parts.join(", ")))
    }
}

/// A step's settings, as its report's Config line gives them: the parameter, the pattern mode, the extent and the chunk with their sizes
/// (the engine's `DefaultFormatter`), and the repetitions.
pub struct StepConfigLine {
    pub parameter: String,
    pub mode: String,
    pub extent: String,
    pub chunk: String,
    pub test_reps: u32,
    pub verify_reps: u32,
    pub write_read_cycles: u32,
}

/// The run's work by thread, by logical CPU and by physical core, each with the run's WHEA total on its aggregate row. A table with no rows
/// isn't shown.
#[derive(Debug, Clone)]
pub struct CpuPerformanceSummary {
    pub by_thread: PerformanceByThreadReport,
    pub by_cpu: PerformanceByCpuReport,
    pub by_core: PerformanceByPhysicalCoreReport,
}
