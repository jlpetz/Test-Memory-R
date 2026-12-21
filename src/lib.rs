#![allow(unsafe_op_in_unsafe_fn)]
#![feature(portable_simd)]
#![feature(clflushopt_target_feature)]
#![feature(simd_x86_clflushopt)]
#![feature(x86_amx_intrinsics)]
#![feature(windows_process_extensions_raw_attribute)]
// AMX: the amx-tile and amx-int8 target features, `_tile_*`, their detection (TODO 102)
// The engine prints nothing and exits nowhere: it hands its frontend events (`frontend.rs`, TODO 29), and the one-shot commands write to
// their caller's writer (`commands.rs`). The CLI, which prints, is its own crate (`crates/tmr-cli`). Test code prints freely.
#![cfg_attr(not(test), deny(clippy::print_stdout, clippy::print_stderr, clippy::exit))]
// Every `unsafe` block says why it is sound (`// SAFETY:`), and shipped code doesn't `unwrap()`: `expect` says why it can't fail
// (2026-10-23). Tests may do either.
#![cfg_attr(not(test), warn(clippy::undocumented_unsafe_blocks, clippy::unwrap_used))]

// A build without the x86-64-v3 baseline isn't TMR as tested: the kernels that take their width from it would come out as pairs of
// 128-bit instructions, without a word. The repo's `.cargo/config.toml` sets it, but `cargo install` doesn't read a package's config,
// and a RUSTFLAGS replaces the config's flags (TODO 104). The whole level, not AVX2 alone, which `-C target-feature=+avx2` would pass.
// Docs builds are let through: rustdoc never gets the baseline (`doc`), and docs.rs builds the crate as a dependency of the one it
// documents (`tmr_docs_rs`, from build.rs). The CPU's side is `cpu_check`'s, at run time: the level's features, read from CPUID, and
// CLFLUSHOPT, which is in no level.
#[cfg(not(any(
    all(
        target_feature = "avx2",
        target_feature = "bmi1",
        target_feature = "bmi2",
        target_feature = "f16c",
        target_feature = "fma",
        target_feature = "lzcnt",
        target_feature = "movbe",
        target_feature = "popcnt",
        target_feature = "xsave"
    ),
    doc,
    tmr_docs_rs
)))]
compile_error!(
    "TMR builds for x86-64-v3 (AVX2, BMI, FMA). In the repo, .cargo/config.toml sets it; a RUSTFLAGS of your own replaces that, so add \
     `-C target-cpu=x86-64-v3` to it. For cargo install, set it first: $env:RUSTFLAGS = \"-C target-cpu=x86-64-v3\" (PowerShell), or \
     RUSTFLAGS=\"-C target-cpu=x86-64-v3\" (bash)."
);

// The engine. Its public items are what tmr.exe (`crates/tmr-app`), the CLI (`crates/tmr-cli`) and the window (`crates/tmr-gui`) call:
// `session` (a command line's setup and run), `frontend` (the interface a session is shown through, with the types its events carry),
// `commands` (the one-shot commands), `cpu_check` (whether this CPU can run TMR), `home` (the folder TMR keeps its files in),
// `atomic_file` (its files written whole), `settings_file` (its settings files' folder, saves and last good copies), `logfile`, `BUILD`
// and `request_stop`. Everything else is private, so `dead_code` checks it.
// While `main.rs` held the CLI and every module here was `pub`, all of them counted as public API, and an uncalled `pub fn` was never
// reported (TODO 69 E).
pub mod atomic_file; // files written whole, a temp put in their place: the results, tmr-cfg.json and the window's window.json
pub mod commands; // the one-shot commands, writing to their caller's writer (TODO 29)
mod config_check;
pub mod cpu_check; // whether this CPU has the features TMR is built for (TODO 104)
pub mod frontend; // the engine's interface to whoever shows a session: its events (TODO 29)
pub mod home; // the folder TMR keeps its configs, results, logs and settings in: beside the exe, or TMR_HOME (TODO 104)
pub mod language;
pub mod live_history;
pub mod logfile; // the log file, which every frontend's logger writes (TODO 29)
mod notification_actions;
pub mod notification_settings;
pub mod power_actions;
mod run_notifications;
pub mod runtime_versions;
pub mod sanitize; // copies of a run's results file and log without its serials, accounts and names, to post (--sanitize)
pub mod session; // a command line's setup, then its run, through a frontend (TODO 29)
pub mod settings_file; // tmr-cfg.json and window.json in the home's settings\: taken from the old place, saved with a last good copy
pub mod system_load; // system CPU and available physical memory, sampled by the frontends
pub use build_info::BUILD;
pub use runner::request_stop;
// What the CLI's tests drive the engine with, under the `test-support` feature (TODO 29)
#[cfg(any(test, feature = "test-support"))]
pub mod test_support;

