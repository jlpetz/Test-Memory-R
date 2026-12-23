use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::constants::{BYTES_PER_GIB_F64, MB_F64};
use crate::failing_bits::FailingBits;
use crate::progress::TestSummary;

/// The identity and final verdict needed to pair a recording without retaining the result's per-cycle and per-thread data.
pub struct ResultFileIdentity {
    pub run_id: String,
    pub filename: Option<String>,
    pub calibration_id: Option<String>,
    pub status: Option<crate::frontend::RunStatus>,
}

pub(crate) fn saved_status(in_progress: bool, outcome: Option<&str>, status: Option<&str>) -> Option<crate::frontend::RunStatus> {
    if !in_progress && outcome.and_then(crate::progress::RunOutcome::from_key).is_some() {
        status.and_then(crate::frontend::RunStatus::from_key)
    } else {
        None
    }
}

pub fn result_file_identity(path: &Path, cancelled: &dyn Fn() -> bool) -> Result<ResultFileIdentity, String> {
    struct Source<'a>(fs::File, &'a dyn Fn() -> bool);
    impl std::io::Read for Source<'_> {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            if (self.1)() {
                return Err(std::io::Error::other("Reading the result was cancelled."));
            }
            self.0.read(buf)
        }
    }
    #[derive(Deserialize)]
    struct Header {
        metadata: Identity,
        #[serde(default)]
        run_config: Config,
        #[serde(default)]
        overall_stats: Verdict,
    }
    #[derive(Default, Deserialize)]
    struct Config {
        calibration: Option<Calibration>,
    }
    #[derive(Deserialize)]
    struct Calibration {
        calibration_id: Option<String>,
    }
    #[derive(Deserialize)]
    struct Identity {
        run_id: Option<String>,
        filename: Option<String>,
    }
    #[derive(Default, Deserialize)]
    struct Verdict {
        #[serde(default)]
        in_progress: bool,
        outcome: Option<String>,
        status: Option<String>,
    }
    let file = fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let header: Header =
        serde_json::from_reader(std::io::BufReader::new(Source(file, cancelled))).map_err(|e| format!("{}: {e}", path.display()))?;
    let run_id =
        header.metadata.run_id.filter(|s| !s.trim().is_empty()).ok_or_else(|| format!("{} has no saved run ID", path.display()))?;
    let stats = header.overall_stats;
    Ok(ResultFileIdentity {
        run_id,
        filename: header.metadata.filename,
        calibration_id: header.run_config.calibration.and_then(|c| c.calibration_id),
        status: saved_status(stats.in_progress, stats.outcome.as_deref(), stats.status.as_deref()),
    })
}

/// Check a proposed log/result pair without retaining the run's per-cycle and per-thread data.
pub fn has_run_id(path: &Path, id: &str) -> bool {
    !id.is_empty() && result_file_identity(path, &|| false).is_ok_and(|header| header.run_id == id)
}

/// For `skip_serializing_if`: a count that is zero is left out, and reads back as zero.
fn is_zero(n: &u64) -> bool {
    *n == 0
}

/// For `skip_serializing_if`: a flag that is off is left out, and reads back as off.
fn is_false(b: &bool) -> bool {
    !*b
}

/// A run's results file. Its figures are saved as the run has them, none rounded (the owner, TODO 72): the file is for tools, and a replay
/// of what the console showed needs the raw values, which a reader rounds as it shows them. Rounded, a speed of 43122.8 MiB/s read back as
/// 43123, and a test run twice a cycle at 100.6 and 101.6 MiB/s averaged 101.5 from the file, not the 101.1 the console showed.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TestRunResult {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub manifest: Option<crate::manifest::Manifest>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allocations: Vec<crate::manifest::AllocationRecord>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub manifest_setup_failure: Option<String>,
    pub metadata: TestRunMetadata,
    /// Which machine produced this result (TODO #67). Filled in by `new()` rather than a setter — the field this replaced was an
    /// all-placeholder `SystemInfoSnapshot` whose setter nothing ever called, so every result claimed `CPU: Unknown, 0.00 GiB`.
    pub identity: crate::run_context::RunIdentity,
    /// What was actually allocated and executed (TODO #67). Required, and taken by `new()`, so a saved result can never be missing the
    /// context needed to interpret its own numbers.
    pub run_config: crate::run_context::RunConfigSnapshot,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub zen_timings: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub sensors: crate::hardware::Sensors,
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub feed_reliability: std::collections::BTreeMap<String, crate::hardware::FeedReliability>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub failed_checks: Vec<crate::timeline::FailureSummary>,
    pub cycles: Vec<CycleResult>,
    pub overall_stats: OverallStats,
}

/// What a run records (`record=`, TODO 105): its results file and its log file, the console and the window showing the run either way
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Record {
    /// Every step's per-thread rows, the file indented: for the runs a person reads, shorter ones
    #[default]
    Full,
    /// Per-thread rows only for the threads that found errors, the file unindented (a 672 KB stability run's 295 KB): for long runs and
    /// many threads, whose rows grow the file, and the memory the run holds for it, with every step of every cycle
    Compact,
    /// No results file and no log file
    Off,
}

impl Record {
    /// `record=`'s value: `full`, `compact` or `off`
    pub fn parse(value: &str) -> std::result::Result<Self, String> {
        match value.trim().to_lowercase().as_str() {
            "full" => Ok(Self::Full),
            "compact" => Ok(Self::Compact),
            "off" => Ok(Self::Off),
            _ => Err(format!("Invalid record '{value}'. Valid: full, compact, off")),
        }
    }

    fn is_full(&self) -> bool {
        *self == Self::Full
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TestRunMetadata {
    pub tmr_version: String,
    /// The rest of the build that wrote it (TODO 72); absent from results written before it
    #[serde(default)]
    pub build: Option<BuildRecord>,
    /// Unix timestamp — zone-free, the machine-readable anchor.
    pub start_time: u64,
    /// Start time in UTC. Kept because result files get collected from several machines and consolidated centrally, where local stamps from
    /// different boxes cannot be ordered.
    pub start_time_utc: String,
    /// The same instant in the running machine's local zone, **with its offset** (e.g. `2026-09-08 14:18:23 +10:00`). This is the one a
    /// human matches against `logs/` and against their own memory of when they ran it; the offset is recorded so it stays unambiguous once
    /// the file leaves this machine, and across DST.
    pub start_time_local: String,
    /// Generated filename. Shares its stem with this run's log file — see [`crate::run_context::run_file_stem`].
    pub filename: String,
    /// The run's ID (`run_context::run_id`), which its log file's header has too: after the shared stem, what pairs the two (see
    /// [`crate::run_context::run_file_stem`]). Absent from results written before it.
    #[serde(default)]
    pub run_id: Option<String>,
    pub config_name: Option<String>, // If loaded from config
    /// What the run recorded (`record=`): absent for `full`, the default, and in results written before it; `compact` says the steps'
    /// per-thread rows are only the erring threads'
    #[serde(default, skip_serializing_if = "Record::is_full")]
    pub record: Record,
}

/// The build that wrote a results file (`build_info::BUILD`, TODO 72). Its version is `tmr_version`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct BuildRecord {
    pub commit: String,
    pub dirty: bool,
    pub rustc: String,
    pub profile: String,
}

impl From<crate::build_info::BuildInfo> for BuildRecord {
    fn from(build: crate::build_info::BuildInfo) -> Self {
        Self { commit: build.commit.to_string(), dirty: build.dirty, rustc: build.rustc.to_string(), profile: build.profile.to_string() }
    }
}

impl BuildRecord {
    /// All but the version, as the log file's header gives it (`BuildInfo::describe`) and `--show-results` a file's build:
    /// `commit 25ff780… (dirty), rustc 1.101.0-nightly (1a2c4797e 2026-10-21), release`
    pub(crate) fn describe(&self) -> String {
        format!("commit {}{}, {}, {}", self.commit, if self.dirty { " (dirty)" } else { "" }, self.rustc, self.profile)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CycleResult {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub visit: Option<crate::manifest::Visit>,
    pub cycle_number: u32,
    pub duration_secs: u32,
    /// The cycle stopped early, on Ctrl+C or errors=halt, before its final seal check (TODO 72): a step was cut short or didn't run, or
    /// only the check was left. Absent for a cycle that ran to its end, and in results written before it.
    #[serde(default, skip_serializing_if = "is_false")]
    pub partial: bool,
    /// One per step, in cycle order (TODO 74)
    pub tests: Vec<TestResult>,
    /// The seal's stages, in a sealed run (TODO 74)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seal: Option<CycleSeal>,
    pub cycle_stats: CycleStats,
}

/// A cycle's run-wide seal stages (TODO 74): sealing all memory at its start, checking it all at its end. Their time is the cycle's, not
/// any step's.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CycleSeal {
    pub seal_ms: u128,
    pub seal_bytes: u64,
    /// Checking and resealing between steps, around those that never take the seal
    pub between_steps_ms: u128,
    pub final_check_ms: u128,
    pub final_check_bytes: u64,
    /// TM5 numbers them 0
    pub final_check_errors: u64,
    /// The bits that failed the final check (TODO 97)
    #[serde(default, skip_serializing_if = "FailingBits::is_empty")]
    pub final_check_failing_bits: FailingBits,
}

/// One step of a cycle.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TestResult {
    /// The step's 1-based position in the cycle (TODO 74)
    pub step: usize,
    /// The test's config id (a TM5 import's test number)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// Which of the plan's tests the step ran: steps of one test share it
    pub test_index: usize,
    pub name: String,
    /// The step's name in reports, e.g. `Mem-SimpleV2-512_A (Test 12)`
    pub label: String,
    pub duration_ms: u128,
    /// The test's own time, its slowest thread's: the step's without the setup a test leaves out of its clock (TODO 90), which its speed
    /// divides by; the console's `Test:` time (TODO 72). 0 in results written before it.
    #[serde(default)]
    pub timed_ms: f64,
    pub bytes_processed: u64,
    /// The operations its threads counted, the console's `ops` (TODO 72); 0 in results written before it
    #[serde(default)]
    pub operations: u64,
    /// Passes over its extent, the fewest and the most any of the step's threads completed
    #[serde(default)]
    pub cycles_completed_min: u32,
    #[serde(default)]
    pub cycles_completed_max: u32,
    /// What ended the step: "cycles" (its cycle limit), "time" (its time limit) or "stopped"
    /// (errors=halt, Ctrl+C, or a test that ends without either). Absent for a step that didn't
    /// run, and in results written before it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stopped_by: Option<String>,
    /// The step's work around its test sequence, by operation (`ops::Op::key`): the seal's between the steps and around its chunks, its
    /// fills. Only the operations it did.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub intermediate: OpRecords,
    /// Recorded in MiB/s only. A GiB/s field alongside it would be the same measurement stored twice — every producer computed it as `mib_s
    /// / 1024.0` — and rounding the pair to different scales made the two disagree. Readers that want GiB/s divide by 1024.
    pub throughput_mib_s: f64,
    pub errors: u64,
    /// Checks that found a difference (TODO 27). `errors` counts the bad words their rescans found, and one for each check a rescan didn't
    /// reproduce (`not_reproduced`): a failing check and a bad word are different observations.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub alarms: u64,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub not_reproduced: u64,
    /// The bits that failed the step's own checks (TODO 97): each bit's failed checks, and the bad words its rescans found with it wrong,
    /// 0→1 and 1→0. None on a clean step.
    #[serde(default, skip_serializing_if = "FailingBits::is_empty")]
    pub failing_bits: FailingBits,
    /// What the seal checks before the step's chunks found (TODO 74): TM5's test 0 errors
    pub seal_errors: u64,
    /// The bits that failed them
    #[serde(default, skip_serializing_if = "FailingBits::is_empty")]
    pub seal_failing_bits: FailingBits,
    // OS-reported hardware errors during this test, and the corrected subset (see whea.rs).
    pub whea_total: u64,
    pub whea_corrected: u64,
    // Latency metrics (Some for latency tests, None for other tests)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub latency_samples: Option<u64>,
    /// Fastest sample across all measuring threads. Older full results retain it in the per-thread minima.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latency_min_ns: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub latency_p5_ns: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub latency_p10_ns: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub latency_p25_ns: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub latency_p50_ns: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub latency_p75_ns: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub latency_p90_ns: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub latency_p95_ns: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub latency_p99_ns: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub latency_p99_9_ns: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub latency_spread: Option<f64>,
    /// A loaded latency test's latencies (TODO 117, `loaded::LoadedSummary`): who measured and who loaded, the geometry, a row a load
    /// and every raw window, so its statistic can be taken again from the file. Its `latency_*` are absent. Absent for every other step,
    /// and in results written before it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub loaded: Option<Box<crate::loaded::LoadedSummary>>,
    /// Each thread's part of the step, by thread (TODO 72): what the console's thread table shows, and where the thread ran. Absent for a
    /// step that didn't run, and in results written before it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub threads: Vec<ThreadStepRecord>,
}

/// The per-thread rows a step's record keeps (`record=`, TODO 105): every thread's, but under `compact` only those that found errors, a
/// check's alarm or the seal's, which thread, core and node failing being the diagnosis
fn recorded_threads(record: Record, threads: &[ThreadStepRecord]) -> Vec<ThreadStepRecord> {
    match record {
        Record::Compact => threads.iter().filter(|t| t.errors + t.alarms + t.not_reproduced + t.seal_errors > 0).cloned().collect(),
        Record::Full | Record::Off => threads.to_vec(),
    }
}

/// One thread's part of a step (TODO 72). With its CPU, core and node, the run's CPU Performance Summary can be worked out again from the
/// file.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ThreadStepRecord {
    pub thread: usize,
    /// The logical CPU it was assigned, that CPU's physical core and its NUMA node; absent for a thread the pool has no assignment for
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub core: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node: Option<u32>,
    pub bytes: u64,
    /// Its own time on the test (`WorkResult::timed`), else its time on the step
    pub ms: f64,
    pub errors: u64,
    /// As the step's, its own
    #[serde(default, skip_serializing_if = "is_zero")]
    pub alarms: u64,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub not_reproduced: u64,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub seal_errors: u64,
    pub operations: u64,
    /// Passes over its extent
    pub cycles: u32,
    /// A latency test's figures, as the latency table's row for the thread; absent for one that took no samples
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latency: Option<ThreadLatency>,
    /// Its part in a loaded latency test (TODO 117, `loaded::Role::name`): `measures`, `loads` or `sits out`; in a planned latency step
    /// (TODO 119, `measure::Plan`), `measures` or `sits out`. Absent in every other step, and in results written before it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
}

