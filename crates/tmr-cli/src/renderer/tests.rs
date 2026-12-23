//! Goldens of the Reporter's methods, each from a fixed model (TODO 29): the bytes the console gets, the console renderer's text, so the
//! split's move of the renderer can be shown to keep them. The models that take the engine's code to build are the engine's fixtures
//! (`tmr::test_support`): the CPU topology, the memory plan, the test plan, the allocation report and the final summary. `report_cycle`
//! has none: nothing calls it (it is kept to be revived, TODO 69 F).

use tmr::frontend::{
    CacheInfo, CpuInfo, CpuPerformance, CpuTopologyReport, LatencyLevelSummary, LatencyPercentiles, LatencyTestSummaryReport,
    LatencyThreadResult, PerformanceByCpuReport, PerformanceByPhysicalCoreReport, PerformanceByThreadReport, PhysicalCorePerformance,
    Reporter, SystemInfoReport, ThreadPerformance, ThreadTiming, ThreadTimingReport, TscCalibrationInfo, WheaCounts,
};
use tmr::test_support;

use super::ConsoleRenderer;
use crate::golden::{capture, check};

/// The report as the console shows it, on a console, its colours and bold in: in a capture, which sets the console flag, and so in turn
/// with the captures (`golden.rs`). A report prints nothing; what building an engine's model logs is dropped.
fn rendered(report: impl FnOnce(&mut Reporter<ConsoleRenderer>) -> crate::Result<()>) -> (crate::Result<()>, String) {
    capture(|| crate::render::rendered(report)).0
}

const KIB: u64 = 1 << 10;
const MIB: u64 = 1 << 20;
const GIB: u64 = 1 << 30;

/// A 6-core box with SMT, as `build_system_info_report` makes it.
#[test]
fn system_info() {
    let (result, text) = rendered(|reporter| reporter.report_system_info(&system_info_report()));
    result.unwrap();
    check("report_system_info", &text);
}

/// The same box with its cache calibration (TODO 22, `tmr::test_support::cache_calibration`): the cache table's Calibrated and Latency
/// columns beside CPUID's, its L1, L2 and L3 paired as the calibration's own table pairs them, its DRAM and FullDRAM rows, and under it
/// when and on what pages it was measured, two threads a core, and the L3 a thread reaches alone and with 12 sharing it.
#[test]
fn system_info_calibrated() {
    let report = SystemInfoReport { calibration: Some(test_support::cache_calibration()), ..system_info_report() };
    let (result, text) = rendered(|reporter| reporter.report_system_info(&report));
    result.unwrap();
    check("report_system_info_calibrated", &text);
}

/// `system_info`'s: a 6-core box with SMT. Setup's event has it too (`render`'s goldens).
pub(crate) fn system_info_report() -> SystemInfoReport {
    SystemInfoReport {
        cpu_info: CpuInfo {
            brand: "AMD Ryzen 5 8600G w/ Radeon 760M Graphics".to_string(),
            vendor: "AuthenticAMD".to_string(),
            family: 25,
            model: 117,
            stepping: 2,
            physical_cores: 6,
            logical_cores: 12,
            has_hyperthreading: true,
            simd_capabilities: ["SSE2", "AVX", "AVX2", "AVX-512F", "AVX-512BW"].map(String::from).to_vec(),
        },
        cache_info: CacheInfo {
            l1_data_total: 192 * KIB,
            l1_instruction_total: 192 * KIB,
            l2_total: 6 * MIB,
            l3_total: 16 * MIB,
            per_core_l1d: 32 * KIB,
            per_core_l1i: 32 * KIB,
            per_core_l2: MIB,
            cache_line_size: 64,
            detection_method: "CPUID leaf 0x8000001D".to_string(),
        },
        tsc_info: TscCalibrationInfo {
            frequency_ghz: 4.299_874,
            detection_method: "CPUID 0x15".to_string(),
            is_invariant: true,
            confidence_percent: 99.0,
            samples: 12,
            calibration_time_ms: 240,
            std_dev_ghz: 0.000_012,
            converged: true,
        },
        calibration: None,
    }
}