mod amx; // the AMX tile layer: detection, the tile configuration (TODO 102)
mod app_config; // Persistent application config (tmr-cfg.json)
mod bandwidth_tests; // Bandwidth measurement tests
mod build_info;
mod cache;
mod calibration; // Adaptive cache calibration
pub mod companion_startup;
mod config;
mod constants;
mod cpu_selection; // two-stage CPU selection: skip-cores filter + cpu-stride spacing
mod cpu_topology;
mod error_context; // where a worker is in the run, for its error lines (TODO 74)
mod exchange; // the page exchange: tiles that cross threads, CCDs and NUMA nodes, copied, inverted or rewritten (TODO 28)
mod failing_bits; // which bit positions failed checks, from the verifies' cold path (TODO 97)
mod formatting;
mod hardware;
mod latency_histogram; // TODO 105 (1): the latency tests' percentiles from a histogram a thread
mod latency_tests; // Latency measurement tests
mod latency_tests_v2; // v2 latency tests: Layout A/B reads + NT write saturation PoC
mod layout;
mod loaded; // Lat-Loaded-DRAM: a read's latency while the other cores load DRAM, NT writes or reads (TODO 117)
pub mod manifest;
mod measure; // which of the run's threads measure a latency step: all, clean or a count (TODO 119)
mod memory;
mod ops; // the work around a test, by operation: seal fills and checks, fills (TODO 90)
mod params; // Centralized parameter registry
mod pattern; // native patterns (spec v2): families, programs, keys
mod pattern_gen; // v2 pattern generation (LCG, Mode 0/1/2)
mod pattern_switch24; // the native switch's 24-bit lines as SIMD byte shuffles
mod plans; // built-in test plans: which of the suite's tests a run takes (TODO 25)
mod priorities;
mod progress;
mod reporting;
mod results; // New results module
mod run_context; // Run identity + resolved config recorded into result files (TODO #67)
mod runner;
mod seal; // the seal: TM5's test 0, checked and resealed around every chunk (TODO 74)
mod sequence; // Mem-Sequence's passes: writes, reads and read-then-writes in an order (TODO 97)
mod simd;
mod smbios; // SMBIOS table parser (system identity, memory modules)
mod storm; // Mem-CoherenceStorm: cache lines every thread writes at once, GSAT's coherency test (TODO 28)
mod test_harness; // v2 zero-cost test orchestration harness
mod test_memory; // where a test's extent lies in a thread's blocks (TODO 76)
mod test_scaffolding; // shared zero-cost bookkeeping for loop-owning v1 tests (TODO #19 Part A)
mod tests;
mod thread_pool;
mod timeline;
mod tsc; // TSC frequency detection (x86_64)
mod whea; // WHEA hardware-error monitoring via the System event log (TODO #63) // which build this binary is: version, commit, compiler (TODO 72)
mod windows_version; // Windows' version and build, as a run records it (TODO 123)
mod xform; // Mem-TileTransform: a memory test under the matrix unit's load (TODO 102)

// Common result type for the crate
pub(crate) type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

// Crate-root shortcuts, so other modules can write `crate::X`
use cache::SystemInfo;
use config::*;
use layout::{BlockInfo, EnhancedMemoryLayout};
use memory::check_large_page_privilege;
use progress::ProgressTracker;
use runner::AllocationBlock;
use simd::detect_simd_capabilities;
use tests::{set_active_threads_per_core, set_calibration_data};

/// What a run does on an error. Public as a setup event's payload (`frontend::Selection`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ErrorMode {
    Log,   // Log errors and continue (default)
    Halt,  // Stop current test on first error
    Panic, // Panic on first error (for debugging)
    /// `errors=halt:N` (TODO 106): stop the run once its errors reach N, the count its verdict fails on (the tests', the seal's and
    /// WHEA's), as the monitor sees it twice a second (`progress::monitor`). The tests go on as under `Log`, so the run stops at about N,
    /// a little past it: the step's next check after the count is seen.
    HaltAfter(u64),
}

impl ErrorMode {
    /// `errors=`'s value: `log`, `halt` (or `stop`), `panic` (or `debug`), or `halt:N`, N at least 1
    pub fn parse(value: &str) -> std::result::Result<Self, String> {
        let mode = value.trim().to_lowercase();
        match mode.as_str() {
            "log" => Ok(Self::Log),
            "halt" | "stop" => Ok(Self::Halt),
            "panic" | "debug" => Ok(Self::Panic),
            _ => match mode.strip_prefix("halt:").map(|n| n.trim().parse::<u64>()) {
                Some(Ok(n)) if n >= 1 => Ok(Self::HaltAfter(n)),
                _ => Err(format!("Invalid error mode '{value}'. Valid: log, halt, halt:N (stop after N errors, N at least 1), panic")),
            },
        }
    }

    /// The count `halt:N` stops the run at, for the monitor
    pub fn halt_after(self) -> Option<u64> {
        if let Self::HaltAfter(n) = self { Some(n) } else { None }
    }
}

/// One variant since the driver-client purge (TODO #4/5). A ring-0 backend would come back as a second one.
///
/// Names the API only. Whether a block got large pages is decided per allocation, and the results file records the outcome as `page_mix`.
#[derive(Debug, Clone, Copy)]
pub(crate) enum MemoryBackend {
    VirtualAlloc2,
}

pub(crate) struct RuntimeConfig {
    pub memory_backend: MemoryBackend,
    pub large_pages_available: bool,
    pub cpu_list: Option<Vec<usize>>,
    /// Pin each worker to its `cpu_list` entry. When false the OS schedules the workers, and `cpu_list` is only the ids they are numbered
    /// by.
    pub pin_threads: bool,
    /// Worker priority resolved from `priority=`, `system.thread_priority`, or the saved worker preference.
    pub thread_priority: crate::runner::ThreadPriority,
    pub enhanced_memory_strategy: crate::memory::allocation_strategy::EnhancedMemoryStrategy,
    pub memory_allocation: MemoryAllocationConfig,
}
