//! Read-only projection of a saved result onto the same tabs and report controls used for the live run.

use std::path::PathBuf;
use std::sync::OnceLock;
use std::time::Duration;

use tmr::commands::history::{FailureClass, History, TestConfigSnapshot, TestResult};
use tmr::frontend::{ColumnAlignment, TableData};

use super::{ErrorCount, LOG_KEPT, Model, Opened, Status, StepRow, Summary};
use crate::report::{self, Block, Report, Verdict};
use crate::sections::Sections;

pub(crate) struct HistoricalRun {
    pub path: PathBuf,
    pub model: Model,
}

pub(crate) const COMPACT_THREAD_NOTE: &str =
    "Compact recording retains per-thread rows only for workers with errors or alarms. Worker totals cover only those rows.";

pub(super) struct ArchivedSteps {
    config: Vec<TestConfigSnapshot>,
    steps: Vec<(TestResult, OnceLock<Report>)>,
    compact: bool,
}

impl ArchivedSteps {
    pub(super) fn report(&self, index: usize, row: &StepRow) -> Option<&Report> {
        let (step, report) = self.steps.get(index)?;
        Some(report.get_or_init(|| {
            let config = step.step.checked_sub(1).and_then(|i| self.config.get(i)).filter(|c| c.name == step.name);
            step_report(row, step, config, self.compact)
        }))
    }
}

impl HistoricalRun {
    pub(crate) fn load(path: PathBuf) -> Result<Self, String> {
        let history = tmr::commands::history::load(&path, LOG_KEPT)?;
        // No live feeds, topology detection or setup events run against this model.
        let mut model = Model::new(&[]);
        model.sections = sections(&history);
        model.status = history.saved.status.map(Status::of).unwrap_or(Status::NotRun);
        model.position = history.saved.head.lines().next().unwrap_or_default().into();
        model.runtime = Duration::from_secs(history.elapsed_secs);
        model.error_count = ErrorCount::of(history.saved.summary.errors());
        model.failing_bits = history.saved.summary.failing_bits.clone();
        model.failing_bits.add(&history.saved.summary.seal_failing_bits);
        model.session_over = true;
        model.facts.results = Some(path.display().to_string());
        let step_count: usize = history.cycles.iter().map(|cycle| cycle.tests.len()).sum();
        let mut steps = Vec::with_capacity(step_count);
        for cycle in history.cycles {
            let sealed = cycle.seal.is_some() || history.config.execution.seal.is_some();
            for step in cycle.tests {
                let row = StepRow {
                    cycle: cycle.cycle_number.into(),
                    step: step.step,
                    label: step.label.clone(),
                    time: Duration::from_millis(u64::try_from(step.duration_ms).unwrap_or(u64::MAX)),
                    mib_s: step.throughput_mib_s,
                    errors: step.errors,
                    seal_errors: (sealed || step.seal_errors != 0).then_some(step.seal_errors),
                    whea: step.whea_total,
                };
                if row.flagged().into_iter().any(|flag| flag) {
                    model.errors.push(format!(
                        "Cycle {} · step {} · {} · {} test, {} seal, {} WHEA",
                        row.cycle, row.step, row.label, row.errors, step.seal_errors, row.whea
                    ));
                }
                steps.push((step, OnceLock::new()));
                model.rows.push(row);
            }
            if let Some(seal) = &cycle.seal
                && seal.final_check_errors > 0
            {
                model.errors.push(format!("Cycle {} · final seal check · {} errors", cycle.cycle_number, seal.final_check_errors));
            }
        }
        model.archive = Some(ArchivedSteps { config: history.config.tests, steps, compact: history.saved.compact });
        let mut report = Report::of_saved(&history.saved);
        if !history.failed_checks.is_empty() {
            report.blocks.push(table(
                "Recorded failed checks",
                ["Cycle", "Step", "Name", "Class", "Count", "First (ms)", "Last (ms)"],
                history.failed_checks.iter().map(|f| {
                    let class = match f.class {
                        FailureClass::Test => "Test",
                        FailureClass::Seal => "Seal",
                        FailureClass::WheaCorrected => "Corrected WHEA",
                        FailureClass::WheaUncorrected => "Uncorrected WHEA",
                    };
                    let stamp = |ms: Option<u64>| ms.map_or_else(|| "—".into(), |n| n.to_string());
                    [
                        f.place.cycle.to_string(),
                        stamp(f.place.step),
                        f.place.name.clone(),
                        class.into(),
                        f.count.to_string(),
                        stamp(f.first_run_ms),
                        stamp(f.last_run_ms),
                    ]
                }),
            ));
        }
        model.summary = Some(Summary::of(&history.saved.summary, report));
        model.opened = Some(Opened::Summary);
        match history.log {
            Ok(log) => {
                model.log_path = Some(log.path);
                model.log.let_go = log.total.saturating_sub(log.lines.len() as u64);
                model.log.extend(log.lines);
            }
            Err(reason) => model.log.extend(reason.lines().map(str::to_owned)),
        }
        Ok(Self { path, model })
    }
}