/// A step's threads, one slower and one with errors, and a WHEA event during the step: the WHEA column shows only then.
#[test]
fn thread_timing() {
    let timing = |thread_id, cpu_id, runtime_ms, deviation_ms, errors| ThreadTiming {
        thread_id,
        cpu_id: Some(cpu_id),
        physical_core_id: Some(cpu_id / 2),
        numa_node: Some(0),
        runtime_ms,
        deviation_ms,
        data_bytes: 4 * GIB,
        deviation_data_bytes: 0,
        throughput_mib_s: 4096.0 * 1000.0 / runtime_ms as f64,
        deviation_speed_mib_s: 0.0,
        errors,
        cycles_completed: 1,
    };
    let report = ThreadTimingReport {
        average_elapsed_ms: Some(1250),
        thread_timings: vec![timing(1, 2, 1400, 150, 0), timing(0, 0, 1100, -150, 3)],
        whea: WheaCounts { total: 1, corrected: 1 },
    };
    let (result, text) = rendered(|reporter| reporter.report_thread_timing(&report));
    result.unwrap();
    check("report_thread_timing", &text);
}

/// Unpinned, so the CPU columns are flagged, with no WHEA.
#[test]
fn performance_by_thread() {
    let thread = |thread_id, cpu_id, total_time_ms, total_errors| ThreadPerformance {
        thread_id,
        cpu_id,
        physical_core_id: cpu_id / 2,
        numa_node: 0,
        total_time_ms,
        total_bytes: 24 * GIB,
        throughput_mib_s: 24.0 * 1024.0 * 1000.0 / total_time_ms as f64,
        total_errors,
    };
    let report = PerformanceByThreadReport {
        threads: vec![thread(0, 0, 61_500, 0), thread(1, 2, 63_250, 2)],
        pinned: false,
        whea: WheaCounts::default(),
    };
    let (result, text) = rendered(|reporter| reporter.report_performance_by_thread(&report));
    result.unwrap();
    check("report_performance_by_thread", &text);
}

#[test]
fn performance_by_cpu() {
    let cpu = |cpu_id, total_time_ms| CpuPerformance {
        cpu_id,
        physical_core_id: cpu_id / 2,
        numa_node: 0,
        total_time_ms,
        total_bytes: 24 * GIB + 512 * MIB,
        throughput_mib_s: 24.5 * 1024.0 * 1000.0 / total_time_ms as f64,
        total_errors: 0,
    };
    let report = PerformanceByCpuReport { cpus: vec![cpu(0, 61_500), cpu(2, 3_725_000)], whea: WheaCounts { total: 2, corrected: 1 } };
    let (result, text) = rendered(|reporter| reporter.report_performance_by_cpu(&report));
    result.unwrap();
    check("report_performance_by_cpu", &text);
}

#[test]
fn performance_by_physical_core() {
    let core = |core_id, logical_cpus: &[usize], total_time_ms, total_errors| PhysicalCorePerformance {
        core_id,
        logical_cpus: logical_cpus.to_vec(),
        total_time_ms,
        total_bytes: 48 * GIB,
        throughput_mib_s: 48.0 * 1024.0 * 1000.0 / total_time_ms as f64,
        total_errors,
    };
    let report = PerformanceByPhysicalCoreReport {
        cores: vec![core(0, &[0, 1], 123_000, 0), core(1, &[2, 3], 126_500, 1)],
        whea: WheaCounts::default(),
    };
    let (result, text) = rendered(|reporter| reporter.report_performance_by_physical_core(&report));
    result.unwrap();
    check("report_performance_by_physical_core", &text);
}

/// A Ryzen 5 8500G under core-priority=hybrid, `cputype=cores skip-cores=1 cpus=60%` (`tmr::test_support`, the selection's own code): a
/// Zen 4c core skipped, the last in the core order, SMT siblings left out, two cores free.
#[test]
fn cpu_topology() {
    let (result, text) = rendered(|reporter| reporter.report_cpu_topology(&cpu_topology_report()));
    result.unwrap();
    check("report_cpu_topology", &text);
}

