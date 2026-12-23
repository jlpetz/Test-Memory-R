//! Pure data structures for reporting - no formatting or presentation logic
//! These structures represent the "what" of reporting, not the "how"

/// System information report data
#[derive(Debug, Clone)]
pub struct SystemInfoReport {
    pub cpu_info: CpuInfo,
    pub cache_info: CacheInfo,
    pub tsc_info: TscCalibrationInfo,
    /// The cache calibration the run takes from tmr-cfg.json, this machine's (TODO 22), which the cache table shows beside CPUID's sizes;
    /// none under `calibrate=off`, with none of this machine's stored, or when the run measures one before its tests
    /// (`session::calibration_shown`)
    pub calibration: Option<crate::calibration::CalibrationResults>,
}

/// TSC (Time Stamp Counter) calibration information
#[derive(Debug, Clone)]
pub struct TscCalibrationInfo {
    pub frequency_ghz: f64,
    pub detection_method: String,
    pub is_invariant: bool,
    pub confidence_percent: f64,
    pub samples: u32,
    pub calibration_time_ms: u64,
    pub std_dev_ghz: f64,
    pub converged: bool,
}

/// CPU information
#[derive(Debug, Clone)]
pub struct CpuInfo {
    pub brand: String,
    pub vendor: String,
    pub family: u32,
    pub model: u32,
    pub stepping: u32,
    pub physical_cores: usize,
    pub logical_cores: usize,
    pub has_hyperthreading: bool,
    pub simd_capabilities: Vec<String>,
}

/// Cache information
#[derive(Debug, Clone)]
pub struct CacheInfo {
    pub l1_data_total: u64,
    pub l1_instruction_total: u64,
    pub l2_total: u64,
    pub l3_total: u64,
    pub per_core_l1d: u64,
    pub per_core_l1i: u64,
    pub per_core_l2: u64,
    pub cache_line_size: u64,
    pub detection_method: String,
}

/// Thread timing deviation report
///
/// The WHEA counts sit at report level, not on `ThreadTiming`, because WHEA events are system-wide: nothing in the event identifies the
/// core that faulted (the XML's `Execution ProcessID` is the logging service). They are carried here so the table's aggregate row can show
/// them in the `WHEA` column and fail even when every thread row is clean — otherwise a WHEA-only failure shows a table of zeros under a
/// failing topline, and the table is not self-contained once it is rendered anywhere other than directly under that topline. Same reasoning
/// applies to the three `PerformanceBy*Report`s below.
#[derive(Debug, Clone)]
pub struct ThreadTimingReport {
    /// Unavailable for a compact result which retained only its erring workers.
    pub average_elapsed_ms: Option<u128>,
    pub thread_timings: Vec<ThreadTiming>,
    /// WHEA events during this test (the delta across it, not the run total).
    pub whea: crate::whea::WheaCounts,
}

/// Individual thread timing data
#[derive(Debug, Clone)]
pub struct ThreadTiming {
    pub thread_id: usize,
    pub cpu_id: Option<usize>,
    pub physical_core_id: Option<usize>,
    pub numa_node: Option<u32>,
    pub runtime_ms: u128,
    pub deviation_ms: i128,
    pub data_bytes: u64,
    pub deviation_data_bytes: i128,
    pub throughput_mib_s: f64,
    pub deviation_speed_mib_s: f64,
    pub errors: u64,
    pub cycles_completed: u32,
}

/// Performance statistics by thread
#[derive(Debug, Clone)]
pub struct PerformanceByThreadReport {
    pub threads: Vec<ThreadPerformance>,
    /// False under `--disable-pinning`: the CPU columns then only say which NUMA node a thread's memory came from, not where it ran.
    pub pinned: bool,
    /// WHEA events for the whole run — see [`ThreadTimingReport`] for why this is not per-thread.
    pub whea: crate::whea::WheaCounts,
}

/// Individual thread performance
#[derive(Debug, Clone)]
pub struct ThreadPerformance {
    pub thread_id: usize,
    pub cpu_id: usize,
    pub physical_core_id: usize,
    pub numa_node: u32,
    pub total_time_ms: u128,
    pub total_bytes: u64,
    pub throughput_mib_s: f64,
    pub total_errors: u64,
}

/// Performance statistics by CPU
#[derive(Debug, Clone)]
pub struct PerformanceByCpuReport {
    pub cpus: Vec<CpuPerformance>,
    /// WHEA events for the whole run — see [`ThreadTimingReport`] for why this is not per-CPU.
    pub whea: crate::whea::WheaCounts,
}

