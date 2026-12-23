//! The reports the window opens beside its results (TODO 109): a step's, and the run's final summary. Their tables are the engine's
//! (`tmr::frontend::Reporter`, the default formatting the console renders as text), kept here as data for the window to draw, so the two
//! show the same tables; a step's lines are its console report's, in the window's words. Plain Rust with no Reactor type, as `model.rs`.

use std::error::Error;
use std::fmt::Write as _;

use tmr::commands::history::{self, TestConfigSnapshot, TestResult};
use tmr::frontend::{CpuPerformanceSummary, FinalTestSummaryReport, PerfTables, Renderer, Reporter, RunStatus, StepReport, TableData};

const GIB: f64 = 1024.0 * 1024.0 * 1024.0;

/// A part of a report, in the order the engine's reporter rendered it
#[derive(Clone, Debug)]
pub enum Block {
    Heading(String),
    /// A line as it is: a table's label, a note
    Text(String),
    Warning(String),
    Table(TableData),
    /// A rule between the final summary's tables
    Separator,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    Passed,
    Failed,
    Neutral,
}

/// A report the window opens: its title, verdict, lines and tables
#[derive(Clone, Debug)]
pub struct Report {
    pub title: String,
    pub verdict: String,
    pub outcome: Verdict,
    pub lines: Vec<String>,
    pub blocks: Vec<Block>,
}

impl Report {
    pub fn text(&self) -> String {
        let mut text = format!("{}\n{}\n", self.title, self.verdict);
        for line in &self.lines {
            writeln!(text, "{line}").expect("writing to a String");
        }
        write_blocks(&mut text, &self.blocks);
        text
    }

    /// A step's: the console's step report (crates/tmr-cli's `render/run.rs`, `step_report`), its first line the verdict, and its threads'
    /// table and a latency step's latencies the engine's, a loaded latency test's by load
    pub fn of_step(report: &StepReport) -> Self {
        Self::step(report, true, true, None)
    }

    pub(crate) fn of_saved_step(
        cycle: u64, step: &TestResult, config: Option<&TestConfigSnapshot>, sealed: bool, compact: bool, logged_latency: Option<&TableData>,
    ) -> Self {
        let report = history::step_report(cycle, step, config, sealed, compact);
        let logged = logged_latency.filter(|_| !compact && history::needs_logged_latency(step));
        let mut detail = Self::step(&report, config.is_some(), false, logged);
        if compact {
            detail.lines.push(crate::model::history::COMPACT_THREAD_NOTE.into());
        } else if logged.is_none() && history::needs_logged_latency(step) {
            detail.lines.push("Latency cells marked — were not recorded.".into());
        }
        detail
    }