fn table<const N: usize>(title: &str, headers: [&str; N], rows: impl Iterator<Item = [String; N]>) -> Block {
    let mut table = headers.into_iter().fold(TableData::new().with_title(title), |t, h| t.add_header(h, ColumnAlignment::Left));
    table.rows.extend(rows.map(Vec::from));
    Block::Table(table)
}

fn sections(h: &History) -> Sections {
    let mut sections = Sections::default();
    let (id, c) = (&h.identity, &h.config);
    let test_plan = c.config_name.as_deref().or(c.execution.plan.as_deref()).unwrap_or("Plan name not recorded");
    sections.plan.push(Block::Heading(test_plan.into()));
    if !c.command_line.is_empty() {
        sections.plan.push(Block::Text(super::args_text(&c.command_line)));
    }
    if c.tests.is_empty() {
        sections.plan.push(Block::Text("No step configuration was saved.".into()));
    } else {
        sections.plan.push(table(
            "Recorded plan",
            ["Step", "Test", "Extent", "Chunk"],
            c.tests.iter().enumerate().map(|(i, t)| {
                [(i + 1).to_string(), t.label.clone(), layout(&t.extent_mode, t.extent_bytes), layout(&t.chunk_mode, t.chunk_bytes)]
            }),
        ));
    }
    sections.plan.extend(c.tests_left_out.iter().map(|t| Block::Text(format!("Left out · {} · {}", t.name, t.reason))));

    let sys = &mut sections.system;
    sys.push(Block::Heading(id.machine.cpu_brand.clone()));
    sys.push(Block::Text(format!(
        "{} physical cores · {} logical processors · {}",
        id.physical_cores, id.logical_cores, id.simd_capabilities
    )));
    sys.push(Block::Text(format!("L1D {}/core · L2 {}/core · L3 {}", id.l1d_cache_per_core, id.l2_cache_per_core, id.l3_cache)));
    if let Some(os) = &id.windows {
        sys.push(Block::Text(os.label()));
    }
    if id.virtualized {
        sys.push(Block::Text(format!("Virtual machine · {}", id.hypervisor.as_deref().unwrap_or("unknown hypervisor"))));
    }
    sys.push(Block::Text(format!("BIOS {} {} {}", id.machine.bios_vendor, id.machine.bios_version, id.machine.bios_date)));
    if let Some(cal) = &c.calibration {
        sys.push(table(
            &format!("Calibration · {} · {}", cal.timestamp, cal.page_size),
            ["Tier", "Working set", "Median (ns)"],
            cal.tiers.iter().map(|tier| [tier.tier.clone(), tier.optimal_size.to_string(), format!("{:.2}", tier.median_latency_ns)]),
        ));
    }
    if id.memory_modules.is_empty() {
        sys.push(Block::Text("No individual DIMM inventory was saved.".into()));
    } else {
        sys.push(table(
            "Memory modules",
            ["Slot", "Capacity", "Type", "Speed", "Part"],
            id.memory_modules.iter().map(|module| {
                [
                    if module.slot.is_empty() { module.locator.clone() } else { module.slot.clone() },
                    crate::sysinfo::size(module.capacity_bytes as usize),
                    tmr::frontend::memory_type_name(module.memory_type).unwrap_or("—").into(),
                    module.speed_label(),
                    module.part_number.clone(),
                ]
            }),
        ));
    }

    let t = &c.threads;
    sections.threads.push(Block::Text(format!(
        "{} worker threads · {} · {} priority",
        t.thread_count,
        if t.pinned { "pinned" } else { "unpinned" },
        t.thread_priority
    )));
    if !t.assignments.is_empty() {
        sections.threads.push(table(
            "Recorded assignments",
            ["Thread", "Logical CPU", "NUMA node"],
            t.assignments.iter().map(|a| [a.thread_id.to_string(), a.logical_cpu.to_string(), a.numa_node.to_string()]),
        ));
    }
    if h.saved.compact {
        sections.threads.push(Block::Text(COMPACT_THREAD_NOTE.into()));
    }
    if let Some(work) = &h.saved.work {
        sections.threads.extend(report::cpu_performance(work));
    } else {
        sections.threads.push(Block::Text("No per-thread work records were saved.".into()));
    }
    let m = &c.memory;
    sections.memory = vec![
        Block::Text(format!(
            "{:.2} GiB installed · {:.2} GiB Windows-usable · {:.2} GiB available at start",
            id.installed_memory_gib, id.os_visible_memory_gib, m.available_at_start_gib
        )),
        Block::Text(format!(
            "{} · {:.2} GiB requested · {:.2} GiB allocated · {:.2} GiB per thread",
            m.spec, m.requested_gib, m.allocated_gib, m.per_thread_gib
        )),
        Block::Text(format!("Pages · {}", m.page_mix.describe())),
    ];
    sections
}

