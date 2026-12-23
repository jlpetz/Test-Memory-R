pub mod converters;
pub mod formatters;
/// Reporting module for clean separation of data, formatting, and rendering
///
/// This module provides a three-layer architecture:
/// 1. Models - Pure data structures representing what to display
/// 2. Formatters - Logic for transforming and formatting data
/// 3. Renderers - Output mechanisms (console, GUI, JSON, etc.)
pub mod models;
pub mod perf;
pub mod renderers;
pub mod system_info_builder;
pub mod tm5_patterns;

use self::formatters::{DefaultFormatter, ReportFormatter};
use self::models::*;
use self::renderers::Renderer;
use crate::Result;

/// Where the final summary puts its grid and under-load table (TODO 119): `Last`, after the per-test tables, as the console reads down to
/// them; `First`, under the overview, the window's, whose summary panel opens at a run's end
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PerfTables {
    First,
    Last,
}

/// Main reporter that combines formatting and rendering
pub struct Reporter<R: Renderer> {
    formatter: Box<dyn ReportFormatter>,
    renderer: R,
}

impl<R: Renderer> Reporter<R> {
    /// A reporter that renders the default formatting's tables through `renderer`: a frontend's own (TODO 29: the CLI's `ConsoleRenderer`,
    /// crates/tmr-cli)
    pub fn new(renderer: R) -> Self {
        Self { formatter: Box::new(DefaultFormatter::new()), renderer }
    }

    /// The renderer, with what it rendered: the CLI's `ConsoleRenderer`'s text (TODO 29)
    pub fn into_renderer(self) -> R {
        self.renderer
    }

    /// Report system information
    pub fn report_system_info(&mut self, report: &SystemInfoReport) -> Result<()> {
        self.renderer.render_heading("System Information")?;

        // CPU info
        let cpu_table = self.formatter.prepare_cpu_info_table(&report.cpu_info);
        self.renderer.render_table(&cpu_table)?;

        // Cache info, and the calibration's sizes beside CPUID's
        let cache_table = self.formatter.prepare_cache_info_table(&report.cache_info, report.calibration.as_ref());
        self.renderer.render_table(&cache_table)?;

        // TSC calibration info
        let tsc_table = self.formatter.prepare_tsc_info_table(&report.tsc_info);
        self.renderer.render_table(&tsc_table)?;

        Ok(())
    }

    /// Report thread timing deviations
    pub fn report_thread_timing(&mut self, report: &ThreadTimingReport) -> Result<()> {
        let table = self.formatter.prepare_thread_timing_table(report);
        self.renderer.render_table(&table)?;
        Ok(())
    }

    /// Report performance by thread
    pub fn report_performance_by_thread(&mut self, report: &PerformanceByThreadReport) -> Result<()> {
        let table = self.formatter.prepare_performance_by_thread_table(report);
        self.renderer.render_table(&table)?;
        Ok(())
    }

    /// Report performance by CPU
    pub fn report_performance_by_cpu(&mut self, report: &PerformanceByCpuReport) -> Result<()> {
        let table = self.formatter.prepare_performance_by_cpu_table(report);
        self.renderer.render_table(&table)?;
        Ok(())
    }

    /// Report performance by physical core
    pub fn report_performance_by_physical_core(&mut self, report: &PerformanceByPhysicalCoreReport) -> Result<()> {
        let table = self.formatter.prepare_performance_by_physical_core_table(report);
        self.renderer.render_table(&table)?;
        Ok(())
    }

    /// Report CPU topology
    pub fn report_cpu_topology(&mut self, report: &CpuTopologyReport) -> Result<()> {
        let table = self.formatter.prepare_cpu_topology_table(report);
        self.renderer.render_table(&table)?;
        Ok(())
    }

    /// Report consolidated memory status and allocation plan
    pub fn report_consolidated_memory(&mut self, report: &ConsolidatedMemoryReport) -> Result<()> {
        let table = self.formatter.prepare_consolidated_memory_table(report);
        self.renderer.render_table(&table)?;

        // Render warnings if any
        for warning in &report.warnings {
            self.renderer.render_warning(warning)?;
        }

        Ok(())
    }

    /// Report test configuration
    pub fn report_test_configuration(&mut self, report: &TestConfigurationReport) -> Result<()> {
        let table = self.formatter.prepare_test_configuration_table(report);
        self.renderer.render_table(&table)?;
        for note in &report.notes {
            self.renderer.render_text(note)?;
        }
        Ok(())
    }

