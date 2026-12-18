//! Run identity and resolved configuration, recorded into every result file (TODO #67 items 1/2).
//!
//! # Why this exists
//!
//! A result file used to hold nothing but timings, which made `--compare-results` confidently wrong. A 2026-07-31 baseline compared against
//! a 2026-09-08 run reported StuckBit "+10-20% faster" and Refresh "-14% slower" with no code change between them: the baseline had run **8
//! threads × 7 GiB** and the new run **8 threads × 3 GiB**. The smaller working set is more cache-resident (StuckBit up) while Refresh's
//! fixed 64 ms sleeps became a larger share of a shorter run (Refresh down). None of that was in either result file — it had to be
//! reconstructed by hand from `logs/`, and the comparison had no basis on which to warn.
//!
//! So: every result now carries **what machine ran it** ([`RunIdentity`]) and **what was actually allocated and executed**
//! ([`RunConfigSnapshot`]). Both are captured once per run, off any test path.
//!
//! # Request vs. resolved
//!
//! The distinction runs through this whole module and is the point of it. A *request* (`memory=60%`) and the *outcome* (`8 × 3.000 GiB on 2
//! MB pages`) are different facts, and only the outcome explains a throughput number. Where they can diverge, both are stored.

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Local};
use serde::{Deserialize, Serialize};

use crate::app_config::MachineIdentity;
use crate::constants::bytes_to_gib_f64 as to_gib;
use crate::formatting::ByteSize;
use crate::smbios::MemoryModule;

// ===========================================================================
// Run instant — the one clock reading that names this run, and the run's ID
// ===========================================================================

/// The single wall-clock instant identifying this run, captured on first call, with its ID (`run_id`).
///
/// **Everything that names or stamps a run must read it from here.** The log filename (`main.rs: setup_logging`) and the result filename
/// (`results.rs: TestRunResult::new`) used to call `Local::now()` and `Utc::now()` *independently*, and not at the same moment: logging is
/// initialised near the top of `main`, while the result is built in `runner.rs` after allocation and `ThreadPool::new`. So the two
/// artifacts of one run disagreed twice over — `results/TMR_2026-09-08_04-18-35.json` next to `logs/TMR_2026-09-08_14-18-23.log`, a 10 h
/// zone difference *and* a 12 s difference — and could not be paired by name at all. Fixing only the timezone would have left the seconds
/// skewed, which is why this is a shared instant rather than two matching format strings.
///
/// Local, not UTC, because it is the stem of a filename a human browses. Result *files* carry both zones as fields (see
/// [`crate::results::TestRunMetadata`]); a filename can only pick one.
pub fn run_start() -> DateTime<Local> {
    run_stamp().start
}

/// The run's ID, 32 hex digits (128 bits), made with its start: the results file has it (`metadata.run_id`) and the log file's header
/// (`# run id:`), which pairs the two past their names (`run_file_stem`). Unique, not secret.
pub fn run_id() -> String {
    format!("{:032x}", run_stamp().id)
}

/// Each automatic calibration has its own identity, even if a session measures another one in a later plan block.
pub(crate) fn new_calibration_id() -> String {
    format!("{:032x}", RunStamp::new().id)
}

/// A run's start and ID, made together at the first use of either
#[derive(Clone, Copy)]
struct RunStamp {
    start: DateTime<Local>,
    id: u128,
}

impl RunStamp {
    /// Now, and an ID from now, this machine's name, this process's ID and the OS's randomness: two of std's `RandomState`s, keyed from the
    /// OS's random source and each with keys of its own, hash the same inputs, 64 bits each. The machine by its name, not by its
    /// `AppConfig::generate_machine_id`: that needs the CPU's detection, which logs what it finds once a process, and the CLI opens its log
    /// file, which takes this stamp, before its logger is set up, so those records would go nowhere.
    fn new() -> Self {
        use std::hash::{BuildHasher, RandomState};
        let start = Local::now();
        let inputs = (start.timestamp(), start.timestamp_subsec_nanos(), std::env::var_os("COMPUTERNAME"), std::process::id());
        let half = || u128::from(RandomState::new().hash_one(&inputs));
        Self { start, id: (half() << 64) | half() }
    }
}

/// The run's start and ID, at their first use; each run's own, so a session after another names new files and has a new ID
/// (`reset_run_stamp`, TODO 109)
static RUN_STAMP: std::sync::Mutex<Option<RunStamp>> = std::sync::Mutex::new(None);

fn run_stamp() -> RunStamp {
    *RUN_STAMP.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get_or_insert_with(RunStamp::new)
}

/// A new run's start and ID, for a session after another (`session::reset_run`, TODO 109): its log and results files are named from the
/// start and both carry the ID
pub(crate) fn reset_run_stamp() {
    *RUN_STAMP.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = None;
}

/// Filename stem shared by this run's log and result files, e.g. `TMR_2026-09-08_14-18-23`.
///
/// **Pairing:** a log file and a results file are one run's when they have the same stem, then the same run ID (`run_id`: the log
/// header's `# run id:`, `logfile::run_id_in`, and the results' `metadata.run_id`). A file can be renamed, so a name alone could pair one
/// run's log with another's results: a tool checks the name first, then the ID.
pub fn run_file_stem() -> String {
    format!("TMR_{}", run_start().format("%Y-%m-%d_%H-%M-%S"))
}

// ===========================================================================
// Item 1 — run identity
// ===========================================================================

/// Which machine produced a result, in enough detail to tell "the code got faster" from "the hardware changed".
///
/// Nothing here is newly detected: [`crate::app_config::AppConfig::generate_machine_id`] and
/// [`crate::smbios::SmbiosData::memory_fingerprint`] already run on **every** invocation (via `is_calibration_valid`, which is why TMR can
/// print `Calibration: Stale (hardware changed)`). This type just hands the same facts to the result file, which never received them
/// before.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct RunIdentity {
    /// Hash of CPU vendor/brand/family/model/stepping + microcode + cache sizes + core count + base frequency + BIOS vendor/version/date.
    /// Same value that gates calibration reuse, so a mismatch here means calibration would also have been rejected.
    pub machine_id: String,

    /// Hash of the SMBIOS memory configuration. Tracked separately from `machine_id` because RAM can be swapped or retimed without touching
    /// the CPU — and that is exactly the change most likely to move a memory test's numbers.
    pub memory_id: String,

    /// SMBIOS Type 1 system UUID. Distinguishes a VM migration / re-launch from a hardware change when `machine_id` still matches.
    pub system_uuid: Option<String>,

    /// Readable counterpart to `machine_id` — when the hash mismatches, these fields say what actually differs instead of leaving two
    /// opaque hex strings.
    pub machine: MachineIdentity,

    pub physical_cores: usize,
    pub logical_cores: usize,
    /// Whether the CPU exposes SMT siblings at all. How many TMR *used* is in [`ThreadSnapshot::active_threads_per_core`] — a machine
    /// capability and a run choice.
    pub smt_available: bool,

    /// Cache geometry. Recorded because cache-relative extent and chunk modes are computed from these numbers, so two machines with the
    /// same `machine_id`-relevant CPU but different L3 (a different SKU, or a hypervisor presenting a different slice) will size tests
    /// differently.
    pub l1d_cache_per_core: ByteSize,
    pub l2_cache_per_core: ByteSize,
    pub l3_cache: ByteSize,
    /// Left as a plain number: 64 needs no scaling, and it is used as a stride/divisor rather than read as a capacity.
    pub cache_line_bytes: usize,
    /// How the cache sizes above were obtained (CPUID leaf, Windows API, or fallback defaults). A result sized off "Default fallback
    /// values" is not comparable with a properly detected one.
    pub cache_detection_method: String,

    /// TSC frequency in GHz. Every latency figure is derived from this, so a drift here rescales them all — which is why calibration
    /// already treats a change as invalidating.
    pub tsc_frequency_ghz: f64,

    /// Physically installed RAM (`GetPhysicallyInstalledSystemMemory`).
    pub installed_memory_gib: f64,
    /// RAM the OS reports as usable (`GlobalMemoryStatusEx`). Lower than installed on machines that carve out firmware/graphics
    /// reservations.
    pub os_visible_memory_gib: f64,

    /// SIMD instruction sets available at runtime. Auto-dispatch tests resolve their width from this, so it determines which code path a
    /// `*Auto` test actually ran.
    pub simd_capabilities: String,

    /// Running under a hypervisor (CPUID hypervisor-present bit), and its vendor if it identified itself. Relevant beyond bookkeeping: a
    /// hypervisor can hide NUMA nodes, present a partial L3, and make physical page availability (hence page-size mix) vary run to run.
    pub virtualized: bool,
    pub hypervisor: Option<String>,

    /// Number of memory modules SMBIOS reported, and their summed capacity.
    pub memory_modules_reported: usize,
    pub memory_reported_gib: f64,

    /// Per-module SMBIOS Type 17 detail.
    ///
    /// **Read `memory_identity_is_physical` before trusting this as DIMM identity.** Stored in full rather than hashed away, because on
    /// bare metal it is the single most useful thing to have stamped on a memory-test result (part number, speed, serial). On a VM it is
    /// firmware fiction: this EC2 box reports `1 module, 64.0 GB` for what is really multi-channel host DRAM, with no serial. Keeping the
    /// raw report and labelling it beats silently dropping it.
    pub memory_modules: Vec<MemoryModule>,

    /// Whether `memory_modules` describes real DIMMs (bare metal) or a synthetic firmware view (virtualized). `memory_id` stays useful
    /// either way — on a VM it changes when the instance is retyped, which is the signal worth having.
    pub memory_identity_is_physical: bool,

    /// Windows' version, its build and the revision updates raise (TODO 123). Not in `machine_id`: a Windows update doesn't make a
    /// calibration stale (the owner, 2026-11-09). Absent from results written before it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub windows: Option<crate::windows_version::WindowsVersion>,
}

impl RunIdentity {
    /// Snapshot the current machine.
    ///
    /// Called from `TestRunResult::new()` rather than exposed as an optional setter, deliberately: the bug this fixes was a
    /// `SystemInfoSnapshot` full of `"Unknown"` / `0.0` placeholders that no code ever populated. Wiring it into construction means it
    /// cannot be forgotten again.
    ///
    /// Cost is a few Win32 calls, once per run, before any test thread exists. CPU/cache data and SMBIOS both come from process-wide
    /// caches, so the firmware tables are not read again here.
    pub fn detect() -> Self {
        let sys = crate::tests::get_system_info();
        let cache = sys.get_cache_info();
        let smbios = crate::smbios::get_smbios();

        // Installed vs OS-visible RAM. Failure is not worth aborting a run over — leave zeros, which read as "not recorded" next to a
        // populated `machine_id`.
        let (installed_memory_gib, os_visible_memory_gib) = match crate::memory::allocation_strategy::SystemMemoryInfo::gather() {
            Ok(info) => (to_gib(info.total_installed_bytes), to_gib(info.total_physical_bytes)),
            Err(e) => {
                log::warn!("Could not record system memory totals in result: {}", e);
                (0.0, 0.0)
            }
        };

        let virtualized = cache.is_virtual_machine;

        Self {
            machine_id: crate::smbios::shown_identifier(&crate::app_config::AppConfig::generate_machine_id(sys, smbios)).to_string(),
            memory_id: crate::smbios::shown_identifier(&smbios.memory_fingerprint()).to_string(),
            system_uuid: Some(crate::smbios::shown_system(&smbios.system).uuid).filter(|uuid| !uuid.is_empty()),
            // Same constructor `AppConfig::update_identity` uses, so a result file's readable identity always corresponds to the
            // `machine_id` that gates calibration reuse.
            machine: MachineIdentity::detect(sys, smbios),
            physical_cores: sys.physical_cores,
            logical_cores: sys.logical_cores,
            smt_available: sys.has_hyperthreading,
            l1d_cache_per_core: cache.per_core_l1d.into(),
            l2_cache_per_core: cache.per_core_l2.into(),
            l3_cache: cache.l3_cache.into(),
            cache_line_bytes: cache.cache_line_size,
            cache_detection_method: cache.detection_method.clone(),
            tsc_frequency_ghz: cache.tsc_frequency_ghz,
            installed_memory_gib,
            os_visible_memory_gib,
            simd_capabilities: crate::detect_simd_capabilities(),
            virtualized,
            hypervisor: cache.hypervisor_name.clone(),
            memory_modules_reported: smbios.memory_modules.len(),
            memory_reported_gib: to_gib(smbios.total_memory_bytes()),
            memory_modules: crate::smbios::shown_modules(&smbios.memory_modules),
            memory_identity_is_physical: !virtualized,
            windows: crate::windows_version::WindowsVersion::detect().cloned(),
        }
    }
}

// ===========================================================================
// Item 2 — resolved run configuration
// ===========================================================================