fn layout(mode: &str, bytes: u64) -> String {
    if bytes > 0 { format!("{mode} · {}", crate::sysinfo::size(bytes as usize)) } else { mode.into() }
}

fn step_report(row: &StepRow, step: &TestResult, config: Option<&TestConfigSnapshot>, compact: bool) -> Report {
    let failed = row.flagged().into_iter().any(|flag| flag);
    let (outcome, verdict) = if failed {
        (Verdict::Failed, "Errors recorded")
    } else if step.stopped_by.as_deref() == Some("stopped") {
        (Verdict::Neutral, "Stopped")
    } else if matches!(step.stopped_by.as_deref(), Some("cycles" | "time")) {
        (Verdict::Passed, "Passed")
    } else if step.duration_ms == 0 && step.bytes_processed == 0 && step.stopped_by.is_none() {
        (Verdict::Neutral, "Not reached")
    } else {
        (Verdict::Neutral, "No errors recorded · completion not recorded")
    };
    let mut lines = vec![format!(
        "{:.2} s · {} MiB/s · {} bytes · {} test errors, {} seal, {} WHEA",
        row.time.as_secs_f64(),
        super::thousands(row.mib_s),
        step.bytes_processed,
        row.errors,
        step.seal_errors,
        row.whea
    )];
    if let Some(config) = config {
        lines.push(format!(
            "Extent {} · chunk {}",
            layout(&config.extent_mode, config.extent_bytes),
            layout(&config.chunk_mode, config.chunk_bytes)
        ));
    }
    if !step.failing_bits.is_empty() {
        lines.push(format!("Failing bits · test{}", step.failing_bits.brief()));
    }
    if !step.seal_failing_bits.is_empty() {
        lines.push(format!("Failing bits · seal{}", step.seal_failing_bits.brief()));
    }
    if compact {
        lines.push(COMPACT_THREAD_NOTE.into());
    }
    let mut blocks = Vec::new();
    if let Some(loaded) = &step.loaded {
        blocks.extend(report::blocks(|r| r.report_loaded(loaded)));
    }
    if step.latency_p50_ns.is_some() {
        let percentiles =
            [("P5", step.latency_p5_ns), ("P50", step.latency_p50_ns), ("P95", step.latency_p95_ns), ("P99", step.latency_p99_ns)];
        blocks.push(table(
            "Recorded latency",
            ["Percentile", "ns"],
            percentiles.into_iter().filter_map(|(name, ns)| ns.map(|ns| [name.into(), format!("{ns:.2}")])),
        ));
    }
    if !step.threads.is_empty() {
        blocks.push(table(
            "Recorded worker results",
            ["Thread", "CPU", "Time (ms)", "Bytes", "Test", "Seal"],
            step.threads.iter().map(|t| {
                [
                    t.thread.to_string(),
                    t.cpu.map_or_else(|| "—".into(), |cpu| cpu.to_string()),
                    format!("{:.2}", t.ms),
                    t.bytes.to_string(),
                    t.errors.to_string(),
                    t.seal_errors.to_string(),
                ]
            }),
        ));
    }
    Report { title: format!("Cycle {} · step {} · {}", row.cycle, row.step, row.label), verdict: verdict.into(), outcome, lines, blocks }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn history_opens_saved_sections_steps_and_chart_without_live_data() {
        let file = tmr::test_support::results_file_performance();
        let history = HistoricalRun::load(file.path.into()).unwrap();
        let mut model = history.model;
        assert_eq!(model.opened, Some(Opened::Summary));
        assert!(!model.summary.as_ref().unwrap().chart.points.is_empty());
        assert!(
            !model.sections.system.is_empty()
                && !model.sections.plan.is_empty()
                && !model.sections.threads.is_empty()
                && !model.sections.memory.is_empty()
        );
        assert!(model.rows.len() > 4 && model.log_path.is_none() && model.log.total() > 0);
        model.open(Opened::Step(0));
        assert!(model.opened_report().unwrap().text().contains("Read"));
    }

    #[test]
    fn history_keeps_old_steps_and_uses_the_recorded_verdict_in_text_and_tables() {
        let file = tmr::test_support::results_file_performance();
        let mut json: serde_json::Value = serde_json::from_slice(&std::fs::read(&file.path).unwrap()).unwrap();
        let step = json["cycles"][0]["tests"][0].clone();
        let mut steps = vec![step; super::super::REPORTS_KEPT + 2];
        for (i, row) in steps.iter_mut().enumerate() {
            row["step"] = (i + 1).into();
        }
        steps[0]["errors"] = 1.into();
        steps[1]["stopped_by"] = "stopped".into();
        steps[2]["stopped_by"] = serde_json::Value::Null;
        json["cycles"][0]["tests"] = steps.into();
        json["overall_stats"]["outcome"] = "interrupted".into();
        json["overall_stats"]["status"] = "interrupted".into();
        json["overall_stats"]["in_progress"] = false.into();
        std::fs::write(&file.path, json.to_string()).unwrap();
        let mut model = HistoricalRun::load((&file.path).into()).unwrap().model;
        let summary = model.opened_report().unwrap();
        assert_eq!(summary.outcome, Verdict::Neutral);
        assert!(summary.text().contains("STOPPED") && !summary.text().contains("PASS ✅"));
        assert!(model.rows.len() > super::super::REPORTS_KEPT && model.opens(0));
        for (i, expected) in [Verdict::Failed, Verdict::Neutral, Verdict::Neutral, Verdict::Passed].into_iter().enumerate() {
            model.open(Opened::Step(i));
            assert_eq!(model.opened_report().unwrap().outcome, expected);
        }
    }
}