/// One thread's latencies in a step (`ThreadStepRecord::latency`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct ThreadLatency {
    pub min_ns: f64,
    pub p50_ns: f64,
    pub p99_ns: f64,
    /// P95 / P5
    pub spread: f64,
    /// The remaining cells of the live latency table. Earlier recordings stored only the four measurements above.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub samples: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub p5_ns: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub p10_ns: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub p25_ns: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub p75_ns: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub p90_ns: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub p95_ns: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub p99_9_ns: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CycleStats {
    pub total_bytes: u64,
    pub total_errors: u64,
    pub avg_throughput_mib_s: f64,
}

/// One operation's work in the results file (TODO 90): its time and the bytes it covered.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct OpRecord {
    pub ms: f64,
    pub bytes: u64,
}

/// Operations by their key (`ops::Op::key`)
pub type OpRecords = BTreeMap<String, OpRecord>;

/// The operations a tally did, as records.
pub fn op_records(ops: &crate::ops::OpTally) -> OpRecords {
    ops.iter()
        .filter(|(_, work)| !work.is_empty())
        .map(|(op, work)| (op.key().to_string(), OpRecord { ms: work.time.as_secs_f64() * 1000.0, bytes: work.bytes }))
        .collect()
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct OverallStats {
    /// Saved with the run still going (TODO 72): at the end of setup, with no cycle, then after the first cycle, then at most once a minute
    /// (`runner::SaveSchedule`), and the figures are the cycles that had finished. A run killed, lost or crashed leaves its last such
    /// save. False in the final save, and in results written before it.
    #[serde(default)]
    pub in_progress: bool,
    /// How the run ended, in the final save: `completed` (its cycle limit), `time_limit`, `interrupted` (Ctrl+C) or `halted` (errors=halt);
    /// and its verdict, as its exit status gives it: `passed`, `failed`, `not_run` or `interrupted`. Absent mid-run, and in results written
    /// before them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outcome: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    pub total_runtime_secs: u64,
    pub cycles_completed: u32,
    pub total_data_processed_gib: f64,
    pub overall_throughput_mib_s: f64,
    pub total_errors: u64,
    // Run-level WHEA tally, taken from the monitor's cumulative counters rather than summed from the per-test figures (see
    // `set_whea_totals`).
    pub whea_total: u64,
    pub whea_corrected: u64,
    /// Whether WHEA monitoring was actually running. Without this, `whea_total: 0` is ambiguous between "no hardware errors" and "we never
    /// looked" — which would read as a clean bill of health it did not earn.
    pub whea_monitored: bool,
    /// The seal's errors, all of them in `total_errors` too (TODO 74)
    pub seal_errors: u64,
    /// The bits that failed the tests' own checks over the run, and the seal's checks (TODO 97): as a step's, the seal's apart
    #[serde(default, skip_serializing_if = "FailingBits::is_empty")]
    pub failing_bits: FailingBits,
    #[serde(default, skip_serializing_if = "FailingBits::is_empty")]
    pub seal_failing_bits: FailingBits,
    /// Each step's figures over the cycles (TODO 74)
    /// The run's work around its tests, by operation (TODO 90): every step's, and each cycle's seal at its start and check at its end
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub intermediate: OpRecords,
    pub per_step_averages: Vec<TestAverage>,
    /// The final summary's grid and under-load table (TODO 119), for tools; absent when no step fills either, and in results written
    /// before it. The summary is built again from the steps, never from this.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub perf: Option<crate::reporting::perf::PerfRecord>,
}

/// One step's figures over the cycles it ran in.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TestAverage {
    pub step: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    pub test_index: usize,
    pub name: String,
    pub label: String,
    pub avg_duration_ms: u128,
    pub avg_bytes_processed: u64,
    pub avg_throughput_mib_s: f64,
    pub total_errors: u64,
    pub total_seal_errors: u64,
    /// The bits that failed the step's own checks and its seal checks, over every cycle (TODO 97)
    #[serde(default, skip_serializing_if = "FailingBits::is_empty")]
    pub failing_bits: FailingBits,
    #[serde(default, skip_serializing_if = "FailingBits::is_empty")]
    pub seal_failing_bits: FailingBits,
    /// Cycles the step ran in
    pub runs: u64,
    // WHEA counts summed across every cycle this test ran in (totals, not averages — a hardware error is an event count, and averaging it
    // would hide a single-cycle fault).
    pub whea_total: u64,
    pub whea_corrected: u64,
    // Latency metrics (averaged across cycles, Some for latency tests, None for other tests)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub latency_samples: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub latency_p5_ns: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub latency_p10_ns: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub latency_p25_ns: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub latency_p50_ns: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub latency_p75_ns: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub latency_p90_ns: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub latency_p95_ns: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub latency_p99_ns: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub latency_p99_9_ns: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub latency_spread: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TestComparison {
    pub baseline: TestRunMetadata,
    pub current: TestRunMetadata,
    pub comparison_time: String,
    /// What differs between the two runs' plans, their steps matched by test (`run_context::compare_plans`): the steps only one has, and
    /// the settings that differ of the tests both have. When they differ, the overall figures cover different work.
    pub plan_changes: crate::run_context::PlanChanges,
    /// `None` when either run has no figures, a run with no cycle, saved mid-run or finished (its `Results file` row in
    /// `run_differences` says which): its changes would be the other run's figures whole
    pub overall_comparison: Option<OverallComparison>,
    /// The steps both plans have, in the current run's order
    pub per_test_comparisons: Vec<TestComparisonResult>,
    /// Hardware and configuration differences between the two runs (TODO #67). Non-empty means the percentages above are at least partly
    /// explained by something other than a code change; any entry with `invalidates` set means they cannot be attributed at all.
    pub run_differences: Vec<crate::run_context::RunDifference>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OverallComparison {
    pub runtime_diff_secs: i64,
    /// `None` when the baseline has none to take a percentage of, as a file with no cycle (TODO 72)
    pub runtime_diff_percent: Option<f64>,
    pub throughput_diff_mib_s: f64,
    pub throughput_diff_percent: Option<f64>,
    pub data_processed_diff_gib: f64,
    pub errors_diff: i64,
}

/// A step both plans have (`run_context::compare_plans`), and how its figures changed.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TestComparisonResult {
    /// What matched the two steps: the test as the plans name it, its config id, and which of its runs in the cycle this is, from 1
    pub test: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    pub occurrence: usize,
    /// The step in each run, and its name there: an `-Auto` test's names the width it ran at
    pub baseline_step: usize,
    pub step: usize,
    pub baseline_label: String,
    pub label: String,
    /// The test's settings differ between the runs (`TestComparison::plan_changes`), so its changes aren't like for like
    #[serde(default, skip_serializing_if = "is_false")]
    pub settings_differ: bool,
    /// The cycles each run ran it in: 0 in a run that stopped before it ever ran
    pub baseline_runs: u64,
    pub runs: u64,
    /// How its figures changed, when both runs ran it
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub changes: Option<StepChanges>,
}

/// How a step's averages changed from the baseline's (`TestComparisonResult::changes`)
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StepChanges {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub median_latency_diff_ns: Option<f64>,
    pub duration_diff_ms: i128,
    pub duration_diff_percent: f64,
    pub throughput_diff_mib_s: f64,
    pub throughput_diff_percent: f64,
    pub bytes_diff: i64,
    pub errors_diff: i64,
}

impl TestComparisonResult {
    /// Its step in each run, once when they're the same: `3`, or `3 -> 2` after a test one run left out
    fn steps(&self) -> String {
        if self.baseline_step == self.step { self.step.to_string() } else { format!("{} -> {}", self.baseline_step, self.step) }
    }

    /// Its name in each run, once when they're the same: an `-Auto` test at two widths has two
    fn labels(&self) -> String {
        if self.baseline_label == self.label { self.label.clone() } else { format!("{} -> {}", self.baseline_label, self.label) }
    }

    /// Which run didn't run it, when one didn't (`changes` is `None`): it stopped first
    fn not_run(&self) -> String {
        match (self.baseline_runs, self.runs) {
            (0, 0) => "run in neither: both stopped before it".to_string(),
            (0, _) => "not run in the baseline: it stopped before it".to_string(),
            _ => "not run in the current: it stopped before it".to_string(),
        }
    }

    /// Its line's figures: its time and speed's changes, and its errors' when they changed, with a note when its settings differ; or which
    /// run didn't run it
    fn changes_text(&self) -> String {
        let Some(changes) = &self.changes else { return self.not_run() };
        let arrow = |change: f64| {
            if change > 0.0 {
                "⬆"
            } else if change < 0.0 {
                "⬇"
            } else {
                "="
            }
        };
        format!(
            "Duration: {}{:.1}ms ({:+.1}%) {}, Throughput: {:+.1} MiB/s ({:+.1}%) {}{}{}{}",
            if changes.duration_diff_ms >= 0 { "+" } else { "" },
            changes.duration_diff_ms as f64,
            changes.duration_diff_percent,
            arrow(changes.duration_diff_ms as f64),
            changes.throughput_diff_mib_s,
            changes.throughput_diff_percent,
            arrow(changes.throughput_diff_mib_s),
            changes.median_latency_diff_ns.map(|d| format!(", Median latency: {d:+.2} ns")).unwrap_or_default(),
            if changes.errors_diff != 0 { format!(", Errors: {:+}", changes.errors_diff) } else { String::new() },
            if self.settings_differ { ", ⛔ settings differ" } else { "" }
        )
    }
}

impl StepChanges {
    /// From the baseline's averages `b` to the current's `c`
    fn between(b: &TestAverage, c: &TestAverage) -> Self {
        let duration_diff_ms = c.avg_duration_ms as i128 - b.avg_duration_ms as i128;
        let throughput_diff_mib_s = c.avg_throughput_mib_s - b.avg_throughput_mib_s;
        StepChanges {
            median_latency_diff_ns: b.latency_p50_ns.zip(c.latency_p50_ns).map(|(old, new)| new - old),
            duration_diff_ms,
            duration_diff_percent: if b.avg_duration_ms > 0 { (duration_diff_ms as f64 / b.avg_duration_ms as f64) * 100.0 } else { 0.0 },
            throughput_diff_mib_s,
            throughput_diff_percent: if b.avg_throughput_mib_s > 0.0 {
                (throughput_diff_mib_s / b.avg_throughput_mib_s) * 100.0
            } else {
                0.0
            },
            bytes_diff: c.avg_bytes_processed as i64 - b.avg_bytes_processed as i64,
            errors_diff: c.total_errors as i64 - b.total_errors as i64,
        }
    }
}

