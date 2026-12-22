//! Read-only projection of a saved result onto the same tabs and report controls used for the live run.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::OnceLock;
use std::time::Duration;

use tmr::commands::history::{FailureClass, History, TestConfigSnapshot, TestResult};
use tmr::frontend::{ColumnAlignment, TableData};

use super::{ErrorCount, LOG_KEPT, Model, Opened, Status, StepRow, Summary};
use crate::report::{self, Block, Report};
use crate::sections::Sections;

pub(crate) struct HistoricalRun {
    pub run_id: Option<String>,
    pub path: PathBuf,
    pub model: Model,
}

pub(crate) const COMPACT_THREAD_NOTE: &str =
    "Compact recording retains per-thread rows only for workers with errors or alarms. Worker totals cover only those rows.";

pub(super) struct ArchivedSteps {
    /// Each allocation's first global step number and the snapshots for the steps it served.
    configs: BTreeMap<Option<u32>, (usize, Vec<TestConfigSnapshot>)>,
    steps: Vec<(TestResult, Option<u32>, OnceLock<Report>)>,
    compact: bool,
    logged_latency: BTreeMap<(u64, usize), TableData>,
}

impl ArchivedSteps {
    pub(super) fn report(&self, index: usize, row: &StepRow) -> Option<&Report> {
        let (step, allocation, report) = self.steps.get(index)?;
        Some(report.get_or_init(|| {
            let config = self
                .configs
                .get(allocation)
                .and_then(|(first, tests)| tests.get(step.step.checked_sub(*first)?))
                .filter(|c| c.name == step.name && c.id.as_ref().zip(step.id.as_ref()).is_none_or(|(a, b)| a == b));
            let logged = self.logged_latency.get(&(row.cycle, row.step));
            Report::of_saved_step(row.cycle, step, config, row.seal_errors.is_some(), self.compact, logged)
        }))
    }
}

impl HistoricalRun {
    #[cfg(test)]
    pub(crate) fn load(path: PathBuf) -> Result<Self, String> {
        Self::load_with_log(path, None)
    }

    pub(crate) fn load_with_log(path: PathBuf, transcript: Option<&crate::recording_sources::Transcript>) -> Result<Self, String> {
        let history = tmr::commands::history::load_with_log(&path, LOG_KEPT, transcript.map(|s| (s.path.as_path(), s.run_id.as_str())))?;
        // No live feeds, topology detection or setup events run against this model.
        let mut model = Model::new(&[]);
        model.sections = sections(&history);
        model.calibration_profile = history.config.calibration.clone();
        model.status = match history.saved.status {
            Some(verdict) => Status::of(verdict),
            None if history.saved.in_progress => Status::SavedMidRun,
            None => Status::NoFinalVerdict,
        };
        model.position = history.saved.head.lines().next().unwrap_or_default().into();
        model.runtime = Duration::from_secs(history.elapsed_secs);
        model.error_count = ErrorCount::of(history.saved.summary.errors());
        model.failing_bits = history.saved.summary.failing_bits.clone();
        model.failing_bits.add(&history.saved.summary.seal_failing_bits);
        model.session_over = true;
        model.facts.results = Some(path.display().to_string());
        let step_count: usize = history.cycles.iter().map(|cycle| cycle.tests.len()).sum();
        let mut steps = Vec::with_capacity(step_count);
        let mut configs: BTreeMap<_, _> = history.allocations.into_iter().map(|a| (Some(a.id), (a.first_step, a.config.tests))).collect();
        let legacy_plan = configs.is_empty();
        configs.insert(None, (1, history.config.tests));
        for cycle in history.cycles {
            let allocation = cycle.visit.as_ref().map(|v| v.allocation_id).filter(|id| !(legacy_plan && *id == 1));
            let sealed = cycle.seal.is_some() || (cycle.visit.is_none() && history.config.execution.seal.is_some());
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
                steps.push((step, allocation, OnceLock::new()));
                model.rows.push(row);
            }
            if let Some(seal) = &cycle.seal
                && seal.final_check_errors > 0
            {
                model.errors.push(format!("Cycle {} · final seal check · {} errors", cycle.cycle_number, seal.final_check_errors));
            }
        }
        model.archive = Some(ArchivedSteps { configs, steps, compact: history.saved.compact, logged_latency: history.logged_latency });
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
        Ok(Self { path, model, run_id: history.run_id })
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::report::Verdict;

    #[test]
    fn reopened_step_uses_the_allocation_for_its_visit() {
        let (file, _) = tmr::test_support::results_file_with_step_report();
        let mut json: serde_json::Value = serde_json::from_slice(&std::fs::read(&file.path).unwrap()).unwrap();
        let mut first = json["run_config"].clone();
        first["tests"][0]["extent_mode"] = "64 KiB".into();
        let mut second = first.clone();
        second["tests"][0]["extent_mode"] = "128 KiB".into();
        json["allocations"] = serde_json::json!([
            {"id": 4, "first_step": 3, "setup_ms": 0, "config": first},
            {"id": 5, "first_step": 3, "setup_ms": 0, "config": second}
        ]);
        let cycles: Vec<_> = [4, 5, 9]
            .into_iter()
            .enumerate()
            .map(|(i, allocation)| {
                let mut cycle = json["cycles"][0].clone();
                cycle["cycle_number"] = (i + 1).into();
                cycle["tests"][0]["step"] = 3.into();
                cycle["visit"] =
                    serde_json::json!({"outer_cycle": 1, "block": "same", "pass": i + 1, "local_cycle": 1, "allocation_id": allocation});
                cycle
            })
            .collect();
        json["cycles"] = cycles.into();
        std::fs::write(&file.path, json.to_string()).unwrap();
        let mut model = HistoricalRun::load(file.path.into()).unwrap().model;
        for (i, expected) in ["extent=64 KiB", "extent=128 KiB", "Config: not recorded"].into_iter().enumerate() {
            model.open(Opened::Step(i));
            assert!(model.opened_report().unwrap().text().contains(expected));
        }
    }

