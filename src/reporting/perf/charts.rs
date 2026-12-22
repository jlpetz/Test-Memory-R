//! Measurements shared by the final report and saved-file comparisons. No display geometry or palette lives in the engine.

use super::{Figure, OPS, PerfRecord, PerfSummary, Steps, Tier, UnderLoadRecord, mean, speed_steps};
use crate::loaded::{Load, LoadedSummary};
use crate::results::TestRunResult;

mod configured;
#[cfg(test)]
mod tests;
pub use configured::{MeasurementMethod, SweepSample};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ChartPanel {
    CacheBandwidth,
    DramBandwidth,
    CacheLatency,
    DramLatency,
    Turnaround,
    ConfiguredBandwidth,
    ConfiguredLatency,
    SweepBandwidth,
    SweepLatency,
    /// Report views of the tagged observations already carried by the working-set sweeps.
    SweepTierBandwidth,
    SweepTierLatency,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ChartValue {
    Measured { value: f64, partial: bool },
    NotReached,
    NotMatched,
}

#[derive(Clone, Debug)]
pub struct ChartPoint {
    pub panel: ChartPanel,
    pub label: String,
    /// A declared block, local step and occurrence for comparisons. Tier charts use their registered tier labels.
    pub step_key: Option<(Option<String>, String, usize)>,
    /// A plan's local ID when it differs from both the declared test and the resolved kernel.
    pub step_alias: Option<String>,
    pub step_label: Option<String>,
    /// Outer cycle, block pass and local cycle within that pass. Calibration and ordinary configs have none.
    pub visit: Option<(u32, u32, u32)>,
    pub allocation_id: Option<u32>,
    pub sweep: Option<SweepSample>,
    pub chunk_bytes: Option<u64>,
    pub index_table_bytes: Option<u64>,
    /// The smallest participating worker's working set when workers differ.
    pub extent_bytes: Option<u64>,
    pub workers: Option<usize>,
    /// The latency kernel recorded in the step, or the paired-load setup for turnaround.
    pub method: Option<String>,
    /// The registered kernel of a configured step, independent of its display labels.
    pub registered_method: Option<MeasurementMethod>,
    /// Configured latency measurers, including placements and individual working sets.
    pub measurers: Option<crate::measure::Record>,
    pub width_bits: Option<u32>,
    pub p5_ns: Option<f64>,
    pub p95_ns: Option<f64>,
    pub p99_ns: Option<f64>,
    pub target_mib_s: Option<f64>,
    pub target_range_mib_s: Option<(f64, f64)>,
    /// Lowest and highest recorded differences between paired write-load and read-load windows, across matched cycles.
    pub paired_range_ns: Option<(f64, f64)>,
    pub actual_read_mib_s: Option<f64>,
    pub actual_write_mib_s: Option<f64>,
    pub value: ChartValue,
}

impl ChartPoint {
    pub fn in_blocks(&self, blocks: Option<&[String]>) -> bool {
        blocks.is_none_or(|ids| self.step_key.as_ref().and_then(|(block, _, _)| block.as_ref()).is_some_and(|block| ids.contains(block)))
    }

    /// Compare topology and the measuring policy separately from per-worker working sets.
    pub fn same_measurer_placement(&self, other: &Self) -> bool {
        match (&self.measurers, &other.measurers) {
            (Some(a), Some(b)) => {
                a.threads == b.threads
                    && a.cores == b.cores
                    && a.per_l3 == b.per_l3
                    && a.per_core == b.per_core
                    && a.placement.iter().map(|m| (m.thread, m.cpu)).eq(b.placement.iter().map(|m| (m.thread, m.cpu)))
            }
            (None, None) => true,
            _ => false,
        }
    }

    /// A minimum extent can be identical even when another measurer's block changed.
    pub fn same_working_sets(&self, other: &Self) -> bool {
        self.extent_bytes == other.extent_bytes
            && match (&self.measurers, &other.measurers) {
                (Some(a), Some(b)) if a.placement.len() == b.placement.len() => {
                    a.placement.iter().map(|m| m.block_bytes).eq(b.placement.iter().map(|m| m.block_bytes))
                }
                _ => true,
            }
    }
}

#[derive(Clone, Debug, Default)]
pub struct ChartRun {
    pub run_id: Option<String>,
    /// The page mix and placement actually serving each visit, indexed by allocation ID.
    pub allocations: std::collections::BTreeMap<u32, ChartAllocation>,
    pub context: String,
    pub cpu: String,
    pub system: String,
    pub platform: String,
    pub pages: crate::run_context::PageSizeMix,
    pub state: &'static str,
    /// The originating machine's local minute. A UTC fallback stays explicitly labelled.
    pub started: String,
    pub elapsed_secs: u64,
    pub points: Vec<ChartPoint>,
    pub notes: Vec<String>,
    /// User-selected report ordering and source blocks. An explicitly empty report can still switch to all measurements.
    pub preferred: Option<Vec<crate::manifest::Chart>>,
}

#[derive(Clone, Debug)]
pub struct ChartAllocation {
    pub pages: crate::run_context::PageSizeMix,
    pub pinned: bool,
    pub workers: Vec<crate::run_context::ThreadAssignment>,
    pub worker_count: usize,
}

fn start_minute(metadata: &crate::results::TestRunMetadata) -> String {
    if let Ok(time) = chrono::DateTime::parse_from_str(&metadata.start_time_local, "%Y-%m-%d %H:%M:%S %:z") {
        return time.format("%Y-%m-%d %H:%M").to_string();
    }
    if let Ok(utc) = chrono::NaiveDateTime::parse_from_str(&metadata.start_time_utc, "%Y-%m-%d %H:%M:%S UTC") {
        return utc.format("%Y-%m-%d %H:%M UTC").to_string();
    }
    String::from("Start time unavailable")
}

impl ChartRun {
    fn points(result: &TestRunResult, summary: Option<&PerfSummary>) -> Vec<ChartPoint> {
        let reconstructed = result.overall_stats.perf.is_none().then(|| summary.map(PerfRecord::from)).flatten();
        let record = result.overall_stats.perf.as_ref().or(reconstructed.as_ref());
        let steps = Steps::of(result);
        let threads = result.run_config.threads.thread_count;
        let configured = result.run_config.config_name.is_some()
            || steps.steps.iter().any(|s| s.config.manifest_block.is_some() || s.config.sweep.is_some());
        if result.cycles.iter().any(|c| c.visit.is_some()) {
            return configured::visits(result);
        }
        let mut points = configured::points(&steps, configured);
        if configured {
            return points;
        }
        if let Some(grid) = record.and_then(|r| r.grid.as_ref()) {
            for tier in Tier::ALL {
                let row = grid.tiers.iter().find(|r| r.tier == tier.name());
                let saved_speed_tier = if tier == Tier::Memory && grid.memory_full { "DRAMFull" } else { tier.speed_tiers()[0] };
                for &name in tier.speed_tiers() {
                    for (i, op) in OPS.iter().enumerate() {
                        let found = speed_steps(&steps, name, op);
                        let saved = row
                            .filter(|_| name == saved_speed_tier)
                            .and_then(|r| r.figure(["read", "write", "copy"][i], [r.read_mib_s, r.write_mib_s, r.copy_mib_s][i]));
                        let figure = saved.or_else(|| steps.speed(&found));
                        if let Some(figure) = figure {
                            let panel = if tier == Tier::Memory { ChartPanel::DramBandwidth } else { ChartPanel::CacheBandwidth };
                            let name = match name {
                                "DRAMSmall" => "DRAM Small",
                                "DRAMFull" => "DRAM Full",
                                _ => name,
                            };
                            points.push(point(panel, format!("{name} · {op}"), &found, threads, figure, 1024.0));
                        }
                    }
                }
                let panel = if tier == Tier::Memory { ChartPanel::DramLatency } else { ChartPanel::CacheLatency };
                let name = if tier == Tier::Memory { "DRAM" } else { tier.name() };
                let mut latency = |test, label, saved: Option<Figure>| {
                    let found = steps.named(test);
                    if let Some(figure) = saved.or_else(|| steps.latency(&found)) {
                        points.push(point(panel, format!("{name} · {label}"), &found, threads, figure, 1.0));
                    }
                };
                latency(tier.latency_test(), "Read P50", row.and_then(|r| r.figure("latency", r.latency_p50_ns)));
                if let Some(test) = tier.clean_test() {
                    latency(test, "Clean read P50", row.and_then(|r| r.figure("latency_clean", r.latency_clean_p50_ns)));
                }
                if let Some(test) = tier.write_latency_test() {
                    latency(test, "Fenced write P50 / 64 B", row.and_then(|r| r.figure("write_latency", r.write_latency_p50_ns)));
                }
            }
        }
        let full_read = steps.named("Lat-DRAMFull-Read");
        if let Some(figure) = steps.latency(&full_read) {
            points.push(point(ChartPanel::DramLatency, "DRAM · Full read P50".into(), &full_read, threads, figure, 1.0));
        }
        if let Some(load) = record.and_then(|r| r.under_load.as_ref()) {
            turnaround(&mut points, load, &steps);
        }
        points
    }

    pub(crate) fn from_result(result: &TestRunResult, summary: Option<&PerfSummary>) -> Self {
        let threads = result.run_config.threads.thread_count;
        let pages = &result.run_config.memory.page_mix;
        let state = if result.overall_stats.in_progress {
            "saved in progress"
        } else if result.cycles.last().is_some_and(|c| c.partial) {
            "partial final cycle"
        } else {
            ""
        };
        let cpu = &result.identity.machine.cpu_brand;
        let platform = if result.identity.virtualized {
            format!("{} VM", result.identity.hypervisor.as_deref().unwrap_or("guest"))
        } else {
            "Bare metal".to_owned()
        };
        let allocations = result
            .allocations
            .iter()
            .map(|a| {
                (a.id, ChartAllocation {
                    pages: a.config.memory.page_mix.clone(),
                    pinned: a.config.threads.pinned,
                    workers: a.config.threads.assignments.clone(),
                    worker_count: a.config.threads.thread_count,
                })
            })
            .collect::<std::collections::BTreeMap<_, _>>();
        let allocation_context = if allocations.len() > 1 {
            let min = allocations.values().map(|a| a.worker_count).min().unwrap_or(threads);
            let max = allocations.values().map(|a| a.worker_count).max().unwrap_or(threads);
            let workers = if min == max { min.to_string() } else { format!("{min}–{max}") };
            format!("{} allocations · {workers} workers", allocations.len())
        } else {
            format!("{threads} workers · {}", pages.describe())
        };
        let mut context = format!("{cpu} · {platform} · {allocation_context}");
        if !state.is_empty() {
            context.push_str(" · ");
            context.push_str(state);
        }
        let points = Self::points(result, summary);
        let mut notes = configured::notes(result);
        if result.overall_stats.in_progress && points.is_empty() {
            notes.insert(0, "This checkpoint has no performance measurements to plot.".into());
        }
        Self {
            run_id: result.metadata.run_id.clone(),
            context,
            allocations,
            cpu: cpu.clone(),
            system: result.identity.machine.system_product.clone(),
            platform,
            pages: pages.clone(),
            state,
            started: start_minute(&result.metadata),
            elapsed_secs: result.overall_stats.total_runtime_secs,
            points,
            notes,
            preferred: result.manifest.as_ref().and_then(|m| m.report.as_ref()).map(|r| r.charts.clone()),
        }
    }

    pub(crate) fn saved(result: &TestRunResult) -> Self {
        let fallback = result.overall_stats.perf.is_none().then(|| super::perf_summary(result)).flatten();
        Self::from_result(result, fallback.as_ref())
    }
}

impl super::TierRecord {
    fn figure(&self, key: &str, value: Option<f64>) -> Option<Figure> {
        value
            .map(|value| Figure::Measured { value, cut_short: self.cut_short.iter().any(|s| s == key) })
            .or_else(|| self.not_reached.iter().any(|s| s == key).then_some(Figure::NotReached))
    }
}

fn point(panel: ChartPanel, label: String, steps: &[&super::Step<'_>], threads: usize, figure: Figure, divisor: f64) -> ChartPoint {
    // The latency table takes the first measured occurrence. Throughput can average repeated occurrences of the same plan step.
    let step = steps.iter().copied().find(|s| s.average.runs > 0).or_else(|| steps.first().copied());
    let config = step.map(|s| s.config);
    let mut point = configured_point(panel, label, config, threads, figure, divisor);
    point.p5_ns = step.and_then(|s| s.average.latency_p5_ns);
    point.p95_ns = step.and_then(|s| s.average.latency_p95_ns);
    point.p99_ns = step.and_then(|s| s.average.latency_p99_ns);
    point
}

fn configured_point(
    panel: ChartPanel, label: String, config: Option<&crate::run_context::TestConfigSnapshot>, threads: usize, figure: Figure, divisor: f64,
) -> ChartPoint {
    let plan = config.and_then(|c| c.measure.as_ref());
    let extent_bytes = plan.and_then(|p| p.block_bytes).or_else(|| config.map(|c| c.extent_bytes)).filter(|&v| v > 0);
    ChartPoint {
        panel,
        label,
        step_key: None,
        step_alias: None,
        step_label: None,
        visit: None,
        allocation_id: None,
        sweep: None,
        registered_method: None,
        index_table_bytes: config.and_then(|c| c.index_table_bytes),
        chunk_bytes: config.map(|c| c.chunk_bytes).filter(|&v| v > 0),
        extent_bytes,
        workers: plan.map(|p| p.measurers).or(Some(threads)).filter(|&n| n > 0),
        method: config
            .filter(|c| matches!(panel, ChartPanel::DramLatency | ChartPanel::CacheLatency) && !c.function.is_empty())
            .map(|c| c.function.clone()),
        measurers: plan.cloned(),
        width_bits: config.and_then(|c| c.simd_width_bits.or_else(|| c.test.rsplit('-').next()?.parse().ok())),
        p5_ns: None,
        p95_ns: None,
        p99_ns: None,
        target_mib_s: None,
        target_range_mib_s: None,
        paired_range_ns: None,
        actual_read_mib_s: None,
        actual_write_mib_s: None,
        value: match figure {
            Figure::Measured { value, cut_short } => ChartValue::Measured { value: value / divisor, partial: cut_short },
            Figure::NotReached => ChartValue::NotReached,
        },
    }
}

fn turnaround(points: &mut Vec<ChartPoint>, load: &UnderLoadRecord, steps: &Steps<'_>) {
    let selected = steps.named(super::TURNAROUND_TEST);
    let summaries: Vec<&LoadedSummary> = steps
        .result
        .cycles
        .iter()
        .flat_map(|c| &c.tests)
        .filter(|t| selected.iter().any(|s| s.average.step == t.step))
        .filter_map(|t| t.loaded.as_deref())
        .collect();
    turnaround_points(points, load, &summaries)
}

fn turnaround_points(points: &mut Vec<ChartPoint>, load: &UnderLoadRecord, summaries: &[&LoadedSummary]) {
    let mut point = ChartPoint {
        panel: ChartPanel::Turnaround,
        label: "Turnaround".to_string(),
        step_key: None,
        step_alias: None,
        step_label: None,
        visit: None,
        allocation_id: None,
        sweep: None,
        registered_method: None,
        chunk_bytes: None,
        index_table_bytes: None,
        extent_bytes: summaries.first().map(|s| s.chain_bytes as u64).filter(|&n| n > 0),
        workers: None,
        method: summaries.first().map(|s| {
            format!(
                "Measurer CPU {} · node {} · loader threads {:?} · {:.1} ms windows",
                s.measurer.cpu, s.measurer.node, s.loaders, s.window_ms
            )
        }),
        measurers: None,
        width_bits: summaries.first().map(|s| s.width).filter(|&n| n > 0),
        p5_ns: None,
        p95_ns: None,
        p99_ns: None,
        target_mib_s: None,
        target_range_mib_s: None,
        paired_range_ns: None,
        actual_read_mib_s: None,
        actual_write_mib_s: None,
        value: ChartValue::NotReached,
    };
    let UnderLoadRecord::Measured(measured) = load else {
        points.push(point);
        return;
    };
    let super::MeasuredLoadRecord { levels, loaders, partial, .. } = measured;
    point.workers = loaders.checked_add(1);
    if levels.is_empty() {
        points.push(point);
        return;
    }
    for (i, level) in levels.iter().enumerate() {
        point.label = level.level.clone().unwrap_or_else(|| format!("{:.0} MiB/s", level.target_mib_s));
        point.target_mib_s = (level.target_mib_s > 0.0).then_some(level.target_mib_s);
        point.value = match (level.state.as_str(), level.turnaround_ns) {
            ("measured", Some(value)) => ChartValue::Measured { value, partial: *partial || level.cycles_matched < level.cycles },
            ("not_matched", _) => ChartValue::NotMatched,
            _ => ChartValue::NotReached,
        };
        let mut reads = Vec::new();
        let mut writes = Vec::new();
        let mut targets = Vec::new();
        let mut paired_range: Option<(f64, f64)> = None;
        for row in summaries.iter().filter_map(|s| s.rows.iter().find(|r| r.load == Load::Level(i))) {
            targets.extend(row.target_mib_s);
            if let (Some(r), Some(w)) = (&row.reads, &row.writes)
                && (level.state != "measured" || (row.matched != Some(false) && row.turnaround.is_some()))
            {
                reads.push(r.mib_s);
                writes.push(w.mib_s);
            }
            if matches!(point.value, ChartValue::Measured { .. })
                && row.matched == Some(true)
                && let Some(turnaround) = &row.turnaround
            {
                for &ns in &turnaround.pairs {
                    paired_range = Some(paired_range.map_or((ns, ns), |(low, high)| (low.min(ns), high.max(ns))));
                }
            }
        }
        point.actual_read_mib_s = mean(&reads);
        point.actual_write_mib_s = mean(&writes);
        let low = targets.iter().copied().reduce(f64::min);
        let high = targets.iter().copied().reduce(f64::max);
        point.target_range_mib_s = low.zip(high).filter(|(low, high)| low != high);
        point.paired_range_ns = paired_range;
        points.push(point.clone());
    }
}