impl TestRunResult {
    /// Start a result file for this run.
    ///
    /// `run_config` is a constructor argument rather than a setter because its values are only *observed* facts once allocation has
    /// returned and the thread pool exists — and because the placeholder-snapshot bug this replaced was caused precisely by an optional
    /// setter nothing called. Callers must therefore build it after `ThreadPool::new`.
    pub fn new(run_config: crate::run_context::RunConfigSnapshot) -> Self {
        // In TMR's home, which the session made and checked it can write to (`home::prepare`)
        if let Err(e) = std::fs::create_dir_all(crate::home::results()) {
            log::warn!("Failed to create results directory: {}", e);
        }

        // Read from `run_start()` rather than sampling the clock here: this runs after allocation and `ThreadPool::new`, so a fresh `now()`
        // would be seconds later than the one that named the log file, leaving the pair unmatchable. See `run_context::run_start`.
        let started = crate::run_context::run_start();
        let filename = format!("results/{}.json", crate::run_context::run_file_stem());

        Self {
            metadata: TestRunMetadata {
                tmr_version: crate::BUILD.version.to_string(),
                build: Some(crate::BUILD.into()),
                start_time: started.timestamp() as u64,
                start_time_utc: started.with_timezone(&chrono::Utc).format("%Y-%m-%d %H:%M:%S UTC").to_string(),
                start_time_local: started.format("%Y-%m-%d %H:%M:%S %:z").to_string(),
                filename: filename.clone(),
                run_id: Some(crate::run_context::run_id()),
                config_name: run_config.config_name.clone(),
                record: Record::Full,
            },
            // Detected here rather than via a setter, for the same reason as `run_config`.
            identity: crate::run_context::RunIdentity::detect(),
            manifest: None,
            allocations: Vec::new(),
            manifest_setup_failure: None,
            run_config,
            zen_timings: None,
            sensors: Default::default(),
            feed_reliability: Default::default(),
            failed_checks: Vec::new(),
            cycles: Vec::new(),
            overall_stats: OverallStats {
                in_progress: false,
                outcome: None,
                status: None,
                total_runtime_secs: 0,
                cycles_completed: 0,
                total_data_processed_gib: 0.0,
                overall_throughput_mib_s: 0.0,
                total_errors: 0,
                whea_total: 0,
                whea_corrected: 0,
                whea_monitored: false,
                seal_errors: 0,
                failing_bits: FailingBits::default(),
                seal_failing_bits: FailingBits::default(),
                intermediate: OpRecords::new(),
                per_step_averages: Vec::new(),
                perf: None,
            },
        }
    }

    /// Adds a cycle's steps; `partial` when it stopped early (`CycleResult::partial`).
    pub fn add_cycle(
        &mut self, cycle_number: u32, duration_secs: u32, test_summaries: Vec<TestSummary>, seal: Option<CycleSeal>, partial: bool,
    ) {
        let total_bytes: u64 = test_summaries.iter().map(|t| t.bytes_processed).sum();
        let total_errors: u64 =
            test_summaries.iter().map(|t| t.errors + t.seal_errors).sum::<u64>() + seal.as_ref().map_or(0, |s| s.final_check_errors);
        let avg_throughput_mib = if duration_secs > 0 { (total_bytes as f64 / MB_F64) / duration_secs as f64 } else { 0.0 };

        let tests: Vec<TestResult> = test_summaries
            .iter()
            .map(|summary| {
                TestResult {
                    step: summary.step,
                    id: summary.id.clone(),
                    test_index: summary.test_index,
                    name: summary.name.clone(),
                    label: summary.label.clone(),
                    duration_ms: summary.duration_ms,
                    timed_ms: summary.timed_ms,
                    bytes_processed: summary.bytes_processed,
                    operations: summary.operations,
                    cycles_completed_min: summary.cycles_completed.0,
                    cycles_completed_max: summary.cycles_completed.1,
                    stopped_by: summary.stopped_by.map(str::to_string),
                    intermediate: op_records(&summary.ops),
                    throughput_mib_s: summary.throughput_mib_s,
                    errors: summary.errors,
                    alarms: summary.alarms,
                    not_reproduced: summary.not_reproduced,
                    failing_bits: summary.failing_bits.clone(),
                    seal_errors: summary.seal_errors,
                    seal_failing_bits: summary.seal_failing_bits.clone(),
                    whea_total: summary.whea_total,
                    whea_corrected: summary.whea_corrected,
                    // Copy latency data from TestSummary
                    latency_samples: summary.latency_samples,
                    latency_min_ns: summary.latency_min_ns,
                    latency_p5_ns: summary.latency_p5_ns,
                    latency_p10_ns: summary.latency_p10_ns,
                    latency_p25_ns: summary.latency_p25_ns,
                    latency_p50_ns: summary.latency_p50_ns,
                    latency_p75_ns: summary.latency_p75_ns,
                    latency_p90_ns: summary.latency_p90_ns,
                    latency_p95_ns: summary.latency_p95_ns,
                    latency_p99_ns: summary.latency_p99_ns,
                    latency_p99_9_ns: summary.latency_p99_9_ns,
                    latency_spread: summary.latency_spread,
                    loaded: summary.loaded.clone(),
                    // record=compact keeps the erring threads' rows only (TODO 105): which thread, core and node failed is the diagnosis
                    threads: recorded_threads(self.metadata.record, &summary.threads),
                }
            })
            .collect();

        let cycle_result = CycleResult {
            visit: None,
            cycle_number,
            duration_secs,
            partial,
            tests,
            seal,
            cycle_stats: CycleStats { total_bytes, total_errors, avg_throughput_mib_s: avg_throughput_mib },
        };

        self.cycles.push(cycle_result);
    }

    /// Every step's operations, and each cycle's seal at its start and check at its end.
    fn intermediate_totals(&self) -> OpRecords {
        let mut totals = OpRecords::new();
        let mut add = |key: &str, ms: f64, bytes: u64| {
            let record = totals.entry(key.to_string()).or_default();
            (record.ms, record.bytes) = (record.ms + ms, record.bytes + bytes);
        };
        for cycle in &self.cycles {
            for test in &cycle.tests {
                for (key, record) in &test.intermediate {
                    add(key, record.ms, record.bytes);
                }
            }
            if let Some(seal) = &cycle.seal {
                use crate::ops::Op;
                if seal.seal_bytes > 0 {
                    add(Op::SealFill.key(), seal.seal_ms as f64, seal.seal_bytes);
                }
                if seal.final_check_bytes > 0 {
                    add(Op::SealCheck.key(), seal.final_check_ms as f64, seal.final_check_bytes);
                }
            }
        }
        totals
    }

    pub fn finalize(&mut self, total_runtime: std::time::Duration) {
        self.overall_stats.total_runtime_secs = total_runtime.as_secs();
        self.overall_stats.cycles_completed = self.cycles.len() as u32;

        let total_bytes: u64 = self.cycles.iter().map(|c| c.cycle_stats.total_bytes).sum();
        self.overall_stats.total_data_processed_gib = total_bytes as f64 / BYTES_PER_GIB_F64;

        self.overall_stats.overall_throughput_mib_s =
            if total_runtime.as_secs() > 0 { (total_bytes as f64 / MB_F64) / total_runtime.as_secs() as f64 } else { 0.0 };

        self.overall_stats.total_errors = self.cycles.iter().map(|c| c.cycle_stats.total_errors).sum();
        self.overall_stats.seal_errors = self
            .cycles
            .iter()
            .map(|c| c.tests.iter().map(|t| t.seal_errors).sum::<u64>() + c.seal.as_ref().map_or(0, |s| s.final_check_errors))
            .sum();
        let (mut bits, mut seal_bits) = (FailingBits::default(), FailingBits::default());
        for cycle in &self.cycles {
            for test in &cycle.tests {
                bits.add(&test.failing_bits);
                seal_bits.add(&test.seal_failing_bits);
            }
            if let Some(seal) = &cycle.seal {
                seal_bits.add(&seal.final_check_failing_bits);
            }
        }
        (self.overall_stats.failing_bits, self.overall_stats.seal_failing_bits) = (bits, seal_bits);
        self.overall_stats.intermediate = self.intermediate_totals();

        // Calculate per-test averages
        self.calculate_per_test_averages();
        // From the averages just made, so a save mid-run carries the figures it has
        self.overall_stats.perf = crate::reporting::perf::perf_summary(self).as_ref().map(crate::reporting::perf::PerfRecord::from);
    }

    fn calculate_per_test_averages(&mut self) {
        // Aggregation struct to track per-test statistics including latency
        #[derive(Default)]
        struct TestAggregate {
            id: Option<String>,
            test_index: usize,
            name: String,
            label: String,
            runs: u64,
            total_duration_ms: u128,
            /// Each run's own time (its bytes over its speed, which leaves setup out, TODO 90)
            total_timed_secs: f64,
            total_bytes: u64,
            total_errors: u64,
            total_seal_errors: u64,
            failing_bits: FailingBits,
            seal_failing_bits: FailingBits,
            total_whea: u64,
            total_whea_corrected: u64,
            // Latency aggregation
            latency_count: u64, // Number of cycles with latency data
            latency_samples_sum: u64,
            latency_p5_sum: f64,
            latency_p10_sum: f64,
            latency_p25_sum: f64,
            latency_p50_sum: f64,
            latency_p75_sum: f64,
            latency_p90_sum: f64,
            latency_p95_sum: f64,
            latency_p99_sum: f64,
            latency_p99_9_sum: f64,
            latency_spread_sum: f64,
        }

        let mut test_aggregates: HashMap<usize, TestAggregate> = HashMap::new();

        for cycle in &self.cycles {
            for test in &cycle.tests {
                let entry = test_aggregates.entry(test.step).or_default();
                if entry.runs == 0 {
                    (entry.id, entry.test_index, entry.name, entry.label) =
                        (test.id.clone(), test.test_index, test.name.clone(), test.label.clone());
                }
                // A step a halt stopped before it ran carries only the seal check's errors
                if test.duration_ms == 0 && test.bytes_processed == 0 {
                    entry.seal_failing_bits.add(&test.seal_failing_bits);
                    entry.total_errors += test.errors;
                    entry.total_seal_errors += test.seal_errors;
                    continue;
                }
                entry.runs += 1;
                entry.failing_bits.add(&test.failing_bits);
                entry.seal_failing_bits.add(&test.seal_failing_bits);
                entry.total_duration_ms += test.duration_ms;
                if test.throughput_mib_s > 0.0 {
                    entry.total_timed_secs += (test.bytes_processed as f64 / MB_F64) / test.throughput_mib_s;
                }
                entry.total_bytes += test.bytes_processed;
                entry.total_errors += test.errors;
                entry.total_seal_errors += test.seal_errors;
                entry.total_whea += test.whea_total;
                entry.total_whea_corrected += test.whea_corrected;

                // Aggregate latency data if present
                if let Some(samples) = test.latency_samples {
                    entry.latency_count += 1;
                    entry.latency_samples_sum += samples;
                    entry.latency_p5_sum += test.latency_p5_ns.unwrap_or(0.0);
                    entry.latency_p10_sum += test.latency_p10_ns.unwrap_or(0.0);
                    entry.latency_p25_sum += test.latency_p25_ns.unwrap_or(0.0);
                    entry.latency_p50_sum += test.latency_p50_ns.unwrap_or(0.0);
                    entry.latency_p75_sum += test.latency_p75_ns.unwrap_or(0.0);
                    entry.latency_p90_sum += test.latency_p90_ns.unwrap_or(0.0);
                    entry.latency_p95_sum += test.latency_p95_ns.unwrap_or(0.0);
                    entry.latency_p99_sum += test.latency_p99_ns.unwrap_or(0.0);
                    entry.latency_p99_9_sum += test.latency_p99_9_ns.unwrap_or(0.0);
                    entry.latency_spread_sum += test.latency_spread.unwrap_or(0.0);
                }
            }
        }

        self.overall_stats.per_step_averages = test_aggregates
            .into_iter()
            .map(|(step, agg)| {
                // A step a halt stopped before it ever ran has no runs: it keeps its seal errors and averages nothing
                let (avg_duration_ms, avg_bytes) = match agg.runs {
                    0 => (0, 0),
                    runs => (agg.total_duration_ms / runs as u128, agg.total_bytes / runs),
                };
                // Over the runs' own time, as each step's speed is (TODO 90)
                let avg_throughput_mib = if agg.total_timed_secs > 0.0 {
                    (agg.total_bytes as f64 / MB_F64) / agg.total_timed_secs
                } else if avg_duration_ms > 0 {
                    (avg_bytes as f64 / MB_F64) / (avg_duration_ms as f64 / 1000.0)
                } else {
                    0.0
                };

                // Calculate averaged latency metrics if present
                let (
                    latency_samples,
                    latency_p5,
                    latency_p10,
                    latency_p25,
                    latency_p50,
                    latency_p75,
                    latency_p90,
                    latency_p95,
                    latency_p99,
                    latency_p99_9,
                    latency_spread,
                ) = if agg.latency_count > 0 {
                    let n = agg.latency_count as f64;
                    (
                        Some(agg.latency_samples_sum / agg.latency_count),
                        Some(agg.latency_p5_sum / n),
                        Some(agg.latency_p10_sum / n),
                        Some(agg.latency_p25_sum / n),
                        Some(agg.latency_p50_sum / n),
                        Some(agg.latency_p75_sum / n),
                        Some(agg.latency_p90_sum / n),
                        Some(agg.latency_p95_sum / n),
                        Some(agg.latency_p99_sum / n),
                        Some(agg.latency_p99_9_sum / n),
                        Some(agg.latency_spread_sum / n),
                    )
                } else {
                    (None, None, None, None, None, None, None, None, None, None, None)
                };

                TestAverage {
                    step,
                    id: agg.id,
                    test_index: agg.test_index,
                    name: agg.name,
                    label: agg.label,
                    avg_duration_ms,
                    avg_bytes_processed: avg_bytes,
                    avg_throughput_mib_s: avg_throughput_mib,
                    total_errors: agg.total_errors,
                    total_seal_errors: agg.total_seal_errors,
                    failing_bits: agg.failing_bits,
                    seal_failing_bits: agg.seal_failing_bits,
                    runs: agg.runs,
                    whea_total: agg.total_whea,
                    whea_corrected: agg.total_whea_corrected,
                    latency_samples,
                    latency_p5_ns: latency_p5,
                    latency_p10_ns: latency_p10,
                    latency_p25_ns: latency_p25,
                    latency_p50_ns: latency_p50,
                    latency_p75_ns: latency_p75,
                    latency_p90_ns: latency_p90,
                    latency_p95_ns: latency_p95,
                    latency_p99_ns: latency_p99,
                    latency_p99_9_ns: latency_p99_9,
                    latency_spread,
                }
            })
            .collect();

        self.overall_stats.per_step_averages.sort_by_key(|t| t.step);
    }