/// Individual CPU performance
#[derive(Debug, Clone)]
pub struct CpuPerformance {
    pub cpu_id: usize,
    pub physical_core_id: usize,
    pub numa_node: u32,
    pub total_time_ms: u128,
    pub total_bytes: u64,
    pub throughput_mib_s: f64,
    pub total_errors: u64,
}

/// Performance statistics by physical core
#[derive(Debug, Clone)]
pub struct PerformanceByPhysicalCoreReport {
    pub cores: Vec<PhysicalCorePerformance>,
    /// WHEA events for the whole run — see [`ThreadTimingReport`] for why this is not per-core.
    pub whea: crate::whea::WheaCounts,
}

/// Individual physical core performance
#[derive(Debug, Clone)]
pub struct PhysicalCorePerformance {
    pub core_id: usize,
    pub logical_cpus: Vec<usize>,
    pub total_time_ms: u128,
    pub total_bytes: u64,
    pub throughput_mib_s: f64,
    pub total_errors: u64,
}

/// CPU topology display report
#[derive(Debug, Clone)]
pub struct CpuTopologyReport {
    pub cpus: Vec<CpuTopologyEntry>,
    pub summary: TopologySummary,
    /// See [`PerformanceByThreadReport::pinned`].
    pub pinned: bool,
    /// `cpu-stride=`, which takes the cores by number; without it the threads take them in their ranked order (TODO 108)
    pub stride: Option<String>,
}

/// Individual CPU topology entry
#[derive(Debug, Clone)]
pub struct CpuTopologyEntry {
    pub logical_cpu: usize,
    pub physical_core: usize,
    pub core_type: String,
    /// Windows' priority for the core, the CPU set's SchedulingClass, which ranks it (TODO 108)
    pub priority: u8,
    /// The cores sharing its L3, numbered from the lowest core up
    pub l3_group: usize,
    pub threads_on_core: usize,
    pub numa_node: u32,
    pub is_hyperthreaded: bool,
    pub status: String,
    pub thread_id: Option<usize>,
}

/// CPU topology summary information
#[derive(Debug, Clone)]
pub struct TopologySummary {
    pub is_hybrid: bool,
    pub total_logical: usize,
    pub total_physical: usize,
    pub performance_cores: usize,
    pub efficiency_cores: usize,
    pub performance_logical: usize,
    pub efficiency_logical: usize,
    pub assigned_count: usize,
    pub available_count: usize,
    pub skipped_count: usize,
    pub smt_excluded_count: usize,
}

/// Test configuration report showing all tests and their settings
#[derive(Debug, Clone)]
pub struct TestConfigurationReport {
    pub suite_timing: String,
    pub test_count: usize,
    /// Steps per cycle: more than `test_count` when a test repeats (TODO 74)
    pub step_count: usize,
    /// The run is sealed: the table gets a Seal column
    pub sealed: bool,
    pub tests: Vec<TestConfigurationEntry>,
    /// Lines printed under the table: what a TM5 import's window does, and every chunk the thread's memory made smaller than its spec asks
    /// for (TODO 76)
    pub notes: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct TestConfigurationEntry {
    pub number: usize,
    pub name: String,
    pub timing: String,
    /// `W×(T+V)` per chunk: write/read cycles × (test ops + verifies), or `-` when the test ignores them
    pub per_chunk: String,
    pub parameter: String,
    /// The extent spec, with its per-thread size once the thread memory is known
    pub extent_mode: String,
    /// The resolved chunk, its count and overlap, once the thread memory is known
    pub chunk_mode: String,
    /// How the test takes the seal: ✓, data, check or – (empty in an unsealed run)
    pub seal: String,
}

/// Cycle completion report
#[derive(Debug, Clone)]
pub struct CycleReport {
    pub cycle_number: u32,
    pub duration_secs: u32,
    pub test_performances: Vec<TestPerformanceEntry>,
}

#[derive(Debug, Clone)]
pub struct TestPerformanceEntry {
    pub number: usize,
    pub name: String,
    pub duration_secs: f64,
    pub data_processed_gib: f64,
    pub throughput_mib_s: f64,
    #[expect(dead_code, reason = "the per-cycle report is kept to be revived, not deleted (TODO 69 F)")]
    pub throughput_gib_s: f64,
    pub errors: u64,
    /// OS-reported hardware errors during this test, and the corrected subset (see whea.rs).
    pub whea_total: u64,
    pub whea_corrected: u64,
}

/// Final test summary report
#[derive(Debug, Clone)]
pub struct FinalTestSummaryReport {
    /// Run-wide live sensor counts, keyed by provider. Results saved before these counts were collected have no entries.
    pub feed_reliability: std::collections::BTreeMap<String, crate::hardware::FeedReliability>,
    pub total_runtime: String, // Fixed format: "HH:MM:SS"
    pub cycles_completed: usize,
    pub total_data_processed_gib: f64,
    pub overall_throughput_mib_s: f64,
    pub overall_throughput_gib_s: f64,
    pub total_errors: u64,
    /// OS-reported hardware errors for the whole run, and the corrected subset (see whea.rs).
    pub whea_total: u64,
    pub whea_corrected: u64,
    /// False when WHEA monitoring never started, so the zero counts are not mistaken for a pass.
    pub whea_monitored: bool,
    /// One row per test, its steps' figures combined (TODO 74)
    pub per_test_summaries: Vec<TestSummaryEntry>,
    /// The seal's run-wide stages, in a sealed run (TODO 74)
    pub seal: Option<SealStagesSummary>,
    /// The steps that found errors, in cycle order; empty on a clean run (TODO 74)
    pub errors_by_step: Vec<StepErrorsEntry>,
    /// The bits that failed the tests' own checks, and the seal's (TODO 97)
    pub failing_bits: crate::failing_bits::FailingBits,
    pub seal_failing_bits: crate::failing_bits::FailingBits,
    /// The run's work around its tests, one row per operation in `ops::Op::ALL` (TODO 90)
    pub intermediate: Vec<IntermediateEntry>,
    /// Its bandwidth and latency a cache tier, and memory's latency under load, when steps that fill them ran (TODO 119)
    pub perf: Option<super::perf::PerfSummary>,
    /// Measurements for the graphical report, including the distinct small and full DRAM working sets.
    pub chart: super::perf::charts::ChartRun,
}

impl FinalTestSummaryReport {
    /// Whether any test ran: a cycle, a partial one too, holds a step's figures. With none, as in a results file from the end of setup
    /// (TODO 72) or a run stopped before its first step, a run without errors didn't pass: it tested nothing, as its verdict says
    /// (`RunStatus::NotRun`).
    pub fn tested(&self) -> bool {
        self.cycles_completed > 0
    }