    /// Report cycle completion. Crate-private while nothing calls it, so it stays checked as dead code: a public `Reporter`'s public
    /// methods aren't (TODO 29).
    #[expect(dead_code, reason = "the per-cycle report is kept to be revived, not deleted (TODO 69 F)")]
    pub(crate) fn report_cycle(&mut self, report: &CycleReport) -> Result<()> {
        let table = self.formatter.prepare_cycle_report_table(report);
        self.renderer.render_table(&table)?;
        Ok(())
    }

    /// Report final test summary, its grid and under-load table last
    pub fn report_final_summary(&mut self, report: &FinalTestSummaryReport) -> Result<()> {
        self.report_final_summary_with(report, PerfTables::Last)
    }

    /// The final summary, its grid and under-load table where `perf` puts them
    pub fn report_final_summary_with(&mut self, report: &FinalTestSummaryReport, perf: PerfTables) -> Result<()> {
        self.report_final_summary_verdict(report, perf, None)
    }

    /// When reopening an archived result, show its recorded verdict in the overview, including stopped or incomplete runs.
    pub fn report_final_summary_verdict(&mut self, report: &FinalTestSummaryReport, perf: PerfTables, verdict: Option<&str>) -> Result<()> {
        self.renderer.render_separator()?;

        // Render overview table
        let overview_table = self.formatter.prepare_final_summary_overview_table(report, verdict);
        self.renderer.render_table(&overview_table)?;
        if perf == PerfTables::First {
            self.report_perf(report)?;
        }

        // Only show per-test performance if there are tests
        if !report.per_test_summaries.is_empty() {
            self.renderer.render_separator()?;
            let performance_table = self.formatter.prepare_final_summary_performance_table(report);
            self.renderer.render_table(&performance_table)?;
            // The work around the tests, by operation (TODO 90)
            self.renderer.render_separator()?;
            let table = self.formatter.prepare_intermediate_table(report);
            self.renderer.render_table(&table)?;
        }

        if perf == PerfTables::Last {
            self.report_perf(report)?;
        }

        // Where in the sequence it failed, only when something did (TODO 74)
        let final_check_errors = report.seal.as_ref().map_or(0, |s| s.final_check_errors);
        if !report.errors_by_step.is_empty() || final_check_errors > 0 {
            self.renderer.render_separator()?;
            let table = self.formatter.prepare_errors_by_step_table(report);
            self.renderer.render_table(&table)?;
        }
        // Which bits failed, only when any did (TODO 97)
        if !report.failing_bits.is_empty() || !report.seal_failing_bits.is_empty() {
            self.renderer.render_separator()?;
            let table = self.formatter.prepare_failing_bits_table(report);
            self.renderer.render_table(&table)?;
        }
        if !report.feed_reliability.is_empty() {
            self.renderer.render_heading("Sensor feed reliability")?;
            for (source, totals) in &report.feed_reliability {
                // Diagnostic transcripts use plain English, without Fluent's bidirectional display isolates.
                let details = crate::language::Language::English.feed_reliability(totals).replace(['\u{2068}', '\u{2069}'], "");
                self.renderer.render_text(&format!("{source} · {details}"))?;
            }
        }

        Ok(())
    }

