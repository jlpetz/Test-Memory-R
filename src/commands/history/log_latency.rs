//! Recover the latency table from a matching older full run. Each table belongs to one cycle, step and label in the selected JSON.

use std::collections::BTreeMap;

use super::TestResult;
use crate::frontend::TableData;
use crate::reporting::formatters::{DefaultFormatter, ReportFormatter};
use crate::results::{Record, TestRunResult};

type Key = (u64, usize);
pub(super) type Tables = BTreeMap<Key, TableData>;
pub(super) type Wanted<'a> = BTreeMap<Key, &'a TestResult>;

pub(super) fn wanted(run: &TestRunResult) -> Wanted<'_> {
    if run.metadata.record != Record::Full {
        return Wanted::new();
    }
    run.cycles
        .iter()
        .flat_map(|c| {
            c.tests.iter().filter(|step| super::needs_logged_latency(step)).map(|step| ((c.cycle_number.into(), step.step), step))
        })
        .collect()
}

pub(super) struct Reader<'a> {
    wanted: &'a Wanted<'a>,
    current: Option<StepTable>,
    pub(super) tables: Tables,
}

impl<'a> Reader<'a> {
    pub(super) fn new(wanted: &'a Wanted<'a>) -> Self {
        Self { wanted, current: None, tables: Tables::new() }
    }

    pub(super) fn line(&mut self, line: &str) {
        if let Some(report) = line.strip_prefix("📊 Test report - Cycle ") {
            self.current = StepTable::start(self.wanted, report);
            return;
        }
        let Some(current) = self.current.as_mut() else { return };
        let line = line.trim();
        let rule = !line.is_empty() && line.bytes().all(|b| b == b'-');
        match current.stage {
            Stage::Report if line == "🔍 Latency" => current.stage = Stage::Header,
            Stage::Report if !line.is_empty() && !line.starts_with(['[', '=']) && !line.starts_with("Runtime:") => {}
            Stage::Header if rule => {}
            Stage::Header if line.split_whitespace().eq(current.table.headers.iter().map(|h| h.text.as_str())) => {
                current.stage = Stage::Rows
            }
            Stage::Rows if rule && current.table.rows.is_empty() => {}
            Stage::Rows => {
                if !current.row(line) {
                    self.current = None;
                }
            }
            Stage::Complete if rule => {
                let Some(finished) = self.current.take() else { return };
                self.tables.insert(finished.key, finished.table);
            }
            _ => self.current = None,
        }
    }
}

enum Stage {
    Report,
    Header,
    Rows,
    Complete,
}

struct StepTable {
    key: Key,
    stage: Stage,
    remaining: BTreeMap<String, Vec<String>>,
    samples: u64,
    table: TableData,
}

impl StepTable {
    fn start(wanted: &Wanted<'_>, report: &str) -> Option<Self> {
        let (cycle, report) = report.split_once(" - Step ")?;
        let (step, report) = report.split_once(' ')?;
        let key = (cycle.parse().ok()?, step.parse().ok()?);
        let saved = wanted.get(&key)?;
        report.strip_prefix(saved.label.as_str())?.strip_prefix(": ")?;
        let latency = super::step::latency(saved, false)?;
        let mut table = DefaultFormatter::default().prepare_latency_per_thread_table(latency.levels_tested.first()?);
        let expected = table.rows.len();
        let remaining: BTreeMap<_, _> = table.rows.drain(..).map(|row| (row[0].clone(), row)).collect();
        (expected > 1 && remaining.len() == expected).then_some(Self { key, stage: Stage::Report, remaining, samples: 0, table })
    }