    fn step(report: &StepReport, config_known: bool, show_empty_thread_table: bool, logged_latency: Option<&TableData>) -> Self {
        let StepReport { cycle, summary: s, timed_secs, cycle_limit, stopped_by_time, config, threads, latency, .. } = report;
        let errors = report.errors();
        let (outcome, label) = if errors.total() > 0 {
            (Verdict::Failed, "❌ Failed")
        } else {
            match s.stopped_by {
                Some("stopped") => (Verdict::Neutral, "Stopped"),
                Some("index_unavailable") => (Verdict::Failed, "Could not prepare access index"),
                Some("time" | "cycles") => (Verdict::Passed, "✅ Passed"),
                _ if s.duration_ms == 0 && s.bytes_processed == 0 => (Verdict::Neutral, "Not reached"),
                _ => (Verdict::Neutral, "No errors recorded · completion not recorded"),
            }
        };
        let verdict = format!("{label} · {:.1} s · {errors}", s.duration_ms as f64 / 1000.);

        let ops_per_sec = if *timed_secs > 0.0 { s.operations as f64 / timed_secs } else { 0.0 };
        // A loaded latency test's headline, its rows being a load each (TODO 117)
        let latency_line = match (s.loaded.as_deref(), s.latency_p50_ns, s.latency_spread) {
            (Some(loaded), _, _) => format!(", {}", loaded.headline()),
            (None, Some(p50), Some(spread)) => format!(", P50 {p50:.1} ns, spread {spread:.2}x"),
            _ => String::new(),
        };
        // The bits that failed first, as the console's report has them (TODO 109)
        let mut lines: Vec<String> = report.failing_bits_line().into_iter().collect();
        let work = format!("{:.2} GiB @ {} MiB/s", s.bytes_processed as f64 / GIB, crate::model::thousands(s.throughput_mib_s));
        if *timed_secs == 0.0 && s.bytes_processed > 0 {
            lines.push(format!("Test: {work}{latency_line} · test time and operation rate not recorded"));
        } else {
            lines.push(format!(
                "Test: {timed_secs:.1} s, {work}, {} ops @ {} ops/s{latency_line}",
                count(s.operations as f64),
                count(ops_per_sec)
            ));
        }
        lines.push(format!("Intermediate: {}", s.ops.line()));
        let reps = if config.test_reps != 1 || config.verify_reps != 1 || config.write_read_cycles != 1 {
            format!(", test_reps={}, verify_reps={}, wrc={}", config.test_reps, config.verify_reps, config.write_read_cycles)
        } else {
            String::new()
        };
        if config_known {
            lines.push(format!(
                "Config: parameter={}, mode={}, extent={}, chunk={}{reps}",
                config.parameter, config.mode, config.extent, config.chunk
            ));
        } else {
            lines.push("Config: not recorded".into());
        }
        // Which limit ended it, as the console's 🔴 marks it
        let done = s.cycles_completed.1;
        if done > 0 || cycle_limit.is_some() {
            let ended = if *stopped_by_time {
                ", ended by the time limit"
            } else if cycle_limit.is_some_and(|limit| done >= limit) {
                ", ended by its cycle limit"
            } else {
                ""
            };
            let limit =
                if config_known { format!("/{}", cycle_limit.map_or("∞".to_string(), |limit| limit.to_string())) } else { String::new() };
            lines.push(format!("Cycles: {done}{limit}{ended}"));
        }

        let mut blocks = blocks(|r| {
            // A loaded latency test's are its loaders', none when it has none (TODO 117)
            if !threads.thread_timings.is_empty() || (s.loaded.is_none() && show_empty_thread_table) {
                r.report_thread_timing(threads)?;
            }
            match (s.loaded.as_deref(), latency) {
                (Some(loaded), _) => r.report_loaded(loaded),
                (None, Some(latency)) if logged_latency.is_none() => r.report_latency_summary(latency),
                _ => Ok(()),
            }
        });
        if let Some(table) = logged_latency {
            blocks.push(Block::Text("🔍 Latency".into()));
            blocks.push(Block::Table(table.clone()));
        }
        Report { title: format!("Cycle {cycle} · step {} · {}", s.step, s.label), verdict, outcome, lines, blocks }
    }

    /// The run's final summary: the engine's tables, the overview's verdict first, then the run's work by thread, CPU and core, `work`
    /// (`cpu_performance`; the console prints it just before the summary)
    pub fn of_summary(report: &FinalTestSummaryReport, work: Vec<Block>, status: Option<RunStatus>) -> Self {
        Self::summary_with_verdict(report, work, status, false)
    }

    /// The saved verdict and run state take precedence over an inference from the number of completed cycles.
    pub(crate) fn of_saved(saved: &tmr::commands::SavedRun) -> Self {
        let mut work = saved.work.as_ref().map(cpu_performance).unwrap_or_default();
        if saved.compact && !work.is_empty() {
            work.insert(0, Block::Text(crate::model::history::COMPACT_THREAD_NOTE.into()));
        }
        let mut report = Self::summary_with_verdict(&saved.summary, work, saved.status, saved.in_progress);
        let mut heading = saved.head.lines();
        report.verdict = heading.next().unwrap_or_default().into();
        report.lines.extend(heading.map(str::to_owned));
        report
    }