    /// Records the run-level WHEA tally.
    ///
    /// Deliberately not summed from the per-test figures: those are deltas around test execution, so an event logged between tests, during
    /// allocation, or after an early exit belongs to the run but to no single test. The monitor's cumulative counter has all of them. Call
    /// after [`finalize`](Self::finalize) — it does not touch these fields.
    pub fn set_whea_totals(&mut self, whea: crate::whea::WheaCounts, monitored: bool) {
        self.overall_stats.whea_total = whea.total;
        self.overall_stats.whea_corrected = whea.corrected;
        self.overall_stats.whea_monitored = monitored;
    }

    /// Where the file is saved: its name (`results/<stem>.json`, as the file records it, with no user's folder in it) in TMR's home. An
    /// absolute name, as a test gives, is where it says.
    pub fn save_path(&self) -> String {
        crate::home::dir().join(self.metadata.filename.replace('/', std::path::MAIN_SEPARATOR_STR)).display().to_string()
    }

    /// Writes the file whole or not at all (TODO 72, `atomic_file::write`): to `<path>.tmp`, on the disk, then put in `path`'s place, so
    /// a run killed mid-write, or a system that went down, leaves its last save, not part of one. A refused replace, as when a viewer
    /// holds the file without letting it be deleted, falls back to writing `path` in place, with a warning, as does a temp that can't be
    /// made; the next save tries the replace again. When the viewer won't let it be written either, the save stays in the `.tmp`, and
    /// the error names both.
    pub fn save_atomic(&self, path: &str) -> Result<(), String> {
        // Indented but for record=compact (TODO 105): a file that size is read by TMR, not by eye
        let json = if self.metadata.record == Record::Compact { serde_json::to_string(self) } else { serde_json::to_string_pretty(self) }
            .map_err(|e| format!("Failed to serialize test result: {}", e))?;
        crate::atomic_file::write(Path::new(path), json.as_bytes()).map(drop)
    }

    pub fn load_from_file(path: &str) -> Result<Self, String> {
        if !Path::new(path).exists() {
            return Err(format!("Test result file does not exist: {}", path));
        }

        let content = fs::read_to_string(path).map_err(|e| format!("Failed to read test result file: {}", e))?;

        serde_json::from_str(&content).map_err(|e| format!("Failed to parse test result JSON: {}", e))
    }
}

/// The results files `baseline_path` and `current_path` compared (`TestComparison::of`), or why they couldn't be read.
pub fn compare_test_results(baseline_path: &str, current_path: &str) -> Result<TestComparison, String> {
    let baseline = TestRunResult::load_from_file(baseline_path)?;
    let current = TestRunResult::load_from_file(current_path)?;
    Ok(TestComparison::of(baseline, current))
}

impl TestComparison {
    /// Two runs compared: what differs between them, their plans' changes, then their overall figures' changes and those of each step both
    /// plans have, matched by test (`run_context::compare_plans`).
    pub fn of(baseline: TestRunResult, current: TestRunResult) -> Self {
        Self::between(&baseline, &current)
    }

    /// Borrow both runs so several results can be compared against the same saved baseline.
    pub(crate) fn between(baseline: &TestRunResult, current: &TestRunResult) -> Self {
        let comparison_time = chrono::Utc::now().format("%Y-%m-%d %H:%M:%S UTC").to_string();

        // A run with no cycle has no figures, so nothing in it compares, whether it was saved mid-run or finished: its first save is at
        // the end of setup, and a first cycle stopped before its first step saves none either, the final save included
        let (b, c) = (&baseline.overall_stats, &current.overall_stats);
        let figureless = b.cycles_completed == 0 || c.cycles_completed == 0;
        let overall_comparison = (!figureless).then(|| {
            let runtime_diff_secs = c.total_runtime_secs as i64 - b.total_runtime_secs as i64;
            let throughput_diff_mib_s = c.overall_throughput_mib_s - b.overall_throughput_mib_s;
            OverallComparison {
                runtime_diff_secs,
                runtime_diff_percent: (b.total_runtime_secs > 0)
                    .then_some((runtime_diff_secs as f64 / b.total_runtime_secs as f64) * 100.0),
                throughput_diff_mib_s,
                throughput_diff_percent: (b.overall_throughput_mib_s > 0.0)
                    .then_some((throughput_diff_mib_s / b.overall_throughput_mib_s) * 100.0),
                data_processed_diff_gib: c.total_data_processed_gib - b.total_data_processed_gib,
                errors_diff: c.total_errors as i64 - b.total_errors as i64,
            }
        });

        // Each step both plans have, matched by test, with its figures from each run's averages for its step there: a run that stopped
        // before a step has none for it, or none that ran
        let (plan_changes, matched) = crate::run_context::compare_plans(&baseline.run_config, &current.run_config);
        let per_test_comparisons = matched
            .into_iter()
            .map(|m| {
                let was = b.per_step_averages.iter().find(|a| a.step == m.baseline_step);
                let is = c.per_step_averages.iter().find(|a| a.step == m.step);
                let (baseline_runs, runs) = (was.map_or(0, |a| a.runs), is.map_or(0, |a| a.runs));
                TestComparisonResult {
                    baseline_runs,
                    runs,
                    changes: was.zip(is).filter(|_| baseline_runs > 0 && runs > 0).map(|(was, is)| StepChanges::between(was, is)),
                    test: m.test,
                    id: m.id,
                    occurrence: m.occurrence,
                    baseline_step: m.baseline_step,
                    step: m.step,
                    baseline_label: m.baseline_label,
                    label: m.label,
                    settings_differ: m.settings_differ,
                }
            })
            .collect();

        // A file saved mid-run first (TODO 72): its figures are only the cycles that had finished, of a run that was killed or lost, or is
        // still going; a finished one whose run stopped before its end (Ctrl+C, errors=halt), whose figures are of less work too (review:
        // it had no row, the comparison read as one of the same work); and a file with no figures, saved mid-run or finished. Whole cycles
        // are the plan's steps, so the overall speed compares, the totals plainly not; a last cycle cut short is some of its steps, so the
        // overall figures are of other work, which invalidates them, as no figures do. Then identity, then configuration: a hardware
        // change is the more fundamental explanation, and on a new machine the config differences are usually downstream of it.
        let stopped = |run: &TestRunResult| {
            let cut = run.cycles.last().is_some_and(|cycle| cycle.partial);
            let outcome = run.overall_stats.outcome.as_deref();
            (!run.overall_stats.in_progress && (cut || matches!(outcome, Some("interrupted" | "halted")))).then_some(cut)
        };
        let mut run_differences = Vec::new();
        if b.in_progress || c.in_progress || figureless || stopped(baseline).is_some() || stopped(current).is_some() {
            let saved = |run: &TestRunResult| {
                let (stats, cycles) = (&run.overall_stats, run.overall_stats.cycles_completed);
                let state = if stats.in_progress { "saved mid-run" } else { "finished" };
                if cycles == 0 {
                    return format!("{state} with no cycle, so no figures");
                }
                let after = format!("after {cycles} cycle{}", if cycles == 1 { "" } else { "s" });
                match stopped(run) {
                    Some(cut) => format!(
                        "{} {after}{}",
                        stats.outcome.as_deref().unwrap_or("stopped"),
                        if cut { ", the last cut short" } else { "" }
                    ),
                    None => format!("{state} {after}"),
                }
            };
            let cut = stopped(baseline) == Some(true) || stopped(current) == Some(true);
            let (was, is) = (saved(baseline), saved(current));
            run_differences.push(crate::run_context::RunDifference::new("Results file", was, is, figureless || cut));
        }
        run_differences.extend(crate::run_context::compare_identity(&baseline.identity, &current.identity));
        run_differences.extend(crate::hardware::zen::differences(baseline.zen_timings.as_ref(), current.zen_timings.as_ref()));
        run_differences.extend(crate::run_context::compare_config(&baseline.run_config, &current.run_config));

        TestComparison {
            baseline: baseline.metadata.clone(),
            current: current.metadata.clone(),
            comparison_time,
            plan_changes,
            overall_comparison,
            per_test_comparisons,
            run_differences,
        }
    }

    /// `--compare-results`' text: its head (`head_text`), then a line for each step both plans have
    pub fn to_text_report(&self) -> String {
        let mut report = self.head_text();
        if !self.per_test_comparisons.is_empty() {
            report.push_str("Per-Test Performance Changes:\n");
            for test in &self.per_test_comparisons {
                report.push_str(&format!("  Step {}. {} - {}\n", test.steps(), test.labels(), test.changes_text()));
            }
        }

        report
    }

    /// The comparison's text before its steps' lines: the two runs, what differs between them, their plans' changes, and the overall
    /// changes
    pub fn head_text(&self) -> String {
        let mut report = String::new();

        report.push_str("=== TMR Test Result Comparison ===\n");
        report.push_str(&format!("Comparison Time: {}\n", self.comparison_time));
        // UTC here, unlike the single-run report above, because the two files being compared may come from different machines in different
        // zones — UTC is the only stamp that makes "which ran first" answerable, and it matches `comparison_time`.
        report.push_str(&format!("Baseline: {} ({})\n", self.baseline.start_time_utc, self.baseline.filename));
        report.push_str(&format!("Current:  {} ({})\n", self.current.start_time_utc, self.current.filename));
        report.push('\n');

        // Deliberately placed *before* the numbers: the whole point of TODO #67 was that a reader who sees "+20% faster" first has already
        // drawn a conclusion by the time they reach a caveat at the bottom.
        report.push_str(&crate::run_context::render_differences(&self.run_differences));
        report.push_str(&self.plan_text());

        report.push_str("Overall Performance Changes:\n");
        let Some(overall) = &self.overall_comparison else {
            report.push_str("  None: a run with no cycle has no figures (Results file, above)\n\n");
            return report;
        };
        if self.plan_changes.differ() {
            report.push_str("  ⚠️  The plans differ (Plan Changes, above): these totals cover different work\n");
        }
        // A percentage of a baseline of none is no figure: "from 0"
        let percent = |change: Option<f64>| change.map_or("from 0".to_string(), |change| format!("{change:+.1}%"));
        report.push_str(&format!(
            "  Runtime: {}{} seconds ({})\n",
            if overall.runtime_diff_secs >= 0 { "+" } else { "" },
            overall.runtime_diff_secs,
            percent(overall.runtime_diff_percent)
        ));

        report.push_str(&format!(
            "  Throughput: {:+.1} MiB/s ({})\n",
            overall.throughput_diff_mib_s,
            percent(overall.throughput_diff_percent)
        ));

        report.push_str(&format!("  Data Processed: {:+.2} GiB\n", overall.data_processed_diff_gib));

        if overall.errors_diff != 0 {
            report.push_str(&format!(
                "  Errors: {:+} ({})\n",
                overall.errors_diff,
                if overall.errors_diff > 0 { "WORSE" } else { "BETTER" }
            ));
        } else {
            report.push_str("  Errors: No change\n");
        }
        report.push('\n');

        report
    }