    /// The run's errors, its tests', the seal's and WHEA's (TODO 109): the seal's are what its checks before the steps' chunks and before
    /// the steps found (each test's `seal_errors`) and its final checks
    pub fn errors(&self) -> crate::progress::ErrorCounts {
        let seal = self
            .seal
            .as_ref()
            .map_or(0, |seal| seal.final_check_errors + self.per_test_summaries.iter().map(|test| test.seal_errors).sum::<u64>());
        let whea = crate::whea::WheaCounts { total: self.whea_total, corrected: self.whea_corrected };
        crate::progress::ErrorCounts { test: self.total_errors.saturating_sub(seal), seal, whea, sealed: self.seal.is_some() }
    }
}

/// One operation over the run: `None` time when the run did none of it, `None` bytes when its bytes mean nothing (a chain build).
#[derive(Debug, Clone)]
pub struct IntermediateEntry {
    pub name: &'static str,
    pub secs: Option<f64>,
    pub bytes: Option<u64>,
}

/// The seal over the run, in a sealed run (TODO 74): its time and data are the Intermediate Operations table's.
#[derive(Debug, Clone)]
pub struct SealStagesSummary {
    /// The final checks' errors (TM5 numbers them 0)
    pub final_check_errors: u64,
}

/// A step that found errors (TODO 74).
#[derive(Debug, Clone)]
pub struct StepErrorsEntry {
    pub step: usize,
    pub label: String,
    pub errors: u64,
    pub seal_errors: u64,
}

#[derive(Debug, Clone)]
pub struct TestSummaryEntry {
    pub name: String,
    /// Times it ran: its steps per cycle, over the cycles
    pub runs: u64,
    /// What the seal checks before its chunks found (TODO 74)
    pub seal_errors: u64,
    pub average_duration_secs: f64,
    /// Per-cycle *average*, like duration and throughput. Only errors and WHEA are summed.
    pub average_data_gib: f64,
    pub average_throughput_mib_s: f64,
    pub total_errors: u64,
    /// The bits that failed its own checks, over its runs (TODO 97)
    pub failing_bits: crate::failing_bits::FailingBits,
    // WHEA counts summed over every cycle this test ran in (see whea.rs).
    pub whea_total: u64,
    pub whea_corrected: u64,
    // Latency metrics (Some for latency tests, None for other tests)
    pub latency_samples: Option<u64>,
    pub latency_p5_ns: Option<f64>,
    pub latency_p10_ns: Option<f64>,
    pub latency_p25_ns: Option<f64>,
    pub latency_p50_ns: Option<f64>,
    pub latency_p75_ns: Option<f64>,
    pub latency_p90_ns: Option<f64>,
    pub latency_p95_ns: Option<f64>,
    pub latency_p99_ns: Option<f64>,
    pub latency_p99_9_ns: Option<f64>,
    pub latency_spread: Option<f64>, // P95/P5 ratio
}

/// Consolidated memory report combining current status and allocation planning
#[derive(Debug, Clone)]
pub struct ConsolidatedMemoryReport {
    // System memory information
    pub total_installed_bytes: u64,
    pub total_physical_bytes: u64,
    pub available_physical_bytes: u64,
    pub used_physical_bytes: u64,
    pub total_virtual_bytes: u64,
    pub memory_load_percent: u32,