    fn summary_with_verdict(report: &FinalTestSummaryReport, work: Vec<Block>, status: Option<RunStatus>, in_progress: bool) -> Self {
        let (outcome, label, overview) = match status {
            Some(RunStatus::Passed) => (Verdict::Passed, "✅ Passed", "PASS ✅"),
            Some(RunStatus::Failed) => (Verdict::Failed, "❌ Failed", "FAIL ❌"),
            Some(RunStatus::Interrupted) => (Verdict::Neutral, "Stopped", "STOPPED"),
            Some(RunStatus::NotRun) => (Verdict::Neutral, "No test ran", "NO TEST RAN"),
            None if in_progress => (Verdict::Neutral, "In progress at last save", "NO FINAL VERDICT (in progress at last save)"),
            None => (Verdict::Neutral, "No confirmed final verdict", "NO CONFIRMED FINAL VERDICT"),
        };
        let errors = report.errors();
        let whea = if report.whea_monitored { "" } else { ", WHEA not monitored" };
        let cycles = report.cycles_completed;
        let verdict =
            format!("{label} · {cycles} cycle{} in {} · {errors}{whea}", if cycles == 1 { "" } else { "s" }, report.total_runtime);
        // The grid and the under-load table under the overview: the panel opens at a run's end, and they are what a perf run is for
        let mut blocks = blocks(|r| r.report_final_summary_verdict(report, PerfTables::First, Some(overview)));
        // Its rules go between tables: none above the first
        if matches!(blocks.first(), Some(Block::Separator)) {
            blocks.remove(0);
        }
        if !work.is_empty() {
            blocks.push(Block::Separator);
            blocks.push(Block::Heading("The run's work, by thread, CPU and core".to_string()));
            blocks.extend(work);
        }
        Report { title: "Final summary".to_string(), verdict, outcome, lines: Vec::new(), blocks }
    }
}

pub(crate) fn write_blocks(out: &mut String, blocks: &[Block]) {
    for block in blocks {
        match block {
            Block::Text(text) | Block::Warning(text) | Block::Heading(text) => writeln!(out, "{text}").expect("writing to a String"),
            Block::Separator => out.push('\n'),
            Block::Table(table) => write_table(out, table),
        }
    }
}

pub(crate) fn write_table(out: &mut String, table: &TableData) {
    if let Some(title) = &table.title {
        writeln!(out, "{title}").expect("writing to a String");
    }
    tmr_cli::write_table_with_layout(out, table, tmr_cli::TableLayout::Compact).expect("writing to a String");
}

/// The run's work by thread, by CPU and by physical core: the engine's tables, each that has rows (TODO 109)
pub fn cpu_performance(summary: &CpuPerformanceSummary) -> Vec<Block> {
    blocks(|r| {
        if !summary.by_thread.threads.is_empty() {
            r.report_performance_by_thread(&summary.by_thread)?;
        }
        if !summary.by_cpu.cpus.is_empty() {
            r.report_performance_by_cpu(&summary.by_cpu)?;
        }
        if !summary.by_core.cores.is_empty() {
            r.report_performance_by_physical_core(&summary.by_core)?;
        }
        Ok(())
    })
}

/// `{:.2}` with B, M or K, as the console's step report counts operations: `1.00M`
fn count(n: f64) -> String {
    match n {
        n if n >= 1e9 => format!("{:.2}B", n / 1e9),
        n if n >= 1e6 => format!("{:.2}M", n / 1e6),
        n if n >= 1e3 => format!("{:.2}K", n / 1e3),
        n => format!("{n:.0}"),
    }
}

/// The engine's reports, rendered as blocks
#[derive(Default)]
pub(crate) struct Blocks(Vec<Block>);

type Rendered = Result<(), Box<dyn Error>>;

impl Blocks {
    fn push(&mut self, block: Block) -> Rendered {
        self.0.push(block);
        Ok(())
    }
}

impl Renderer for Blocks {
    fn render_table(&mut self, table: &TableData) -> Rendered {
        self.push(Block::Table(table.clone()))
    }

    fn render_heading(&mut self, text: &str) -> Rendered {
        self.push(Block::Heading(text.to_string()))
    }

    /// An empty line spaces the console's tables; the window spaces its blocks itself
    fn render_text(&mut self, text: &str) -> Rendered {
        if text.trim().is_empty() { Ok(()) } else { self.push(Block::Text(text.to_string())) }
    }

    fn render_info(&mut self, text: &str) -> Rendered {
        self.render_text(text)
    }

    fn render_warning(&mut self, text: &str) -> Rendered {
        self.push(Block::Warning(text.to_string()))
    }

    fn render_error(&mut self, text: &str) -> Rendered {
        self.push(Block::Warning(text.to_string()))
    }

    fn render_success(&mut self, text: &str) -> Rendered {
        self.render_text(text)
    }

    fn render_separator(&mut self) -> Rendered {
        self.push(Block::Separator)
    }
}

