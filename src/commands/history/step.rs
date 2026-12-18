//! Reconstruct a saved step using the presentation models shared by the live GUI and console.

use std::time::Duration;

use crate::frontend::{LatencyLevelSummary, LatencyPercentiles, LatencyTestSummaryReport, LatencyThreadResult, StepConfigLine, StepReport};
use crate::ops::{Op, OpTally};
use crate::progress::TestSummary;
use crate::reporting::converters::step_thread_timings;
use crate::results::{TestResult, ThreadLatency};
use crate::run_context::TestConfigSnapshot;
use crate::whea::WheaCounts;

/// The old per-worker records held only Min, P50, P99 and Spread. A matching log can supply their missing table cells.
pub fn needs_logged_latency(step: &TestResult) -> bool {
    let mut workers = step.threads.iter().filter_map(|thread| thread.latency).peekable();
    if workers.peek().is_none() {
        return step.loaded.is_none() && step.latency_p50_ns.is_some();
    }
    workers.any(|lat| {
        lat.samples.is_none() || [lat.p5_ns, lat.p10_ns, lat.p25_ns, lat.p75_ns, lat.p90_ns, lat.p95_ns, lat.p99_9_ns].contains(&None)
    })
}

impl From<ThreadLatency> for LatencyPercentiles {
    fn from(lat: ThreadLatency) -> Self {
        Self {
            min_ns: Some(lat.min_ns),
            p5_ns: lat.p5_ns,
            p10_ns: lat.p10_ns,
            p25_ns: lat.p25_ns,
            p50_ns: Some(lat.p50_ns),
            p75_ns: lat.p75_ns,
            p90_ns: lat.p90_ns,
            p95_ns: lat.p95_ns,
            p99_ns: Some(lat.p99_ns),
            p99_9_ns: lat.p99_9_ns,
            spread_ratio: Some(lat.spread),
        }
    }
}

pub(super) fn latency(step: &TestResult, compact: bool) -> Option<LatencyTestSummaryReport> {
    if step.loaded.is_some() {
        return None;
    }
    let mut per_thread_results = step
        .threads
        .iter()
        .filter_map(|thread| {
            let lat = thread.latency?;
            Some(LatencyThreadResult { thread_id: thread.thread, cpu_id: thread.cpu, sample_count: lat.samples, percentiles: lat.into() })
        })
        .collect::<Vec<_>>();
    if per_thread_results.is_empty() && step.latency_samples.is_none() && step.latency_p50_ns.is_none() {
        return None;
    }
    per_thread_results.sort_by_key(|r| r.thread_id);
    let min_ns = step.latency_min_ns.or_else(|| {
        if compact {
            return None;
        }
        per_thread_results.iter().filter_map(|t| t.percentiles.min_ns).reduce(f64::min)
    });
    let consolidated = LatencyPercentiles {
        min_ns,
        p5_ns: step.latency_p5_ns,
        p10_ns: step.latency_p10_ns,
        p25_ns: step.latency_p25_ns,
        p50_ns: step.latency_p50_ns,
        p75_ns: step.latency_p75_ns,
        p90_ns: step.latency_p90_ns,
        p95_ns: step.latency_p95_ns,
        p99_ns: step.latency_p99_ns,
        p99_9_ns: step.latency_p99_9_ns,
        spread_ratio: step.latency_spread,
    };
    let level =
        LatencyLevelSummary { total_samples: step.latency_samples.and_then(|n| n.try_into().ok()), per_thread_results, consolidated };
    Some(LatencyTestSummaryReport { levels_tested: vec![level] })
}

fn config_line(config: Option<&TestConfigSnapshot>) -> StepConfigLine {
    let mode = config.map_or_else(
        || "—".into(),
        |c| match c.pattern_mode {
            Some(m @ 0..=2) => format!("TM5-{m}"),
            Some(m) => format!("TMR-{m}"),
            None if c.function == "Mem-Sequence" => format!(
                "{}, sequence={}",
                c.program.as_ref().map_or_else(|| "—".into(), |parts| parts.join("+")),
                c.sequence.as_ref().map_or_else(|| "—".into(), |s| s.replace(" (order ", " (order="))
            ),
            None if c.function.starts_with("Mem-SimpleV2") => c.program.as_ref().map_or_else(|| "—".into(), |parts| parts.join("+")),
            None => "-".into(),
        },
    );
    StepConfigLine {
        parameter: config.and_then(|c| c.parameter.clone()).unwrap_or_else(|| "—".into()),
        mode,
        extent: config.map_or_else(|| "—".into(), |c| c.extent_mode.clone()),
        chunk: config.map_or_else(|| "—".into(), |c| c.chunk_mode.clone()),
        test_reps: config.map_or(1, |c| c.test_reps),
        verify_reps: config.map_or(1, |c| c.verify_reps),
        write_read_cycles: config.map_or(1, |c| c.write_read_cycles),
    }
}