    // Allocation planning information, as in `AllocationResult`
    pub reference_bytes: u64,
    pub reference_name: &'static str,
    pub requested_reserve_bytes: u64,
    pub target_bytes: Option<u64>,
    pub raw_allocation_bytes: u64,
    pub thread_count: usize,
    pub per_thread_raw_bytes: u64,
    pub rounding_step_bytes: u64,
    pub rounding_direction: String,
    /// The step and direction asked for, when they would have passed the reference figure
    pub rounding_asked: Option<(u64, String)>,
    pub per_thread_bytes: u64,
    pub allocation_bytes: u64,
    pub reserve_bytes: u64,

    // Warnings
    pub warnings: Vec<String>,
}

/// The allocation report (TODO 81): what each thread got, by node, page size and request, and how evenly. Built from the stitched
/// allocator's record of every request.
#[derive(Debug, Clone)]
pub struct AllocationReport {
    pub allocator: String,
    pub elapsed: std::time::Duration,
    /// The machine's: with one, nothing can be remote and the report says so instead.
    pub numa_nodes: u32,
    /// By thread id.
    pub threads: Vec<AllocationThread>,
    /// By home node; threads with no node last.
    pub nodes: Vec<AllocationNode>,
    /// Every request, grouped: largest page size first, then node, then the largest request.
    pub commit_groups: Vec<CommitGroup>,
    /// One per dimension, in `FairnessDimension::ALL` order.
    pub fairness: Vec<DimensionFairness>,
    /// How the run's 4 KiB pages are held, locked or pageable (TODO 131, `minpage=`); `None` when it has none
    pub regular: Option<crate::memory::allocator::RegularPages>,
}

#[derive(Debug, Clone)]
pub struct AllocationThread {
    pub thread_id: usize,
    pub numa_node: Option<u32>,
    pub target_bytes: u64,
    pub allocated_bytes: u64,
    pub huge_bytes: u64,
    pub large_bytes: u64,
    pub regular_bytes: u64,
    /// 1 GiB and 2 MiB pages from a node other than the thread's own, which the requests named strictly. 4 KiB pages only prefer the home
    /// node and count as local.
    pub remote_bytes: u64,
    /// Every request, in the order made: the allocator's record, moved here.
    pub commits: Vec<crate::memory::stitched::Commit>,
}

/// One home node's threads, summed.
#[derive(Debug, Clone)]
pub struct AllocationNode {
    pub numa_node: Option<u32>,
    pub threads: usize,
    pub target_bytes: u64,
    pub allocated_bytes: u64,
    pub huge_bytes: u64,
    pub large_bytes: u64,
    pub regular_bytes: u64,
    /// What this node's threads got from other nodes.
    pub remote_bytes: u64,
    pub requests: usize,
    pub refused: usize,
}

/// The requests of one size, page size and node, from threads on one home node.
#[derive(Debug, Clone)]
pub struct CommitGroup {
    pub bytes: u64,
    pub page: crate::memory::allocator::PageSizeLevel,
    /// The node the requests named.
    pub numa_node: Option<u32>,
    /// The home node of the threads that made them; differs from `numa_node` when remote.
    pub home_node: Option<u32>,
    pub granted: usize,
    pub refused: usize,
    /// Threads that made at least one.
    pub threads: usize,
    pub granted_bytes: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FairnessDimension {
    Allocated,
    Huge,
    Large,
    Regular,
    Remote,
    /// Requests made, granted or refused: many is a thread fed in small pieces.
    Requests,
}

impl FairnessDimension {
    pub const ALL: [FairnessDimension; 6] = [
        FairnessDimension::Allocated,
        FairnessDimension::Huge,
        FairnessDimension::Large,
        FairnessDimension::Regular,
        FairnessDimension::Remote,
        FairnessDimension::Requests,
    ];
}

/// How far a thread's value is from the others', and whether that's worth a look.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum FairnessFlag {
    Fine,
    /// 🟡: slower or uneven, still tested.
    Notice,
    /// ⚠️: short of its share, or mostly remote.
    Warn,
}

/// One dimension across the threads.
#[derive(Debug, Clone)]
pub struct DimensionFairness {
    pub dimension: FairnessDimension,
    /// In `AllocationReport::threads` order.
    pub cells: Vec<FairnessCell>,
    /// Over every thread: bytes, except Requests, a count.
    pub min: f64,
    pub median: f64,
    pub max: f64,
}

/// One thread on one dimension, in its unit: bytes, except Requests, a count.
#[derive(Debug, Clone, Copy)]
pub struct FairnessCell {
    /// From the median of the other threads; 0 with no other threads.
    pub deviation: f64,
    pub flag: FairnessFlag,
    /// What ranks this cell for the summary's Worst column: higher is worse, 0 is nothing to show.
    pub badness: f64,
}

// Note: CacheLatencyReport was removed - --cache-latency now uses LatencyTestSummaryReport

/// Multi-threaded latency test summary report
/// Aggregates results from all threads for each cache level tested
#[derive(Debug, Clone)]
pub struct LatencyTestSummaryReport {
    pub levels_tested: Vec<LatencyLevelSummary>,
}

/// Summary of latency measurements for a single cache level across all threads
#[derive(Debug, Clone)]
pub struct LatencyLevelSummary {
    pub total_samples: Option<usize>,
    pub per_thread_results: Vec<LatencyThreadResult>,
    pub consolidated: LatencyPercentiles, // Consolidated across all threads
}

/// Per-thread latency results
#[derive(Debug, Clone)]
pub struct LatencyThreadResult {
    pub thread_id: usize,
    pub cpu_id: Option<usize>,
    pub sample_count: Option<usize>,
    pub percentiles: LatencyPercentiles,
}

/// Missing measurements in earlier recordings share the same table and stay distinguishable from measured zeros.
#[derive(Debug, Clone, Default)]
pub struct LatencyPercentiles {
    pub min_ns: Option<f64>,
    pub p5_ns: Option<f64>,
    pub p10_ns: Option<f64>,
    pub p25_ns: Option<f64>,
    pub p50_ns: Option<f64>,
    pub p75_ns: Option<f64>,
    pub p90_ns: Option<f64>,
    pub p95_ns: Option<f64>,
    pub p99_ns: Option<f64>,
    pub p99_9_ns: Option<f64>,
    pub spread_ratio: Option<f64>,
}

// Note: CacheLatencyLevel was removed - --cache-latency now uses LatencyLevelSummary

/// Generic table data for rendering
#[derive(Debug, Clone)]
pub struct TableData {
    pub title: Option<String>,
    pub headers: Vec<TableHeader>,
    pub rows: Vec<Vec<String>>,
    pub footer: Option<String>,
    /// A headline table (TODO 119's grid): the window draws it larger, its first column strong and its rows striped. The console draws it
    /// as any other.
    pub emphasis: bool,
}

/// Table header with alignment
#[derive(Debug, Clone)]
pub struct TableHeader {
    pub text: String,
    pub alignment: ColumnAlignment,
}

/// Column alignment options
#[derive(Debug, Clone, Copy)]
pub enum ColumnAlignment {
    Left,
    Center,
    Right,
    /// Cells contain aligned fields. Draw them left-aligned in a fixed-width font to preserve their spacing.
    FixedWidth,
}

impl TableHeader {
    pub fn new(text: impl Into<String>, alignment: ColumnAlignment) -> Self {
        Self { text: text.into(), alignment }
    }
}

impl Default for TableData {
    fn default() -> Self {
        Self::new()
    }
}

impl TableData {
    pub fn new() -> Self {
        Self { title: None, headers: Vec::new(), rows: Vec::new(), footer: None, emphasis: false }
    }

    pub fn with_emphasis(mut self) -> Self {
        self.emphasis = true;
        self
    }

    pub fn with_title(mut self, title: impl Into<String>) -> Self {
        self.title = Some(title.into());
        self
    }

    pub fn add_header(mut self, text: impl Into<String>, alignment: ColumnAlignment) -> Self {
        self.headers.push(TableHeader::new(text, alignment));
        self
    }

    pub fn add_row(mut self, row: Vec<String>) -> Self {
        self.rows.push(row);
        self
    }

    pub fn with_footer(mut self, footer: impl Into<String>) -> Self {
        self.footer = Some(footer.into());
        self
    }
}