/// An m8a.4xlarge, 16 cores in two L3 groups, every priority 0, under `skip-cores=1 cpus=50%`: the groups take turns, 4 threads in each
/// (TODO 108).
#[test]
fn cpu_topology_two_l3_groups() {
    let (result, text) = rendered(|reporter| reporter.report_cpu_topology(&test_support::two_l3_cpu_topology_report()));
    result.unwrap();
    check("report_cpu_topology_two_l3_groups", &text);
}

/// `cpu_topology`'s: the 8500G's. Setup's event has it too (`render`'s goldens).
pub(crate) fn cpu_topology_report() -> CpuTopologyReport {
    test_support::hybrid_cpu_topology_report()
}

/// `memory=50%` on a 32 GiB box, six threads, each share rounded up to whole GiB
/// (`test_support::consolidated_memory_report`).
#[test]
fn consolidated_memory() {
    let (result, text) = rendered(|reporter| reporter.report_consolidated_memory(&test_support::consolidated_memory_report()));
    result.unwrap();
    check("report_consolidated_memory", &text);
}

#[test]
fn consolidated_memory_shows_available_after_rounding_and_shortfalls() {
    let _turn = crate::golden::turn();
    let mut report = test_support::consolidated_memory_report();
    report.reference_bytes = 32 * GIB;
    report.reference_name = "total installed";
    report.target_bytes = Some(2 * GIB);
    report.raw_allocation_bytes = 2 * GIB;
    report.allocation_bytes = 2688 * MIB;
    report.reserve_bytes = report.reference_bytes - report.allocation_bytes;
    for (available, label, expected) in [
        (4560 * MIB, "Est. available after", ["1.83", "GiB"]),
        (2688 * MIB, "Est. available after", ["0", "B"]),
        (2 * GIB, "Est. RAM shortfall", ["640.00", "MiB"]),
    ] {
        report.available_physical_bytes = available;
        let (result, text) = rendered(|reporter| reporter.report_consolidated_memory(&report));
        result.unwrap();
        let amount =
            |name: &str| text.lines().find_map(|line| line.strip_prefix(name)).expect(name).split_whitespace().take(2).collect::<Vec<_>>();
        assert_eq!(amount(label), expected, "{text}");
        assert_eq!(amount("RAM outside test"), ["29.38", "GiB"], "{text}");
    }
}

/// An unsealed plan at 256 bits with a test run twice: the table and its notes (the cycle, the seal, the width;
/// `test_support::test_configuration_report`). The plan-only golden has a sealed plan (`render/run_tests.rs`).
#[test]
fn test_configuration() {
    let (result, text) = rendered(|reporter| reporter.report_test_configuration(&test_support::test_configuration_report()));
    result.unwrap();
    check("report_test_configuration", &text);
}

/// The 2026-10-16 run on the dev box, one node: 18 × 1 GiB granted, one refused, 80 × 128 MiB (`test_support::allocation_report_one_node`).
#[test]
fn allocation_on_one_node() {
    let (result, text) = rendered(|reporter| reporter.report_allocation(&test_support::allocation_report_one_node()));
    result.unwrap();
    check("report_allocation_one_node", &text);
}

/// Two nodes, node 1 short of 1 GiB pages and one of its threads served from node 0 (`test_support::allocation_report_two_nodes`).
#[test]
fn allocation_on_two_nodes() {
    let (result, text) = rendered(|reporter| reporter.report_allocation(&test_support::allocation_report_two_nodes()));
    result.unwrap();
    check("report_allocation_two_nodes", &text);
}

/// The final summary of two sealed cycles, with every table it has (`test_support::final_summary_report`).
#[test]
fn final_summary() {
    let (result, text) = rendered(|reporter| reporter.report_final_summary(&test_support::final_summary_report()));
    result.unwrap();
    check("report_final_summary", &text);
}