    fn row(&mut self, line: &str) -> bool {
        let cells: Vec<_> = line.split_whitespace().take(self.table.headers.len() + 1).collect();
        if cells.len() != self.table.headers.len() {
            return false;
        }
        let Some((spread, percentiles)) = cells[3..].split_last() else { return false };
        let ns = |s: &str| s.parse::<f64>().is_ok_and(|v| v.is_finite() && v >= 0.);
        if !percentiles.iter().all(|s| ns(s)) || !spread.strip_suffix('x').is_some_and(ns) {
            return false;
        }
        let Ok(samples) = cells[2].parse::<u64>() else { return false };
        // The native formatter supplies the canonical text for every known JSON cell. Only its explicit blanks can be filled from a log.
        let Some(saved) = self.remaining.remove(cells[0]) else { return false };
        if saved.iter().zip(&cells).any(|(known, logged)| known != "—" && known.as_str() != *logged) {
            return false;
        }
        if cells[0] == "ALL" {
            if !self.remaining.is_empty() || self.samples != samples {
                return false;
            }
            self.stage = Stage::Complete;
        } else {
            if cells[1].parse::<usize>().is_err() {
                return false;
            }
            let Some(total) = self.samples.checked_add(samples) else { return false };
            self.samples = total;
        }
        self.table.rows.push(cells.into_iter().map(str::to_owned).collect());
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::results::{ThreadLatency, ThreadStepRecord};

    #[test]
    fn history_log_recovers_only_the_complete_latency_table_for_the_recorded_workers_and_step() {
        let mut run = crate::test_support::perf_run();
        run.cycles.truncate(1);
        run.cycles[0].tests.truncate(1);
        let saved = &mut run.cycles[0].tests[0];
        let latency = ThreadLatency { min_ns: 2.4, p50_ns: 2.8, p99_ns: 5.1, spread: 1.68, ..Default::default() };
        saved.threads = vec![ThreadStepRecord { thread: 3, cpu: Some(6), latency: Some(latency), ..Default::default() }];
        saved.label = "Sample: label".into();
        saved.latency_samples = Some(73);
        saved.latency_p50_ns = Some(2.8);
        let key = (run.cycles[0].cycle_number.into(), run.cycles[0].tests[0].step);
        let name = format!("📊 Test report - Cycle {} - Step {} Sample: label: ✅ 10.0s", key.0, key.1);
        let header = "Thread CPU Samples Min P5 P10 P25 P50 P75 P90 P95 P99 P99.9 Spread";
        let worker = "3 6 73 2.4 2.5 2.6 2.7 2.8 3.1 4.1 4.2 5.1 6.0 1.68x";
        let all = "ALL - 73 2.4 2.5 2.6 2.7 2.8 3.1 4.1 4.2 5.1 6.0 1.68x";
        let transcript = format!("{name}\n   Test: 10.0s\n🔍 Latency\n----\n{header}\n----\n{worker}\n{all}\n----\n");
        let tables = |run: &TestRunResult, text: &str| {
            let steps = wanted(run);
            let mut reader = Reader::new(&steps);
            for line in text.lines() {
                reader.line(line);
            }
            reader.tables
        };
        let recovered = tables(&run, &transcript);
        let table = &recovered[&key];
        assert_eq!(table.headers.iter().map(|h| h.text.as_str()).collect::<Vec<_>>().join(" "), header);
        assert_eq!(table.rows.iter().map(|r| r.join(" ")).collect::<Vec<_>>(), [worker, all]);
        for bad in [
            transcript.replace("Cycle 1", "Cycle 2"),
            transcript.replace("Sample: label:", "Sample: label 2:"),
            transcript.replace("P99.9", "P99.8"),
            transcript.replace("3 6 73", "4 6 73"),
            transcript.replace("3 6 73", "3 7 73"),
            transcript.replace(worker, &format!("{worker}\n{worker}")),
            transcript.replace("ALL - 73", "ALL - 72"),
            transcript.replace(" 73 ", " 72 "),
            transcript.replacen("2.8 3.1", "2.9 3.1", 1),
            transcript.replace(all, &all.replace("2.8 3.1", "2.9 3.1")),
            transcript.replace("2.4", "nan"),
            transcript.replace("1.68x", "extra column"),
            transcript.trim_end_matches("----\n").to_owned(),
            transcript.replace("🔍 Latency", "Runtime: 00:05:25\n🔍 Latency"),
        ] {
            assert!(tables(&run, &bad).is_empty(), "{bad}");
        }
        run.metadata.record = Record::Compact;
        assert!(tables(&run, &transcript).is_empty());
    }
}