/// What was asked for and what the run actually got. Captured once, after allocation and thread creation, so the resolved figures are
/// measured rather than predicted.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct RunConfigSnapshot {
    /// `argv`, with the executable path reduced to its filename. The canonical `memory`/`threads` fields below are TMR's *interpretation*;
    /// this is the record of what was typed, and it also captures flags with no structured home (`--quick-test`, `cpu-stride=`,
    /// `skip-cores=`).
    ///
    /// `argv[0]` is stripped to the bare filename because result files get shared and the install directory is both useless to a reader and
    /// a way to leak a username. The filename itself is kept — it can carry a build tag (`tmr-avx512.exe`) that explains a result.
    pub command_line: Vec<String>,

    /// Config name from the loaded config's metadata, if the run was driven by one (JSON or TM5 `.cfg`). The *path* is in `command_line`;
    /// this is the config's own declared name, which is what community configs are known by (`"1usmus_v3"`).
    pub config_name: Option<String>,

    pub memory: MemorySnapshot,
    pub threads: ThreadSnapshot,
    pub execution: ExecutionSnapshot,

    /// Calibration that was live during the run. `None` means cache-relative windows fell back to CPUID cache sizes — a materially
    /// different sizing basis, so worth distinguishing.
    pub calibration: Option<CalibrationSnapshot>,

    /// One entry per step of the resolved plan, in cycle order: entry i is step i + 1, and a test a cycle runs twice has two. Stored at
    /// run level rather than repeated inside every cycle's results: this is configuration, and it does not change between cycles. What
    /// `--compare-results` matches the two runs' steps by (`compare_plans`).
    pub tests: Vec<TestConfigSnapshot>,

    /// The tests the plan had that this CPU can't run, each once and why (TODO 72; left out by `runner::leave_out_what_the_cpu_lacks`, TODO
    /// 99): a plan has fewer steps on a CPU without AVX-512. Absent when none was, and in results written before it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tests_left_out: Vec<LeftOutTest>,
}

/// A test the run left out (`RunConfigSnapshot::tests_left_out`).
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
pub struct LeftOutTest {
    pub name: String,
    /// What the CPU lacks, e.g. `width 512 needs AVX-512, which this CPU lacks`
    pub reason: String,
}

/// Memory request, and the allocation that came back.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct MemorySnapshot {
    /// Canonical `memory=` spec reconstructed from the parsed strategy, e.g. `"20%-from-available"`.
    pub spec: String,

    /// Whether `spec` yields the same size on every run of this machine.
    ///
    /// **`false` is the trap that motivated this whole module.** `-from-available` sizes off *currently free* memory: two `--quick-test`
    /// runs minutes apart computed `12.414 GiB` and `11.996 GiB` raw and only agreed on 3.000 GiB/thread after rounding. That is luck, not
    /// reproducibility. Only `-from-total` and `-target` are deterministic.
    pub spec_is_deterministic: bool,

    /// Human-readable strategy label from the allocator (e.g.
    /// `"Reserve from Available [thread-aware (8×3.00 GiB)]"`).
    pub allocation_type: String,

    /// The figure the spec's percentage was applied to (total or available, per the mode).
    pub reference_gib: f64,
    /// Bytes the plan asked for.
    pub requested_gib: f64,
    /// Bytes deliberately left to the OS.
    pub reserve_gib: f64,

    /// Free memory and load at the moment the plan was computed. For a non-deterministic spec this is the input that decided the size, so
    /// it is the only way to explain why two runs differ.
    pub available_at_start_gib: f64,
    pub memory_load_percent_at_start: u32,

    /// What actually came back, summed over every allocated block. May be below `requested_gib`: a partially satisfied run still produces
    /// results (one observed run got 7 of 8 blocks).
    pub allocated_gib: f64,
    pub per_thread_gib: f64,
    /// The requests the allocator made to Windows, and how many it refused (the allocation report's Requests and Refused); absent from
    /// results written before them.
    #[serde(default)]
    pub requests: usize,
    #[serde(default)]
    pub refused: usize,
    /// How the stitched allocator committed: `free-then-allocate`, or `replace` on a Windows build with the refused-replace bugcheck's fix
    /// (`stitched::commit_method_for`, TODO 123); absent from results written before it
    #[serde(default)]
    pub commit_method: String,

    /// The API that allocated the memory. The page sizes it actually got are `page_mix`.
    pub backend: String,
    /// Whether `SeLockMemoryPrivilege` was held. Large pages need it, but holding it does not mean they were obtained; `page_mix` says what
    /// was.
    pub large_pages_available: bool,
    pub min_page_size: String,
    pub max_page_size: String,

    pub page_mix: PageSizeMix,
}

/// How allocated bytes split across page sizes.
///
/// Not cosmetic, and not stable between runs: the allocator takes 1 GB huge pages when physical memory is contiguous enough and falls back
/// to 2 MB otherwise, so the same request lands differently as fragmentation changes. One observed pair of same-size runs differed 22 GiB
/// vs 1 GiB on huge pages, purely from uptime. TLB reach differs sharply between the two, so **two runs with identical totals are not
/// automatically comparable** — this is what says so.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct PageSizeMix {
    pub huge_1gib_gib: f64,
    pub large_2mib_gib: f64,
    pub regular_4kib_gib: f64,
}

impl PageSizeMix {
    /// Compare the fraction of memory backed by each page size, independent of total allocation.
    pub fn same_proportions(&self, other: &Self) -> bool {
        let shares = |mix: &Self| {
            let gib = [mix.huge_1gib_gib, mix.large_2mib_gib, mix.regular_4kib_gib];
            let total: f64 = gib.iter().sum();
            (total > 0.0).then(|| gib.map(|size| size / total))
        };
        shares(self) == shares(other)
    }

    /// The whole run's bytes on each page size, from the allocator's spans: a whole-run property, because it is driven by physical
    /// contiguity, not by thread.
    pub(crate) fn from_spans(spans: &[crate::memory::stitched::ThreadSpan]) -> Self {
        use crate::memory::allocator::PageSizeLevel;
        let gib = |page| to_gib(spans.iter().map(|s| s.bytes_at(page) as u64).sum());
        Self {
            huge_1gib_gib: gib(PageSizeLevel::Huge),
            large_2mib_gib: gib(PageSizeLevel::Large),
            regular_4kib_gib: gib(PageSizeLevel::Regular),
        }
    }

    /// Compact one-line summary, e.g. `"18.00 GiB 1 GiB pages, 10.00 GiB 2 MiB pages"`.
    pub fn describe(&self) -> String {
        let parts: Vec<String> = [(self.huge_1gib_gib, "1 GiB"), (self.large_2mib_gib, "2 MiB"), (self.regular_4kib_gib, "4 KiB")]
            .iter()
            .filter(|&&(gib, _)| gib > 0.0)
            .map(|&(gib, page)| format!("{gib:.2} GiB {page} pages"))
            .collect();
        if parts.is_empty() { "none".to_string() } else { parts.join(", ") }
    }
}

/// Worker-thread placement. Recorded per thread because *which* CPUs ran matters as much as how many: on a multi-CCD part, packed versus
/// spread placement changes throughput by 13-25%.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ThreadSnapshot {
    pub thread_count: usize,
    /// Whether workers were pinned to specific logical CPUs. Unpinned, the OS scheduler may move a thread across cache or NUMA domains
    /// mid-test and the numbers stop meaning much.
    pub pinned: bool,
    /// Worker scheduling priority (`normal`, `high` or `realtime`). Under contention from other processes a lower one loses time slices,
    /// which shows up as lower throughput.
    pub thread_priority: String,
    /// `(thread_id, logical_cpu, numa_node)` as actually assigned.
    pub assignments: Vec<ThreadAssignment>,
    /// Distinct NUMA nodes used, and the thread count on each.
    pub numa_distribution: Vec<NumaThreadCount>,
    /// SMT siblings TMR treated as active (1 or 2). This is the **divisor** for L1/L2-relative extent and chunk sizes, so the same `Cache
    /// (L2)` spec resolves to half the bytes at 2 — making it a direct input to what every cache-tier test measured.
    pub active_threads_per_core: usize,
    /// Resolved logical-CPU pool the pool drew from (`cpus=` / `skip-cores=` / `cpu-stride=` already applied). `None` means no restriction
    /// was given.
    pub cpu_pool: Option<Vec<usize>>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
pub struct ThreadAssignment {
    pub thread_id: usize,
    pub logical_cpu: usize,
    pub numa_node: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
pub struct NumaThreadCount {
    pub numa_node: u32,
    pub threads: usize,
}

/// Suite-level execution settings.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ExecutionSnapshot {
    /// Cycles requested. The count actually completed is `overall_stats.cycles_completed`, which is lower on an interrupted run — comparing
    /// an interrupted run to a complete one is a mistake worth being able to detect.
    pub cycles_requested: Option<u32>,
    pub duration_secs_requested: Option<u32>,
    pub error_mode: String,
    /// Glob filter that selected the plan (`test=Mem-StuckBit*`), if any.
    pub test_filter: Option<String>,
    /// The built-in plan the tests came from (`stability`, TODO 25); `None` when a config chose them, or in results written before plans.
    pub plan: Option<String>,
    /// Configured memory channels. Feeds SimpleTest's stride formula, so it changes the access pattern rather than just labelling it.
    pub channels: u32,
    /// The pattern spec SimpleTest's native programs follow (`crate::pattern::VERSION`); absent from results written before them.
    #[serde(default)]
    pub pattern_version: u32,
    /// The native patterns' run seed, as `seed=` takes it (`0x...`): with the same layout, the run's bytes again.
    #[serde(default)]
    pub pattern_seed: Option<String>,
    /// The transfer width the switch pattern flipped at, and where it came from (`beat=`, SMBIOS's memory type, or unknown, when it
    /// alternated 64 and 32).
    #[serde(default)]
    pub transfer_bits: Option<u32>,
    #[serde(default)]
    pub transfer_source: Option<String>,
    /// Whether failed checks were rescanned to name each bad word (`rescan=`).
    #[serde(default)]
    pub rescan: Option<bool>,
    /// The run's SIMD width (TODO 99, `crate::simd::test_width`), the one given or, under auto, the widest the CPU has: what the tests that
    /// take the run's width run at. Each records its own (`TestConfigSnapshot::simd_width_bits`): Mem-Sequence runs 256 for 128, and a
    /// Bench-*-Seal-{TMR,TM5} the seal's auto under auto. Absent in results written before it.
    #[serde(default)]
    pub simd_width_bits: Option<u32>,
    /// Where the run's width came from: `width=`, `the config's width`, or `auto` when none was given.
    #[serde(default)]
    pub simd_width_source: Option<String>,
    /// The seal's kernel, its pattern and width as the plan names it (`tmr-256`), and where the width came from (TODO 99): `calibrated`
    /// (this machine's `--calibrate-seal`), `rule` (auto without one: 256 with AVX2), or the setting (`seal-width=`, `width=`, the config's
    /// `seal_width` or `width`). `None` in an unsealed run.
    #[serde(default)]
    pub seal: Option<String>,
    #[serde(default)]
    pub seal_width_source: Option<String>,
}

/// The calibration that was live during the run. Cache-relative windows are sized from these measured tier boundaries, so a result is only
/// comparable with another sized off the same ones.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct CalibrationSnapshot {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub calibration_id: Option<String>,
    /// When the calibration was measured (ISO 8601 UTC).
    pub timestamp: String,
    /// Page size the calibration allocation used — a calibration run on 4 KB pages describes different tier boundaries than one on 2 MB.
    pub page_size: String,
    /// Measured optimal working-set size per tier, which is literally the number extent sizing multiplies by the test's scale factor.
    pub tiers: Vec<CalibratedTier>,
}