    /// The plans' changes (`PlanChanges`): the steps only one run has, with what its CPU lacks when the other left one out, and the
    /// settings that differ of the tests both have; one line when there are none
    fn plan_text(&self) -> String {
        let plan = &self.plan_changes;
        if !plan.differ() {
            return format!("Plan Changes: none, the same {} step{} in both\n\n", plan.matched, if plan.matched == 1 { "" } else { "s" });
        }
        let mut text = String::from("Plan Changes:\n");
        let only_in = |text: &mut String, run: &str, other: &str, steps: &[crate::run_context::UnmatchedStep]| {
            if !steps.is_empty() {
                text.push_str(&format!("  Only in the {run}:\n"));
            }
            for step in steps {
                let why = step.left_out.as_ref().map_or(String::new(), |why| format!(" - left out of the {other} run: {why}"));
                text.push_str(&format!("    Step {}. {}{why}\n", step.step, step.label));
            }
        };
        only_in(&mut text, "baseline", "current", &plan.only_in_baseline);
        only_in(&mut text, "current", "baseline", &plan.only_in_current);
        if !plan.settings.is_empty() {
            text.push_str("  Settings that differ, so those tests' changes aren't like for like:\n");
            for change in &plan.settings {
                text.push_str(&format!(
                    "    ⛔ Step {}. {}: {}  {}  ->  {}\n",
                    change.step, change.label, change.setting, change.baseline, change.current
                ));
            }
        }
        text.push('\n');
        text
    }

    /// The steps' changes as a table (TODO 109), the window's form of the text's lines: each step's time and speed, and its errors', with
    /// a note for a test whose settings differ or one a run didn't run
    pub fn per_test_table(&self) -> crate::reporting::models::TableData {
        use crate::reporting::models::{ColumnAlignment, TableData};
        let table = TableData::new()
            .with_title("Per-test changes")
            .add_header("#", ColumnAlignment::Right)
            .add_header("Step", ColumnAlignment::Left)
            .add_header("Time", ColumnAlignment::Right)
            .add_header("", ColumnAlignment::Right)
            .add_header("MiB/s", ColumnAlignment::Right)
            .add_header("", ColumnAlignment::Right);
        let latencies = self.per_test_comparisons.iter().any(|t| t.changes.as_ref().is_some_and(|c| c.median_latency_diff_ns.is_some()));
        let table = if latencies { table.add_header("Median ns", ColumnAlignment::Right) } else { table };
        let table = table.add_header("Errors", ColumnAlignment::Right).add_header("", ColumnAlignment::Left);
        self.per_test_comparisons.iter().fold(table, |table, test| {
            let (steps, labels) = (test.steps(), test.labels());
            let mut row = match &test.changes {
                Some(changes) => vec![
                    steps,
                    labels,
                    format!("{:+.1} s", changes.duration_diff_ms as f64 / 1000.0),
                    format!("{:+.1}%", changes.duration_diff_percent),
                    format!("{:+.0}", changes.throughput_diff_mib_s),
                    format!("{:+.1}%", changes.throughput_diff_percent),
                    format!("{:+}", changes.errors_diff),
                    if test.settings_differ { "⛔ settings differ".to_string() } else { String::new() },
                ],
                None => {
                    let none = || "-".to_string();
                    vec![steps, labels, none(), String::new(), none(), String::new(), none(), test.not_run()]
                }
            };
            if latencies {
                let delta = test.changes.as_ref().and_then(|c| c.median_latency_diff_ns).map(|n| format!("{n:+.2}"));
                row.insert(6, delta.unwrap_or_else(|| "-".into()));
            }
            table.add_row(row)
        })
    }

    pub fn save_to_file(&self, path: &str) -> Result<(), String> {
        let json = serde_json::to_string_pretty(self).map_err(|e| format!("Failed to serialize comparison: {}", e))?;

        fs::write(path, json).map_err(|e| format!("Failed to write comparison file: {}", e))
    }
}

/// A directory of a test's own in the system's temp directory, for the results files it writes, removed with what it holds when it drops, a
/// failed test's too. The test support's too (`test_support::final_summary_saved_and_loaded`, `test_support::ResultsFile`).
#[cfg(any(test, feature = "test-support"))]
pub(crate) struct TempDir(std::path::PathBuf);

#[cfg(any(test, feature = "test-support"))]
impl TempDir {
    pub(crate) fn new(name: &str) -> Self {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let dir = crate::test_support::test_home().join(format!("{name}-{}", NEXT.fetch_add(1, Ordering::Relaxed)));
        fs::create_dir(&dir).unwrap_or_else(|e| panic!("{}: {e}", dir.display()));
        TempDir(dir)
    }

    pub(crate) fn file(&self, name: &str) -> String {
        self.0.join(name).to_str().expect("the temp directory's path is UTF-8").to_string()
    }
}