/// The GUI formats this through the same report as a live step. An archive has no live progress snapshot.
pub fn step_report(cycle: u64, step: &TestResult, config: Option<&TestConfigSnapshot>, sealed: bool, compact: bool) -> StepReport {
    let mut ops = OpTally::default();
    for op in Op::ALL {
        if let Some(work) = step.intermediate.get(op.key())
            && let Ok(time) = Duration::try_from_secs_f64(work.ms / 1000.)
        {
            ops.add(op, time, work.bytes);
        }
    }
    let summary = TestSummary {
        step: step.step,
        test_index: step.test_index,
        id: step.id.clone(),
        label: step.label.clone(),
        seal_errors: step.seal_errors,
        name: step.name.clone(),
        duration_ms: step.duration_ms,
        timed_ms: step.timed_ms,
        bytes_processed: step.bytes_processed,
        operations: step.operations,
        cycles_completed: (step.cycles_completed_min, step.cycles_completed_max),
        stopped_by: ["time", "cycles", "stopped", "index_unavailable"]
            .into_iter()
            .find(|reason| Some(*reason) == step.stopped_by.as_deref()),
        ops,
        throughput_mib_s: step.throughput_mib_s,
        errors: step.errors,
        alarms: step.alarms,
        not_reproduced: step.not_reproduced,
        failing_bits: step.failing_bits.clone(),
        seal_failing_bits: step.seal_failing_bits.clone(),
        whea_total: step.whea_total,
        whea_corrected: step.whea_corrected,
        latency_samples: step.latency_samples,
        latency_min_ns: step.latency_min_ns,
        latency_p5_ns: step.latency_p5_ns,
        latency_p10_ns: step.latency_p10_ns,
        latency_p25_ns: step.latency_p25_ns,
        latency_p50_ns: step.latency_p50_ns,
        latency_p75_ns: step.latency_p75_ns,
        latency_p90_ns: step.latency_p90_ns,
        latency_p95_ns: step.latency_p95_ns,
        latency_p99_ns: step.latency_p99_ns,
        latency_p99_9_ns: step.latency_p99_9_ns,
        latency_spread: step.latency_spread,
        loaded: step.loaded.clone(),
        threads: step.threads.clone(),
    };
    let whea = WheaCounts { total: step.whea_total, corrected: step.whea_corrected };
    StepReport {
        cycle,
        summary,
        wall: Duration::from_millis(step.duration_ms.try_into().unwrap_or(u64::MAX)),
        timed_secs: step.timed_ms / 1000.,
        cycle_limit: config.and_then(|c| c.cycle_limit),
        stopped_by_time: step.stopped_by.as_deref() == Some("time"),
        sealed,
        config: config_line(config),
        threads: step_thread_timings(&step.threads, step.loaded.as_deref(), whea, compact),
        latency: latency(step, compact),
        stamp: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::reporting::formatters::{DefaultFormatter, ReportFormatter};

    #[test]
    fn old_step_uses_saved_placement_and_marks_unrecorded_latency_cells() {
        // The earlier full JSON kept every worker clock and four of its latency figures.
        let raw = serde_json::json!({
            "step": 26, "test_index": 25, "name": "Lat-NTW-DRAM-Write-512_A", "label": "Lat-NTW-DRAM-Write-512_A",
            "duration_ms": 10012, "timed_ms": 10010., "bytes_processed": 300 << 20,
            "operations": 8000, "throughput_mib_s": 29.97, "stopped_by": "time",
            "cycles_completed_min": 8, "cycles_completed_max": 10, "errors": 0, "seal_errors": 0, "whea_total": 0, "whea_corrected": 0,
            "latency_samples": 99, "latency_p50_ns": 5.7, "latency_spread": 1.2,
            "intermediate": { "chain_build": { "ms": 25.0, "bytes": 0 } },
            "threads": [
                {"thread": 1, "cpu": 7, "core": 42, "node": 6, "bytes": 200 << 20, "ms": 10010., "errors": 0, "operations": 4500,
                 "cycles": 10, "latency": {"min_ns": 4.5, "p50_ns": 5.6, "p99_ns": 7.1, "spread": 1.1}},
                {"thread": 0, "bytes": 100 << 20, "ms": 10000., "errors": 0, "operations": 3500,
                 "cycles": 8, "latency": {"min_ns": 4.0, "p50_ns": 5.3, "p99_ns": 7.0, "spread": 1.2}}
            ]
        });
        let step: TestResult = serde_json::from_value(raw).unwrap();
        assert!(needs_logged_latency(&step));
        let config = TestConfigSnapshot { extent_mode: "1.88 GiB (DRAM*4)".into(), chunk_mode: "Whole".into(), ..Default::default() };
        let report = step_report(7, &step, Some(&config), false, false);
        assert_eq!(report.config.extent, "1.88 GiB (DRAM*4)");
        assert_eq!(
            (report.cycle, report.timed_secs, report.summary.operations, report.summary.cycles_completed),
            (7, 10.01, 8000, (8, 10))
        );
        assert_eq!(report.summary.ops.get(Op::ChainBuild).time, Duration::from_millis(25));
        assert!(report.stopped_by_time);
        let fmt = DefaultFormatter::new();
        let timings = fmt.prepare_thread_timing_table(&report.threads);
        assert_eq!(timings.rows[0][..4], ["1", "7", "42", "6"]);
        assert_eq!(timings.rows[1][..4], ["0", "—", "—", "—"]);
        assert_eq!(timings.rows[2][0], "Avg");
        let latency = fmt.prepare_latency_per_thread_table(&report.latency.unwrap().levels_tested[0]);
        assert_eq!(latency.rows[1], ["1", "7", "—", "4.5", "—", "—", "—", "5.6", "—", "—", "—", "7.1", "—", "1.10x"]);
        assert_eq!(latency.rows[2][..4], ["ALL", "-", "99", "4.0"]);

        let compact = step_report(7, &step, Some(&config), false, true);
        let timings = fmt.prepare_thread_timing_table(&compact.threads);
        assert_eq!(timings.rows.len(), 2);
        for row in timings.rows {
            assert_eq!([&row[5], &row[7], &row[9]].map(String::as_str), ["—"; 3]);
        }
        assert_eq!(compact.latency.unwrap().levels_tested[0].consolidated.min_ns, None);
    }
}