impl CalibrationSnapshot {
    pub fn from_measurement(cal: &crate::calibration::CalibrationResults) -> Self {
        let mut tiers: Vec<CalibratedTier> = cal
            .tiers
            .iter()
            .map(|(tier, result)| CalibratedTier {
                tier: format!("{:?}", tier),
                optimal_size: result.optimal_size.into(),
                median_latency_ns: result.median_latency_ns,
            })
            .collect();
        // HashMap iteration order is arbitrary; sort so results diff cleanly.
        tiers.sort_by(|a, b| a.tier.cmp(&b.tier));
        Self { calibration_id: cal.calibration_id.clone(), timestamp: cal.timestamp.to_rfc3339(), page_size: cal.page_size.clone(), tiers }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct CalibratedTier {
    pub tier: String,
    pub optimal_size: ByteSize,
    /// Median latency measured at `optimal_size`. Recorded alongside the size because it is the evidence for it — a tier whose latency
    /// looks wrong explains an extent size that looks wrong.
    pub median_latency_ns: f64,
}

/// Per-test configuration as resolved for this run, a step's.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct TestConfigSnapshot {
    /// The test as its plan or config names it, before an `-Auto` name resolves to a width (`Mem-StuckBitAuto`): with `id`, what
    /// `--compare-results` matches a step by, so an `-Auto` test matches at any width (`compare_plans`)
    pub test: String,
    /// The test's config id (a TM5 import's test number), unique within its config only
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// Registered/display name, with auto-dispatch already resolved (`Mem-StuckBit512_A`), the name the step's results have.
    pub name: String,
    /// The step's name in reports, as its results have it (`Mem-SimpleV2-512_A (Test 12)`, `TestDefinition::step_label`)
    pub label: String,
    /// Identifies the benchmark kernel and its accounting revision independently of a display name or plan ID.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub measurement: Option<crate::reporting::perf::charts::MeasurementMethod>,
    /// Stable ID of the manifest block providing the step, when configured in a manifest.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub manifest_block: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub manifest_channels: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sweep: Option<crate::reporting::perf::charts::SweepSample>,
    /// Underlying test function's own name. Several registrations share one function (the flush and `_A` variants), so this is not unique —
    /// it says which code path ran.
    pub function: String,
    /// The test's parameter as its step's Config line shows it (`parameter=`, from the same `format_parameter_context`): a TM5 stride as
    /// the run's channels resolve it (the config's, or `channels=`), a mirror (`mirror=` sets every mirror test's), or a native test's own;
    /// `-` for a test with none. Absent in results written before it.
    #[serde(default)]
    pub parameter: Option<String>,
    /// Explicit period/group in 64-byte lines; absent for legacy inputs and in older results.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub access: Option<crate::config::AccessGeometry>,
    /// Stage-2 per-test working set.
    pub extent_mode: String,
    /// Stage-3 iteration unit within the extent.
    pub chunk_mode: String,
    /// What those came to, on the thread with the least memory (threads differ only when allocation fell short, which the allocation report
    /// flags): the bytes covered, the chunk, how many chunks, and how much they overlap to cover the extent.
    #[serde(default)]
    pub extent_bytes: u64,
    #[serde(default)]
    pub chunk_bytes: u64,
    /// Auxiliary u32 index table in bytes on the smallest worker. Indexed bandwidth excludes this traffic from payload GiB/s.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub index_table_bytes: Option<u64>,
    #[serde(default)]
    pub chunks: usize,
    #[serde(default)]
    pub overlap_bytes: u64,
    /// The test's limits: it stops at whichever comes first (none: no such limit). The cycles a step completed, and which limit ended it,
    /// are in its result.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cycle_limit: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub time_limit_secs: Option<u32>,
    pub verify_reps: u32,
    pub test_reps: u32,
    pub write_read_cycles: u32,
    pub pattern_mode: Option<u32>,
    /// The native program a SimpleTest or Mem-Sequence ran (pattern spec v2), when no `pattern_mode` was set.
    #[serde(default)]
    pub program: Option<Vec<String>>,
    /// Original TM5 fields and how the effective plan uses/replaces them, after CLI overrides. Absent in older results.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tm5_pattern: Option<crate::reporting::tm5_patterns::Conversion>,
    /// Mem-Sequence's passes, and the order of the steps that name none
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sequence: Option<String>,
    /// Whether the verify was forced through DRAM with CLFLUSHOPT. Costs real bandwidth by design, so a flushed and an unflushed run of the
    /// same test are not comparable.
    pub flush_before_verify: bool,
    /// Whether this test relied on a previous test's pattern instead of writing its own.
    pub skip_init: bool,
    /// The SIMD width the test ran at, where its name alone doesn't fix it (TODO 99, `TestDefinition::simd_width`): an `-Auto` test,
    /// Mem-Sequence (256 for 128, which it has no kernel for) and the Bench pairs that name no width. Absent for a test that runs at the
    /// width it is named for or has none, and in results written before it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub simd_width_bits: Option<u32>,
    /// A latency step fewer than all of the run's threads measured (TODO 119, `measure::Plan`): how many, to an L3, over what block, and
    /// the estimated share of its chase in the L3 against `clean`'s target. Absent when every thread measured, and in older results.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub measure: Option<crate::measure::Record>,
}

// ===========================================================================
// Capture
// ===========================================================================

/// Everything the runner already knows at capture time, bundled so the signature stays readable (and clippy's `too_many_arguments` stays
/// quiet without an `allow`).
pub(crate) struct RunConfigInputs<'a> {
    /// `argv` as the process got it, before the CLI adds its defaults.
    pub command_line: &'a [String],
    /// `layout.system_memory_info` — free memory and load as observed when the plan was computed.
    pub system_memory_info: &'a crate::memory::allocation_strategy::SystemMemoryInfo,
    /// `layout.allocation_result` — the *requested* figures.
    pub allocation_result: &'a crate::memory::allocation_strategy::AllocationResult,
    /// `layout.strategy` — the parsed `memory=` spec.
    pub strategy: &'a crate::memory::allocation_strategy::EnhancedMemoryStrategy,
    pub runtime_config: &'a crate::RuntimeConfig,
    /// From the allocator's spans, so it reflects the outcome.
    pub page_mix: PageSizeMix,
    /// The requests made to Windows, and how many were refused.
    pub requests: usize,
    pub refused: usize,
    /// The smallest thread's memory, which the tests' resolved layouts are worked out on.
    pub thread_memory_least: usize,
    pub allocated_bytes: u64,
    pub thread_count: usize,
    pub cpu_assignments: &'a [crate::thread_pool::CpuAssignment],
    pub pinned: bool,
    pub thread_priority: crate::runner::ThreadPriority,
    pub suite_timing: &'a crate::runner::TestSuiteTiming,
    pub error_mode: crate::ErrorMode,
    pub test_filter: Option<String>,
    pub plan: Option<String>,
    pub channels: u32,
    pub config_name: Option<String>,
    /// The resolved plan — after filtering, overrides, and auto-dispatch.
    pub tests: &'a [crate::runner::TestDefinition],
    /// A TM5 import: its steps' labels name their `.cfg` test numbers (`TestDefinition::step_label`)
    pub tm5: bool,
    /// The tests left out of it, by name, and why (`runner::leave_out_what_the_cpu_lacks`).
    pub left_out: &'a [(String, String)],
    pub cache_info: &'a crate::cache::CacheInfo,
    /// The seal's kernel and where its width came from, in a sealed run.
    pub seal: Option<(crate::seal::SealKernel, crate::seal::SealWidthSource)>,
}

impl RunConfigSnapshot {
    /// Build the snapshot. Call after allocation and thread-pool creation so the resolved figures are observed rather than predicted, and
    /// before the first cycle starts.
    pub(crate) fn capture(inputs: RunConfigInputs<'_>) -> Self {
        let RunConfigInputs {
            command_line,
            system_memory_info,
            allocation_result: allocation,
            strategy,
            runtime_config,
            page_mix,
            requests,
            refused,
            thread_memory_least,
            allocated_bytes,
            thread_count,
            cpu_assignments,
            pinned,
            thread_priority,
            suite_timing,
            error_mode,
            test_filter,
            plan,
            channels,
            config_name,
            tests,
            tm5,
            left_out,
            cache_info,
            seal,
        } = inputs;

        let memory = MemorySnapshot {
            spec: strategy.describe_spec(),
            spec_is_deterministic: strategy.allocation_mode.is_deterministic(),
            allocation_type: allocation.allocation_type.clone(),
            reference_gib: to_gib(allocation.reference_bytes),
            requested_gib: to_gib(allocation.allocation_bytes),
            reserve_gib: to_gib(allocation.reserve_bytes),
            available_at_start_gib: to_gib(system_memory_info.available_physical_bytes),
            memory_load_percent_at_start: system_memory_info.memory_load_percent,
            allocated_gib: to_gib(allocated_bytes),
            per_thread_gib: if thread_count > 0 { to_gib(allocated_bytes / thread_count as u64) } else { 0.0 },
            requests,
            refused,
            commit_method: crate::memory::stitched::commit_method_for(crate::windows_version::WindowsVersion::detect())
                .0
                .label()
                .to_string(),
            backend: format!("{:?}", runtime_config.memory_backend),
            large_pages_available: runtime_config.large_pages_available,
            min_page_size: runtime_config.memory_allocation.min_page_size.clone(),
            max_page_size: runtime_config.memory_allocation.max_page_size.clone(),
            page_mix,
        };

        // NUMA distribution, kept in node order so two runs diff cleanly.
        let mut numa_distribution: Vec<NumaThreadCount> = Vec::new();
        for &(_, _, numa_node) in cpu_assignments {
            match numa_distribution.iter_mut().find(|n| n.numa_node == numa_node) {
                Some(entry) => entry.threads += 1,
                None => numa_distribution.push(NumaThreadCount { numa_node, threads: 1 }),
            }
        }
        numa_distribution.sort_by_key(|n| n.numa_node);

        let threads = ThreadSnapshot {
            thread_count,
            pinned,
            thread_priority: thread_priority.to_string(),
            assignments: cpu_assignments
                .iter()
                .map(|&(thread_id, logical_cpu, numa_node)| ThreadAssignment { thread_id, logical_cpu, numa_node })
                .collect(),
            numa_distribution,
            active_threads_per_core: crate::tests::get_active_threads_per_core(),
            cpu_pool: runtime_config.cpu_list.clone(),
        };

        let execution = ExecutionSnapshot::capture(suite_timing, error_mode, test_filter, plan, channels, seal);

        let calibration = crate::tests::get_calibration_data().map(|cal| CalibrationSnapshot::from_measurement(&cal));

        let tests = tests.iter().map(|def| TestConfigSnapshot::capture(def, tm5, cache_info, thread_count, thread_memory_least)).collect();

        Self {
            command_line: capture_command_line(command_line),
            config_name,
            memory,
            threads,
            execution,
            calibration,
            tests,
            tests_left_out: left_out.iter().map(|(name, reason)| LeftOutTest { name: name.clone(), reason: reason.clone() }).collect(),
        }
    }
}

impl ExecutionSnapshot {
    /// The run's suite-level settings (`RunConfigSnapshot::capture`); `seal` is the seal's kernel and where its width came from, in a
    /// sealed run.
    fn capture(
        suite_timing: &crate::runner::TestSuiteTiming, error_mode: crate::ErrorMode, test_filter: Option<String>, plan: Option<String>,
        channels: u32, seal: Option<(crate::seal::SealKernel, crate::seal::SealWidthSource)>,
    ) -> Self {
        ExecutionSnapshot {
            cycles_requested: suite_timing.global_cycles,
            duration_secs_requested: suite_timing.global_duration_secs,
            error_mode: format!("{:?}", error_mode),
            test_filter,
            plan,
            channels,
            pattern_version: crate::pattern::VERSION,
            pattern_seed: Some(format!("{:#018x}", crate::pattern::run_seed())),
            transfer_bits: crate::pattern::transfer_beat().map(|b| b.bits()),
            transfer_source: Some(crate::pattern::transfer_source()),
            rescan: Some(crate::pattern::rescan_enabled()),
            simd_width_bits: Some(crate::simd::test_width().bits()),
            simd_width_source: Some(crate::simd::width_source().to_string()),
            seal: seal.map(|(kernel, _)| kernel.name()),
            seal_width_source: seal.map(|(_, source)| source.name().to_string()),
        }
    }
}

impl TestConfigSnapshot {
    /// One step's test as the run resolved it (`RunConfigSnapshot::capture`), its layout on the thread with the least memory,
    /// `thread_memory_least`; `tm5` for a TM5 import's.
    fn capture(
        def: &crate::runner::TestDefinition, tm5: bool, cache_info: &crate::cache::CacheInfo, thread_count: usize,
        thread_memory_least: usize,
    ) -> Self {
        // Extent/chunk modes are rendered with the same formatter the console tables use, so the recorded string matches what the user saw
        // — including the resolved byte size for cache specs, which is where the SMT divisor becomes visible.
        use crate::reporting::formatters::ReportFormatter;
        let formatter = crate::reporting::formatters::DefaultFormatter::new();
        let (config, allocation) = def.config.report_layout();
        let layout = crate::test_memory::resolve_layout(&config, def.actual_name, allocation.unwrap_or(thread_memory_least));
        let (extent, spread) = layout.map_or((0, None), |(extent, spread)| (extent, Some(spread)));
        TestConfigSnapshot {
            // An `-Auto` test keeps the name it was given in `original_name`; any other has it as `actual_name`, an alias a config gave
            // among them
            test: def.original_name.unwrap_or(def.actual_name).to_string(),
            id: def.id.clone(),
            name: def.display_name.clone(),
            label: def.step_label(tm5),
            measurement: crate::reporting::perf::charts::MeasurementMethod::registered(def.actual_name),
            manifest_block: None,
            manifest_channels: None,
            sweep: None,
            function: def.actual_name.to_string(),
            parameter: Some(crate::reporting::converters::format_parameter_context(&def.config.parameter_context)),
            access: def.config.parameter_context.as_ref().and_then(|c| c.access),
            extent_mode: formatter.format_extent_mode_with_size(&config.extent_mode, cache_info, thread_count),
            chunk_mode: formatter.format_chunk_mode_with_size(&config.chunk_mode, cache_info, thread_count),
            verify_reps: def.config.verify_reps,
            test_reps: def.config.test_reps,
            write_read_cycles: def.config.write_read_cycles,
            pattern_mode: def.config.pattern_mode,
            program: (def.actual_name.starts_with("Mem-SimpleV2") || def.actual_name == "Mem-Sequence")
                .then(|| def.config.native_program().map(|p| p.names()))
                .flatten(),
            tm5_pattern: crate::reporting::tm5_patterns::Conversion::capture(def),
            sequence: (def.actual_name == "Mem-Sequence")
                .then(|| def.config.sequence())
                .map(|s| format!("{} (order {})", s.name(), s.order.name())),
            flush_before_verify: def.config.flush_before_verify,
            skip_init: def.config.skip_init,
            extent_bytes: extent as u64,
            chunk_bytes: spread.as_ref().map_or(0, |s| s.chunk() as u64),
            index_table_bytes: def.actual_name.starts_with("Spd-Indexed-").then(|| {
                let bytes = spread.as_ref().map_or(0, |s| s.chunk());
                (bytes / if def.actual_name.contains("-Copy-") { 128 } else { 64 } * size_of::<u32>()) as u64
            }),
            // The page exchange's tiles sit apart, the last one shorter (TODO 28)
            chunks: spread
                .as_ref()
                .map_or(0, |s| if crate::exchange::is_exchange(def.actual_name) { extent.div_ceil(s.chunk().max(1)) } else { s.count() }),
            overlap_bytes: spread
                .as_ref()
                .map_or(0, |s| if crate::exchange::is_exchange(def.actual_name) { 0 } else { s.overlap() as u64 }),
            cycle_limit: def.config.timing.cycles,
            time_limit_secs: def.config.timing.duration_secs,
            simd_width_bits: def.simd_width().map(crate::simd::Width::bits),
            measure: def.config.measure.as_ref().map(|plan| plan.record.clone()),
        }
    }
}