/// What `report` renders, as blocks
pub(crate) fn blocks(report: impl FnOnce(&mut Reporter<Blocks>) -> Rendered) -> Vec<Block> {
    let mut reporter = Reporter::new(Blocks::default());
    // Rendering into blocks can't fail: a report's own error leaves what it rendered before it
    let _ = report(&mut reporter);
    reporter.into_renderer().0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_plan_aligns_decimal_points_thread_counts_and_units() {
        let mut report = tmr::test_support::consolidated_memory_report();
        report.thread_count = 128;
        report.per_thread_raw_bytes = 1024 * 1024 * 1024 + 16 * 1024 * 1024;
        report.rounding_step_bytes = 16 * 1024 * 1024;
        for (reserve, signed_bytes) in [(4095, "-1"), (4096, "+0"), (4097, "+1")] {
            report.requested_reserve_bytes = 4096;
            report.reserve_bytes = reserve;
            let blocks = blocks(|r| r.report_consolidated_memory(&report));
            let Block::Table(table) = &blocks[0] else { panic!("expected memory table") };
            assert!(matches!(table.headers[1].alignment, tmr::frontend::ColumnAlignment::FixedWidth));
            for layout in [tmr_cli::TableLayout::Console, tmr_cli::TableLayout::Compact] {
                let mut text = String::new();
                tmr_cli::write_table_with_layout(&mut text, table, layout).unwrap();
                let row = |label: &str| text.lines().find(|line| line.starts_with(label)).expect(label);
                let raw = row("Per Thread Raw");
                let decimal = raw.find("1.016").expect("per-thread precision") + 1;
                let unit = raw.find("GiB").unwrap();
                assert_eq!(row("Total Installed RAM").find('.'), Some(decimal));
                assert_eq!(row("Threads").find("128").unwrap() + 3, decimal);
                assert_eq!(row("Per Thread Round To").find("16.00").unwrap() + 2, decimal);
                assert_eq!(row("Per Thread Round To").find("MiB"), Some(unit));
                let diff = row("Reserve Rounding Diff");
                assert_eq!(diff.find(signed_bytes).unwrap() + signed_bytes.len(), decimal);
                assert_eq!(diff.find('B'), Some(unit));
            }
        }
    }

    /// The tables' titles and headings, in order
    fn outline(report: &Report) -> Vec<String> {
        report
            .blocks
            .iter()
            .map(|block| match block {
                Block::Heading(text) | Block::Text(text) | Block::Warning(text) => text.clone(),
                Block::Table(table) => format!("table {}", table.title.as_deref().unwrap_or("")),
                Block::Separator => "—".to_string(),
            })
            .collect()
    }

    /// The final summary's tables are the console's, every one the fixture has, with no rule above the first; its verdict fails it on
    /// errors or WHEA, and says when WHEA wasn't watched
    #[test]
    fn the_final_summary_is_the_consoles_tables() {
        let summary = tmr::test_support::final_summary_report();
        let report = Report::of_summary(&summary, Vec::new(), Some(RunStatus::Failed));
        assert_eq!(outline(&report), [
            "table Final Test Summary - Overview",
            "—",
            "table Final Test Summary - Per-Test Performance",
            "—",
            "table Final Test Summary - Intermediate Operations",
            "—",
            "table Errors by Step",
            "—",
            "table Failing Bits"
        ]);
        assert_eq!(report.outcome, Verdict::Failed);
        assert!(report.verdict.starts_with("❌ Failed · 2 cycles in "), "{}", report.verdict);

        let clean =
            FinalTestSummaryReport { total_errors: 0, seal: None, whea_total: 0, whea_corrected: 0, whea_monitored: false, ..summary };
        let report = Report::of_summary(&clean, vec![Block::Text("the work".to_string())], Some(RunStatus::Passed));
        assert_eq!(report.outcome, Verdict::Passed);
        let outline = outline(&report);
        assert_eq!(outline[outline.len() - 3..], ["—", "The run's work, by thread, CPU and core", "the work"], "the run's work last");
        assert!(
            report.verdict.starts_with("✅ Passed · ") && report.verdict.ends_with("0 errors (0 test + 0 WHEA), WHEA not monitored"),
            "{}",
            report.verdict
        );
    }

    /// TODO 119: a perf run's summary has its grid and under-load table under the overview, emphasized, before the per-test tables (the
    /// console has them after: its golden)
    #[test]
    fn a_perf_runs_summary_opens_on_its_grid() {
        let report = Report::of_summary(&tmr::test_support::perf_summary_report(), Vec::new(), Some(RunStatus::Passed));
        let outline = outline(&report);
        assert_eq!(outline[..4], ["table Final Test Summary - Overview", "—", "table Cache & Memory: 512-bit, 6 threads", "—"]);
        assert!(outline[4].starts_with("table Memory under load: "), "{outline:?}");
        assert_eq!(outline[6], "table Final Test Summary - Per-Test Performance");
        let emphasized: Vec<bool> =
            report.blocks.iter().filter_map(|b| if let Block::Table(t) = b { Some(t.emphasis) } else { None }).take(4).collect();
        assert_eq!(emphasized, [false, true, true, false], "the grid and the under-load table only");
    }

    /// TODO 117: a loaded latency step's report has its headline on its Test: line and its rows in place of a latency table, after its
    /// loaders' timing table: the engine's lines and table, as the console's (`test_support::loaded_step_report`, crates/tmr-cli's events
    /// golden)
    #[test]
    fn a_loaded_steps_report_is_its_rows() {
        let report = Report::of_step(&tmr::test_support::loaded_step_report());
        assert_eq!(report.title, "Cycle 1 · step 2 · Lat-Loaded-DRAM");
        assert!(
            report.lines[0].starts_with("Test: 9.6 s, 91.00 GiB @ 9,707 MiB/s, ")
                && report.lines[0].ends_with(" ops/s, Under load: writes 451.7 ns @ 16117 MiB/s, reads 264.8 ns @ 27180 MiB/s"),
            "{}",
            report.lines[0]
        );
        assert!(!report.lines.iter().any(|line| line.contains("P50")), "{:?}", report.lines);
        let outline = outline(&report);
        assert_eq!((outline.len(), outline[0].as_str(), outline[3].as_str()), (4, "table ", "table "), "{outline:?}");
        assert!(
            outline[1] == "🔍 Under load: thread 0 (CPU 2, core 1, node 0) measures; 7 threads load, one a core; 8 sit out"
                && outline[2].starts_with("   1.00 GiB chain in 128 B cells; 256-bit loaders in 4 KiB blocks; 1.0 s windows"),
            "the engine's header lines: {outline:?}"
        );
        let Some(Block::Table(rows)) = report.blocks.last() else { panic!("{:?}", report.blocks) };
        assert_eq!(rows.rows.iter().map(|row| row[0].as_str()).collect::<Vec<_>>(), ["idle", "full"]);
        let Some(Block::Table(threads)) = report.blocks.first() else { panic!("{:?}", report.blocks) };
        assert_eq!(threads.rows.len(), 8, "the 7 loaders and their average");
        assert_eq!(rows.footer, None, "no turnaround, so no note of its sign");
    }

    /// Lat-Turnaround-DRAM's table has the note of the turnaround's sign under it, the engine's footer, as the console's (the events golden)
    #[test]
    fn a_turnaround_steps_table_says_which_way_its_turnaround_reads() {
        let report = Report::of_step(&tmr::test_support::turnaround_step_report());
        let Some(Block::Table(rows)) = report.blocks.last() else { panic!("{:?}", report.blocks) };
        assert_eq!(rows.headers.last().map(|h| h.text.as_str()), Some("Turnaround"));
        assert_eq!(
            rows.footer.as_deref(),
            Some(
                r"Turnaround: under NT writes less under reads at the same MiB/s, what switching the bus costs a read; negative when reads cost it more (docs\tests\loaded-latency.md)"
            )
        );
    }

    #[test]
    fn compact_report_text_fits_short_columns_and_keeps_the_footer() {
        use tmr::frontend::ColumnAlignment;

        let table = TableData::new()
            .with_title("DIMMs")
            .add_header("ID", ColumnAlignment::Left)
            .add_header("°C", ColumnAlignment::Right)
            .add_row(vec!["A".into(), "9".into()])
            .add_row(vec!["B2".into(), "38".into()])
            .with_footer("At startup");
        let mut text = String::new();
        write_table(&mut text, &table);
        assert_eq!(text, "DIMMs\nID  °C\n------\nA    9\nB2  38\nAt startup\n");
    }

    #[test]
    fn operations_count_as_the_console_does() {
        assert_eq!([999.0, 1_000.0, 2_500_000.0, 3e9].map(count), ["999", "1.00K", "2.50M", "3.00B"]);
    }
}