    /// The run's bandwidth and latency a cache tier, and memory under load, when steps that fill them ran (TODO 119)
    fn report_perf(&mut self, report: &FinalTestSummaryReport) -> Result<()> {
        use perf::charts::{ChartPanel, ChartValue};
        for note in &report.chart.notes {
            self.renderer.render_text(note)?;
        }
        for (panels, unit) in [
            ([ChartPanel::ConfiguredBandwidth, ChartPanel::SweepBandwidth], "GiB/s"),
            ([ChartPanel::ConfiguredLatency, ChartPanel::SweepLatency], "ns"),
            ([ChartPanel::Turnaround, ChartPanel::Turnaround], "ns"),
        ] {
            let mut table = TableData::new()
                .with_title(format!("Measured steps ({unit})"))
                .add_header("Step / series", ColumnAlignment::Left)
                .add_header("Method / level", ColumnAlignment::Left)
                .add_header("Requested", ColumnAlignment::Right)
                .add_header("B/worker (min)", ColumnAlignment::Right)
                .add_header("Chunk (B)", ColumnAlignment::Right);
            let indexed = report.chart.points.iter().any(|p| panels.contains(&p.panel) && p.index_table_bytes.is_some());
            if indexed {
                table = table.add_header("Index B/worker", ColumnAlignment::Right);
            }
            table = table
                .add_header("Workers", ColumnAlignment::Right)
                .add_header("Repeat", ColumnAlignment::Right)
                .add_header(unit, ColumnAlignment::Right);
            for p in report.chart.points.iter().filter(|p| p.step_key.is_some() && panels.contains(&p.panel)) {
                let sample = p.sweep.as_ref();
                let value = match p.value {
                    ChartValue::Measured { value, partial: false } => format!("{value:.2}"),
                    ChartValue::Measured { value, partial: true } => format!("{value:.2} (partial)"),
                    ChartValue::NotMatched => "not matched".into(),
                    ChartValue::NotReached => "not reached".into(),
                };
                let label = sample.map(|s| s.label.as_str()).or(p.step_label.as_deref()).unwrap_or(&p.label);
                let method = if p.panel == ChartPanel::Turnaround { &p.label } else { p.method.as_deref().unwrap_or("") };
                let mut row = vec![
                    label.into(),
                    method.into(),
                    sample.map(|s| s.tier.clone().unwrap_or_else(|| s.requested_bytes.to_string())).unwrap_or_default(),
                    p.extent_bytes.map(|n| n.to_string()).unwrap_or_default(),
                    p.chunk_bytes.map(|n| n.to_string()).unwrap_or_default(),
                ];
                if indexed {
                    row.push(p.index_table_bytes.map(|n| n.to_string()).unwrap_or_default());
                }
                row.extend([
                    p.workers.map(|n| n.to_string()).unwrap_or_default(),
                    sample.map(|s| s.repeat.to_string()).unwrap_or_default(),
                    value,
                ]);
                table.rows.push(row);
            }
            if !table.rows.is_empty() {
                self.renderer.render_separator()?;
                self.renderer.render_table(&table)?;
            }
        }
        if let Some(perf) = &report.perf {
            if let Some(grid) = &perf.grid {
                self.renderer.render_separator()?;
                self.renderer.render_table(&self.formatter.prepare_perf_grid_table(grid))?;
            }
            match &perf.under_load {
                Some(perf::UnderLoadPart::Measured(under_load)) => {
                    self.renderer.render_separator()?;
                    self.renderer.render_table(&self.formatter.prepare_under_load_table(under_load))?;
                }
                Some(perf::UnderLoadPart::NotReached) => {
                    self.renderer.render_separator()?;
                    self.renderer.render_text("Memory under load: n/a, the run stopped before Lat-Turnaround-DRAM")?;
                }
                None => {}
            }
        }
        Ok(())
    }

    /// Report latency test summary results (multi-threaded)
    pub fn report_latency_summary(&mut self, report: &LatencyTestSummaryReport) -> Result<()> {
        // Simple label - test name and extent are already shown in the main test header and config line
        self.renderer.render_text("🔍 Latency")?;

        // Per-level detailed tables (per-thread breakdown with ALL row)
        for level in &report.levels_tested {
            let per_thread_table = self.formatter.prepare_latency_per_thread_table(level);
            self.renderer.render_table(&per_thread_table)?;
        }

        Ok(())
    }

    /// A loaded latency test's latencies (TODO 117), in place of a latency step's by thread: its header lines, what its figures can't be
    /// taken for, and its table, a row a load
    pub fn report_loaded(&mut self, summary: &crate::loaded::LoadedSummary) -> Result<()> {
        for line in self.formatter.loaded_header_lines(summary) {
            self.renderer.render_text(&line)?;
        }
        for warning in self.formatter.loaded_warnings(summary) {
            self.renderer.render_warning(&warning)?;
        }
        let table = self.formatter.prepare_loaded_table(summary);
        self.renderer.render_table(&table)
    }

    /// The allocation report (TODO 81): by node, the requests, by thread, each thread's requests, and with more than one thread, how evenly
    /// they were served.
    pub fn report_allocation(&mut self, report: &AllocationReport) -> Result<()> {
        let mut tables = vec![
            self.formatter.prepare_allocation_nodes_table(report),
            self.formatter.prepare_allocation_commits_table(report),
            self.formatter.prepare_allocation_threads_table(report),
            self.formatter.prepare_thread_commits_table(report),
        ];
        if report.threads.len() > 1 {
            tables.push(self.formatter.prepare_fairness_by_thread_table(report));
            tables.push(self.formatter.prepare_fairness_summary_table(report));
        }
        for table in &tables {
            self.renderer.render_text("")?;
            self.renderer.render_table(table)?;
        }
        Ok(())
    }
}