/// `argv` with the executable path reduced to its filename.
///
/// Only `argv[0]` is rewritten. Later arguments are left verbatim — they are what the user typed, and `config=` in particular needs its
/// path to stay meaningful. A caller who passes an absolute config path still puts a directory in the record; that is their own text, not
/// something TMR injected on their behalf.
fn capture_command_line(argv: &[String]) -> Vec<String> {
    let mut args = argv.to_vec();
    if let Some(exe) = args.first_mut()
        && let Some(name) = std::path::Path::new(exe.as_str()).file_name().and_then(|n| n.to_str())
    {
        *exe = name.to_string();
    }
    args
}

// ===========================================================================
// Comparison
// ===========================================================================

/// A single difference between two runs that undermines a like-for-like comparison.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RunDifference {
    /// What differs, e.g. `"Machine ID"`.
    pub field: String,
    pub baseline: String,
    pub current: String,
    /// `true` when the difference alone is enough to invalidate the throughput comparison, as opposed to being worth noting. Drives ⛔ vs ⚠️
    /// in the report.
    pub invalidates: bool,
}

impl RunDifference {
    pub fn new(field: &str, baseline: impl Into<String>, current: impl Into<String>, invalidates: bool) -> Self {
        Self { field: field.to_string(), baseline: baseline.into(), current: current.into(), invalidates }
    }
}

/// Percentage difference that counts as a real size change rather than rounding.
///
/// Allocation sizes are rounded to page and block boundaries, so two runs of an identical spec can land a hair apart. 1% is well below any
/// threshold at which working-set size moves throughput, and well above that rounding.
const SIZE_TOLERANCE_PERCENT: f64 = 1.0;

fn differs_materially(baseline: f64, current: f64) -> bool {
    if baseline == 0.0 && current == 0.0 {
        return false;
    }
    let reference = baseline.abs().max(current.abs());
    ((current - baseline).abs() / reference) * 100.0 > SIZE_TOLERANCE_PERCENT
}

/// Whether `baseline` and `current`, two runs' `machine_id`s or `memory_id`s, are both the fingerprint itself, 16 hex digits
/// (`AppConfig::generate_machine_id`, `SmbiosData::memory_fingerprint`), not a stand-in: `smbios::LEFT_OUT`, the `(left out:
/// --no-serials)` of earlier builds, or `--sanitize`'s `sanitize::REMOVED`
fn fingerprints(baseline: &str, current: &str) -> bool {
    let fingerprint = |id: &str| id.len() == 16 && id.bytes().all(|b| b.is_ascii_hexdigit());
    fingerprint(baseline) && fingerprint(current)
}

/// Whether `uuid` is a system UUID as SMBIOS gives it, 32 hex digits in five groups (`8-4-4-4-12`), not a stand-in for one
fn is_uuid(uuid: &str) -> bool {
    let groups: Vec<&str> = uuid.split('-').collect();
    groups.iter().map(|group| group.len()).eq([8, 4, 4, 4, 12]) && groups.iter().all(|group| group.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// `labels`, one a module, in the modules' order, neighbours that read the same counted once (`2 × 6000 MT/s`), an empty one as `empty`:
/// every module's, so one of several changed shows however the others read
fn counted(labels: impl Iterator<Item = String>, empty: &str) -> String {
    let mut runs: Vec<(usize, String)> = Vec::new();
    for label in labels {
        match runs.last_mut() {
            Some((count, last)) if *last == label => *count += 1,
            _ => runs.push((1, label)),
        }
    }
    let named = |label: &str| if label.is_empty() { empty.to_string() } else { label.to_string() };
    runs.iter()
        .map(|(count, label)| if *count == 1 { named(label) } else { format!("{count} × {}", named(label)) })
        .collect::<Vec<_>>()
        .join(", ")
}

/// The modules as `compare_identity` tells them apart without the memory fingerprint: each one's maker, part number and size, which
/// the fingerprint covers, `counted` (`2 × G Skill F5-6000J3038F16G 16.0 GB`), `none listed` where SMBIOS lists none
fn module_parts(modules: &[MemoryModule]) -> String {
    if modules.is_empty() {
        return "none listed".to_string();
    }
    let parts = modules.iter().map(|module| {
        let fields = [module.manufacturer.trim(), module.part_number.trim(), module.capacity_human.trim()];
        fields.iter().filter(|field| !field.is_empty()).copied().collect::<Vec<_>>().join(" ")
    });
    counted(parts, "unnamed")
}

/// What `module_speeds` gives where no module has a speed, as a result from before 5c4bdfa records none
const SPEEDS_NOT_RECORDED: &str = "not recorded";

/// The modules' speeds as `compare_identity` shows them: each one's `speed_label`, `counted` (`3 × 4800 MT/s, 5600 MT/s`), which the
/// fingerprint covers, and without it the only record of a module retimed; `SPEEDS_NOT_RECORDED` where none has one
fn module_speeds(modules: &[MemoryModule]) -> String {
    if modules.iter().all(|module| module.speed_label().is_empty()) {
        return SPEEDS_NOT_RECORDED.to_string();
    }
    counted(modules.iter().map(MemoryModule::speed_label), "unknown")
}

/// Compare the identity of two runs.
///
/// Hardware differences are reported as *invalidating*: if the CPU, RAM, or cache geometry changed then a throughput delta says nothing
/// about the code, which is exactly the mistake that motivated TODO #67.
pub fn compare_identity(baseline: &RunIdentity, current: &RunIdentity) -> Vec<RunDifference> {
    let mut diffs = Vec::new();

    // A run that left the fingerprints out (unless `--serials`, TODO 105) wrote a stand-in in their place, and `--sanitize` writes
    // another: two stand-ins match whatever the machines were, and a stand-in differs from every fingerprint. Where either run has one,
    // the machine and its memory are compared by their parts alone, which are then the comparison's lines rather than notes under it.
    let machine_ids = fingerprints(&baseline.machine_id, &current.machine_id);
    if machine_ids && baseline.machine_id != current.machine_id {
        diffs.push(RunDifference::new("Machine ID (CPU/cache/BIOS)", &baseline.machine_id, &current.machine_id, true));
    }
    if !machine_ids || baseline.machine_id != current.machine_id {
        // The hash is opaque, so name the fields that actually moved.
        let part = |name: &str| if machine_ids { format!("  {name}") } else { name.to_string() };
        let m = (&baseline.machine, &current.machine);
        if m.0.cpu_brand != m.1.cpu_brand {
            diffs.push(RunDifference::new(&part("CPU"), &m.0.cpu_brand, &m.1.cpu_brand, true));
        }
        if m.0.cpu_microcode != m.1.cpu_microcode {
            diffs.push(RunDifference::new(&part("Microcode"), &m.0.cpu_microcode, &m.1.cpu_microcode, true));
        }
        if m.0.bios_version != m.1.bios_version {
            diffs.push(RunDifference::new(&part("BIOS version"), &m.0.bios_version, &m.1.bios_version, true));
        }
        if m.0.system_product != m.1.system_product {
            diffs.push(RunDifference::new(&part("System product"), &m.0.system_product, &m.1.system_product, true));
        }
        if m.0.physical_cores != m.1.physical_cores {
            let cores = (m.0.physical_cores.to_string(), m.1.physical_cores.to_string());
            diffs.push(RunDifference::new(&part("Physical cores"), cores.0, cores.1, true));
        }
    }

    // Windows' build beside the hardware: an update can move a run's figures, but it isn't the machine, so it is noted, not invalidating
    // (TODO 123). Only between two runs that both recorded it.
    if let (Some(b), Some(c)) = (&baseline.windows, &current.windows)
        && b != c
    {
        diffs.push(RunDifference::new("Windows", b.label(), c.label(), false));
    }

    let memory_ids = fingerprints(&baseline.memory_id, &current.memory_id);
    if !memory_ids || baseline.memory_id != current.memory_id {
        // Deliberately separate from machine_id: RAM can change with the CPU untouched, and for a memory tester that is the more
        // consequential half.
        if memory_ids {
            diffs.push(RunDifference::new("Memory fingerprint", &baseline.memory_id, &current.memory_id, true));
        }
        let part = |name: &str| if memory_ids { format!("  {name}") } else { name.to_string() };
        let parts_before = diffs.len();
        if baseline.memory_reported_gib != current.memory_reported_gib {
            diffs.push(RunDifference::new(
                &part("Reported capacity"),
                format!("{:.1} GiB", baseline.memory_reported_gib),
                format!("{:.1} GiB", current.memory_reported_gib),
                true,
            ));
        }
        // The speeds the fingerprint covers, where they moved: an XMP/EXPO change. A result from before TMR read the configured
        // speed (5c4bdfa) records none, which is no speed that moved: a note, as a run without fingerprints, compared by its parts,
        // against such a file from the same machine (the 2026-11-03 baselines, v0.1.2's) would otherwise read as another machine's
        let (was, now) = (module_speeds(&baseline.memory_modules), module_speeds(&current.memory_modules));
        if was != now {
            let both = was != SPEEDS_NOT_RECORDED && now != SPEEDS_NOT_RECORDED;
            diffs.push(RunDifference::new(&part("Module speeds"), was, now, both));
        }
        // Without the fingerprint, the modules it covers besides: their makers, part numbers and sizes (not their serials, which a run
        // leaves out with it)
        let (was, now) = (module_parts(&baseline.memory_modules), module_parts(&current.memory_modules));
        if !memory_ids && was != now {
            diffs.push(RunDifference::new("Memory modules", was, now, true));
        }
        let moved = memory_ids || diffs[parts_before..].iter().any(|diff| diff.invalidates);
        if moved && (!baseline.memory_identity_is_physical || !current.memory_identity_is_physical) {
            diffs.push(RunDifference::new(
                &part("(virtualized)"),
                "SMBIOS memory detail is a firmware view, not DIMM identity",
                "instance retype is the likely cause",
                false,
            ));
        }
    }

    // Only between two runs that both kept it: a run that left it out has none (unless `--serials`), and `--sanitize` writes a stand-in
    if let (Some(b), Some(c)) = (&baseline.system_uuid, &current.system_uuid)
        && b != c
        && is_uuid(b)
        && is_uuid(c)
    {
        // Same hardware model, different machine or VM instance. Not invalidating by itself — two identical hosts are a fair comparison —
        // but it explains run-to-run noise.
        diffs.push(RunDifference::new("System UUID", b, c, false));
    }

    // The cache sizes, which size every cache-relative extent and chunk: the machine ID covers them, and without it they are compared
    // here alone, so each is compared whether the fingerprints were kept or not
    let caches = [
        ("L1d cache per core", baseline.l1d_cache_per_core, current.l1d_cache_per_core),
        ("L2 cache per core", baseline.l2_cache_per_core, current.l2_cache_per_core),
        ("L3 cache", baseline.l3_cache, current.l3_cache),
    ];
    for (cache, was, now) in caches {
        if was != now {
            diffs.push(RunDifference::new(cache, was.to_string(), now.to_string(), true));
        }
    }

    if baseline.simd_capabilities != current.simd_capabilities {
        // Auto-dispatch resolves width from this, so a change can silently swap the code path under a test whose name did not change.
        diffs.push(RunDifference::new("SIMD capabilities", &baseline.simd_capabilities, &current.simd_capabilities, true));
    }

    if differs_materially(baseline.tsc_frequency_ghz, current.tsc_frequency_ghz) {
        // Every latency number is scaled by this.
        diffs.push(RunDifference::new(
            "TSC frequency",
            format!("{:.4} GHz", baseline.tsc_frequency_ghz),
            format!("{:.4} GHz", current.tsc_frequency_ghz),
            true,
        ));
    }

    if baseline.cache_detection_method != current.cache_detection_method {
        diffs.push(RunDifference::new("Cache detection", &baseline.cache_detection_method, &current.cache_detection_method, false));
    }

    diffs
}

/// Compare the resolved configuration of two runs.
///
/// Working-set size and thread count dominate throughput, so a difference in either makes the per-test percentages meaningless regardless
/// of what the code did in between.
pub fn compare_config(b: &RunConfigSnapshot, c: &RunConfigSnapshot) -> Vec<RunDifference> {
    let mut diffs = Vec::new();

    if differs_materially(b.memory.allocated_gib, c.memory.allocated_gib) {
        diffs.push(RunDifference::new(
            "Total allocation",
            format!("{:.3} GiB", b.memory.allocated_gib),
            format!("{:.3} GiB", c.memory.allocated_gib),
            true,
        ));
    }

    if differs_materially(b.memory.per_thread_gib, c.memory.per_thread_gib) {
        // The one that actually bit us: same test, different per-thread working set, so cache residency differs and the throughput delta is
        // about size, not code.
        diffs.push(RunDifference::new(
            "Per-thread allocation",
            format!("{:.3} GiB", b.memory.per_thread_gib),
            format!("{:.3} GiB", c.memory.per_thread_gib),
            true,
        ));
    }

    if b.threads.thread_count != c.threads.thread_count {
        diffs.push(RunDifference::new("Thread count", b.threads.thread_count.to_string(), c.threads.thread_count.to_string(), true));
    }

    if b.threads.active_threads_per_core != c.threads.active_threads_per_core {
        // Halves or doubles every L1/L2-relative extent and chunk size.
        diffs.push(RunDifference::new(
            "Active threads per core (SMT)",
            b.threads.active_threads_per_core.to_string(),
            c.threads.active_threads_per_core.to_string(),
            true,
        ));
    }

    if b.threads.assignments != c.threads.assignments && b.threads.thread_count == c.threads.thread_count {
        let cpus = |s: &ThreadSnapshot| s.assignments.iter().map(|a| a.logical_cpu.to_string()).collect::<Vec<_>>().join(",");
        // Same count, different placement. On a multi-CCD part this alone moves throughput 13-25%, so it is worth flagging even though it
        // is not a config error.
        diffs.push(RunDifference::new("CPU placement", cpus(&b.threads), cpus(&c.threads), false));
    }

    if b.threads.numa_distribution != c.threads.numa_distribution {
        let nodes = |s: &ThreadSnapshot| {
            s.numa_distribution.iter().map(|n| format!("node{}×{}", n.numa_node, n.threads)).collect::<Vec<_>>().join(" ")
        };
        diffs.push(RunDifference::new("NUMA distribution", nodes(&b.threads), nodes(&c.threads), false));
    }

    if b.threads.pinned != c.threads.pinned {
        diffs.push(RunDifference::new(
            "Thread pinning",
            if b.threads.pinned { "pinned" } else { "unpinned" },
            if c.threads.pinned { "pinned" } else { "unpinned" },
            true,
        ));
    }

    if b.threads.thread_priority != c.threads.thread_priority {
        diffs.push(RunDifference::new("Thread priority", &b.threads.thread_priority, &c.threads.thread_priority, false));
    }

    if b.memory.page_mix.describe() != c.memory.page_mix.describe() {
        // Not a config difference — an environment one. The allocator takes what physical contiguity allows, so this varies with uptime
        // even for an identical command line.
        diffs.push(RunDifference::new("Page-size mix", b.memory.page_mix.describe(), c.memory.page_mix.describe(), false));
    }

    // Older results spelled the TM5 shortcut "2048MB" and whole GiB as "2.000GiB". Compare the size each spelling can reproduce.
    let same_memory_spec = |left: &str, right: &str| {
        use crate::memory::allocation_strategy::AllocationMode;
        matches!((AllocationMode::parse(left), AllocationMode::parse(right)), (Ok(a), Ok(b)) if a.describe_spec() == b.describe_spec())
    };
    if b.memory.spec != c.memory.spec && !same_memory_spec(&b.memory.spec, &c.memory.spec) {
        diffs.push(RunDifference::new("Memory spec", &b.memory.spec, &c.memory.spec, false));
    }

    if !b.memory.spec_is_deterministic || !c.memory.spec_is_deterministic {
        // Even when the sizes happened to match, say so: it was not guaranteed to, so a future re-run of the same command need not
        // reproduce either number.
        diffs.push(RunDifference::new(
            "Memory spec reproducibility",
            if b.memory.spec_is_deterministic { "deterministic" } else { "depends on free memory" },
            if c.memory.spec_is_deterministic { "deterministic" } else { "depends on free memory" },
            false,
        ));
    }

    // What chose the tests: another config, plan or filter is another set of tests (the comparison's plan changes, `compare_plans`), but
    // the tests both have compare like for like
    let named = |name: &Option<String>| name.clone().unwrap_or_else(|| "none".into());
    if b.config_name != c.config_name {
        diffs.push(RunDifference::new("Config", named(&b.config_name), named(&c.config_name), false));
    }
    if b.execution.plan != c.execution.plan {
        diffs.push(RunDifference::new("Plan", named(&b.execution.plan), named(&c.execution.plan), false));
    }
    if b.execution.test_filter != c.execution.test_filter {
        diffs.push(RunDifference::new("Test filter", named(&b.execution.test_filter), named(&c.execution.test_filter), false));
    }

    if b.execution.cycles_requested != c.execution.cycles_requested {
        let fmt = |v: Option<u32>| v.map(|n| n.to_string()).unwrap_or_else(|| "unlimited".into());
        diffs.push(RunDifference::new("Cycles requested", fmt(b.execution.cycles_requested), fmt(c.execution.cycles_requested), false));
    }

    if b.execution.channels != c.execution.channels {
        // Changes SimpleTest's stride, i.e. the access pattern itself.
        diffs.push(RunDifference::new("Memory channels", b.execution.channels.to_string(), c.execution.channels.to_string(), true));
    }

    if b.memory.backend != c.memory.backend {
        diffs.push(RunDifference::new("Memory backend", &b.memory.backend, &c.memory.backend, true));
    }

    // The patterns: a SimpleTest on another spec, width or rescan setting tests something else
    if b.execution.pattern_version != c.execution.pattern_version {
        let v = |n: u32| if n == 0 { "1 (before native patterns)".to_string() } else { n.to_string() };
        diffs.push(RunDifference::new("Pattern spec", v(b.execution.pattern_version), v(c.execution.pattern_version), true));
    }
    if b.execution.transfer_bits != c.execution.transfer_bits {
        let w = |bits: Option<u32>| bits.map_or("unknown".to_string(), |b| format!("{b} bits"));
        diffs.push(RunDifference::new("Transfer width", w(b.execution.transfer_bits), w(c.execution.transfer_bits), true));
    }
    if b.execution.rescan != c.execution.rescan {
        let r = |on: Option<bool>| on.map_or("-".to_string(), |on| if on { "on".to_string() } else { "off".to_string() });
        diffs.push(RunDifference::new("Rescan", r(b.execution.rescan), r(c.execution.rescan), false));
    }

    // Each test's own settings are the plans' to compare, test by test (`compare_plans`)
    diffs
}

/// What differs between two runs' plans (`compare_plans`): the steps only one of them has, and the settings that differ of the tests both
/// have. Steps are matched by test, not by position: by the test as its plan or config names it (`TestConfigSnapshot::test`, before an
/// `-Auto` name resolves to a width), its config id, and which of that test's runs in the cycle the step is. So a test one run left out,
/// or a newer build added to a plan, shifts no other test, an `-Auto` test matches at any width, and a test a cycle runs twice (`Test 1
/// ×2` in a TM5 import) matches run for run.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PlanChanges {
    /// The steps the two plans both have
    pub matched: usize,
    /// Each plan's steps the other has no match for, in its run's order
    pub only_in_baseline: Vec<UnmatchedStep>,
    pub only_in_current: Vec<UnmatchedStep>,
    /// The settings that differ of the tests both have, a test's once (its runs in a cycle share them), in the current run's order
    pub settings: Vec<SettingChange>,
}

impl PlanChanges {
    /// The two plans don't have the same tests at the same settings: the runs' totals cover different work
    pub fn differ(&self) -> bool {
        !(self.only_in_baseline.is_empty() && self.only_in_current.is_empty() && self.settings.is_empty())
    }
}

/// A step of one plan that the other has no match for (`PlanChanges`)
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UnmatchedStep {
    /// What the steps are matched by (`PlanChanges`): the test, its config id, and which of its runs in the cycle this is, from 1
    pub test: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    pub occurrence: usize,
    /// The step in its run, and its name there
    pub step: usize,
    pub label: String,
    /// Why the other run hasn't it, when that run left it out (`RunConfigSnapshot::tests_left_out`): what its CPU lacks
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub left_out: Option<String>,
}

/// A setting that differs of a test both plans have, named as the current run's step names the test (`PlanChanges`)
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SettingChange {
    pub step: usize,
    pub label: String,
    /// The setting, e.g. `SIMD width`, and its value in each run
    pub setting: String,
    pub baseline: String,
    pub current: String,
}

/// A step each plan has, as `compare_plans` matched them: what they were matched by (`UnmatchedStep`'s), and the step in each run
#[derive(Debug, Clone)]
pub(crate) struct MatchedStep {
    pub test: String,
    pub id: Option<String>,
    pub occurrence: usize,
    pub baseline_step: usize,
    pub step: usize,
    pub baseline_label: String,
    pub label: String,
    /// The test's settings differ between the runs (`PlanChanges::settings`), so its figures aren't like for like
    pub settings_differ: bool,
}

/// A step's key (`PlanChanges`), its step and its settings
type KeyedStep<'a> = ((&'a str, Option<&'a str>, usize), usize, &'a TestConfigSnapshot);