#[cfg(any(test, feature = "test-support"))]
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::summary;

    /// A step that never ran, because the seal check before its first run failed under halt, keeps its seal errors through finalization and
    /// serialization and isn't a run. Astra's review: the averages divided by its zero runs, so a release build aborted before saving its
    /// results.
    #[test]
    fn a_step_that_never_ran_keeps_its_seal_errors() {
        let mut result = TestRunResult::new(Default::default());
        result.add_cycle(1, 10, vec![summary(1, 5_000, 1 << 30, 0), summary(2, 0, 0, 3)], None, false);
        result.finalize(std::time::Duration::from_secs(10));
        let never = result.overall_stats.per_step_averages.iter().find(|a| a.step == 2).unwrap();
        assert_eq!((never.runs, never.total_seal_errors, never.avg_duration_ms, never.avg_bytes_processed), (0, 3, 0, 0));
        let ran = result.overall_stats.per_step_averages.iter().find(|a| a.step == 1).unwrap();
        assert_eq!(ran.runs, 1);
        assert_eq!(result.overall_stats.seal_errors, 3);
        assert!(serde_json::to_string(&result).unwrap().contains("\"total_seal_errors\":3"));
        // The final summary shows it with its seal errors and zero figures, not 0/0 (review A)
        let report = crate::reporting::converters::create_overall_stats_summary_report(&result);
        let row = &report.per_test_summaries[1];
        assert_eq!((row.runs, row.seal_errors), (0, 3));
        assert_eq!((row.average_duration_secs, row.average_data_gib, row.average_throughput_mib_s), (0.0, 0.0, 0.0));
    }

    /// Failing bits add up by step over the cycles, and over the run with the seal's, the final checks' included; the final summary's table
    /// has a row per test, the seal's, and all (TODO 97).
    #[test]
    fn failing_bits_add_up_by_step_and_run() {
        let bits = |mask: u64, want: u64, actual: u64| {
            let mut b = FailingBits::default();
            b.add_check(mask);
            if want != actual {
                b.add_word(want, actual);
            }
            b
        };
        let mut result = TestRunResult::new(Default::default());
        let step = |n, test: FailingBits, seal: FailingBits| TestSummary {
            name: format!("test {n}"),
            failing_bits: test,
            seal_failing_bits: seal,
            ..summary(n, 5_000, 1 << 30, 0)
        };
        let final_check = |b: FailingBits| Some(CycleSeal { final_check_failing_bits: b, ..Default::default() });
        result.add_cycle(
            1,
            10,
            vec![step(1, bits(1 << 31, 0, 1 << 31), FailingBits::default()), step(2, FailingBits::default(), FailingBits::default())],
            final_check(FailingBits::default()),
            false,
        );
        result.add_cycle(
            2,
            10,
            vec![step(1, bits(1 << 31, 0, 0), FailingBits::default()), step(2, bits(1 << 39, 1 << 39, 0), bits(1 << 7, 0, 0))],
            final_check(bits(1 << 7, 0, 1 << 7)),
            false,
        );
        result.finalize(std::time::Duration::from_secs(20));
        let by_step: Vec<String> = result.overall_stats.per_step_averages.iter().map(|a| a.failing_bits.detail()).collect();
        assert_eq!(by_step, ["31: 2 / 1 (1 + 0)", "39: 1 / 1 (0 + 1)"]);
        assert_eq!(result.overall_stats.seal_failing_bits.detail(), "7: 2 / 1 (1 + 0)");
        assert_eq!(result.overall_stats.failing_bits.detail(), "31: 2 / 1 (1 + 0), 39: 1 / 1 (0 + 1)");
        let json = serde_json::to_string(&result).unwrap();
        assert!(json.contains(r#""failing_bits":[{"bit":31,"checks":1,"words_0to1":1,"words_1to0":0}]"#), "{json}");
        let back: TestRunResult = serde_json::from_str(&json).unwrap();
        assert_eq!(back.overall_stats.failing_bits, result.overall_stats.failing_bits);

        use crate::reporting::formatters::ReportFormatter;
        let report = crate::reporting::converters::create_overall_stats_summary_report(&result);
        let table = crate::reporting::formatters::DefaultFormatter::new().prepare_failing_bits_table(&report);
        let rows: Vec<(&str, &str)> = table.rows.iter().map(|r| (r[0].as_str(), r[1].as_str())).collect();
        assert_eq!(rows, [
            ("test 1", "31: 2 / 1 (1 + 0)"),
            ("test 2", "39: 1 / 1 (0 + 1)"),
            ("Seal", "7: 2 / 1 (1 + 0)"),
            ("All", "7: 2 / 1 (1 + 0), 31: 2 / 1 (1 + 0), 39: 1 / 1 (0 + 1)")
        ]);
    }

    /// A results file as TMR wrote it before TODO 72's fields (`testdata/result_files/before_todo_72.json`): two sealed cycles of three
    /// steps, a latency step among them, with errors, failing bits, the seal's work and a WHEA event; its identity and config mostly empty.
    /// But for its plan: a step's entry there has its test and label since 2026-11-02, which `--compare-results` matches steps by and a
    /// file must have (the owner: an older file need not load), so the fixture's has them, one entry a step. Its text, and as loaded.
    fn written_before_todo_72() -> (String, TestRunResult) {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata").join("result_files").join("before_todo_72.json");
        let text = fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        let result = TestRunResult::load_from_file(path.to_str().unwrap()).unwrap();
        (text, result)
    }

    /// A results file written before TODO 72 (but for its plan's tests, `written_before_todo_72`) still loads, and reads as a finished run
    /// of whole cycles by an unknown build, with no thread records or operations; the final summary renders from it as from a new one.
    #[test]
    fn a_results_file_written_before_todo_72_still_loads() {
        let (text, result) = written_before_todo_72();
        // `threads` is a key of the run config's already
        for field in ["in_progress", "outcome", "status", "build", "run_id", "partial", "timed_ms", "operations", "tests_left_out"] {
            assert!(!text.contains(&format!("\"{field}\"")), "the fixture is from before {field}");
        }
        let metadata = &result.metadata;
        assert_eq!((metadata.tmr_version.as_str(), metadata.build.as_ref(), metadata.run_id.as_deref()), ("1.0.0", None, None));
        let stats = &result.overall_stats;
        assert_eq!((stats.in_progress, stats.outcome.as_deref(), stats.status.as_deref()), (false, None, None));
        assert_eq!((stats.cycles_completed, stats.total_errors, stats.per_step_averages.len()), (2, 5, 3));
        assert!(result.cycles.iter().all(|c| !c.partial));
        let steps = || result.cycles.iter().flat_map(|c| &c.tests);
        assert!(steps().all(|t| t.threads.is_empty() && t.operations == 0 && t.timed_ms == 0.0));
        assert_eq!(steps().map(|t| t.errors).sum::<u64>(), 3);
        assert!(result.run_config.tests_left_out.is_empty());
        // A row for each of its two tests
        let report = crate::reporting::converters::create_overall_stats_summary_report(&result);
        assert_eq!(report.per_test_summaries.len(), 2);
    }

    /// TODO 72's fields read back as they were written, and those that are empty or off are left out: a cycle that ran to its end has no
    /// `partial`, a step no `threads`, a thread with no CPU no `cpu`, `core` or `node`, and its zero counts aren't written.
    #[test]
    fn the_new_fields_round_trip() {
        let (_, mut result) = written_before_todo_72();
        result.metadata.build = Some(crate::BUILD.into());
        result.overall_stats.in_progress = true;
        (result.overall_stats.outcome, result.overall_stats.status) = (Some("halted".into()), Some("failed".into()));
        result.cycles[1].partial = true;
        result.run_config.tests_left_out = vec![crate::run_context::LeftOutTest {
            name: "Mem-StuckBit512".into(),
            reason: "width 512 needs AVX-512, which this CPU lacks".into(),
        }];
        let step = &mut result.cycles[1].tests[1];
        (step.timed_ms, step.operations) = (3_975.25, 163_840);
        step.threads = vec![
            ThreadStepRecord {
                thread: 0,
                cpu: Some(2),
                core: Some(1),
                node: Some(0),
                bytes: 24_576,
                ms: 3_975.25,
                errors: 2,
                alarms: 1,
                not_reproduced: 1,
                seal_errors: 1,
                operations: 81_920,
                cycles: 1,
                latency: Some(ThreadLatency { min_ns: 70.5, p50_ns: 72.5, p99_ns: 85.0, spread: 1.08, ..Default::default() }),
                role: None,
            },
            ThreadStepRecord { thread: 1, bytes: 24_576, ms: 3_900.5, operations: 81_920, cycles: 1, ..Default::default() },
        ];

        let json = serde_json::to_string_pretty(&result).unwrap();
        let back: TestRunResult = serde_json::from_str(&json).unwrap();
        assert_eq!(serde_json::to_string_pretty(&back).unwrap(), json);
        assert_eq!(back.metadata.build, Some(crate::BUILD.into()));
        let stats = &back.overall_stats;
        assert_eq!((stats.in_progress, stats.outcome.as_deref(), stats.status.as_deref()), (true, Some("halted"), Some("failed")));
        assert_eq!((back.cycles[0].partial, back.cycles[1].partial), (false, true));
        assert_eq!(back.cycles[1].tests[1].threads, result.cycles[1].tests[1].threads);
        assert_eq!((back.cycles[1].tests[1].timed_ms, back.cycles[1].tests[1].operations), (3_975.25, 163_840));
        assert_eq!(back.run_config.tests_left_out, result.run_config.tests_left_out);

        let keys = |value: serde_json::Value| value.as_object().unwrap().keys().cloned().collect::<Vec<_>>();
        assert!(!keys(serde_json::to_value(&result.cycles[0]).unwrap()).iter().any(|i: &String| i == "partial"));
        assert!(!keys(serde_json::to_value(&result.cycles[1].tests[0]).unwrap()).iter().any(|i: &String| i == "threads"));
        assert_eq!(keys(serde_json::to_value(&result.cycles[1].tests[1].threads[1]).unwrap()), [
            "bytes", "cycles", "errors", "ms", "operations", "thread"
        ]);
    }

    /// TODO 117: a loaded latency test's latencies, its rows and every raw window, and its threads' roles read back as they were written,
    /// its floats to within an ulp; a step without them writes neither key, and a results file written before them loads with none.
    #[test]
    fn a_loaded_steps_latencies_round_trip() {
        let (_, mut result) = written_before_todo_72();
        let steps = |result: &TestRunResult| result.cycles.iter().flat_map(|c| &c.tests).cloned().collect::<Vec<_>>();
        assert!(steps(&result).iter().all(|t| t.loaded.is_none()), "the fixture is from before TODO 117");
        let step = &mut result.cycles[1].tests[0];
        step.loaded = Some(Box::new(crate::test_support::loaded_summary(true)));
        step.threads = ["measures", "sits out", "loads"]
            .into_iter()
            .enumerate()
            .map(|(thread, role)| ThreadStepRecord { thread, role: Some(role.to_string()), ..Default::default() })
            .collect();

        let json = serde_json::to_string_pretty(&result).unwrap();
        let back: TestRunResult = serde_json::from_str(&json).unwrap();
        let (step, want) = (&back.cycles[1].tests[0], &result.cycles[1].tests[0]);
        assert_eq!(step.threads, want.threads);
        // serde_json reads a float back to within an ulp, not always to the bit (without its `float_roundtrip`): 3.8999999999999915, a
        // pair's difference, reads as 3.899999999999991. The figures come back that near
        fn near(a: &serde_json::Value, b: &serde_json::Value) -> bool {
            use serde_json::Value;
            match (a, b) {
                (Value::Number(x), Value::Number(y)) => match (x.as_f64(), y.as_f64()) {
                    (Some(x), Some(y)) => (x - y).abs() <= 1e-12 * x.abs().max(1.0),
                    _ => x == y,
                },
                (Value::Array(x), Value::Array(y)) => x.len() == y.len() && x.iter().zip(y).all(|(x, y)| near(x, y)),
                (Value::Object(x), Value::Object(y)) => x.len() == y.len() && x.iter().all(|(k, v)| y.get(k).is_some_and(|w| near(v, w))),
                _ => a == b,
            }
        }
        let value = |loaded: &Option<Box<crate::loaded::LoadedSummary>>| serde_json::to_value(loaded).unwrap();
        assert!(near(&value(&step.loaded), &value(&want.loaded)), "{:?}", step.loaded);
        let loaded = step.loaded.as_deref().unwrap();
        assert_eq!((loaded.rows.len(), loaded.windows.len()), (5, 26), "idle, 3 levels and flat out; every window");

        let keys = |value: serde_json::Value| value.as_object().unwrap().keys().cloned().collect::<Vec<_>>();
        let step_keys = keys(serde_json::to_value(step).unwrap());
        assert!(step_keys.iter().any(|i: &String| i == "loaded") && !step_keys.iter().any(|k| k.starts_with("latency_")), "{step_keys:?}");
        assert_eq!(keys(serde_json::to_value(&step.threads[1]).unwrap()), [
            "bytes", "cycles", "errors", "ms", "operations", "role", "thread"
        ]);
        for (c, cycle) in back.cycles.iter().enumerate() {
            for (t, other) in cycle.tests.iter().enumerate().filter(|&(t, _)| (c, t) != (1, 0)) {
                let other = keys(serde_json::to_value(other).unwrap());
                assert!(!other.iter().any(|i: &String| i == "loaded"), "cycle {c} step {t}: {other:?}");
            }
        }
    }

    /// TODO 72: a save replaces the file whole, by putting a temp file in its place, and leaves nothing of the temp file: a reader that had
    /// the old file open, and lets it be deleted, still reads the old one, which a write in place wouldn't leave it. When a viewer holds
    /// the file without letting it be deleted, so it can't be replaced, the save writes it in place instead; when the viewer won't let it
    /// be written either, the save stays in the temp file, which the error names, and the file is as it was.
    /// TODO 105: record=compact keeps only the erring threads' rows, an alarm or a seal error counting, and writes the file unindented; it
    /// loads back with the setting named; full keeps every row, indented, and names none
    #[test]
    fn a_compact_record_keeps_the_erring_threads_unindented() {
        let row = |thread, errors, alarms, seal_errors| ThreadStepRecord { thread, errors, alarms, seal_errors, ..Default::default() };
        let rows = [row(0, 0, 0, 0), row(1, 3, 1, 0), row(2, 0, 1, 0), row(3, 0, 0, 2), row(4, 0, 0, 0)];
        let kept = |record| recorded_threads(record, &rows).iter().map(|t| t.thread).collect::<Vec<_>>();
        assert_eq!(kept(Record::Compact), [1, 2, 3]);
        assert_eq!(kept(Record::Full), [0, 1, 2, 3, 4]);
        for (value, record) in [("full", Record::Full), ("Compact", Record::Compact), (" off ", Record::Off)] {
            assert_eq!(Record::parse(value), Ok(record));
        }
        assert!(Record::parse("none").is_err());

        let dir = TempDir::new("record-compact");
        let (_, mut result) = written_before_todo_72();
        for (record, file) in [(Record::Compact, "compact.json"), (Record::Full, "full.json")] {
            result.metadata.record = record;
            let path = dir.file(file);
            result.save_atomic(&path).unwrap();
            let text = fs::read_to_string(&path).unwrap();
            assert_eq!(text.contains("\n  "), record == Record::Full, "{file}: indented only when full");
            assert_eq!(text.contains("\"record\":\"compact\""), record == Record::Compact, "{file}: compact named");
            assert_eq!(TestRunResult::load_from_file(&path).unwrap().metadata.record, record);
        }
    }

    #[test]
    fn a_save_replaces_the_file_whole() {
        use std::io::Read;
        use std::os::windows::fs::OpenOptionsExt;

        use windows::Win32::Storage::FileSystem::{FILE_SHARE_DELETE, FILE_SHARE_MODE, FILE_SHARE_READ, FILE_SHARE_WRITE};
        let dir = TempDir::new("save-atomic");
        let (path, temp) = (dir.file("result.json"), dir.file("result.json.tmp"));
        let viewer = |share: FILE_SHARE_MODE| fs::OpenOptions::new().read(true).share_mode(share.0).open(&path).unwrap();
        fs::write(&path, "the last cycle's save").unwrap();
        let (_, mut result) = written_before_todo_72();
        let mut reader = viewer(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE);
        result.save_atomic(&path).unwrap();
        let mut old = String::new();
        reader.read_to_string(&mut old).unwrap();
        assert_eq!(old, "the last cycle's save", "the file was written over, not replaced");
        drop(reader);
        assert_eq!(TestRunResult::load_from_file(&path).unwrap().cycles.len(), 2);
        assert!(!Path::new(&temp).exists());

        let held = viewer(FILE_SHARE_READ | FILE_SHARE_WRITE);
        fs::write(dir.file("other.json"), "{}").unwrap();
        assert!(fs::rename(dir.file("other.json"), &path).is_err(), "the viewer lets nothing rename over the file");
        result.cycles.truncate(1);
        result.save_atomic(&path).unwrap();
        drop(held);
        assert_eq!(TestRunResult::load_from_file(&path).unwrap().cycles.len(), 1);
        assert!(!Path::new(&temp).exists());

        let held = viewer(FILE_SHARE_READ);
        result.cycles.clear();
        let error = result.save_atomic(&path).unwrap_err();
        drop(held);
        assert!(error.contains(&path) && error.contains(&temp), "{error}");
        assert_eq!(TestRunResult::load_from_file(&path).unwrap().cycles.len(), 1, "the file as it was");
        assert!(TestRunResult::load_from_file(&temp).unwrap().cycles.is_empty(), "the save, in the temp file");
    }

    /// TODO 72: `--compare-results` warns, before its figures, of a file saved mid-run, with the cycles each file has; two finished files
    /// get no such warning.
    #[test]
    fn a_comparison_warns_of_a_file_saved_mid_run() {
        let dir = TempDir::new("compare-mid-run");
        let (_, finished) = written_before_todo_72();
        let mut mid_run = finished.clone();
        mid_run.cycles.truncate(1);
        mid_run.finalize(std::time::Duration::from_secs(31));
        mid_run.overall_stats.in_progress = true;
        let (baseline, current) = (dir.file("finished.json"), dir.file("mid_run.json"));
        finished.save_atomic(&baseline).unwrap();
        mid_run.save_atomic(&current).unwrap();

        let comparison = compare_test_results(&baseline, &current).unwrap();
        let first = &comparison.run_differences[0];
        assert_eq!(
            (first.field.as_str(), first.baseline.as_str(), first.current.as_str(), first.invalidates),
            ("Results file", "finished after 2 cycles", "saved mid-run after 1 cycle", false)
        );
        let report = comparison.to_text_report();
        assert!(report.find("Results file").unwrap() < report.find("Overall Performance Changes").unwrap(), "{report}");
        let both_finished = compare_test_results(&baseline, &baseline).unwrap();
        assert!(both_finished.run_differences.iter().all(|d| d.field != "Results file"));
    }

    /// A finished run that stopped before its end, halted in its first cycle or interrupted after it, compared with one that ran to its
    /// end, either way round, has its Results file row, as a file saved mid-run has (review: it had none, and the header said nothing
    /// invalidated the comparison, its totals, of less work, given as changes). Stopped after whole cycles, like a mid-run file, the row
    /// doesn't invalidate it; with its last cycle cut short, of some of the plan's steps, it does. A run that completed its cycles, or
    /// reached its time limit, has none.
    #[test]
    fn a_comparison_warns_of_a_finished_run_that_stopped_before_its_end() {
        let (_, finished) = written_before_todo_72();
        let stopped = |outcome: &str, cut: bool| {
            let mut stopped = finished.clone();
            stopped.cycles.truncate(1);
            stopped.cycles[0].partial = cut;
            stopped.finalize(std::time::Duration::from_secs(20));
            stopped.overall_stats.outcome = Some(outcome.to_string());
            stopped
        };
        let (halted, interrupted) = (stopped("halted", true), stopped("interrupted", false));
        for (stopped, state, invalidates) in
            [(&halted, "halted after 1 cycle, the last cut short", true), (&interrupted, "interrupted after 1 cycle", false)]
        {
            for (baseline, current) in [(stopped, &finished), (&finished, stopped)] {
                let comparison = TestComparison::of(baseline.clone(), current.clone());
                let rows: Vec<_> = comparison.run_differences.iter().filter(|d| d.field == "Results file").collect();
                let [row] = rows[..] else { panic!("one Results file row: {:?}", comparison.run_differences) };
                let (figures, other) =
                    if std::ptr::eq(baseline, stopped) { (&row.baseline, &row.current) } else { (&row.current, &row.baseline) };
                assert_eq!((figures.as_str(), other.as_str(), row.invalidates), (state, "finished after 2 cycles", invalidates));
                assert!(comparison.overall_comparison.is_some());
            }
        }
        let ended = |outcome: &str| {
            let mut ended = finished.clone();
            ended.overall_stats.outcome = Some(outcome.to_string());
            ended
        };
        let comparison = TestComparison::of(ended("completed"), ended("time_limit"));
        assert!(comparison.run_differences.iter().all(|d| d.field != "Results file"), "{:?}", comparison.run_differences);
    }

    /// A run with no cycle has no figures, saved mid-run (at the end of setup) or finished (stopped before its first step): a comparison
    /// with it, either way round, says so in its Results file row, which invalidates it, and has no overall changes, which would be the
    /// other run's figures whole ("+756.0 MiB/s (from 0)")
    #[test]
    fn a_comparison_with_a_run_with_no_figures_has_no_overall_changes() {
        let (_, finished) = written_before_todo_72();
        let mut stopped = finished.clone();
        stopped.cycles.clear();
        stopped.finalize(std::time::Duration::from_secs(4));
        stopped.overall_stats.outcome = Some("interrupted".to_string());
        let mut setup = stopped.clone();
        (setup.overall_stats.in_progress, setup.overall_stats.outcome) = (true, None);
        for (none, state) in [(&stopped, "finished with no cycle, so no figures"), (&setup, "saved mid-run with no cycle, so no figures")] {
            for (baseline, current) in [(none, &finished), (&finished, none)] {
                let comparison = TestComparison::of(baseline.clone(), current.clone());
                let rows: Vec<_> = comparison.run_differences.iter().filter(|d| d.field == "Results file").collect();
                let [row] = rows[..] else { panic!("one Results file row: {:?}", comparison.run_differences) };
                let figures = if std::ptr::eq(baseline, none) { &row.baseline } else { &row.current };
                assert_eq!((figures.as_str(), row.invalidates), (state, true));
                let head = comparison.head_text();
                let overall = &head[head.find("Overall Performance Changes").unwrap()..];
                assert_eq!(overall, "Overall Performance Changes:\n  None: a run with no cycle has no figures (Results file, above)\n\n");
            }
        }
    }

    /// A step of a plan, for the comparisons' tests: the test as its plan or config names it, its config id, the name it ran as, the width
    /// an `-Auto` test took, and its speed in MiB/s
    #[derive(Clone, Copy)]
    struct Planned {
        test: &'static str,
        id: Option<&'static str>,
        name: &'static str,
        width: Option<u32>,
        mib_s: f64,
    }

    /// `test`, named for its width or with none, at `mib_s`
    fn planned(test: &'static str, mib_s: f64) -> Planned {
        Planned { test, id: None, name: test, width: None, mib_s }
    }

    /// The `-Auto` test `test`, resolved at `width` to `name`
    fn auto(test: &'static str, name: &'static str, width: u32, mib_s: f64) -> Planned {
        Planned { name, width: Some(width), ..planned(test, mib_s) }
    }

    /// A TM5 import's test `id`, `test` run as `name`
    fn tm5(test: &'static str, name: &'static str, id: &'static str, mib_s: f64) -> Planned {
        Planned { name, id: Some(id), ..planned(test, mib_s) }
    }

    /// A finished run of `file` (`results/<file>.json`): one cycle of `steps`, each 1 GiB at its speed, and its plan, with `left_out` the
    /// tests it left out, by name and why. Its memory spec is deterministic and its start fixed, so two runs differ only as given.
    fn run_of(file: &str, steps: &[Planned], left_out: &[(&str, &str)]) -> TestRunResult {
        use crate::run_context::{LeftOutTest, MemorySnapshot, RunConfigSnapshot, TestConfigSnapshot};
        let label = |p: &Planned| p.id.map_or(p.name.to_string(), |id| format!("{} (Test {id})", p.name));
        let tests = steps.iter().map(|p| TestConfigSnapshot {
            test: p.test.to_string(),
            id: p.id.map(str::to_string),
            name: p.name.to_string(),
            label: label(p),
            function: p.name.trim_end_matches("_A").to_string(),
            simd_width_bits: p.width,
            ..Default::default()
        });
        let mut result = TestRunResult::new(RunConfigSnapshot {
            memory: MemorySnapshot { spec_is_deterministic: true, ..Default::default() },
            tests: tests.collect(),
            tests_left_out: left_out.iter().map(|&(name, reason)| LeftOutTest { name: name.into(), reason: reason.into() }).collect(),
            ..Default::default()
        });
        (result.metadata.filename, result.metadata.start_time_utc) = (format!("results/{file}.json"), "2026-11-02 01:00:00 UTC".into());
        let summaries = steps.iter().enumerate().map(|(at, p)| {
            let ms = 1024.0 / p.mib_s * 1000.0;
            TestSummary {
                id: p.id.map(str::to_string),
                name: p.name.to_string(),
                label: label(p),
                timed_ms: ms,
                throughput_mib_s: p.mib_s,
                ..summary(at + 1, ms as u128, 1 << 30, 0)
            }
        });
        result.add_cycle(1, 10, summaries.collect(), None, false);
        result.finalize(std::time::Duration::from_secs(10));
        result
    }

    /// Each matched step of a comparison: its step in each run, and what matched them
    fn matched(comparison: &TestComparison) -> Vec<(usize, usize, &str, Option<&str>, usize)> {
        let steps = comparison.per_test_comparisons.iter();
        steps.map(|t| (t.baseline_step, t.step, t.test.as_str(), t.id.as_deref(), t.occurrence)).collect()
    }

    /// Each step only one plan has, with why the other left it out
    fn only_in(steps: &[crate::run_context::UnmatchedStep]) -> Vec<(usize, &str, Option<&str>)> {
        steps.iter().map(|s| (s.step, s.label.as_str(), s.left_out.as_deref())).collect()
    }

    /// TODO 72: one machine before and after an overclock runs one plan, so each step matches its own at its own step, and only the
    /// figures change: no plan changes, and the totals are like for like.
    #[test]
    fn a_comparison_of_one_plan_matches_each_step_to_its_own() {
        let plan = |speed: f64| [planned("Mem-StuckBit256", 1000.0 * speed), planned("Mem-MovingInv", 2000.0 * speed)];
        let comparison = TestComparison::of(run_of("before", &plan(1.0), &[]), run_of("after", &plan(1.1), &[]));
        assert!(!comparison.plan_changes.differ(), "{:?}", comparison.plan_changes);
        assert_eq!(matched(&comparison), [(1, 1, "Mem-StuckBit256", None, 1), (2, 2, "Mem-MovingInv", None, 1)]);
        assert!(comparison.per_test_comparisons.iter().all(|t| !t.settings_differ && (t.baseline_runs, t.runs) == (1, 1)));
        let changes = comparison.per_test_comparisons[1].changes.as_ref().expect("both ran it");
        assert!((changes.throughput_diff_percent - 10.0).abs() < 1e-9, "{changes:?}");
        let report = comparison.to_text_report();
        assert!(report.contains("\nPlan Changes: none, the same 2 steps in both\n\nOverall Performance Changes:\n  Runtime"), "{report}");
        assert!(
            report.contains("\n  Step 2. Mem-MovingInv - Duration: -47.0ms (-9.2%) ⬇, Throughput: +200.0 MiB/s (+10.0%) ⬆\n"),
            "{report}"
        );
    }

    /// TODO 72: a test one run left out (a CPU without AVX-512) is only in the other's plan, with why, and shifts no other test: the steps
    /// after it match their own a step earlier, where by position none of them matched, and nothing said so.
    #[test]
    fn a_test_one_run_left_out_shifts_no_other() {
        const LACKS: &str = "width 512 needs AVX-512, which this CPU lacks";
        let all = [
            planned("Mem-StuckBit256", 1000.0),
            planned("Mem-StuckBit512", 1500.0),
            planned("Mem-MovingInv", 2000.0),
            planned("Mem-Stride", 900.0),
        ];
        let without_512 = [all[0], all[2], all[3]];
        let comparison = TestComparison::of(run_of("avx512", &all, &[]), run_of("avx2", &without_512, &[("Mem-StuckBit512", LACKS)]));
        let plan = &comparison.plan_changes;
        assert_eq!(only_in(&plan.only_in_baseline), [(2, "Mem-StuckBit512", Some(LACKS))]);
        assert!(plan.only_in_current.is_empty() && plan.settings.is_empty(), "{plan:?}");
        assert_eq!(matched(&comparison), [
            (1, 1, "Mem-StuckBit256", None, 1),
            (3, 2, "Mem-MovingInv", None, 1),
            (4, 3, "Mem-Stride", None, 1)
        ]);
        assert!(comparison.per_test_comparisons.iter().all(|t| t.changes.as_ref().is_some_and(|c| c.throughput_diff_mib_s == 0.0)));
        let report = comparison.to_text_report();
        for line in [
            "\nPlan Changes:\n  Only in the baseline:\n    Step 2. Mem-StuckBit512 - left out of the current run: width 512 needs AVX-512, \
             which this CPU lacks\n\n",
            "\nOverall Performance Changes:\n  ⚠️  The plans differ (Plan Changes, above): these totals cover different work\n",
            "\n  Step 3 -> 2. Mem-MovingInv - Duration: +0.0ms (+0.0%) =, Throughput: +0.0 MiB/s (+0.0%) =\n",
        ] {
            assert!(report.contains(line), "{line:?} in:\n{report}");
        }
        // The other way round, the reason is the baseline's
        let swapped = TestComparison::of(run_of("avx2", &without_512, &[("Mem-StuckBit512", LACKS)]), run_of("avx512", &all, &[]));
        assert_eq!(only_in(&swapped.plan_changes.only_in_current), [(2, "Mem-StuckBit512", Some(LACKS))]);
        assert!(swapped.to_text_report().contains("    Step 2. Mem-StuckBit512 - left out of the baseline run: width 512"));
    }

    /// TODO 72: a TM5 import's test a cycle runs twice (`Test 1 ×2`) matches run for run, by its id and which of its runs it is, so another
    /// of the import's tests on the same function, disabled in one run, shifts neither run of it; a setting of it that differs shows once,
    /// and marks both its steps.
    #[test]
    fn a_test_a_cycle_runs_twice_matches_run_for_run() {
        let simple = |id, mib_s| tm5("Mem-SimpleV2-Auto", "Mem-SimpleV2-256_A", id, mib_s);
        let seal = tm5("Seal-Check", "Seal-Check", "0", 5000.0);
        let mut baseline = run_of("before", &[simple("1", 1000.0), seal, simple("5", 1100.0), simple("1", 1200.0)], &[]);
        let mut current = run_of("after", &[simple("1", 1010.0), seal, simple("1", 1212.0)], &[]);
        for (run, stride) in [(&mut baseline, "Stride(3cl/192B)"), (&mut current, "Stride(7cl/448B)")] {
            run.run_config.tests.iter_mut().filter(|t| t.id.as_deref() == Some("1")).for_each(|t| t.parameter = Some(stride.into()));
        }
        let comparison = TestComparison::of(baseline, current);
        let plan = &comparison.plan_changes;
        assert_eq!(only_in(&plan.only_in_baseline), [(3, "Mem-SimpleV2-256_A (Test 5)", None)]);
        assert!(plan.only_in_current.is_empty());
        let settings: Vec<_> = plan.settings.iter().map(|s| (s.step, s.label.as_str(), s.setting.as_str())).collect();
        assert_eq!(settings, [(1, "Mem-SimpleV2-256_A (Test 1)", "parameter")]);
        assert_eq!(matched(&comparison), [
            (1, 1, "Mem-SimpleV2-Auto", Some("1"), 1),
            (2, 2, "Seal-Check", Some("0"), 1),
            (4, 3, "Mem-SimpleV2-Auto", Some("1"), 2)
        ]);
        let differ: Vec<bool> = comparison.per_test_comparisons.iter().map(|t| t.settings_differ).collect();
        assert_eq!(differ, [true, false, true]);
        // Each run of it against its own: +1% both times
        let speeds: Vec<f64> =
            comparison.per_test_comparisons.iter().map(|t| t.changes.as_ref().unwrap().throughput_diff_percent).collect();
        assert!(speeds.iter().zip([1.0, 0.0, 1.0]).all(|(got, want)| (got - want).abs() < 1e-9), "{speeds:?}");
        let report = comparison.to_text_report();
        assert!(
            report.contains("    ⛔ Step 1. Mem-SimpleV2-256_A (Test 1): parameter  Stride(3cl/192B)  ->  Stride(7cl/448B)\n"),
            "{report}"
        );
        assert_eq!(report.matches("Stride(3cl/192B)").count(), 1, "once a test: {report}");
        assert!(report.contains("\n  Step 4 -> 3. Mem-SimpleV2-256_A (Test 1) - Duration: "), "{report}");
        assert!(report.contains("(+1.0%) ⬆, ⛔ settings differ\n"), "{report}");
    }

    /// TODO 72: machine to machine, an `-Auto` test runs at each one's widest width, under another name each: it matches as its plan names
    /// it, its width shows as a setting that differs (its implementation, which follows the width, not again), and its changes aren't like
    /// for like.
    #[test]
    fn an_auto_test_matches_at_two_widths() {
        let at = |width, name, mib_s| [auto("Mem-StuckBitAuto", name, width, mib_s), planned("Mem-MovingInv", 2000.0)];
        let comparison = TestComparison::of(
            run_of("zen5", &at(512, "Mem-StuckBit512_A", 1500.0), &[]),
            run_of("zen3", &at(256, "Mem-StuckBit256_A", 1000.0), &[]),
        );
        let plan = &comparison.plan_changes;
        assert!(plan.only_in_baseline.is_empty() && plan.only_in_current.is_empty(), "{plan:?}");
        let settings: Vec<_> =
            plan.settings.iter().map(|s| (s.step, s.label.as_str(), s.setting.as_str(), s.baseline.as_str(), s.current.as_str())).collect();
        assert_eq!(settings, [(1, "Mem-StuckBit256_A", "SIMD width", "512 bits", "256 bits")]);
        assert_eq!(matched(&comparison), [(1, 1, "Mem-StuckBitAuto", None, 1), (2, 2, "Mem-MovingInv", None, 1)]);
        let auto = &comparison.per_test_comparisons[0];
        assert_eq!(
            (auto.baseline_label.as_str(), auto.label.as_str(), auto.settings_differ),
            ("Mem-StuckBit512_A", "Mem-StuckBit256_A", true)
        );
        assert!(!comparison.per_test_comparisons[1].settings_differ);
        let report = comparison.to_text_report();
        assert!(report.contains("    ⛔ Step 1. Mem-StuckBit256_A: SIMD width  512 bits  ->  256 bits\n"), "{report}");
        assert!(!report.contains("implementation"), "{report}");
        assert!(report.contains("\n  Step 1. Mem-StuckBit512_A -> Mem-StuckBit256_A - Duration: "), "{report}");
        let table = comparison.per_test_table();
        let row = |r: usize| (table.rows[r][0].as_str(), table.rows[r][1].as_str(), table.rows[r][7].as_str());
        assert_eq!(row(0), ("1", "Mem-StuckBit512_A -> Mem-StuckBit256_A", "⛔ settings differ"));
        assert_eq!(row(1), ("2", "Mem-MovingInv", ""));
    }

    /// TODO 72: two plans (stability, then widths) match the tests both name, wherever each has them, and list the rest as only in one; an
    /// `-Auto` test and the same family named for a width are two tests. The run differences name the plans.
    #[test]
    fn two_plans_match_the_tests_both_have() {
        let stability = [
            auto("Mem-StuckBitAuto", "Mem-StuckBit256_A", 256, 1000.0),
            auto("Mem-SimpleV2-Auto", "Mem-SimpleV2-256_A", 256, 900.0),
            planned("Mem-MovingInv", 800.0),
        ];
        let widths = [
            planned("Mem-StuckBit128", 700.0),
            planned("Mem-StuckBit256", 1000.0),
            stability[0],
            planned("Mem-SimpleV2-128", 600.0),
            stability[1],
        ];
        let (mut baseline, mut current) = (run_of("stability", &stability, &[]), run_of("widths", &widths, &[]));
        (baseline.run_config.execution.plan, current.run_config.execution.plan) = (Some("stability".into()), Some("widths".into()));
        let comparison = TestComparison::of(baseline, current);
        let plan = &comparison.plan_changes;
        assert_eq!(only_in(&plan.only_in_baseline), [(3, "Mem-MovingInv", None)]);
        assert_eq!(only_in(&plan.only_in_current), [
            (1, "Mem-StuckBit128", None),
            (2, "Mem-StuckBit256", None),
            (4, "Mem-SimpleV2-128", None)
        ]);
        assert!(plan.settings.is_empty(), "{plan:?}");
        assert_eq!(matched(&comparison), [(1, 3, "Mem-StuckBitAuto", None, 1), (2, 5, "Mem-SimpleV2-Auto", None, 1)]);
        let row = comparison.run_differences.iter().find(|d| d.field == "Plan").expect("a Plan row");
        assert_eq!((row.baseline.as_str(), row.current.as_str(), row.invalidates), ("stability", "widths", false));
        let report = comparison.to_text_report();
        assert!(
            report.contains(
                "\n  Only in the current:\n    Step 1. Mem-StuckBit128\n    Step 2. Mem-StuckBit256\n    Step 4. Mem-SimpleV2-128\n"
            ),
            "{report}"
        );
    }

    /// TODO 72: a newer build that added a test to the plan: the new test is only in the current, and the tests after it match their own a
    /// step later. A step a run stopped before, its first cycle cut short, is in both plans with no figures to compare, and says so.
    #[test]
    fn a_test_a_newer_build_added_shifts_no_other() {
        let old = [planned("Mem-StuckBit256", 1000.0), planned("Mem-MovingInv", 800.0), planned("Mem-Stride", 900.0)];
        let new = [old[0], planned("Mem-Storm", 500.0), old[1], old[2]];
        let mut current = run_of("newer", &new, &[]);
        current.cycles[0].tests.pop();
        current.finalize(std::time::Duration::from_secs(10));
        let comparison = TestComparison::of(run_of("older", &old, &[]), current);
        let plan = &comparison.plan_changes;
        assert!(plan.only_in_baseline.is_empty() && plan.settings.is_empty(), "{plan:?}");
        assert_eq!(only_in(&plan.only_in_current), [(2, "Mem-Storm", None)]);
        assert_eq!(matched(&comparison), [
            (1, 1, "Mem-StuckBit256", None, 1),
            (2, 3, "Mem-MovingInv", None, 1),
            (3, 4, "Mem-Stride", None, 1)
        ]);
        let stride = &comparison.per_test_comparisons[2];
        assert_eq!((stride.baseline_runs, stride.runs, stride.changes.is_none()), (1, 0, true));
        let report = comparison.to_text_report();
        assert!(report.contains("\n  Only in the current:\n    Step 2. Mem-Storm\n\n"), "{report}");
        assert!(report.contains("\n  Step 2 -> 3. Mem-MovingInv - Duration: +0.0ms"), "{report}");
        assert!(report.contains("\n  Step 3 -> 4. Mem-Stride - not run in the current: it stopped before it\n"), "{report}");
        let table = comparison.per_test_table();
        assert_eq!(table.rows[2], ["3 -> 4", "Mem-Stride", "-", "", "-", "", "-", "not run in the current: it stopped before it"]);
    }

    /// TODO 72: `--compare-results`' text for one TM5 config on two machines, the second without AVX-512 and on a newer version of the
    /// config, as its golden (`testdata/console/comparison.txt`): the config's row among the run differences; the plan's changes, a test
    /// left out and why, a test only the newer config has, and each `-Auto` test's width; the totals' caveat; then each step both have,
    /// a test the cycle runs twice among them, at its step in each run, the second run of it one the current stopped before.
    #[test]
    fn a_comparison_writes_as_its_golden() {
        const LACKS: &str = "width 512 needs AVX-512, which this CPU lacks";
        let seal = tm5("Seal-Check", "Seal-Check", "0", 5000.0);
        let simple = |name, width, id, mib_s| Planned { width: Some(width), ..tm5("Mem-SimpleV2-Auto", name, id, mib_s) };
        let stuck_bit = tm5("Mem-StuckBit512", "Mem-StuckBit512", "2", 1500.0);
        let zen5 = [
            seal,
            simple("Mem-SimpleV2-512_A", 512, "1", 1200.0),
            stuck_bit,
            simple("Mem-SimpleV2-512_A", 512, "3", 1100.0),
            seal,
            simple("Mem-SimpleV2-512_A", 512, "1", 1250.0),
        ];
        let zen3 = [
            seal,
            simple("Mem-SimpleV2-256_A", 256, "1", 1000.0),
            simple("Mem-SimpleV2-256_A", 256, "3", 950.0),
            tm5("Mem-MovingInv", "Mem-MovingInv", "4", 800.0),
            seal,
            simple("Mem-SimpleV2-256_A", 256, "1", 1000.0),
        ];
        let (mut baseline, mut current) = (run_of("zen5", &zen5, &[]), run_of("zen3", &zen3, &[("Mem-StuckBit512", LACKS)]));
        current.cycles[0].tests.pop();
        current.finalize(std::time::Duration::from_secs(9));
        (baseline.run_config.config_name, current.run_config.config_name) = (Some("anta777".into()), Some("anta777 v2".into()));
        let report = TestComparison::of(baseline, current).to_text_report();
        let report: String = report
            .split_inclusive('\n')
            .map(|line| if line.starts_with("Comparison Time: ") { "Comparison Time: <time>\n" } else { line })
            .collect();
        crate::test_support::check("comparison", &report);
    }

    /// The per-cycle save on a long run (TODO 72): 32 threads, 16 steps (2 of them latency steps) and 50 sealed cycles, every step with its
    /// thread records, saved after each cycle as a run of cycles of a minute or more saves. Its figures are worked out as a run's are, a
    /// time from a `Duration`, a latency from cycles over the TSC's GHz, a speed from bytes over time, so they have a run's digits. Prints
    /// the final file's size, pretty and compact, the time to serialize and to save it, and what the run writes in all; the figures are in
    /// doc/todo/72-results-console-parity.md.
    /// `cargo test --release -- --ignored a_long_runs_results_file --nocapture`
    #[test]
    #[ignore = "a measurement: run it by name"]
    fn a_long_runs_results_file() {
        use std::time::{Duration, Instant};

        use crate::ops::Op;
        const THREADS: usize = 32;
        const STEPS: usize = 16;
        const CYCLES: u32 = 50;
        let ms = |nanos: u64| Duration::from_nanos(nanos).as_secs_f64() * 1000.0;
        let ns = |cycles: f64| cycles / 4.299_874;
        let (_, mut result) = written_before_todo_72();
        result.cycles.clear();
        let record = |thread: usize, step: usize, latency: bool| ThreadStepRecord {
            thread,
            cpu: Some(thread * 2),
            core: Some(thread),
            node: Some((thread / 16) as u32),
            bytes: 1_073_741_824 + 4096 * thread as u64,
            ms: ms(4_123_456_789 + 1_000_003 * thread as u64),
            errors: 0,
            operations: 134_217_728 + step as u64,
            cycles: 3,
            latency: latency.then(|| ThreadLatency {
                min_ns: ns(301.5 + thread as f64),
                p50_ns: ns(311.9),
                p99_ns: ns(365.8),
                spread: ns(328.1) / ns(302.9),
                ..Default::default()
            }),
            ..Default::default()
        };
        let step = |n: usize| {
            let latency = n > STEPS - 2;
            let mut ops = crate::ops::OpTally::default();
            ops.add(Op::SealCheck, Duration::from_nanos(350_123_457), 32 << 30);
            ops.add(Op::SealFill, Duration::from_nanos(420_987_654), 32 << 30);
            let timed_ms = ms(4_155_456_789 + n as u64);
            TestSummary {
                timed_ms,
                operations: 4_294_967_296 + n as u64,
                ops,
                throughput_mib_s: (32u64 << 30) as f64 / MB_F64 / (timed_ms / 1000.0),
                latency_samples: latency.then_some(64_000),
                latency_p50_ns: latency.then(|| ns(311.9)),
                latency_p99_ns: latency.then(|| ns(365.8)),
                latency_spread: latency.then(|| ns(328.1) / ns(302.9)),
                threads: (0..THREADS).map(|thread| record(thread, n, latency)).collect(),
                ..summary(n, 4_200, 32 << 30, 0)
            }
        };
        let seal = CycleSeal {
            seal_ms: 3_410,
            seal_bytes: 32 << 30,
            between_steps_ms: 900,
            final_check_ms: 3_380,
            final_check_bytes: 32 << 30,
            ..Default::default()
        };
        let (mut written, mut serializing) = (0usize, Duration::ZERO);
        for cycle in 1..=CYCLES {
            result.add_cycle(cycle, 75, (1..=STEPS).map(step).collect(), Some(seal.clone()), false);
            result.finalize(Duration::from_secs(75 * cycle as u64));
            result.overall_stats.in_progress = true;
            let start = Instant::now();
            written += serde_json::to_string_pretty(&result).unwrap().len();
            serializing += start.elapsed();
        }
        result.overall_stats.in_progress = false;
        let start = Instant::now();
        let pretty = serde_json::to_string_pretty(&result).unwrap();
        let pretty_time = start.elapsed();
        let compact = serde_json::to_string(&result).unwrap();
        let mut without_threads = result.clone();
        without_threads.cycles.iter_mut().flat_map(|c| &mut c.tests).for_each(|t| t.threads.clear());
        let without_threads = serde_json::to_string_pretty(&without_threads).unwrap().len();
        let dir = TempDir::new("long-run");
        let path = dir.file("result.json");
        let start = Instant::now();
        result.save_atomic(&path).unwrap();
        let save_time = start.elapsed();
        let records = THREADS * STEPS * CYCLES as usize;
        let mb = |bytes: usize| bytes as f64 / 1e6;
        println!("{THREADS} threads x {STEPS} steps x {CYCLES} cycles = {records} thread records");
        println!(
            "final file: pretty {:.2} MB ({:.2} MB without the thread records, {} B a record), compact {:.2} MB",
            mb(pretty.len()),
            mb(without_threads),
            (pretty.len() - without_threads) / records,
            mb(compact.len())
        );
        println!(
            "final save: to_string_pretty {:.1} ms, save_atomic {:.1} ms",
            pretty_time.as_secs_f64() * 1e3,
            save_time.as_secs_f64() * 1e3
        );
        println!("over the run: {:.1} MB written by {CYCLES} saves, {:.0} ms serializing", mb(written), serializing.as_secs_f64() * 1e3);
    }
}