    #[test]
    fn reopened_latency_step_has_the_same_report_and_copy_text_as_its_live_event() {
        let (file, step) = tmr::test_support::results_file_with_step_report();
        let mut live = Model::new(&[]);
        live.apply(tmr::frontend::Run::StepFinished(Box::new(step)).into());
        live.open(Opened::Step(0));
        let mut reopened = HistoricalRun::load(file.path.into()).unwrap().model;
        reopened.open(Opened::Step(0));
        let (expected, actual) = (live.opened_report().unwrap(), reopened.opened_report().unwrap());
        assert_eq!(actual.text(), expected.text());
        assert_eq!((actual.outcome, &actual.lines), (expected.outcome, &expected.lines));
        let tables = |report: &Report| {
            report
                .blocks
                .iter()
                .filter_map(|block| {
                    if let Block::Table(t) = block {
                        Some((t.headers.iter().map(|h| h.text.clone()).collect::<Vec<_>>(), t.rows.clone()))
                    } else {
                        None
                    }
                })
                .collect::<Vec<_>>()
        };
        let expected_tables = tables(expected);
        assert_eq!(expected_tables.len(), 2);
        assert_eq!(tables(actual), expected_tables);
    }

    #[test]
    fn an_old_latency_result_without_a_log_shows_the_recorded_cells_in_the_live_layout() {
        let (file, _) = tmr::test_support::results_file_with_step_report();
        let mut json: serde_json::Value = serde_json::from_slice(&std::fs::read(&file.path).unwrap()).unwrap();
        let step = &mut json["cycles"][0]["tests"][0];
        step.as_object_mut().unwrap().remove("latency_min_ns");
        let worker = step["threads"][0]["latency"].as_object_mut().unwrap();
        worker.retain(|key, _| matches!(key.as_str(), "min_ns" | "p50_ns" | "p99_ns" | "spread"));
        std::fs::write(&file.path, json.to_string()).unwrap();
        let mut model = HistoricalRun::load(file.path.into()).unwrap().model;
        model.open(Opened::Step(0));
        let detail = model.opened_report().unwrap();
        let Some(Block::Table(latency)) = detail.blocks.last() else { panic!("expected the latency table") };
        assert_eq!(latency.rows[0], ["0", "6", "—", "1.0", "—", "—", "—", "1.4", "—", "—", "—", "1.8", "—", "1.55x"]);
        assert_eq!(latency.rows[1], ["ALL", "-", "400", "1.0", "1.1", "1.2", "1.3", "1.4", "1.5", "1.6", "1.7", "1.8", "1.9", "1.55x"]);
        assert!(detail.text().contains("Latency cells marked — were not recorded."));
    }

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

    #[test]
    fn saved_header_uses_the_recorded_verdict_elapsed_time_and_errors() {
        let file = tmr::test_support::results_file_performance();
        let mut json: serde_json::Value = serde_json::from_slice(&std::fs::read(&file.path).unwrap()).unwrap();
        json["overall_stats"]["total_runtime_secs"] = 90_061.into();
        json["overall_stats"]["total_errors"] = 2.into();
        for (outcome, status, in_progress, expected) in [
            ("completed", Some("failed"), false, Status::Failed),
            ("interrupted", Some("interrupted"), false, Status::Interrupted),
            ("completed", Some("not_run"), false, Status::NotRun),
            ("completed", Some("passed"), true, Status::SavedMidRun),
            ("completed", None, false, Status::NoFinalVerdict),
            ("unknown", Some("passed"), false, Status::NoFinalVerdict),
        ] {
            json["overall_stats"]["outcome"] = outcome.into();
            json["overall_stats"]["status"] = status.into();
            json["overall_stats"]["in_progress"] = in_progress.into();
            std::fs::write(&file.path, json.to_string()).unwrap();
            let model = HistoricalRun::load((&file.path).into()).unwrap().model;
            assert_eq!(model.status, expected);
            assert_eq!(model.runtime_line(), "25:01:01");
            assert!(model.error_count.alarm && model.error_count.text.contains("2 errors"), "{}", model.error_count.text);
        }
    }

    #[test]
    fn saved_manifest_setup_failure_explains_zero_error_failure() {
        let file = tmr::test_support::results_file_performance();
        let mut json: serde_json::Value = serde_json::from_slice(&std::fs::read(&file.path).unwrap()).unwrap();
        json["overall_stats"]["outcome"] = "halted".into();
        json["overall_stats"]["status"] = "failed".into();
        json["overall_stats"]["in_progress"] = false.into();
        let why = "block sweep (Memory) · outer cycle 1, pass 2: allocation or step setup failed";
        json["manifest_setup_failure"] = why.into();
        std::fs::write(&file.path, json.to_string()).unwrap();
        let model = HistoricalRun::load((&file.path).into()).unwrap().model;
        assert_eq!(model.status, Status::Failed);
        assert!(model.position.contains(why));
        let report = model.opened_report().unwrap();
        assert_eq!(report.outcome, Verdict::Failed);
        assert!(report.text().contains(why));
        assert!(!report.text().contains("halted on errors"));
    }
}