/// A plan's steps, each with the key it is matched by (`PlanChanges`): its test, its id, and which of that test's runs in the cycle it is
fn keyed(tests: &[TestConfigSnapshot]) -> Vec<KeyedStep<'_>> {
    let mut runs: HashMap<(&str, Option<&str>), usize> = HashMap::new();
    tests
        .iter()
        .enumerate()
        .map(|(at, test)| {
            let run = runs.entry((test.test.as_str(), test.id.as_deref())).or_default();
            *run += 1;
            ((test.test.as_str(), test.id.as_deref(), *run), at + 1, test)
        })
        .collect()
}

/// Matches the steps of two runs' plans by test (`PlanChanges`): what differs between them, and the steps both have, in the current run's
/// order.
pub(crate) fn compare_plans(b: &RunConfigSnapshot, c: &RunConfigSnapshot) -> (PlanChanges, Vec<MatchedStep>) {
    let (base, cur) = (keyed(&b.tests), keyed(&c.tests));
    let base_steps: HashMap<_, _> = base.iter().map(|&(key, step, test)| (key, (step, test))).collect();
    let cur_keys: HashSet<_> = cur.iter().map(|&(key, _, _)| key).collect();
    // A test is left out by its name (`runner::leave_out_what_the_cpu_lacks`): one named for a width, which is its name in the plan too
    let unmatched = |&((test, id, occurrence), step, snapshot): &KeyedStep, other: &RunConfigSnapshot| UnmatchedStep {
        test: test.to_string(),
        id: id.map(str::to_string),
        occurrence,
        step,
        label: snapshot.label.clone(),
        left_out: other.tests_left_out.iter().find(|t| t.name == test || t.name == snapshot.name).map(|t| t.reason.clone()),
    };
    let mut changes = PlanChanges {
        only_in_baseline: base.iter().filter(|(key, _, _)| !cur_keys.contains(key)).map(|s| unmatched(s, c)).collect(),
        only_in_current: cur.iter().filter(|(key, _, _)| !base_steps.contains_key(key)).map(|s| unmatched(s, b)).collect(),
        ..Default::default()
    };
    let mut matched = Vec::new();
    for &((test, id, occurrence), step, current) in &cur {
        let Some(&(baseline_step, baseline)) = base_steps.get(&(test, id, occurrence)) else { continue };
        let settings = setting_changes(baseline, current);
        // The steps of one id are one test of a config run again (an id is unique in its config), so they share its settings: the first
        // says what differs, and a run matched has every run before it matched too. Without an id each step is a test of its own (a plan's,
        // or a config's that runs once in file order, two of them perhaps on one function with other settings), so each says.
        if occurrence == 1 || id.is_none() {
            changes.settings.extend(settings.iter().map(|(setting, was, is)| SettingChange {
                step,
                label: current.label.clone(),
                setting: setting.to_string(),
                baseline: was.clone(),
                current: is.clone(),
            }));
        }
        matched.push(MatchedStep {
            test: test.to_string(),
            id: id.map(str::to_string),
            occurrence,
            baseline_step,
            step,
            baseline_label: baseline.label.clone(),
            label: current.label.clone(),
            settings_differ: !settings.is_empty(),
        });
    }
    changes.matched = matched.len();
    (changes, matched)
}