/// TODO 72: the final summary from a run's results file, saved and loaded, is the text the console showed at the run's end, to the last
/// digit: the file keeps the run's figures as they were (`test_support::final_summary_saved_and_loaded`). Rounded on save, the run's
/// speed read 30.0 MiB/s, not 30.5, the test run twice a cycle 102 MiB/s, not 101, and the latency step's P75 72.8, not 72.7.
#[test]
fn the_final_summary_from_the_results_file_is_the_consoles() {
    let (live, saved) = test_support::final_summary_saved_and_loaded();
    let (result, live) = rendered(|reporter| reporter.report_final_summary(&live));
    result.unwrap();
    let (result, saved) = rendered(|reporter| reporter.report_final_summary(&saved));
    result.unwrap();
    assert_eq!(saved, live);
    // The figures rounding would change, as the console shows them
    let row = |name: &str| live.lines().find(|line| line.contains(name)).unwrap_or_else(|| panic!("{name}'s row:\n{live}")).to_string();
    assert!(row("Overall Throughput").contains(" 30.5 MiB/s"), "{live}");
    assert!(row("Mem-StuckBit256_A").contains(" 101 MiB/s"), "{live}");
    assert!(row("Lat-L1-Read").contains(" 72.7 "), "{live}");
    // The transcript keeps poll failures separate from a provider refreshing more slowly than TMR polls.
    assert!(live.contains("ZenTimings · Successful polls 17/20 · Failed polls 3\nDropout episodes 2 · Delayed periods 1"));
    assert!(live.contains("Distinct provider refreshes 12 · Repeated reads 5\nLongest observed refresh gap 4521 ms"));
    assert!(live.contains("LibreHardwareMonitor · No live sensor polls during this run."));
}

/// Two threads' latencies and the consolidated row.
#[test]
fn latency_summary() {
    let percentiles = |base: f64| LatencyPercentiles {
        min_ns: Some(base - 3.0),
        p5_ns: Some(base - 1.5),
        p10_ns: Some(base - 1.0),
        p25_ns: Some(base - 0.5),
        p50_ns: Some(base),
        p75_ns: Some(base + 0.75),
        p90_ns: Some(base + 2.0),
        p95_ns: Some(base + 4.0),
        p99_ns: Some(base + 12.5),
        p99_9_ns: Some(base + 40.0),
        spread_ratio: Some((base + 4.0) / (base - 1.5)),
    };
    let thread = |thread_id, cpu_id, base| LatencyThreadResult {
        thread_id,
        cpu_id: Some(cpu_id),
        sample_count: Some(1000),
        percentiles: percentiles(base),
    };
    let report = LatencyTestSummaryReport {
        levels_tested: vec![LatencyLevelSummary {
            total_samples: Some(2000),
            per_thread_results: vec![thread(0, 0, 72.5), thread(1, 2, 74.0)],
            consolidated: percentiles(73.25),
        }],
    };
    let (result, text) = rendered(|reporter| reporter.report_latency_summary(&report));
    result.unwrap();
    check("report_latency_summary", &text);
}

/// TODO 117: a loaded latency test's latencies, each after a `## case` line (`test_support::loaded_summary`): Lat-Loaded-DRAM's idle and
/// flat-out rows; with levels, each level's row and turnaround, the third not matched; one thread, no loaders, so idle only; and a chain
/// under 16 L3s, stopped mid-schedule.
#[test]
fn loaded() {
    let full = test_support::loaded_summary(false);
    let idle = test_support::loaded_windows(&full, &[0, 7], false);
    let cut =
        tmr::frontend::LoadedSummary { chain_bytes: 256 * MIB as usize, ..test_support::loaded_windows(&full, &[0, 1, 2, 3, 4], true) };
    let cases = [
        ("Lat-Loaded-DRAM", full),
        ("Lat-Turnaround-DRAM's levels, the third not matched", test_support::loaded_summary(true)),
        ("no loaders: idle only", idle),
        ("a chain under 16 L3s, stopped mid-schedule", cut),
    ];
    let mut text = String::new();
    for (case, summary) in cases {
        let (result, printed) = rendered(|reporter| reporter.report_loaded(&summary));
        result.unwrap();
        text += &format!(
            "## {case}
{printed}"
        );
    }
    check("report_loaded", &text);
}

/// A plan=perf run's final summary (TODO 119): after the per-test tables, the grid of bandwidth and latency a tier, and memory's
/// latency under the other cores' loads (`test_support::perf_run`: petz007's figures, the loaded fixture's 75% level not matched).
#[test]
fn final_summary_with_the_grid() {
    let (result, text) = rendered(|reporter| reporter.report_final_summary(&test_support::perf_summary_report()));
    result.unwrap();
    check("report_final_summary_grid", &text);
}