/// What differs in one test's settings between two runs: each setting's name and its value in each. An extent, chunk, parameter or flush
/// change explains a single test moving while its neighbours did not, otherwise easy to misread as a regression.
fn setting_changes(b: &TestConfigSnapshot, c: &TestConfigSnapshot) -> Vec<(&'static str, String, String)> {
    let mut changes = Vec::new();
    let mut note = |setting: &'static str, was: String, is: String| changes.push((setting, was, is));
    if b.extent_mode != c.extent_mode {
        note("extent", b.extent_mode.clone(), c.extent_mode.clone());
    }
    if b.chunk_mode != c.chunk_mode {
        note("chunk", b.chunk_mode.clone(), c.chunk_mode.clone());
    }
    // A TM5 stride is resolved against the run's channels and `mirror=` sets every mirror test's, so one test can differ here between runs
    // of one plan; results written before the record have none
    if let (Some(was), Some(is)) = (&b.parameter, &c.parameter)
        && was != is
    {
        note("parameter", was.clone(), is.clone());
    }
    if b.flush_before_verify != c.flush_before_verify {
        note("flush before verify", b.flush_before_verify.to_string(), c.flush_before_verify.to_string());
    }
    if b.verify_reps != c.verify_reps {
        note("verify reps", b.verify_reps.to_string(), c.verify_reps.to_string());
    }
    if b.pattern_mode != c.pattern_mode || b.program != c.program {
        let p = |t: &TestConfigSnapshot| match (&t.program, t.pattern_mode) {
            (Some(program), _) => program.join("+"),
            (None, Some(mode)) => format!("mode {mode}"),
            (None, None) => "-".to_string(),
        };
        note("pattern", p(b), p(c));
    }
    if b.test_reps != c.test_reps {
        note("test reps", b.test_reps.to_string(), c.test_reps.to_string());
    }
    if b.write_read_cycles != c.write_read_cycles {
        note("write/read cycles", b.write_read_cycles.to_string(), c.write_read_cycles.to_string());
    }
    // The code that ran: a test that takes the run's width under one name, an `-Auto` test or Mem-Sequence (TODO 99), at another width,
    // which its implementation follows (`Mem-StuckBit512` for `Mem-StuckBit256`); or another implementation at one width, as a build that
    // maps a name elsewhere gives. Results written before the width was recorded have none.
    if let (Some(was), Some(is)) = (b.simd_width_bits, c.simd_width_bits)
        && was != is
    {
        note("SIMD width", format!("{was} bits"), format!("{is} bits"));
    } else if b.function != c.function {
        note("implementation", b.function.clone(), c.function.clone());
    }
    // Who measured a latency step (TODO 119): its plan's settings, measurers, their CPUs and the block to the byte, compared as values and
    // only then written, the bytes too when the sizes alone read alike. No record is every thread, as in every run before the plans
    let differs = match (&b.measure, &c.measure) {
        (None, None) => false,
        (Some(x), Some(y)) => x.measuring() != y.measuring(),
        _ => true,
    };
    if differs {
        // The bytes when the two read alike without them: a block a few KiB apart
        let exact = matches!((&b.measure, &c.measure), (Some(x), Some(y)) if x.describe(false) == y.describe(false));
        let measured = |t: &TestConfigSnapshot| t.measure.as_ref().map_or_else(|| "every thread".to_string(), |r| r.describe(exact));
        note("measurers", measured(b), measured(c));
    }
    changes
}

/// Render identity + config differences as a block for the comparison report. Empty string when the two runs are equivalent, so callers can
/// append unconditionally.
pub fn render_differences(diffs: &[RunDifference]) -> String {
    if diffs.is_empty() {
        return String::new();
    }

    let invalidating = diffs.iter().filter(|d| d.invalidates).count();
    let mut out = String::new();

    if invalidating > 0 {
        out.push_str(
            "⛔ NOT A LIKE-FOR-LIKE COMPARISON — the runs differ in ways that change performance\n   \
             independently of any code change. Treat the percentages below as unattributable.\n\n",
        );
    } else {
        out.push_str("⚠️  Run differences worth knowing about (none invalidate the comparison):\n\n");
    }

    let width = diffs.iter().map(|d| d.field.len()).max().unwrap_or(0).min(34);
    for diff in diffs {
        out.push_str(&format!(
            "  {} {:<width$}  {}  ->  {}\n",
            if diff.invalidates { "⛔" } else { "⚠️ " },
            diff.field,
            diff.baseline,
            diff.current,
            width = width
        ));
    }
    out.push('\n');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A fingerprint for `name`, 16 hex digits as a run's are: each name its own (FNV-1a)
    fn fingerprint(name: &str) -> String {
        format!("{:016x}", name.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |hash, b| (hash ^ u64::from(b)).wrapping_mul(0x100_0000_01b3)))
    }

    fn identity(machine: &str, memory: &str) -> RunIdentity {
        RunIdentity {
            machine_id: fingerprint(machine),
            memory_id: fingerprint(memory),
            simd_capabilities: "AVX2".to_string(),
            tsc_frequency_ghz: 3.0,
            ..Default::default()
        }
    }

    #[test]
    fn identical_identities_produce_no_differences() {
        let a = identity("abc", "def");
        let b = identity("abc", "def");
        assert!(compare_identity(&a, &b).is_empty());
    }

    /// TODO 123: two runs on different Windows revisions are noted, not invalidated (an update isn't the machine), and a run that
    /// recorded none (a file from before) is compared as before
    #[test]
    fn a_windows_update_is_noted_not_invalidating() {
        let on = |revision| RunIdentity {
            windows: Some(crate::windows_version::WindowsVersion {
                name: "Windows 11 Pro".to_string(),
                display_version: "24H2".to_string(),
                build: 26100,
                revision,
                server: false,
            }),
            ..identity("abc", "def")
        };
        let diffs = compare_identity(&on(4349), &on(4652));
        assert_eq!(diffs.len(), 1, "{diffs:?}");
        assert!(!diffs[0].invalidates);
        assert_eq!(
            (diffs[0].baseline.as_str(), diffs[0].current.as_str()),
            ("Windows 11 Pro 24H2, build 26100.4349", "Windows 11 Pro 24H2, build 26100.4652")
        );
        assert!(compare_identity(&on(4349), &identity("abc", "def")).is_empty());
    }

    #[test]
    fn machine_and_memory_changes_invalidate_separately() {
        let base = identity("abc", "def");

        let cpu_swapped = identity("zzz", "def");
        let diffs = compare_identity(&base, &cpu_swapped);
        assert!(diffs.iter().any(|d| d.field.starts_with("Machine ID") && d.invalidates));
        assert!(!diffs.iter().any(|d| d.field.starts_with("Memory fingerprint")));

        let ram_swapped = identity("abc", "zzz");
        let diffs = compare_identity(&base, &ram_swapped);
        assert!(diffs.iter().any(|d| d.field.starts_with("Memory fingerprint") && d.invalidates));
        assert!(!diffs.iter().any(|d| d.field.starts_with("Machine ID")));
    }

    /// A run leaves its fingerprints and its UUID out unless `--serials` (the owner, 2026-11-23), so two runs without them are compared
    /// by the machine's and the memory's parts: the same parts are the same machine, and a CPU or DIMMs swapped invalidate it. A run
    /// without them against one with them (an earlier build's file), or an earlier build's stand-in, reads the same way, not as another
    /// machine; a UUID only one run kept is no note.
    #[test]
    fn runs_without_fingerprints_are_compared_by_their_parts() {
        let module = |part: &str| MemoryModule {
            manufacturer: "G Skill".to_string(),
            part_number: part.to_string(),
            capacity_human: "16.0 GB".to_string(),
            ..Default::default()
        };
        let without = |stand_in: &str, cpu: &str, part: &str| RunIdentity {
            machine_id: stand_in.to_string(),
            memory_id: stand_in.to_string(),
            machine: MachineIdentity { cpu_brand: cpu.to_string(), ..Default::default() },
            memory_modules: vec![module(part), module(part)],
            memory_identity_is_physical: true,
            ..identity("", "")
        };
        let left_out = crate::smbios::LEFT_OUT;
        let base = without(left_out, "AMD Ryzen 5 8600G", "F5-6000J3038F16G");
        assert!(compare_identity(&base, &base.clone()).is_empty());
        assert!(compare_identity(&base, &without("(left out: --no-serials)", "AMD Ryzen 5 8600G", "F5-6000J3038F16G")).is_empty());
        let kept = RunIdentity {
            machine_id: fingerprint("pc"),
            memory_id: fingerprint("kit"),
            system_uuid: Some("03000200-0400-0500-0006-000700080009".to_string()),
            ..base.clone()
        };
        assert!(compare_identity(&kept, &base).is_empty(), "the same parts, one run's fingerprints and UUID kept");
        let removed = RunIdentity { system_uuid: Some("<removed>".to_string()), ..base.clone() };
        assert!(compare_identity(&kept, &removed).is_empty(), "a stand-in for the UUID");

        let fields =
            |diffs: Vec<RunDifference>| diffs.into_iter().map(|d| (d.field, d.baseline, d.current, d.invalidates)).collect::<Vec<_>>();
        let cpu = compare_identity(&base, &without(left_out, "AMD Ryzen 7 9700X", "F5-6000J3038F16G"));
        assert_eq!(fields(cpu), [("CPU".to_string(), "AMD Ryzen 5 8600G".to_string(), "AMD Ryzen 7 9700X".to_string(), true)]);
        let dimms = compare_identity(&kept, &without(left_out, "AMD Ryzen 5 8600G", "F5-6400J3239G16G"));
        let (was, now) = ("2 × G Skill F5-6000J3038F16G 16.0 GB".to_string(), "2 × G Skill F5-6400J3239G16G 16.0 GB".to_string());
        assert_eq!(fields(dimms), [("Memory modules".to_string(), was, now, true)]);
        // A file from before 5c4bdfa records no speeds (its modules' `speed_mts` is read no more): against a run at the default, on the
        // same machine, a note, not another machine's
        let timed = |module: MemoryModule| MemoryModule { configured_mts: 3600, max_mts: 3600, ..module };
        let now = RunIdentity { memory_modules: base.memory_modules.iter().cloned().map(timed).collect(), ..base.clone() };
        let speeds = ("Module speeds".to_string(), "not recorded".to_string(), "2 × 3600 MT/s".to_string(), false);
        assert_eq!(fields(compare_identity(&kept, &now)), [speeds]);
        let virtualized = RunIdentity { memory_identity_is_physical: false, ..now.clone() };
        assert_eq!(compare_identity(&kept, &virtualized).len(), 1, "a note, no cause to give for it");
    }

    /// The fingerprint covers the configured speed (5c4bdfa), so an XMP/EXPO change moves it: the comparison says what moved, and of a
    /// result from before then, that it records no speed
    #[test]
    fn a_memory_speed_change_says_what_moved() {
        let with = |memory: &str, speeds: &[(u32, u32)]| RunIdentity {
            memory_modules: speeds
                .iter()
                .map(|&(configured_mts, max_mts)| MemoryModule { configured_mts, max_mts, ..Default::default() })
                .collect(),
            ..identity("abc", memory)
        };
        let moved = |baseline: &RunIdentity, current: &RunIdentity| {
            compare_identity(baseline, current)
                .into_iter()
                .filter(|d| d.field == "  Module speeds")
                .map(|d| (d.baseline, d.current, d.invalidates))
                .collect::<Vec<_>>()
        };
        let expo = with("def", &[(6000, 4800), (6000, 4800)]);
        let retuned = with("xyz", &[(6200, 4800), (6200, 4800)]);
        assert_eq!(moved(&expo, &retuned), [("2 × 6000 MT/s (SMBIOS max 4800)".into(), "2 × 6200 MT/s (SMBIOS max 4800)".into(), true)]);
        let before = with("old", &[(0, 0), (0, 0)]);
        assert_eq!(moved(&before, &expo), [("not recorded".into(), "2 × 6000 MT/s (SMBIOS max 4800)".into(), false)]);
        let swapped = with("xyz", &[(6000, 4800), (0, 4800)]);
        assert_eq!(moved(&expo, &swapped)[0].1, "6000 MT/s (SMBIOS max 4800), 4800 MT/s");
        assert!(moved(&expo, &with("xyz", &[(6000, 4800), (6000, 4800)])).is_empty(), "a fingerprint moved by something else");
    }

    /// Without the fingerprint, the speeds are the only record of a module retimed, so they are every module's, in order, neighbours
    /// that read the same counted: one of four moved shows however the other three run
    #[test]
    fn one_module_of_four_retimed_is_a_speed_that_moved() {
        let at = |speeds: [u32; 4]| RunIdentity {
            machine_id: crate::smbios::LEFT_OUT.to_string(),
            memory_id: crate::smbios::LEFT_OUT.to_string(),
            memory_modules: speeds.map(|configured_mts| MemoryModule { configured_mts, max_mts: 4800, ..Default::default() }).to_vec(),
            memory_identity_is_physical: true,
            ..identity("", "")
        };
        let moved = |baseline: [u32; 4], current: [u32; 4]| {
            let diffs = compare_identity(&at(baseline), &at(current));
            diffs.into_iter().map(|d| (d.field, d.baseline, d.current, d.invalidates)).collect::<Vec<_>>()
        };
        let speeds = |was: &str, now: &str| [("Module speeds".to_string(), was.to_string(), now.to_string(), true)];
        let (base, fast) = ("4800 MT/s", "5600 MT/s (SMBIOS max 4800)");
        assert_eq!(
            moved([4800, 4800, 5600, 5600], [4800, 5600, 5600, 5600]),
            speeds(&format!("2 × {base}, 2 × {fast}"), &format!("{base}, 3 × {fast}"))
        );
        assert_eq!(moved([4800; 4], [4800, 4800, 4800, 5600]), speeds(&format!("4 × {base}"), &format!("3 × {base}, {fast}")));
        assert_eq!(
            moved([4800, 5600, 4800, 5600], [5600, 4800, 5600, 4800]),
            speeds(&format!("{base}, {fast}, {base}, {fast}"), &format!("{fast}, {base}, {fast}, {base}"))
        );
        assert!(moved([4800, 4800, 5600, 5600], [4800, 4800, 5600, 5600]).is_empty());
    }

    /// The cache sizes size every cache-relative extent and chunk, and the machine ID covers them: a run without the fingerprints,
    /// compared by its parts, says which moved, as the L3's always did
    #[test]
    fn a_cache_size_that_moved_invalidates_without_fingerprints_too() {
        let caches = |l1d_kib: u64, l2_kib: u64, l3_mib: u64| RunIdentity {
            machine_id: crate::smbios::LEFT_OUT.to_string(),
            memory_id: crate::smbios::LEFT_OUT.to_string(),
            l1d_cache_per_core: ByteSize(l1d_kib << 10),
            l2_cache_per_core: ByteSize(l2_kib << 10),
            l3_cache: ByteSize(l3_mib << 20),
            ..identity("", "")
        };
        let moved = |current: RunIdentity| {
            let diffs = compare_identity(&caches(48, 512, 32), &current);
            diffs.into_iter().map(|d| (d.field, d.baseline, d.current, d.invalidates)).collect::<Vec<_>>()
        };
        let cache = |field: &str, was: &str, now: &str| [(field.to_string(), was.to_string(), now.to_string(), true)];
        assert!(moved(caches(48, 512, 32)).is_empty());
        assert_eq!(moved(caches(48, 2048, 32)), cache("L2 cache per core", "512 KiB", "2 MiB"));
        assert_eq!(moved(caches(32, 512, 32)), cache("L1d cache per core", "48 KiB", "32 KiB"));
        assert_eq!(moved(caches(48, 512, 96)), cache("L3 cache", "32 MiB", "96 MiB"));
    }

    #[test]
    fn size_tolerance_absorbs_rounding_but_not_real_change() {
        // The bug case: 7 GiB vs 3 GiB per thread must be flagged.
        assert!(differs_materially(7.0, 3.0));
        // Page/block rounding on the same spec must not be.
        assert!(!differs_materially(3.000, 3.002));
        assert!(!differs_materially(0.0, 0.0));
    }

    fn config_with(per_thread_gib: f64, threads: usize) -> RunConfigSnapshot {
        RunConfigSnapshot {
            memory: MemorySnapshot {
                allocated_gib: per_thread_gib * threads as f64,
                per_thread_gib,
                spec: "20%-from-available".to_string(),
                spec_is_deterministic: true,
                ..Default::default()
            },
            threads: ThreadSnapshot { thread_count: threads, active_threads_per_core: 1, ..Default::default() },
            ..Default::default()
        }
    }

    #[test]
    fn differing_working_set_invalidates_the_comparison() {
        // Exactly the 2026-07-31 vs 2026-09-08 case that produced confident nonsense.
        let baseline = config_with(7.0, 8);
        let current = config_with(3.0, 8);
        let diffs = compare_config(&baseline, &current);
        assert!(diffs.iter().any(|d| d.field == "Per-thread allocation" && d.invalidates));
        assert!(diffs.iter().any(|d| d.field == "Total allocation" && d.invalidates));
        assert!(render_differences(&diffs).contains("NOT A LIKE-FOR-LIKE"));
    }

    #[test]
    fn identical_configs_produce_no_differences() {
        let a = config_with(3.0, 8);
        let b = config_with(3.0, 8);
        assert!(compare_config(&a, &b).is_empty());
        assert!(render_differences(&[]).is_empty());
    }

    #[test]
    fn memory_spec_comparison_accepts_equivalent_historical_spellings() {
        let mut a = config_with(3.0, 8);
        let mut b = config_with(3.0, 8);
        b.memory.spec = "2GiB-from-available".into();
        for (old, differs) in
            [("2048MB", false), ("2.000GiB-from-available", false), ("2048MB-from-available", true), ("2GiB-target", true)]
        {
            a.memory.spec = old.into();
            assert_eq!(compare_config(&a, &b).iter().any(|d| d.field == "Memory spec"), differs, "{old}");
        }
    }

    #[test]
    fn non_deterministic_spec_is_flagged_even_when_sizes_match() {
        let mut a = config_with(3.0, 8);
        let mut b = config_with(3.0, 8);
        a.memory.spec_is_deterministic = false;
        b.memory.spec_is_deterministic = false;
        let diffs = compare_config(&a, &b);
        assert!(diffs.iter().any(|d| d.field == "Memory spec reproducibility"));
        // A warning, not a disqualification — the sizes did match this time.
        assert!(!diffs.iter().any(|d| d.invalidates));
    }

    #[test]
    fn page_mix_describes_every_kind_used() {
        let mut mix = PageSizeMix { huge_1gib_gib: 1.0, ..Default::default() };
        assert_eq!(mix.describe(), "1.00 GiB 1 GiB pages");

        mix.large_2mib_gib = 54.0;
        assert_eq!(mix.describe(), "1.00 GiB 1 GiB pages, 54.00 GiB 2 MiB pages");

        assert_eq!(PageSizeMix::default().describe(), "none");
    }

    /// TODO 99: the results file records the seal's kernel, as the plan names it, and where its width came from, in a sealed run; neither
    /// in an unsealed one, or in results written before they were recorded.
    #[test]
    fn the_run_records_its_seal_and_where_its_width_came_from() {
        use crate::seal::{SealKernel, SealPattern, SealWidth, SealWidthSource};
        let capture =
            |seal| ExecutionSnapshot::capture(&crate::runner::TestSuiteTiming::cycles_only(1), crate::ErrorMode::Log, None, None, 2, seal);
        for (pattern, width, source, recorded) in [
            (SealPattern::Tmr, SealWidth::W128, SealWidthSource::Calibrated, ("tmr-128", "calibrated")),
            (SealPattern::Tm5, SealWidth::W256, SealWidthSource::Rule, ("tm5-256", "rule")),
            (
                SealPattern::Tmr,
                SealWidth::W512,
                SealWidthSource::Setting("the config's seal_width"),
                ("tmr-512", "the config's seal_width"),
            ),
        ] {
            let execution = capture(Some((SealKernel::new(pattern, width), source)));
            assert_eq!((execution.seal.as_deref(), execution.seal_width_source.as_deref()), (Some(recorded.0), Some(recorded.1)));
        }
        let unsealed = capture(None);
        assert_eq!((unsealed.seal.as_deref(), unsealed.seal_width_source.as_deref()), (None, None));

        let mut json =
            serde_json::to_value(capture(Some((SealKernel::new(SealPattern::Tmr, SealWidth::W256), SealWidthSource::Rule)))).unwrap();
        for key in ["seal", "seal_width_source"] {
            json.as_object_mut().unwrap().remove(key);
        }
        let older: ExecutionSnapshot = serde_json::from_value(json).unwrap();
        assert_eq!((older.seal, older.seal_width_source), (None, None));
    }

    /// TODO 99: the results file records the run's width and where it came from, under auto too (the widest the CPU has), and each test
    /// that takes the run's width the width it ran at: an `-Auto` test its width, Mem-Sequence 256 for 128, a Bench pair naming none the
    /// run's. A test named for a width, or with none, records none.
    #[test]
    fn the_run_and_each_test_record_their_width() {
        use crate::simd::{TestWidth, Width};
        let cache_info = crate::tests::get_cache_info();
        let forced = [Width::W128, Width::W256, Width::W512].into_iter().filter(|w| w.check().is_ok()).map(|w| (w, Some(w)));
        for (width, given) in forced.chain([(Width::widest(), None)]) {
            let _width = TestWidth::set(given);
            let execution =
                ExecutionSnapshot::capture(&crate::runner::TestSuiteTiming::cycles_only(1), crate::ErrorMode::Log, None, None, 2, None);
            let source = if given.is_some() { "a test's width" } else { "auto" };
            assert_eq!((execution.simd_width_bits, execution.simd_width_source.as_deref()), (Some(width.bits()), Some(source)));
            let definitions = crate::runner::create_test_definitions(cache_info);
            let recorded = |name: &str| {
                let def = definitions.iter().find(|d| d.display_name == name).unwrap_or_else(|| panic!("no {name}"));
                TestConfigSnapshot::capture(def, false, cache_info, 1, 64 << 20).simd_width_bits
            };
            let sequence = width.max(Width::W256).bits();
            for (name, bits) in [
                (format!("Mem-StuckBit{}_A", width.name()), Some(width.bits())),
                ("Mem-Sequence".to_string(), Some(sequence)),
                ("Bench-Init-TMR-10".to_string(), Some(width.bits())),
                ("Bench-Verify-Random".to_string(), Some(width.bits())),
                ("Mem-StuckBit128".to_string(), None),
                ("Mem-MovingInv".to_string(), None),
            ] {
                assert_eq!(recorded(&name), bits, "{name} under {given:?}");
            }
        }
    }

    /// One plan of `tests` (`TestConfigSnapshot`s), on the machine `config_with` gives
    fn plan_of(tests: impl IntoIterator<Item = TestConfigSnapshot>) -> RunConfigSnapshot {
        RunConfigSnapshot { tests: tests.into_iter().collect(), ..config_with(3.0, 8) }
    }

    /// The step `test`, named for its width or with none: its name and label are the test's
    fn step(test: &str) -> TestConfigSnapshot {
        TestConfigSnapshot { test: test.to_string(), name: test.to_string(), label: test.to_string(), ..Default::default() }
    }

    /// TODO 99: a test that ran at another width under the same name (Mem-Sequence, a Bench pair) isn't like for like: a setting of it that
    /// differs (TODO 72: the plans', no longer the run's); one from results written before the width was recorded isn't flagged.
    #[test]
    fn a_test_at_another_width_is_a_setting_that_differs() {
        let with_test = |width: Option<u32>| plan_of([TestConfigSnapshot { simd_width_bits: width, ..step("Mem-Sequence") }]);
        let (changes, matched) = compare_plans(&with_test(Some(512)), &with_test(Some(256)));
        let settings: Vec<_> =
            changes.settings.iter().map(|s| (s.label.as_str(), s.setting.as_str(), s.baseline.as_str(), s.current.as_str())).collect();
        assert_eq!(settings, [("Mem-Sequence", "SIMD width", "512 bits", "256 bits")]);
        assert!(matched[0].settings_differ && changes.differ());
        assert!(compare_config(&with_test(Some(512)), &with_test(Some(256))).is_empty(), "the plans' to compare, not the run's");
        assert!(!compare_plans(&with_test(Some(256)), &with_test(Some(256))).0.differ());
        assert!(!compare_plans(&with_test(None), &with_test(Some(512))).0.differ());
    }

    /// TODO 72: each step records its test as its plan or config names it, before an `-Auto` name resolves to a width, with its config
    /// id and its label (a TM5 import's names its `.cfg` test number); a plan's test has no id.
    #[test]
    fn each_step_records_its_test_as_its_plan_names_it() {
        let cache_info = crate::tests::get_cache_info();
        let definitions = crate::runner::create_test_definitions(cache_info);
        let def = |name: &str| definitions.iter().find(|d| d.original_name == Some(name) || d.display_name == name).unwrap().clone();
        let mut auto = def("Mem-StuckBitAuto");
        let recorded = TestConfigSnapshot::capture(&auto, false, cache_info, 1, 64 << 20);
        let resolved = auto.display_name.clone();
        assert_eq!((recorded.test.as_str(), recorded.name.as_str(), recorded.label.as_str()), ("Mem-StuckBitAuto", &*resolved, &*resolved));
        assert_eq!(recorded.id, None);
        auto.id = Some("12".to_string());
        let imported = TestConfigSnapshot::capture(&auto, true, cache_info, 1, 64 << 20);
        assert_eq!((imported.id.as_deref(), imported.label), (Some("12"), format!("{resolved} (Test 12)")));
        let named = TestConfigSnapshot::capture(&def("Mem-StuckBit128"), false, cache_info, 1, 64 << 20);
        assert_eq!((named.test.as_str(), named.name.as_str()), ("Mem-StuckBit128", "Mem-StuckBit128"));
        assert!(!serde_json::to_string(&named).unwrap().contains("\"id\""), "no id, no key");
    }

    #[test]
    fn saved_pattern_conversion_preserves_source_and_accepts_older_results() {
        use crate::config::Tm5PatternSource;
        use crate::reporting::tm5_patterns::Disposition;

        let cache_info = crate::tests::get_cache_info();
        let mut def =
            crate::runner::create_test_definitions(cache_info).into_iter().find(|d| d.actual_name.starts_with("Mem-SimpleV2")).unwrap();
        def.tm5_pattern = Some(Tm5PatternSource { mode: 2, param0: 0x77777777, param1: 0x33333333, written: None, legacy_inputs: false });
        def.config.pattern_mode = None;
        def.config.program = crate::pattern::Program::from_tm5_mode(2);
        let captured = TestConfigSnapshot::capture(&def, true, cache_info, 1, 64 << 20);
        let mut json = serde_json::to_value(&captured).unwrap();
        let loaded: TestConfigSnapshot = serde_json::from_value(json.clone()).unwrap();
        assert_eq!(loaded.tm5_pattern, captured.tm5_pattern);
        assert_eq!(loaded.program, Some(vec!["lines".into(), "switch".into(), "random".into(), "switch".into()]));
        let conversion = loaded.tm5_pattern.unwrap();
        assert_eq!(conversion.source, def.tm5_pattern.unwrap());
        assert_eq!(conversion.disposition, Disposition::ReplacedByNativeProgram);
        assert!(conversion.effective_numbered.is_none());
        json.as_object_mut().unwrap().remove("tm5_pattern");
        assert!(serde_json::from_value::<TestConfigSnapshot>(json).unwrap().tm5_pattern.is_none());
    }

    /// TODO 72: another config, plan or test filter is a run difference, which warns: the tests both runs have still compare like for
    /// like, and the plans' changes say which differ.
    #[test]
    fn another_config_or_plan_is_a_difference_that_warns() {
        let (mut a, mut b) = (config_with(3.0, 8), config_with(3.0, 8));
        (a.config_name, b.config_name) = (Some("anta777".into()), Some("1usmus_v3".into()));
        (a.execution.plan, b.execution.test_filter) = (Some("stability".into()), Some("Mem-StuckBit*".into()));
        let diffs: Vec<_> = compare_config(&a, &b).into_iter().map(|d| (d.field, d.baseline, d.current, d.invalidates)).collect::<Vec<_>>();
        let row = |field: &str, was: &str, is: &str| (field.to_string(), was.to_string(), is.to_string(), false);
        assert_eq!(diffs, [
            row("Config", "anta777", "1usmus_v3"),
            row("Plan", "stability", "none"),
            row("Test filter", "none", "Mem-StuckBit*")
        ]);
    }

    /// TODO 119: a planned latency step is recorded as its measurer runs it, the one over the smallest block: its extent, its chunk, their
    /// count and the extent's description all from its plan's block, none from the step's own extent; a step without a plan as before
    #[test]
    fn a_planned_step_records_its_measurers_layout_whole() {
        use crate::measure::{Plan, Record, Role};
        const MIB: usize = 1 << 20;
        let cache_info = crate::tests::get_cache_info();
        let definitions = crate::runner::create_test_definitions(cache_info);
        let mut clean = definitions.iter().find(|d| d.display_name == "Lat-DRAM-Read-Clean").expect("registered").clone();
        let own = TestConfigSnapshot::capture(&clean, false, cache_info, 3, 64 * MIB);
        assert_eq!(own.measure, None);
        let record = Record {
            threads: "clean".to_string(),
            cores: "ranked".to_string(),
            measurers: 2,
            per_l3: 1,
            per_core: 1,
            placement: Vec::new(),
            block_bytes: Some(4 * MIB as u64),
            l2_bytes: None,
            l3_share_estimated: None,
            target: None,
            target_unmet: false,
        };
        let roles = vec![Role::SitsOut, Role::Measures { extent: Some(8 * MIB) }, Role::Measures { extent: Some(4 * MIB) }];
        clean.config.measure = Some(std::sync::Arc::new(Plan { roles, allocated: vec![64 << 20; 3], record }));
        let planned = TestConfigSnapshot::capture(&clean, false, cache_info, 3, 64 * MIB);
        assert_eq!(
            (planned.extent_bytes, planned.chunk_bytes, planned.chunks, planned.overlap_bytes),
            (4 * MIB as u64, 4 * MIB as u64, 1, 0)
        );
        assert_eq!(planned.extent_mode, "4.00 MiB");
        assert_eq!(planned.measure.map(|m| m.block_bytes), Some(Some(4 * MIB as u64)));

        // The review of 2026-11-20: the measurer has 2 GiB and its block 1 GiB, a thread sitting out 256 MiB, the run's least
        let record = Record { block_bytes: Some(1 << 30), ..clean.config.measure.as_ref().unwrap().record.clone() };
        let roles = vec![Role::SitsOut, Role::Measures { extent: Some(1 << 30) }];
        clean.config.measure = Some(std::sync::Arc::new(Plan { roles, allocated: vec![256 * MIB, 2 << 30], record }));
        let big = TestConfigSnapshot::capture(&clean, false, cache_info, 2, 256 * MIB);
        assert_eq!((big.extent_bytes, big.chunk_bytes, big.chunks), (1 << 30, 1 << 30, 1), "the measurer's layout, not the idle thread's");
        // A config may set its own chunk. The startup table and the saved layout must resolve it over the same 1 GiB extent.
        clean.config.chunk_mode = crate::tests::ChunkMode::Absolute { size_bytes: 64 * MIB };
        let saved = TestConfigSnapshot::capture(&clean, false, cache_info, 2, 256 * MIB);
        let sequence = crate::reporting::converters::PlanSequence { order: None, seal: None, seal_off_reason: "", tm5: false, width: None };
        let table = crate::reporting::converters::create_test_configuration_report_v2(
            &[clean],
            &Default::default(),
            cache_info,
            &[256 * MIB, 2 << 30],
            None,
            &sequence,
        );
        assert_eq!((saved.chunk_bytes, saved.chunks), (64 * MIB as u64, 16));
        assert_eq!(table.tests[0].chunk_mode, "64.00 MiB x16");
    }

    /// TODO 72: each test records its parameter as its step's Config line shows it (`format_parameter_context`): a TM5 stride as the
    /// run's channels resolve it, so one plan on two channels and on four records two strides; a mirror; a native test's own; `-` for a
    /// test with none. Results written before it read back with none.
    #[test]
    fn each_test_records_its_parameter_as_the_config_line_shows_it() {
        let cache_info = crate::tests::get_cache_info();
        let definitions = crate::runner::create_test_definitions(cache_info);
        let def = |name: &str| definitions.iter().find(|d| d.display_name == name).unwrap_or_else(|| panic!("no {name}")).clone();
        let capture = |def: &crate::runner::TestDefinition| TestConfigSnapshot::capture(def, false, cache_info, 1, 64 << 20);
        let strided = |channels| {
            let mut sequence = def("Mem-Sequence");
            sequence.config.parameter_context = Some(crate::config::interpret_tm5_parameter_with_channels("Mem-Sequence", 2, channels));
            capture(&sequence).parameter
        };
        assert_eq!(strided(2).as_deref(), Some("Stride(3cl/192B)"));
        assert_eq!(strided(4).as_deref(), Some("Stride(7cl/448B)"));
        for (name, shown) in [("Mem-MirrorV2-256", "subblocks:2"), ("Mem-Stride", "Subdiv(4)"), ("Mem-StuckBit128", "-")] {
            assert_eq!(capture(&def(name)).parameter.as_deref(), Some(shown), "{name}");
        }

        let mut json = serde_json::to_value(capture(&def("Mem-Stride"))).unwrap();
        assert_eq!(json["parameter"], "Subdiv(4)");
        json.as_object_mut().unwrap().remove("parameter");
        let older: TestConfigSnapshot = serde_json::from_value(json).unwrap();
        assert_eq!(older.parameter, None);
        assert_eq!(older.access, None);

        let mut explicit = def("Mem-Sequence");
        let access = crate::config::AccessGeometry::new(513, 1).unwrap();
        explicit.config.parameter_context = Some(crate::config::TestParameterContext { access: Some(access), ..Default::default() });
        let snapshot = capture(&explicit);
        assert_eq!(snapshot.parameter.as_deref(), Some("Access(64B/visit,32832B/start)"));
        let roundtrip: TestConfigSnapshot = serde_json::from_str(&serde_json::to_string(&snapshot).unwrap()).unwrap();
        assert_eq!(roundtrip.access, Some(access));
    }

    /// TODO 72: a test whose parameter differs, as a stride on other channels does, isn't like for like: a setting of it that differs, by
    /// the current run's name for its step; one from results written before the parameter was recorded isn't flagged.
    #[test]
    fn a_test_with_another_parameter_is_a_setting_that_differs() {
        let with_test = |parameter: Option<&str>| {
            let simple = TestConfigSnapshot { parameter: parameter.map(str::to_string), ..step("Mem-SimpleV2-256") };
            plan_of([step("Mem-StuckBit256"), simple])
        };
        let (changes, matched) = compare_plans(&with_test(Some("Stride(3cl/192B)")), &with_test(Some("Stride(7cl/448B)")));
        let settings: Vec<_> = changes
            .settings
            .iter()
            .map(|s| (s.step, s.label.as_str(), s.setting.as_str(), s.baseline.as_str(), s.current.as_str()))
            .collect();
        assert_eq!(settings, [(2, "Mem-SimpleV2-256", "parameter", "Stride(3cl/192B)", "Stride(7cl/448B)")]);
        assert_eq!(matched.iter().map(|m| m.settings_differ).collect::<Vec<_>>(), [false, true]);
        assert!(!compare_plans(&with_test(Some("-")), &with_test(Some("-"))).0.differ());
        assert!(!compare_plans(&with_test(None), &with_test(Some("Stride(3cl/192B)"))).0.differ());
    }

    /// TODO 119: a latency step measured by other threads, or over another block, isn't like for like; a step without a plan is every
    /// thread's, so one with a plan differs from it, and two alike don't
    #[test]
    fn a_step_measured_by_other_threads_is_a_setting_that_differs() {
        use crate::measure::{Measurer, Record};
        // Measurers on `cpus`, threads 0 up, each over `block`
        let on = |cpus: &[usize], cores: &str, block: u64| Record {
            threads: "clean".to_string(),
            cores: cores.to_string(),
            measurers: cpus.len(),
            per_l3: cpus.len(),
            per_core: 1,
            placement: cpus
                .iter()
                .enumerate()
                .map(|(thread, &cpu)| Measurer { thread, cpu: Some(cpu), block_bytes: Some(block) })
                .collect(),
            block_bytes: Some(block),
            l2_bytes: None,
            l3_share_estimated: None,
            target: None,
            target_unmet: false,
        };
        let one = |cores: &str| on(&[0], cores, 1 << 30);
        let with = |measure: Option<Record>| plan_of([step("Lat-L1-Read"), TestConfigSnapshot { measure, ..step("Lat-DRAM-Read-Clean") }]);
        let differs = |a: Option<Record>, b: Option<Record>| {
            let (changes, matched) = compare_plans(&with(a), &with(b));
            let settings: Vec<_> =
                changes.settings.iter().map(|s| (s.step, s.setting.clone(), s.baseline.clone(), s.current.clone())).collect();
            (settings, matched.iter().map(|m| m.settings_differ).collect::<Vec<_>>())
        };
        let (settings, flagged) = differs(Some(one("ranked")), Some(on(&[0, 2], "ranked", 1 << 30)));
        assert_eq!(flagged, [false, true]);
        assert_eq!(settings, [(
            2,
            "measurers".to_string(),
            "1 thread (latency-threads=clean) on CPU 0, 1 an L3, over 1.00 GiB".to_string(),
            "2 threads (latency-threads=clean) on CPUs 0, 2, 2 an L3, over 1.00 GiB".to_string()
        )]);
        assert_eq!(
            differs(None, Some(one("efficiency"))).0[0].3,
            "1 thread (latency-threads=clean latency-cores=efficiency) on CPU 0, 1 an L3, over 1.00 GiB"
        );
        assert_eq!(differs(None, Some(one("ranked"))).0[0].2, "every thread");
        assert!(differs(Some(one("ranked")), Some(one("ranked"))).0.is_empty());
        assert!(differs(None, None).0.is_empty());
        // The review of 2026-11-20: the sole measurer moved to another CPU, and a 7 GiB block 4 KiB smaller, which reads 7.00 GiB as well
        let moved = differs(Some(one("ranked")), Some(on(&[2], "ranked", 1 << 30)));
        assert_eq!(moved.0[0].3, "1 thread (latency-threads=clean) on CPU 2, 1 an L3, over 1.00 GiB");
        let smaller = differs(Some(on(&[0], "ranked", 7 << 30)), Some(on(&[0], "ranked", (7 << 30) - 4096)));
        assert_eq!(
            (smaller.0[0].2.as_str(), smaller.0[0].3.as_str()),
            (
                "1 thread (latency-threads=clean) on CPU 0, 1 an L3, over 7.00 GiB (7516192768 B)",
                "1 thread (latency-threads=clean) on CPU 0, 1 an L3, over 7.00 GiB (7516188672 B)"
            )
        );
        // Astra's recheck of c1bfae6: two measurers, the first's block the same and the smallest, the second's 1 GiB, then 1.5 GiB
        let mixed = |second: u64| {
            let mut r = on(&[0, 2], "ranked", 512 << 20);
            r.placement[1].block_bytes = Some(second);
            r
        };
        let grown = differs(Some(mixed(1 << 30)), Some(mixed(3 << 29)));
        assert_eq!(grown.1, [false, true], "the second measurer's block grew, though the smallest didn't");
        assert_eq!(grown.0[0].3, "2 threads (latency-threads=clean) on CPU 0 over 512.00 MiB, CPU 2 over 1.50 GiB, 2 an L3");
    }

    /// TODO 72: a config's two tests on one function without ids, each run once in file order, are two tests with their own settings: the
    /// second's setting that differs is listed by its own step, not hidden behind the first's (an id's steps share one test's settings).
    #[test]
    fn two_tests_on_one_function_without_ids_each_say_what_differs() {
        let with_tests = |second: &str| {
            let simple = |parameter: &str| TestConfigSnapshot { parameter: Some(parameter.to_string()), ..step("Mem-SimpleV2-256") };
            plan_of([simple("Stride(3cl/192B)"), simple(second)])
        };
        let (changes, matched) = compare_plans(&with_tests("Stride(5cl/320B)"), &with_tests("Stride(7cl/448B)"));
        let settings: Vec<_> = changes.settings.iter().map(|s| (s.step, s.setting.as_str(), s.current.as_str())).collect();
        assert_eq!(settings, [(2, "parameter", "Stride(7cl/448B)")]);
        assert_eq!(matched.iter().map(|m| (m.occurrence, m.settings_differ)).collect::<Vec<_>>(), [(1, false), (2, true)]);
        assert!(changes.differ());
    }

    #[test]
    fn mixed_pages_are_not_reported_as_invalidating() {
        // Page mix varies with host fragmentation, not with the command line, so it must warn rather than disqualify — otherwise every
        // long-uptime run "invalidates" the last one.
        let mut a = config_with(3.0, 8);
        let mut b = config_with(3.0, 8);
        a.memory.page_mix.huge_1gib_gib = 8.0;
        b.memory.page_mix.large_2mib_gib = 8.0;
        let diffs = compare_config(&a, &b);
        assert!(diffs.iter().any(|d| d.field == "Page-size mix"));
        assert!(!diffs.iter().any(|d| d.invalidates));
    }
}
