//! Turn saved Performance measurements into the same labelled chart rows for the run report, Compare and the clipboard.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use tmr::commands::{ChartPanel, ChartPoint, ChartRun, ChartValue, MeasurementMethod};
use windows_reactor::*;

use crate::chart::bars::{self, Bar};
use crate::chart::lines;
use crate::palette::brush;
use crate::window::Style;

mod sweep_tiers;

pub(crate) struct Series<'a> {
    /// Stable series identity, independent of its reusable palette colour.
    pub id: usize,
    pub colour: usize,
    /// The file's slot in Compare, even if an earlier slot is empty.
    pub letter: &'static str,
    pub label: &'a str,
    pub run: &'a ChartRun,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) enum BarOrder {
    #[default]
    Legend,
    Ascending,
    Descending,
}

#[derive(Clone, Copy, Debug, Default, Eq, Ord, PartialEq, PartialOrd)]
pub(crate) enum SweepOperation {
    #[default]
    All,
    Read,
    Write,
    Copy,
}

impl SweepOperation {
    fn of(method: MeasurementMethod) -> Option<Self> {
        use MeasurementMethod::*;
        Some(match method {
            SequentialReadV1 | IndexedSequentialReadV1 | IndexedRandomReadV1 => Self::Read,
            SequentialCachedWriteV1 | SequentialStreamingWriteV1 | IndexedSequentialWriteV1 | IndexedRandomWriteV1 => Self::Write,
            SequentialCachedCopyV1 | SequentialStreamingCopyV1 | IndexedSequentialCopyV1 | IndexedRandomCopyV1 => Self::Copy,
            _ => return None,
        })
    }

    fn includes(self, point: &ChartPoint) -> bool {
        self == Self::All || point.panel != ChartPanel::SweepBandwidth || point.registered_method.and_then(Self::of) == Some(self)
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct ChartOptions {
    pub order: BarOrder,
    pub operation: SweepOperation,
}

impl BarOrder {
    pub const ALL: [Self; 3] = [Self::Legend, Self::Ascending, Self::Descending];

    fn compare(self, a: Option<f64>, b: Option<f64>) -> std::cmp::Ordering {
        match (a, b) {
            (Some(a), Some(b)) if self == Self::Ascending => a.total_cmp(&b),
            (Some(a), Some(b)) => b.total_cmp(&a),
            (a, b) => b.is_some().cmp(&a.is_some()),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) enum Metric {
    All,
    #[default]
    Bandwidth,
    Latency,
    Turnaround,
    BandwidthBySize,
    BandwidthByTier,
    LatencyBySize,
    LatencyByTier,
}

impl Metric {
    pub const ALL: [Self; 3] = [Self::Bandwidth, Self::Latency, Self::Turnaround];
    pub const CHOICES: [Self; 7] = [
        Self::Bandwidth,
        Self::BandwidthBySize,
        Self::BandwidthByTier,
        Self::Latency,
        Self::LatencyBySize,
        Self::LatencyByTier,
        Self::Turnaround,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::All => "All measured charts",
            Self::Bandwidth => "Bandwidth",
            Self::Latency => "Latency",
            Self::Turnaround => "Turnaround",
            Self::BandwidthBySize => "Bandwidth by size",
            Self::BandwidthByTier => "Bandwidth by tier",
            Self::LatencyBySize => "Latency by size",
            Self::LatencyByTier => "Latency by tier",
        }
    }

    fn panels(self) -> &'static [(ChartPanel, &'static str)] {
        const BANDWIDTH_SIZE: (ChartPanel, &str) = (ChartPanel::SweepBandwidth, "Bandwidth by working set");
        const BANDWIDTH_TIER: (ChartPanel, &str) = (ChartPanel::SweepTierBandwidth, "Bandwidth at measured sweep tiers");
        const LATENCY_SIZE: (ChartPanel, &str) = (ChartPanel::SweepLatency, "Latency by working set");
        const LATENCY_TIER: (ChartPanel, &str) = (ChartPanel::SweepTierLatency, "Latency at measured sweep tiers");
        match self {
            Self::All => &[],
            Self::Bandwidth => &[
                (ChartPanel::DramBandwidth, "DRAM · sequential bandwidth"),
                (ChartPanel::CacheBandwidth, "Cache · sequential bandwidth"),
                (ChartPanel::ConfiguredBandwidth, "Bandwidth by measured step"),
                BANDWIDTH_SIZE,
                BANDWIDTH_TIER,
            ],
            Self::Latency => &[
                (ChartPanel::DramLatency, "DRAM · latency"),
                (ChartPanel::CacheLatency, "Cache · latency"),
                (ChartPanel::ConfiguredLatency, "Latency by measured step"),
                LATENCY_SIZE,
                LATENCY_TIER,
            ],
            Self::Turnaround => &[(ChartPanel::Turnaround, "Read latency under competing writes minus under competing reads")],
            Self::BandwidthBySize => &[BANDWIDTH_SIZE],
            Self::BandwidthByTier => &[BANDWIDTH_TIER],
            Self::LatencyBySize => &[LATENCY_SIZE],
            Self::LatencyByTier => &[LATENCY_TIER],
        }
    }

    fn unit(self) -> &'static str {
        if matches!(self, Self::Bandwidth | Self::BandwidthBySize | Self::BandwidthByTier) { "GiB/s" } else { "ns" }
    }

    pub(crate) fn contains(self, panel: ChartPanel) -> bool {
        self == Self::All || self.panels().iter().any(|&(candidate, _)| candidate == panel)
    }

    pub(crate) fn available(self, series: &[Series<'_>]) -> bool {
        self == Self::All
            || self.panels().iter().any(|&(panel, _)| series.iter().any(|s| s.run.points.iter().any(|p| matches_panel(p, panel, None))))
    }
}

fn same_rate(a: f64, b: f64) -> bool {
    (a - b).abs() <= f64::EPSILON * a.max(b) * 8.
}

fn same_measurement(a: &ChartPoint, b: &ChartPoint) -> bool {
    if a.step_key != b.step_key || a.visit != b.visit {
        return false;
    }
    if a.panel == ChartPanel::Turnaround {
        match (a.target_mib_s, b.target_mib_s) {
            (Some(a), Some(b)) => same_rate(a, b),
            (None, None) => a.label == b.label,
            _ => false,
        }
    } else if a.step_key.is_some() {
        a.method == b.method
    } else {
        a.label == b.label
    }
}

/// Preserve the first run's order, inserting a tier or operation present in another run beside the measurements it follows there.
/// A turnaround level is identified by its resolved traffic rate, which may differ between two runs at the same percentage.
fn grouped<'a>(series: &[Series<'a>], panel: ChartPanel, blocks: Option<&[String]>) -> Vec<Vec<Option<&'a ChartPoint>>> {
    let mut groups: Vec<Vec<Option<&ChartPoint>>> = Vec::new();
    for (index, item) in series.iter().enumerate() {
        let mut insert_at = 0;
        for point in item.run.points.iter().filter(|p| matches_panel(p, panel, blocks)) {
            let matched = groups
                .iter()
                .position(|group| group[index].is_none() && group.iter().flatten().any(|known| same_measurement(point, known)));
            let position = matched.unwrap_or_else(|| {
                groups.insert(insert_at, vec![None; series.len()]);
                insert_at
            });
            groups[position][index] = Some(point);
            insert_at = position + 1;
        }
    }
    if panel == ChartPanel::Turnaround {
        let target = |group: &[Option<&ChartPoint>]| group.iter().flatten().find_map(|p| p.target_mib_s).unwrap_or(f64::INFINITY);
        groups.sort_by(|a, b| target(a).total_cmp(&target(b)));
    }
    groups
}

fn measured(point: &ChartPoint) -> Option<f64> {
    match point.value {
        ChartValue::Measured { value, .. } if value.is_finite() => Some(value),
        _ => None,
    }
}

// P50 is the primary bar value. The preceding columns use the same units and precision.
const LATENCY_COLUMNS: [&str; 4] = ["P5", "P95", "P99", "P50"];

fn percentile_cells(point: &ChartPoint) -> Vec<String> {
    let values = [point.p5_ns, point.p95_ns, point.p99_ns].map(|ns| ns.filter(|n| n.is_finite()));
    if values.iter().all(Option::is_none) {
        return Vec::new();
    }
    values.into_iter().map(|ns| ns.map_or_else(String::new, |v| format!("{v:.2}"))).collect()
}

fn metadata(point: &ChartPoint, run: &ChartRun) -> Vec<String> {
    let mut details = Vec::new();
    if let Some(workers) = point.workers {
        details.push(if workers == 1 { "1 thread".into() } else { format!("{workers} threads") });
    }
    if let Some(id) = point.allocation_id
        && let Some(a) = run.allocations.get(&id)
    {
        details.push(format!("allocation {id} · {}", a.pages.describe()));
    }
    if let Some(extent) = point.extent_bytes {
        let size = crate::sysinfo::size(extent as usize);
        details.push(if point.panel == ChartPanel::Turnaround { format!("{size} read chain") } else { format!("{size}/thread (min)") });
    }
    if let Some(width) = point.width_bits {
        details.push(format!("{width}-bit"));
    }
    if let Some(bytes) = point.index_table_bytes {
        details.push(format!("{bytes} B index table/worker"));
        if let Some(footprint) = point.extent_bytes.and_then(|extent| extent.checked_add(bytes)) {
            details.push(format!("{footprint} B payload + index/worker (min)"));
        }
    }
    if point.step_key.is_some()
        && let Some(bytes) = point.chunk_bytes
    {
        details.push(format!("{} chunks", crate::sysinfo::size(bytes as usize)));
    }
    if point.panel == ChartPanel::Turnaround {
        if let Some((low, high)) = point.paired_range_ns {
            details.push(format!("paired windows {low:+.2} to {high:+.2} ns"));
        }
        if let Some(rate) = point.target_mib_s {
            details.push(format!("target {rate:.2} MiB/s"));
        }
        if let Some((low, high)) = point.target_range_mib_s {
            details.push(format!("per-cycle targets {low:.2}–{high:.2} MiB/s"));
        }
        if let Some(rate) = point.actual_read_mib_s {
            details.push(format!("reads {rate:.1} MiB/s"));
        }
        if let Some(rate) = point.actual_write_mib_s {
            details.push(format!("writes {rate:.1} MiB/s"));
        }
    }
    details
}

/// Completed tier measurements can be compared under different test conditions when they use the same method.
#[derive(Default)]
struct Change {
    amount: Option<f64>,
    percent: Option<f64>,
    note: String,
}

impl Change {
    fn reason(note: impl Into<String>) -> Self {
        Self { note: note.into(), ..Default::default() }
    }

    fn amount(&self, metric: Metric) -> String {
        self.amount.map(|n| if metric == Metric::Bandwidth { format!("{n:+.1}") } else { format!("{n:+.2}") }).unwrap_or_default()
    }

    fn percent(&self) -> String {
        self.percent.map(|n| format!("{n:+.1}%")).unwrap_or_default()
    }

    fn describe(&self, base_label: &str, metric: Metric) -> String {
        let mut text = String::new();
        if self.amount.is_some() {
            text = format!("Δ vs {base_label} {} {}", self.amount(metric), metric.unit());
            if self.percent.is_some() {
                text.push_str(&format!(" ({})", self.percent()));
            }
        }
        if !self.note.is_empty() {
            if !text.is_empty() {
                text.push_str(" · ");
            }
            text.push_str(&self.note);
        }
        text
    }
}

fn delta(point: &ChartPoint, base: &ChartPoint, run: &ChartRun, reference_run: &ChartRun, metric: Metric) -> Option<Change> {
    let (value, reference) = (measured(point)?, measured(base)?);
    if metric == Metric::Turnaround && (point.target_range_mib_s.is_some() || base.target_range_mib_s.is_some()) {
        return Some(Change::reason("Target varied across cycles"));
    }
    if !matches!(point.value, ChartValue::Measured { partial: false, .. })
        || !matches!(base.value, ChartValue::Measured { partial: false, .. })
    {
        return Some(Change::reason("Incomplete measurement"));
    }
    if point.extent_bytes.is_none()
        || base.extent_bytes.is_none()
        || point.workers.is_none()
        || base.workers.is_none()
        || (metric == Metric::Bandwidth && (point.width_bits.is_none() || base.width_bits.is_none()))
    {
        return Some(Change::reason("Test conditions unavailable"));
    }
    if point.method != base.method {
        return Some(Change::reason(if point.method.is_some() && base.method.is_some() {
            "Measurement method changed"
        } else {
            "Measurement method unavailable"
        }));
    }
    if metric == Metric::Latency && point.method.is_none() {
        return Some(Change::reason("Measurement method unavailable"));
    }
    if metric == Metric::Turnaround && !point.target_mib_s.zip(base.target_mib_s).is_some_and(|(a, b)| same_rate(a, b)) {
        return None;
    }
    let mut differing = Vec::new();
    if point.workers != base.workers {
        differing.push("workers".to_string());
    }
    if !point.same_working_sets(base) {
        let sizes = match (base.extent_bytes, point.extent_bytes) {
            (Some(a), Some(b)) if a != b => {
                let (old, new) = (crate::sysinfo::size(a as usize), crate::sysinfo::size(b as usize));
                if old == new { format!("working set {a} → {b} B/thread") } else { format!("working set {old} → {new}/thread") }
            }
            _ => "individual working sets".to_string(),
        };
        differing.push(sizes);
    }
    if !point.same_measurer_placement(base) {
        differing.push("measurer placement".to_string());
    }
    if point.index_table_bytes != base.index_table_bytes {
        differing.push("index table size".into());
    }
    if point.chunk_bytes != base.chunk_bytes {
        differing.push("chunk size".into());
    }
    if point.width_bits != base.width_bits {
        differing.push("SIMD width".to_string());
    }
    if metric == Metric::Turnaround && !differing.is_empty() {
        return Some(Change::reason(format!("Test conditions differ · {}", differing.join(", "))));
    }
    for (current, base, name) in [
        (&run.cpu, &reference_run.cpu, "CPU"),
        (&run.system, &reference_run.system, "system"),
        (&run.platform, &reference_run.platform, "VM status"),
    ] {
        if current != base {
            differing.push(name.to_string());
        }
    }
    let current = point.allocation_id.and_then(|id| run.allocations.get(&id));
    let old = base.allocation_id.and_then(|id| reference_run.allocations.get(&id));
    if let (Some(cur), Some(old)) = (current, old)
        && (cur.pinned != old.pinned || cur.workers != old.workers)
    {
        differing.push("worker placement".into());
    }
    let pages = current.map_or(&run.pages, |a| &a.pages);
    let old_pages = old.map_or(&reference_run.pages, |a| &a.pages);
    if !pages.same_proportions(old_pages) {
        differing.push("page-size mix".to_string());
    }
    let difference = value - reference;
    let percent = (metric != Metric::Turnaround && reference > 0.).then_some(difference / reference * 100.).filter(|n| n.is_finite());
    let note = if differing.is_empty() { String::new() } else { format!("Test conditions differ · {}", differing.join(", ")) };
    difference.is_finite().then_some(Change { amount: Some(difference), percent, note })
}

const BANDWIDTH_OPS: [&str; 3] = ["Read", "Write", "Copy"];

fn operation(point: &ChartPoint) -> Option<usize> {
    if let Some(method) = point.registered_method {
        return match SweepOperation::of(method)? {
            SweepOperation::Read => Some(0),
            SweepOperation::Write => Some(1),
            SweepOperation::Copy => Some(2),
            SweepOperation::All => None,
        };
    }
    let op = point.label.rsplit(" · ").next()?;
    BANDWIDTH_OPS.iter().position(|&name| name == op)
}

/// Shorten the recorded test's name for a bar. A tier in a name identifies the test; its actual footprint is in the row details.
fn measured_step_caption(point: &ChartPoint) -> String {
    if let Some(alias) = &point.step_alias {
        return alias.clone();
    }
    let name = point.label.as_str();
    let short = name.trim_end_matches("_A");
    if let Some(speed) = short.strip_prefix("Spd-")
        && let Some((prefix, width)) = speed.rsplit_once('-')
        && matches!(width, "128" | "256" | "512")
        && let Some((tier, op)) = prefix.split_once('-')
        && BANDWIDTH_OPS.contains(&op)
    {
        let tier = match tier {
            "L1" | "L2" | "L3" => tier,
            "DRAMSmall" => "DRAM Small",
            "DRAMFull" => "DRAM Full",
            _ => return name.into(),
        };
        return format!("{tier} · {op}");
    }
    if let Some((tier, op)) = short.strip_prefix("Lat-").and_then(|s| s.split_once('-')) {
        let tier = match tier {
            "L1" | "L2" | "L3" | "DRAM" => tier,
            "DRAMFull" => "DRAM Full",
            _ => return name.into(),
        };
        let op = match op {
            "Read" => "Read",
            "Read-Clean" => "Clean read",
            "NTStore-SFence" if point.registered_method == Some(MeasurementMethod::FencedLineWriteV1) => "Fenced write",
            _ => return name.into(),
        };
        return format!("{tier} · {op}");
    }
    name.into()
}

fn machine_label(run: &ChartRun) -> &str {
    if run.cpu.trim().is_empty() { "CPU unavailable" } else { run.cpu.trim() }
}

fn system_details(run: &ChartRun) -> String {
    let pages = if run.allocations.len() > 1 { format!("{} allocations", run.allocations.len()) } else { run.pages.describe() };
    [run.system.as_str(), &run.platform, &pages].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" · ")
}

fn rows(
    series: &[Series<'_>], baseline: Option<usize>, metric: Metric, panel: ChartPanel, order: BarOrder, blocks: Option<&[String]>,
) -> Vec<Bar> {
    let baseline = baseline.and_then(|id| series.iter().position(|s| s.id == id));
    let mut rows = Vec::new();
    let measured_steps = matches!(panel, ChartPanel::ConfiguredBandwidth | ChartPanel::ConfiguredLatency);
    let groups: Vec<_> = grouped(series, panel, blocks)
        .into_iter()
        .filter_map(|group| {
            let example = *group.iter().flatten().next()?;
            let caption = if measured_steps { measured_step_caption(example) } else { example.label.clone() };
            Some((group, example, caption))
        })
        .collect();
    let mut occurrences = BTreeMap::new();
    if measured_steps {
        for (_, _, caption) in &groups {
            occurrences.entry(caption.as_str()).or_insert((0, 0)).0 += 1;
        }
    }
    for (group, example, caption) in &groups {
        // Repeated tests across blocks, cycles or passes still need distinguishable captions in the fixed-width column.
        let caption = match occurrences.get_mut(caption.as_str()) {
            Some((total, seen)) if *total > 1 => {
                *seen += 1;
                format!("#{seen} · {caption}")
            }
            _ => caption.clone(),
        };
        let mut indices: Vec<_> = (0..series.len()).collect();
        if order != BarOrder::Legend && metric != Metric::Turnaround {
            // Stable sort keeps ties in legend order. Incomplete and missing measurements follow the ranked runs.
            let rank = |index: usize| match group[index]?.value {
                ChartValue::Measured { value, partial: false } if value.is_finite() => Some(value),
                _ => None,
            };
            indices.sort_by(|&a, &b| order.compare(rank(a), rank(b)));
        }
        for (position, i) in indices.into_iter().enumerate() {
            let run = &series[i];
            let point = &group[i];
            let group_label = point.unwrap_or(example).label.as_str();
            let measurement = if series.len() > 1 { format!("{} · {group_label}", run.label) } else { group_label.to_owned() };
            let value = point.and_then(measured);
            let figure = match point {
                Some(p) => printed(p, metric, true),
                None if metric == Metric::Turnaround && example.target_mib_s.is_some() => "No matching target".into(),
                None => "Not recorded".into(),
            };
            let printed = point.map_or_else(|| figure.clone(), |p| printed(p, metric, false));
            let reading = format!("{measurement}  {figure}");
            let mut hover = vec![reading.clone()];
            let mut detail = vec![
                format!("{} · {}", machine_label(run.run), run.run.started),
                format!("{reading} · run elapsed {}", crate::model::hms(Duration::from_secs(run.run.elapsed_secs))),
            ];
            let columns = point.map_or_else(Vec::new, percentile_cells);
            if let Some(p) = point {
                if measured_steps && let Some(step) = &p.step_label {
                    let context = match &p.step_key {
                        Some((_, local, _)) if local != &p.label => format!("{step} · {local}"),
                        _ => step.clone(),
                    };
                    hover.push(context.clone());
                    detail.push(context);
                }
                let percentiles = LATENCY_COLUMNS
                    .iter()
                    .zip(&columns)
                    .filter(|(_, value)| !value.is_empty())
                    .map(|(label, value)| format!("{label} {value} ns"))
                    .collect::<Vec<_>>()
                    .join(" · ");
                for line in [metadata(p, run.run).join(" · "), percentiles] {
                    if !line.is_empty() {
                        hover.push(line.clone());
                        detail.push(line);
                    }
                }
                if let Some(method) = &p.method {
                    detail.push(format!("Method · {method}"));
                }
                if let Some(measurers) = &p.measurers {
                    detail.push(measurers.describe(false));
                }
            }
            let system = system_details(run.run);
            if !system.is_empty() {
                detail.push(system);
            }
            let change = baseline
                .filter(|&base| base != i)
                .and_then(|base| {
                    let change = delta((*point)?, group[base]?, run.run, series[base].run, metric)?;
                    detail.push(change.describe(series[base].label, metric));
                    Some(change)
                })
                .unwrap_or_default();
            if !change.note.is_empty() {
                hover.push(change.note.clone());
            }
            let colour =
                if series.len() == 1 && metric == Metric::Bandwidth { operation(example).unwrap_or(run.colour) } else { run.colour };
            rows.push(Bar {
                series: colour,
                run: if series.len() > 1 { run.letter.into() } else { String::new() },
                label: if position == 0 { caption.clone() } else { String::new() },
                value,
                printed,
                columns: if metric == Metric::Latency { columns } else { Vec::new() },
                hover: hover.join("\n"),
                detail: detail.join("\n"),
                percent: change.percent(),
                difference: change.amount(metric),
                warning: !change.note.is_empty(),
            });
        }
    }
    rows
}

fn printed(point: &ChartPoint, metric: Metric, with_unit: bool) -> String {
    match point.value {
        ChartValue::Measured { value, partial } if value.is_finite() => {
            let amount = match metric {
                Metric::Bandwidth | Metric::BandwidthBySize | Metric::BandwidthByTier => format!("{value:.1}"),
                Metric::All | Metric::Latency | Metric::LatencyBySize | Metric::LatencyByTier => format!("{value:.2}"),
                Metric::Turnaround => format!("{value:+.2}"),
            };
            let state = if partial { " · partial" } else { "" };
            if with_unit { format!("{amount} {}{state}", metric.unit()) } else { format!("{amount}{state}") }
        }
        ChartValue::NotReached => "Not reached".into(),
        ChartValue::NotMatched => "Unmatched load".into(),
        _ => "Not recorded".into(),
    }
}

fn context(series: &Series<'_>) -> String {
    let letter = if series.letter == series.label { "" } else { series.letter };
    [letter, series.label, &series.run.context, &series.run.started].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" · ")
}

fn legend_label(series: &[Series<'_>], i: usize) -> String {
    let run = series[i].run;
    let mut parts = Vec::new();
    if series.len() > 1 {
        parts.push(series[i].letter.to_owned());
    }
    parts.push(machine_label(run).into());
    if series.iter().any(|other| other.run.cpu == run.cpu && other.run.system != run.system) && !run.system.is_empty() {
        parts.push(run.system.clone());
    }
    parts.push(run.started.clone());
    if !run.state.is_empty() {
        parts.push(run.state.into());
    }
    parts.join(" · ")
}

fn key(label: &str, slot: usize, p: Style<'_>) -> Grid {
    let colours = p.chart_series();
    Grid::new().columns([GridLength::Auto, GridLength::STAR]).column_spacing(4.).children((
        Ellipse::new().height(8.).width(8.).fill(brush(colours[slot % colours.len()])).vertical_alignment(VerticalAlignment::Center),
        p.text_at(12.).text(label).grid_column(1).text_wrapping(TextWrapping::Wrap).foreground(brush(p.text_secondary)),
    ))
}

/// One percentage sweep uses its own lower peak. Overlay runs at their resolved traffic rates, since two
/// "50%" levels can represent different loads. A rate that changed across cycles has no single X coordinate.
fn turnaround_lines(
    series: &[Series<'_>], baseline: Option<usize>, blocks: Option<&[String]>,
) -> (&'static str, Vec<lines::Series>, Vec<String>) {
    let percent =
        |p: &ChartPoint| p.label.strip_suffix('%')?.trim().parse::<f64>().ok().filter(|n| n.is_finite() && (0.0..=100.).contains(n));
    let percent_axis = series.len() == 1 && {
        let mut found = series[0].run.points.iter().filter(|p| p.panel == ChartPanel::Turnaround && p.in_blocks(blocks));
        let first = found.next().map(|p| (p.step_key.as_ref(), p.visit));
        series[0]
            .run
            .points
            .iter()
            .filter(|p| p.panel == ChartPanel::Turnaround && p.in_blocks(blocks))
            .all(|p| Some((p.step_key.as_ref(), p.visit)) == first && percent(p).is_some())
    };
    let axis = if percent_axis { "Offered load (% of lower peak)" } else { "Offered load (MiB/s)" };
    let reference = baseline.and_then(|id| series.iter().find(|s| s.id == id));
    let mut notes = Vec::new();
    let mut traces = Vec::new();
    for run in series {
        let mut by_step = Vec::new();
        for point in run.run.points.iter().filter(|p| p.panel == ChartPanel::Turnaround && p.in_blocks(blocks)) {
            let key = (point.step_key.as_ref(), point.visit);
            if !by_step.contains(&key) {
                by_step.push(key);
            }
        }
        for key in by_step {
            let mut points = Vec::new();
            let mut step_label = None;
            for point in run.run.points.iter().filter(|p| p.panel == ChartPanel::Turnaround && (p.step_key.as_ref(), p.visit) == key) {
                step_label = point.step_label.as_deref();
                let x = if percent_axis { percent(point) } else { point.target_mib_s.filter(|v| v.is_finite() && *v > 0.) };
                let value = measured(point);
                let printed = printed(point, Metric::Turnaround, true);
                let mut details = vec![format!("{} · {} · {printed}", run.label, point.label)];
                details.extend(metadata(point, run.run));
                if let Some(base) = reference.filter(|s| s.id != run.id)
                    && let Some(other) = base.run.points.iter().find(|p| p.panel == ChartPanel::Turnaround && same_measurement(p, point))
                    && let Some(change) = delta(point, other, run.run, base.run, Metric::Turnaround)
                {
                    details.push(change.describe(base.label, Metric::Turnaround));
                }
                let detail = details.join("\n");
                if value.is_none() || x.is_none() || (!percent_axis && point.target_range_mib_s.is_some()) {
                    notes.push(detail.clone());
                }
                let y = value.filter(|_| percent_axis || point.target_range_mib_s.is_none());
                points.push(lines::Point { x, y, whisker: point.paired_range_ns, label: printed, detail });
            }
            // Sort each known stretch separately. An unrecorded target still breaks the line in acquisition order.
            for stretch in points.split_mut(|p| p.x.is_none()) {
                stretch.sort_by(|a, b| a.x.zip(b.x).map_or(std::cmp::Ordering::Equal, |(a, b)| a.total_cmp(&b)));
            }
            let label =
                if series.len() > 1 && run.letter != run.label { format!("{} · {}", run.letter, run.label) } else { run.label.to_owned() };
            let label = step_label.map_or_else(|| label.clone(), |s| format!("{label} · {s}"));
            let id = traces.len();
            traces.push(lines::Series {
                id: if key.0.is_some() { id } else { run.id },
                colour: if series.len() == 1 && key.0.is_some() { id } else { run.colour },
                label,
                points,
            });
        }
    }
    (axis, traces, notes)
}

struct SweepChart {
    traces: Vec<lines::Series>,
    tiers: [Vec<Bar>; 2],
}

#[derive(Clone, Copy, Eq, Ord, PartialEq, PartialOrd)]
struct SweepGeometry {
    extent: Option<u64>,
    chunk: Option<u64>,
    index: Option<u64>,
    workers: Option<usize>,
    width: Option<u32>,
}

impl From<&ChartPoint> for SweepGeometry {
    fn from(p: &ChartPoint) -> Self {
        Self { extent: p.extent_bytes, chunk: p.chunk_bytes, index: p.index_table_bytes, workers: p.workers, width: p.width_bits }
    }
}

fn tier_panel(panel: ChartPanel) -> bool {
    matches!(panel, ChartPanel::SweepTierBandwidth | ChartPanel::SweepTierLatency)
}

/// Plot each declared series at its actual working-set size. Both views use the same median of completed repeats.
fn working_sets(
    series: &[Series<'_>], panel: ChartPanel, metric: Metric, blocks: Option<&[String]>, baseline: Option<usize>, options: ChartOptions,
) -> SweepChart {
    let mut traces = Vec::new();
    let mut tiers = sweep_tiers::TierRows::default();
    let tier_view = tier_panel(panel);
    let source = match panel {
        ChartPanel::SweepTierBandwidth => ChartPanel::SweepBandwidth,
        ChartPanel::SweepTierLatency => ChartPanel::SweepLatency,
        other => other,
    };
    let reference = baseline.and_then(|id| series.iter().find(|s| s.id == id));
    let mut reference_groups = BTreeMap::<_, Vec<&ChartPoint>>::new();
    if let Some(base) = reference {
        for p in base.run.points.iter().filter(|p| matches_panel(p, panel, blocks) && options.operation.includes(p)) {
            if let Some(s) = &p.sweep
                && matches!(p.value, ChartValue::Measured { partial: false, .. })
                && measured(p).is_some()
            {
                reference_groups
                    .entry((s.series.as_str(), p.method.as_deref(), s.tier.as_deref(), s.requested_bytes, SweepGeometry::from(p)))
                    .or_default()
                    .push(p);
            }
        }
    }
    let mut series_index = 0;
    for (slot, run) in series.iter().enumerate() {
        let mut by_series = BTreeMap::<_, Vec<_>>::new();
        for point in run.run.points.iter().filter(|p| matches_panel(p, source, blocks)) {
            if let Some(s) = &point.sweep {
                by_series.entry((&s.series, point.method.as_deref(), point.workers, point.width_bits)).or_default().push((point, s));
            }
        }
        for ((identity, method, _, _), observations) in by_series {
            let (first_point, first) = observations[0];
            // Assign colours before filtering. In Compare, both access orders use the run's colour, so give them distinct markers.
            let colour = if series.len() == 1 { series_index } else { run.colour };
            let shuffled = matches!(
                first_point.registered_method,
                Some(
                    MeasurementMethod::IndexedRandomReadV1
                        | MeasurementMethod::IndexedRandomWriteV1
                        | MeasurementMethod::IndexedRandomCopyV1
                )
            );
            let id = series_index * 2 + usize::from(shuffled);
            series_index += 1;
            if !options.operation.includes(first_point) {
                continue;
            }
            let name = if series.len() > 1 { format!("{} · {}", run.letter, first.label) } else { first.label.clone() };
            let fixed = observations.iter().filter(|(_, s)| s.tier.is_none()).map(|(_, s)| s.requested_bytes);
            let bounds = fixed.clone().min().zip(fixed.max());
            let mut sizes = BTreeMap::<_, Vec<_>>::new();
            for (point, s) in observations {
                if tier_view && s.tier.is_none() {
                    continue;
                }
                if !tier_view
                    && s.tier.is_some()
                    && let (Some(x), Some((lo, hi))) = (point.extent_bytes, bounds)
                    && (x < lo || x > hi)
                {
                    continue;
                }
                sizes.entry((s.tier.as_deref(), s.requested_bytes, SweepGeometry::from(point))).or_default().push((point, s.repeat));
            }
            let mut anchors = Vec::new();
            let mut points = Vec::new();
            for ((tier, requested, geometry), obs) in sizes {
                let actual = geometry.extent;
                // Skipped tier steps still have configuration snapshots. Only a recorded sample qualifies the tier for bars.
                if tier_view && !obs.iter().any(|(p, _)| measured(p).is_some()) {
                    continue;
                }
                let complete: Vec<_> = obs
                    .iter()
                    .map(|&(point, _)| point)
                    .filter(|p| matches!(p.value,ChartValue::Measured{value,partial:false} if value.is_finite()))
                    .collect();
                let mut values: Vec<_> = complete.iter().filter_map(|p| measured(p)).collect();
                values.sort_by(f64::total_cmp);
                let n = values.len();
                let y = median(&values);
                let repeats = values.first().copied().zip(values.last().copied()).filter(|_| n > 1);
                // Each latency observation records a percentile distribution. An anchor's whisker spans the measured P5–P95 envelopes.
                let envelope =
                    complete.iter().filter_map(|p| p.p5_ns).reduce(f64::min).zip(complete.iter().filter_map(|p| p.p95_ns).reduce(f64::max));
                let whisker = if tier.is_some() && metric == Metric::Latency { envelope.or(repeats) } else { repeats };
                let request = tier.map_or_else(|| format!("requested {requested} B/worker"), |t| format!("{t} tier selection"));
                let mut details = vec![
                    name.clone(),
                    format!(
                        "{} · {request} · actual {}",
                        method.unwrap_or(""),
                        actual.map(|b| format!("{b} B/worker")).unwrap_or_else(|| "unavailable".into())
                    ),
                ];
                if let Some(y) = y {
                    details.push(format!("Median {y:.2} {} · {n}/{} complete repeats", metric.unit(), obs.len()));
                    if let Some((lo, hi)) = repeats {
                        details.push(format!("Repeat range {lo:.2}–{hi:.2} {}", metric.unit()));
                    }
                    if tier.is_some()
                        && let Some((lo, hi)) = envelope
                    {
                        details.push(format!("P5–P95 across captures {lo:.2}–{hi:.2} ns"));
                    }
                } else {
                    details.push("No complete measurement".into());
                }
                for &(point, repeat) in obs.iter().filter(|(p, _)| !matches!(p.value, ChartValue::Measured { partial: false, .. })) {
                    details.push(format!("Repeat {repeat} · {}", printed(point, metric, true)));
                }
                let mut change = Change::default();
                if let (Some(y), Some(base)) = (y, reference.filter(|s| s.id != run.id)) {
                    let key = (identity.as_str(), method, tier, requested, geometry);
                    if let Some(other) = reference_groups.get(&key) {
                        let mut baseline_values: Vec<_> =
                            other.iter().filter(|p| p.same_working_sets(complete[0])).filter_map(|p| measured(p)).collect();
                        baseline_values.sort_by(f64::total_cmp);
                        if let Some(b) = median(&baseline_values)
                            && let Some(other) = other.iter().find(|p| p.same_working_sets(complete[0]))
                            && let Some(comparison) = delta(complete[0], other, run.run, base.run, metric)
                        {
                            change = comparison;
                            if change.amount.is_some() {
                                change.amount = Some(y - b);
                                change.percent = (b > 0.).then_some((y - b) / b * 100.);
                            }
                        }
                    }
                    if tier_view && change.amount.is_none() && change.note.is_empty() {
                        change = Change::reason("No matching baseline measurement at this working set and method");
                    }
                    let description = change.describe(base.label, metric);
                    if !description.is_empty() {
                        details.push(description);
                    }
                }
                details.extend(metadata(obs[0].0, run.run));
                if tier_view && let Some(tier) = tier {
                    let label = format!("{tier} · {}", sweep_tiers::method_label(obs[0].0));
                    let size = |bytes: Option<u64>| {
                        bytes.map_or_else(String::new, |v| if v < 1024 { format!("{v} B") } else { crate::sysinfo::size(v as usize) })
                    };
                    let mut columns = vec![size(actual)];
                    if geometry.index.is_some() {
                        columns.push(size(geometry.index));
                    }
                    let printed = y.map_or_else(
                        || "No complete repeat".into(),
                        |y| if metric == Metric::Bandwidth { format!("{y:.1}") } else { format!("{y:.2}") },
                    );
                    let hover = details
                        .iter()
                        .take(3)
                        .map(String::as_str)
                        .chain((!change.note.is_empty()).then_some(change.note.as_str()))
                        .collect::<Vec<_>>()
                        .join("\n");
                    let detail = details.join("\n");
                    let row = Bar {
                        series: colour,
                        run: if series.len() > 1 { run.letter.into() } else { String::new() },
                        label,
                        value: y,
                        printed,
                        columns,
                        percent: change.percent(),
                        difference: change.amount(metric),
                        warning: !change.note.is_empty() || n != obs.len(),
                        hover,
                        detail,
                    };
                    tiers.insert((tier, identity, method), geometry, slot, series.len(), row);
                    continue;
                }
                let point = lines::Point {
                    x: if y.is_none() && tier.is_none() { Some(requested as f64) } else { actual.map(|v| v as f64) },
                    y,
                    whisker,
                    label: tier.unwrap_or_default().into(),
                    detail: details.join("\n"),
                };
                if tier.is_some() {
                    anchors.push(point);
                } else {
                    points.push(point);
                }
            }
            if !points.is_empty() {
                traces.push(lines::Series { id, colour, label: name.clone(), points });
            }
            if !anchors.is_empty() {
                anchors.sort_by(|a, b| a.x.partial_cmp(&b.x).unwrap_or(std::cmp::Ordering::Equal));
                let blank = || lines::Point { x: None, y: None, whisker: None, label: String::new(), detail: String::new() };
                let points = anchors.into_iter().flat_map(|p| [p, blank()]).collect();
                traces.push(lines::Series { id: id + 2, colour, label: format!("{name} · selected tiers"), points });
            }
        }
    }
    SweepChart { traces, tiers: tiers.finish(series, options.order) }
}

fn median(sorted: &[f64]) -> Option<f64> {
    let n = sorted.len();
    if n == 0 {
        None
    } else if n % 2 == 1 {
        Some(sorted[n / 2])
    } else {
        Some((sorted[n / 2 - 1] + sorted[n / 2]) / 2.)
    }
}

fn missing(metric: Option<Metric>) -> String {
    format!("No {} measurements recorded.", metric.filter(|m| *m != Metric::All).map_or("performance", Metric::label).to_lowercase())
}

fn matches_panel(point: &ChartPoint, panel: ChartPanel, blocks: Option<&[String]>) -> bool {
    point.in_blocks(blocks)
        && (point.panel == panel
            || (measured(point).is_some()
                && point.sweep.as_ref().is_some_and(|s| s.tier.is_some())
                && matches!(
                    (panel, point.panel),
                    (ChartPanel::SweepTierBandwidth, ChartPanel::SweepBandwidth) | (ChartPanel::SweepTierLatency, ChartPanel::SweepLatency)
                ))
            || (blocks.is_some()
                && matches!(
                    (panel, point.panel),
                    (ChartPanel::ConfiguredBandwidth, ChartPanel::SweepBandwidth)
                        | (ChartPanel::ConfiguredLatency, ChartPanel::SweepLatency)
                )))
}

type Panel<'a> = (Metric, ChartPanel, &'static str, Option<&'a [String]>);

/// A manifest's preferred chart list controls the initial view of its report, including repeated views of different blocks.
fn panels<'a>(series: &[Series<'a>], filter: Option<Metric>) -> Vec<Panel<'a>> {
    let mut panels = Vec::new();
    if filter.is_none()
        && let [s] = series
        && let Some(views) = &s.run.preferred
    {
        for view in views {
            let panel = match view.view.as_str() {
                "latency-by-size" => ChartPanel::SweepLatency,
                "bandwidth-by-size" => ChartPanel::SweepBandwidth,
                "latency-by-tier" => ChartPanel::SweepTierLatency,
                "bandwidth-by-tier" => ChartPanel::SweepTierBandwidth,
                "latency-by-step" => ChartPanel::ConfiguredLatency,
                "bandwidth-by-step" => ChartPanel::ConfiguredBandwidth,
                "turnaround" => ChartPanel::Turnaround,
                _ => continue,
            };
            for metric in Metric::ALL {
                if let Some(&(_, title)) = metric.panels().iter().find(|(p, _)| *p == panel) {
                    panels.push((metric, panel, title, Some(view.blocks.as_slice())));
                }
            }
        }
        return panels;
    }
    for metric in Metric::ALL {
        for &(panel, title) in metric.panels() {
            if filter.is_none_or(|f| f.contains(panel)) && series.iter().any(|s| s.run.points.iter().any(|p| matches_panel(p, panel, None)))
            {
                panels.push((metric, panel, title, None));
            }
        }
    }
    panels
}

/// Offer operations represented by the sweep panels and blocks in this report, including partially completed runs.
pub(crate) fn sweep_operations(series: &[Series<'_>], filter: Option<Metric>) -> Vec<SweepOperation> {
    let mut operations = BTreeSet::from([SweepOperation::All]);
    for (_, panel, _, blocks) in panels(series, filter) {
        if matches!(panel, ChartPanel::SweepBandwidth | ChartPanel::SweepTierBandwidth) {
            operations.extend(
                series
                    .iter()
                    .flat_map(|s| &s.run.points)
                    .filter(|p| matches_panel(p, panel, blocks))
                    .filter_map(|p| p.registered_method.and_then(SweepOperation::of)),
            );
        }
    }
    operations.into_iter().collect()
}

pub(crate) fn has_bars(series: &[Series<'_>], filter: Option<Metric>) -> bool {
    panels(series, filter).into_iter().any(|(_, panel, _, blocks)| {
        !matches!(panel, ChartPanel::SweepBandwidth | ChartPanel::SweepLatency | ChartPanel::Turnaround)
            && series.iter().any(|s| s.run.points.iter().any(|p| matches_panel(p, panel, blocks)))
    })
}

fn shows_operation_key(panels: &[Panel<'_>], run: &ChartRun) -> bool {
    panels.iter().any(|&(_, panel, _, blocks)| {
        matches!(panel, ChartPanel::CacheBandwidth | ChartPanel::DramBandwidth | ChartPanel::ConfiguredBandwidth)
            && run.points.iter().any(|p| matches_panel(p, panel, blocks) && operation(p).is_some())
    })
}

pub(crate) fn view(
    series: &[Series<'_>], baseline: Option<usize>, filter: Option<Metric>, width: f64, p: Style<'_>, options: ChartOptions,
    mut operation_picker: Option<View>,
) -> View {
    let note = |text: String| {
        p.text_at(12.)
            .foreground(brush(p.text_secondary))
            .text(text)
            .text_wrapping(TextWrapping::Wrap)
            .is_text_selection_enabled(true)
            .into()
    };
    let visible_panels = panels(series, filter);
    let mut parts: Vec<View> = Vec::new();
    for (i, run) in series.iter().enumerate() {
        let caption = legend_label(series, i);
        let legend = if series.len() == 1 {
            let mut header =
                vec![p.text_at(12.).text(caption).text_wrapping(TextWrapping::Wrap).foreground(brush(p.text_secondary)).into()];
            if shows_operation_key(&visible_panels, run.run) {
                header.push(
                    StackPanel::new()
                        .grid_column(1)
                        .orientation(Orientation::Horizontal)
                        .spacing(8.)
                        .children(BANDWIDTH_OPS.iter().enumerate().map(|(i, label)| key(label, i, p).into()).collect::<Vec<View>>())
                        .into(),
                );
            }
            Grid::new()
                .columns([GridLength::STAR, GridLength::Auto])
                .column_spacing(8.)
                .children(header)
                .tooltip_with(crate::chart::chart_tooltip(&context(run)))
        } else {
            key(&caption, run.colour, p).tooltip_with(crate::chart::chart_tooltip(&context(run)))
        };
        if let Some(picker) = operation_picker.take() {
            parts.push(
                Grid::new()
                    .columns([GridLength::STAR, GridLength::Auto])
                    .column_spacing(p.appearance.item_spacing)
                    .children((legend, picker))
                    .into(),
            );
        } else {
            parts.push(legend);
        }
    }
    let first_panel = parts.len();
    for (metric, panel, title, blocks) in visible_panels {
        if tier_panel(panel) {
            let chart = working_sets(series, panel, metric, blocks, baseline, options);
            if chart.tiers.iter().all(Vec::is_empty) {
                parts.push(note(format!("{title} · No selected tier measurements recorded.")));
            }
            for (region, rows) in ["DRAM", "Cache"].into_iter().zip(chart.tiers).filter(|(_, r)| !r.is_empty()) {
                let value_heading = if metric == Metric::Bandwidth { "GiB/s" } else { "P50 (ns)" };
                let mut headers = vec!["Set/worker"];
                if rows.iter().any(|r| r.columns.len() > 1) {
                    headers.push("Index/worker");
                }
                headers.push(value_heading);
                parts.push(bars::panel(&format!("{region} · {title}"), metric.unit(), false, &rows, &headers, p));
            }
        } else if matches!(panel, ChartPanel::SweepBandwidth | ChartPanel::SweepLatency) {
            let traces = working_sets(series, panel, metric, blocks, baseline, options).traces;
            let unit = if metric == Metric::Bandwidth { "Aggregate payload bandwidth (GiB/s)" } else { "Dependent read latency (ns)" };
            parts.push(lines::sizes_panel(title, unit, &traces, width, p));
            let incomplete = traces.iter().flat_map(|s| &s.points).filter(|p| p.x.is_some() && p.y.is_none()).count();
            if incomplete > 0 {
                parts.push(note(format!(
                    "{incomplete} working sets have no complete repeat. See the text report for individual observations."
                )));
            }
        } else if metric == Metric::Turnaround {
            let (axis, traces, notes) = turnaround_lines(series, baseline, blocks);
            parts.push(lines::panel(title, axis, "Paired latency difference (ns)", &traces, width, p));
            if traces.iter().flat_map(|s| &s.points).any(|p| p.x.is_some() && p.y.is_some() && p.whisker.is_some()) {
                parts.push(note("Whiskers show the range of recorded paired windows.".into()));
            }
            parts.extend(notes.into_iter().map(note));
        } else {
            let rows = rows(series, baseline, metric, panel, options.order, blocks);
            let headers = if rows.iter().any(|row| !row.columns.is_empty()) { LATENCY_COLUMNS.as_slice() } else { &[] };
            parts.push(bars::panel(title, metric.unit(), false, &rows, headers, p));
        }
    }
    if parts.len() == first_panel && series.iter().all(|s| s.run.notes.is_empty()) {
        let empty = filter.is_none() && matches!(series, [s] if s.run.preferred.as_ref().is_some_and(Vec::is_empty));
        parts.push(note(if empty { "The plan selected no charts. Choose All to see its measurements.".into() } else { missing(filter) }));
    }
    for run in series {
        parts.extend(run.run.notes.iter().map(|n| note(format!("{} · {n}", run.label))));
    }
    StackPanel::new().spacing(p.appearance.item_spacing).children(parts).into()
}

pub(crate) fn text(series: &[Series<'_>], baseline: Option<usize>, filter: Option<Metric>, options: ChartOptions) -> String {
    let mut lines: Vec<String> = series.iter().map(context).collect();
    let first_panel = lines.len();
    for (metric, panel, title, blocks) in panels(series, filter) {
        lines.push(String::new());
        lines.push(title.into());
        if tier_panel(panel) {
            let chart = working_sets(series, panel, metric, blocks, baseline, options);
            if chart.tiers.iter().all(Vec::is_empty) {
                lines.push("No selected tier measurements recorded.".into());
            }
            lines.extend(chart.tiers.into_iter().flatten().map(|row| row.detail));
            continue;
        }
        if matches!(panel, ChartPanel::SweepBandwidth | ChartPanel::SweepLatency) {
            for trace in working_sets(series, panel, metric, blocks, baseline, options).traces {
                lines.push(trace.label);
                lines.extend(trace.points.into_iter().filter(|p| !p.detail.is_empty()).map(|p| p.detail));
            }
            continue;
        }
        for row in rows(series, baseline, metric, panel, options.order, blocks) {
            // Run identities are already in the clipboard header. Every row keeps its full operation, units, conditions and delta.
            lines.push(row.detail.lines().skip(1).collect::<Vec<_>>().join("  "));
        }
    }
    if lines.len() == first_panel {
        lines.push(missing(filter));
    }
    for run in series {
        lines.extend(run.run.notes.iter().map(|n| format!("{} · {n}", run.label)));
    }
    lines.join("\r\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(panel: ChartPanel, label: &str, n: f64) -> ChartPoint {
        ChartPoint {
            panel,
            step_key: None,
            step_alias: None,
            step_label: None,
            visit: None,
            allocation_id: None,
            chunk_bytes: None,
            index_table_bytes: None,
            sweep: None,
            registered_method: None,
            label: label.into(),
            extent_bytes: Some(65536),
            workers: Some(4),
            width_bits: Some(256),
            target_mib_s: None,
            target_range_mib_s: None,
            method: matches!(panel, ChartPanel::DramLatency | ChartPanel::CacheLatency).then(|| label.to_string()),
            measurers: None,
            actual_read_mib_s: None,
            actual_write_mib_s: None,
            paired_range_ns: None,
            p5_ns: None,
            p95_ns: None,
            p99_ns: None,
            value: ChartValue::Measured { value: n, partial: false },
        }
    }

    fn run(points: Vec<ChartPoint>) -> ChartRun {
        ChartRun {
            cpu: "Test CPU".into(),
            context: "test machine".into(),
            started: "2026-12-17 00:00".into(),
            points,
            ..Default::default()
        }
    }

    #[test]
    fn measured_step_bars_show_what_ran_and_keep_repeated_visits_separate() {
        use MeasurementMethod::*;
        let panel = ChartPanel::ConfiguredBandwidth;
        let at = |name: &str, method: MeasurementMethod, step, pass| ChartPoint {
            step_key: Some((Some("perf".into()), name.into(), 1)),
            step_label: Some(format!("TMR Performance · 1/{pass}/1 · step {step}")),
            visit: Some((1, pass, 1)),
            registered_method: Some(method),
            method: Some(method.label().into()),
            ..sample(panel, name, 42.)
        };
        let a = run(vec![
            at("Spd-DRAMSmall-Read-256_A", SequentialReadV1, 64, 1),
            at("Spd-DRAMSmall-Write-256_A", SequentialStreamingWriteV1, 65, 1),
            at("Spd-DRAMSmall-Copy-256_A", SequentialStreamingCopyV1, 66, 1),
            at("Spd-DRAMFull-Read-256_A", SequentialReadV1, 67, 1),
            at("Spd-DRAMFull-Read-256_A", SequentialReadV1, 67, 2),
            ChartPoint {
                step_key: Some((Some("perf".into()), "User probe".into(), 1)),
                step_alias: Some("User probe".into()),
                ..at("Spd-L2-Read-256", SequentialReadV1, 68, 2)
            },
        ]);
        let mut b = a.clone();
        b.points[0].label = "Spd-DRAMSmall-Read-512_A".into();
        let series =
            [Series { id: 0, colour: 4, letter: "A", label: "A", run: &a }, Series { id: 1, colour: 5, letter: "B", label: "B", run: &b }];
        let single = rows(&series[..1], None, Metric::Bandwidth, panel, BarOrder::Legend, None);
        assert_eq!(single.iter().map(|row| (row.label.as_str(), row.series)).collect::<Vec<_>>(), [
            ("DRAM Small · Read", 0),
            ("DRAM Small · Write", 1),
            ("DRAM Small · Copy", 2),
            ("#1 · DRAM Full · Read", 0),
            ("#2 · DRAM Full · Read", 0),
            ("User probe", 0)
        ]);
        let pair = rows(&series, Some(0), Metric::Bandwidth, panel, BarOrder::Legend, None);
        assert_eq!(pair.len(), 2 * single.len());
        assert_eq!((pair[0].series, pair[1].series, pair[1].label.as_str()), (4, 5, ""));
        assert!(pair[1].detail.contains("Spd-DRAMSmall-Read-512_A"));
        assert!(pair[8].hover.contains("TMR Performance · 1/2/1 · step 67"));
        assert!(pair[10].hover.contains("Spd-L2-Read-256") && pair[10].hover.contains("User probe"));
        for (name, method, caption) in [
            ("Lat-L3-Read", DependentReadV1, "L3 · Read"),
            ("Lat-L3-Read-Clean", DependentReadV1, "L3 · Clean read"),
            ("Lat-DRAM-NTStore-SFence", FencedLineWriteV1, "DRAM · Fenced write"),
        ] {
            assert_eq!(measured_step_caption(&at(name, method, 45, 1)), caption);
        }
    }

    #[test]
    fn sweep_operation_uses_registered_methods_for_both_orders_and_preserves_other_panels() {
        use MeasurementMethod::*;
        let methods = [
            ("s0", IndexedSequentialReadV1),
            ("s1", IndexedRandomReadV1),
            ("s2", IndexedSequentialWriteV1),
            ("s3", IndexedRandomWriteV1),
            ("s4", IndexedSequentialCopyV1),
            ("s5", IndexedRandomCopyV1),
        ];
        let mut points: Vec<_> = methods
            .iter()
            .map(|&(id, method)| ChartPoint {
                registered_method: Some(method),
                method: Some(method.label().into()),
                step_key: Some((Some("sweep".into()), id.into(), 1)),
                sweep: Some(tmr::commands::SweepSample {
                    series: id.into(),
                    label: id.into(),
                    requested_bytes: 65536,
                    repeat: 1,
                    tier: None,
                }),
                ..sample(ChartPanel::SweepBandwidth, "Custom label", 82.)
            })
            .collect();
        points.push(sample(ChartPanel::DramLatency, "DRAM read P50", 48.));
        let mut chart = run(points);
        chart.preferred = Some(vec![tmr::manifest::Chart { view: "bandwidth-by-size".into(), blocks: vec!["other".into()] }]);
        let runs = [Series { id: 0, colour: 0, letter: "A", label: "Baseline", run: &chart }, Series {
            id: 1,
            colour: 1,
            letter: "B",
            label: "Compared",
            run: &chart,
        }];
        use SweepOperation as Op;
        assert_eq!(sweep_operations(&runs[..1], None), [Op::All]);
        let single = &runs[..1];
        for (block, show_key) in [("sweep", true), ("other", false)] {
            let blocks = [block.into()];
            let by_step: Panel<'_> = (Metric::Bandwidth, ChartPanel::ConfiguredBandwidth, "By step", Some(&blocks));
            assert_eq!(shows_operation_key(&[by_step], single[0].run), show_key);
        }
        assert!(!shows_operation_key(&panels(single, Some(Metric::BandwidthBySize)), single[0].run));
        assert_eq!(sweep_operations(&runs, Some(Metric::Latency)), [Op::All]);
        assert_eq!(sweep_operations(&runs, Some(Metric::BandwidthBySize)), [Op::All, Op::Read, Op::Write, Op::Copy]);
        for series in [&runs[..1], &runs[..]] {
            let traces = |options| working_sets(series, ChartPanel::SweepBandwidth, Metric::Bandwidth, None, Some(0), options).traces;
            let all_traces = traces(ChartOptions::default());
            for (i, operation) in [Op::Read, Op::Write, Op::Copy].into_iter().enumerate() {
                let options = ChartOptions { operation, ..ChartOptions::default() };
                let filtered = traces(options);
                assert_eq!(filtered.len(), 2 * series.len());
                assert_ne!(filtered[0].id % 4, filtered[1].id % 4);
                for trace in &filtered {
                    let original = all_traces.iter().find(|other| other.label == trace.label).unwrap();
                    assert_eq!((original.id, original.colour), (trace.id, trace.colour));
                }
                let body = text(series, Some(0), Some(Metric::All), options);
                assert!(body.contains("48.00 ns"), "{body}");
                for (j, &(_, method)) in methods.iter().enumerate() {
                    assert_eq!(body.contains(method.label()), i == j / 2, "{body}");
                }
            }
        }
    }

    #[test]
    fn sweep_tier_bars_use_complete_repeats_and_show_each_runs_footprint() {
        let make = |tier: Option<&str>, bytes: u64, repeat, rate| ChartPoint {
            registered_method: Some(MeasurementMethod::IndexedSequentialReadV1),
            method: Some("Indexed sequential read".into()),
            step_key: Some((Some("bandwidth".into()), "read".into(), repeat as usize)),
            extent_bytes: Some(bytes),
            index_table_bytes: Some(bytes / 16),
            sweep: Some(tmr::commands::SweepSample {
                series: "bandwidth/sequential-read".into(),
                label: "Seq read".into(),
                requested_bytes: if tier.is_some() { 0 } else { bytes },
                repeat,
                tier: tier.map(str::to_owned),
            }),
            ..sample(ChartPanel::SweepBandwidth, "sequence", rate)
        };
        let mut baseline = run(vec![
            make(None, 4096, 1, 999.),
            make(None, 1024 * 1024, 1, 1000.),
            make(Some("L1"), 8192, 1, 60.),
            make(Some("L1"), 8192, 2, 80.),
            make(Some("L2"), 16384, 1, 40.),
            make(Some("DRAM"), 2 * 1024 * 1024, 1, 12.),
        ]);
        let mut skipped = make(Some("L3"), 4 * 1024 * 1024, 1, 0.);
        skipped.value = ChartValue::NotReached;
        let mut narrow = run(vec![make(None, 4096, 1, 40.), skipped.clone()]);
        narrow.preferred = Some(vec![tmr::manifest::Chart { view: "bandwidth-by-tier".into(), blocks: vec!["bandwidth".into()] }]);
        let only_fixed = [Series { id: 0, colour: 0, letter: "A", label: "Narrow sweep", run: &narrow }];
        assert!(!Metric::BandwidthByTier.available(&only_fixed));
        assert!(!has_bars(&only_fixed, None));
        baseline.points.push(skipped);
        baseline.preferred = Some(vec![tmr::manifest::Chart { view: "bandwidth-by-size".into(), blocks: vec!["bandwidth".into()] }]);
        let mut partial = make(Some("L1"), 12288, 2, 1.);
        partial.value = ChartValue::Measured { value: 1., partial: true };
        let second = run(vec![make(Some("L1"), 12288, 1, 90.), partial, make(Some("L2"), 16384, 1, 50.)]);
        let series = [Series { id: 0, colour: 0, letter: "A", label: "Baseline", run: &baseline }, Series {
            id: 1,
            colour: 1,
            letter: "B",
            label: "Compared",
            run: &second,
        }];
        let options = ChartOptions { order: BarOrder::Descending, operation: SweepOperation::Read };
        let chart = working_sets(&series, ChartPanel::SweepTierBandwidth, Metric::Bandwidth, None, Some(0), options);
        let [dram, cache] = chart.tiers;
        assert_eq!(cache.iter().map(|r| r.value).collect::<Vec<_>>(), [Some(90.), Some(70.), Some(50.), Some(40.)]);
        assert_eq!(cache[0].label, "L1 · Seq read");
        assert_eq!(cache[0].columns, ["12 KiB", "768 B"]);
        assert_eq!(cache[1].columns, ["8 KiB", "512 B"]);
        assert!(cache[0].difference.is_empty() && cache[0].warning && cache[0].detail.contains("1/2 complete"));
        assert_eq!((&*cache[2].difference, &*cache[2].percent), ("+10.0", "+25.0%"));
        assert_eq!(dram.iter().map(|r| r.value).collect::<Vec<_>>(), [Some(12.), None]);
        assert_eq!(dram[1].printed, "Not recorded");
        assert!(!has_bars(&series[..1], None));
        assert!(has_bars(&series, Some(Metric::BandwidthByTier)));
        let body = text(&series, Some(0), Some(Metric::BandwidthByTier), options);
        assert!(body.contains("12288 B/worker") && !body.contains("999.00") && body.contains("Not recorded"));
        assert!(!text(&series[..1], None, None, options).contains("at measured sweep tiers"));
        baseline.preferred.as_mut().unwrap()[0].view = "bandwidth-by-tier".into();
        let preferred = [Series { id: 0, colour: 0, letter: "A", label: "Baseline", run: &baseline }];
        let body = text(&preferred, None, None, options);
        assert!(body.contains("at measured sweep tiers") && !body.contains("requested 4096 B"));
    }

    #[test]
    fn working_set_curves_use_measured_sizes_median_ranges_gaps_and_selected_blocks() {
        let sample_at = |block: &str, requested: u64, actual: u64, repeat: u32, value: f64| ChartPoint {
            method: Some("Dependent read P50".into()),
            step_key: Some((Some(block.into()), format!("p{requested}"), repeat as usize)),
            extent_bytes: Some(actual),
            sweep: Some(tmr::commands::SweepSample {
                series: format!("{block}/read"),
                label: block.into(),
                requested_bytes: requested,
                repeat,
                tier: None,
            }),
            ..sample(ChartPanel::SweepLatency, "dependent read", value)
        };
        let cold = sample_at("cold", 4096, 4096, 1, 5.);
        let mut warm = sample_at("warm", 16384, 8192, 1, 11.);
        warm.value = ChartValue::NotReached;
        let mut chart = run(vec![cold, sample_at("cold", 4096, 4096, 2, 9.), sample_at("warm", 4096, 4096, 1, 6.), warm]);
        chart.preferred = Some(vec![tmr::manifest::Chart { view: "latency-by-size".into(), blocks: vec!["warm".into()] }]);
        let series = [Series { id: 0, colour: 0, letter: "", label: "This run", run: &chart }];
        let all = working_sets(&series, ChartPanel::SweepLatency, Metric::Latency, None, None, ChartOptions::default()).traces;
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].points[0].y, Some(7.));
        assert_eq!(all[0].points[0].whisker, Some((5., 9.)));
        let preferred = panels(&series, None);
        let (metric, panel, _, ids) = preferred[0];
        let selected = working_sets(&series, panel, metric, ids, None, ChartOptions::default()).traces;
        assert_eq!(selected.len(), 1);
        assert_eq!(selected[0].label, "warm");
        assert_eq!((selected[0].points[1].x, selected[0].points[1].y), (Some(16384.), None));
        let body = text(&series, None, None, ChartOptions::default());
        assert!(body.contains("requested 16384 B/worker") && !body.contains("cold"));
        assert!(text(&series, None, Some(Metric::All), ChartOptions::default()).contains("cold"));
        let baseline = &series[0];
        let mut second = chart.clone();
        second.points[0].value = ChartValue::Measured { value: 9., partial: false };
        second.points[1].value = ChartValue::Measured { value: 13., partial: false };
        let combined = [Series { id: 0, colour: 0, letter: "A", label: "Baseline", run: baseline.run }, Series {
            id: 1,
            colour: 1,
            letter: "B",
            label: "Compared",
            run: &second,
        }];
        let comparison = text(&combined, Some(0), Some(Metric::All), ChartOptions::default());
        assert!(comparison.contains("Δ vs Baseline +4.00 ns (+57.1%)"), "{comparison}");
        assert!(!has_bars(&combined, None));
    }

    #[test]
    fn all_charts_share_the_same_panel_order_and_units_as_the_individual_filters() {
        let measured = run(vec![
            sample(ChartPanel::DramLatency, "Read P50", 68.),
            sample(ChartPanel::Turnaround, "25%", -2.),
            sample(ChartPanel::DramBandwidth, "Read", 50.),
        ]);
        let series = [Series { id: 0, colour: 0, letter: "", label: "Current", run: &measured }];
        let context = context(&series[0]);
        let all = text(&series, None, None, ChartOptions::default());
        let mut expected = context.clone();
        for (metric, value) in Metric::ALL.into_iter().zip(["50.0 GiB/s", "68.00 ns", "-2.00 ns"]) {
            let filtered = text(&series, None, Some(metric), ChartOptions::default());
            assert!(filtered.contains(value), "{filtered}");
            expected.push_str(filtered.strip_prefix(&context).unwrap());
        }
        assert_eq!(all, expected);
    }

    #[test]
    fn charts_pair_by_resolved_load_and_preserve_gaps_and_signed_values() {
        let at_rate = |label, target, n| ChartPoint {
            target_mib_s: Some(target),
            actual_read_mib_s: Some(target * 1.01),
            actual_write_mib_s: Some(target * 0.99),
            ..sample(ChartPanel::Turnaround, label, n)
        };
        let a = run(vec![at_rate("25%", 4000., -2.), at_rate("50%", 8000., 3.)]);
        let b = run(vec![at_rate("4000 MiB/s", 4000., 2.), at_rate("50%", 8500., 7.)]);
        let series =
            [Series { id: 1, colour: 1, letter: "A", label: "A", run: &a }, Series { id: 0, colour: 0, letter: "B", label: "B", run: &b }];
        let output = text(&series, Some(1), Some(Metric::Turnaround), ChartOptions::default());
        for expected in ["A · 25%  -2.00 ns", "B · 4000 MiB/s  +2.00 ns", "Δ vs A +4.00 ns", "reads 4040.0 MiB/s", "writes 3960.0 MiB/s"]
        {
            assert!(output.contains(expected), "{output}");
        }
        assert_eq!(output.matches("Δ vs").count(), 1);
        assert_eq!(output.matches("No matching target").count(), 2);
        let mut variable = a;
        variable.points[0].target_range_mib_s = Some((3900., 4100.));
        let series = [Series { id: 1, colour: 1, letter: "A", label: "A", run: &variable }, Series {
            id: 0,
            colour: 0,
            letter: "B",
            label: "B",
            run: &b,
        }];
        let output = text(&series, Some(1), Some(Metric::Turnaround), ChartOptions::default());
        assert!(output.contains("per-cycle targets 3900.00–4100.00 MiB/s"));
        assert!(output.contains("Target varied across cycles") && !output.contains("Δ vs"));
    }

    #[test]
    fn turnaround_overlays_each_run_at_its_offered_rate_and_leaves_unmatched_levels_open() {
        let at = |label, target, value| ChartPoint {
            target_mib_s: Some(target),
            paired_range_ns: Some((value - 0.5, value + 0.5)),
            ..sample(ChartPanel::Turnaround, label, value)
        };
        let a = run(vec![
            at("25%", 8000., -1.),
            ChartPoint { value: ChartValue::NotMatched, ..at("50%", 16000., -4.) },
            at("75%", 24000., -7.),
        ]);
        let b = run(vec![at("25%", 9000., 2.), at("50%", 18000., -1.), at("75%", 27000., -3.)]);
        let runs =
            [Series { id: 1, colour: 1, letter: "A", label: "A", run: &a }, Series { id: 0, colour: 0, letter: "B", label: "B", run: &b }];
        let (axis, single, _) = turnaround_lines(&runs[..1], None, None);
        assert_eq!(axis, "Offered load (% of lower peak)");
        assert_eq!(single[0].points.iter().filter_map(|p| p.x).collect::<Vec<_>>(), [25., 50., 75.]);
        let (axis, traces, notes) = turnaround_lines(&runs, Some(1), None);
        assert_eq!(axis, "Offered load (MiB/s)");
        assert_eq!(traces.iter().map(|s| s.id).collect::<Vec<_>>(), [1, 0]);
        assert_eq!((traces[0].points[0].x, traces[1].points[0].x), (Some(8000.), Some(9000.)));
        assert_eq!(traces[0].points[0].whisker, Some((-1.5, -0.5)));
        assert_eq!(traces[0].points[1].y, None);
        assert!(notes.iter().any(|n| n.contains("Unmatched load")));
        assert!(!traces[1].points[0].detail.contains("Δ vs"));
        let mut old = a;
        old.points[1].target_mib_s = None;
        let runs = [Series { id: 1, colour: 1, letter: "A", label: "A", run: &old }, Series {
            id: 0,
            colour: 0,
            letter: "B",
            label: "B",
            run: &b,
        }];
        let (_, traces, _) = turnaround_lines(&runs, Some(1), None);
        assert_eq!(traces[0].points.iter().map(|p| p.x).collect::<Vec<_>>(), [Some(8000.), None, Some(24000.)]);
    }

    #[test]
    fn completed_latency_keeps_observed_deltas_when_the_footprint_changes() {
        let mut a = run(vec![]);
        a.pages.large_2mib_gib = 28.;
        let mut b = a.clone();
        b.pages.large_2mib_gib = 24.;
        let base = ChartPoint { extent_bytes: Some(7 << 30), ..sample(ChartPanel::DramLatency, "Clean read P50", 146.4375) };
        let same = delta(&base, &base, &b, &a, Metric::Latency).unwrap();
        assert_eq!((same.amount, same.percent, same.note.as_str()), (Some(0.), Some(0.), ""));

        let changed =
            ChartPoint { extent_bytes: Some(6 << 30), value: ChartValue::Measured { value: 145.8125, partial: false }, ..base.clone() };
        let change = delta(&changed, &base, &b, &a, Metric::Latency).unwrap();
        assert_eq!(change.amount, Some(-0.625));
        assert_eq!(change.percent(), "-0.4%");
        assert_eq!(change.note, "Test conditions differ · working set 7 GiB → 6 GiB/thread");

        a.pages.huge_1gib_gib = 14.;
        b.pages.huge_1gib_gib = 12.;
        assert!(delta(&base, &base, &b, &a, Metric::Latency).unwrap().note.is_empty());
        b.pages.huge_1gib_gib = 6.;
        assert!(delta(&base, &base, &b, &a, Metric::Latency).unwrap().note.contains("page-size mix"));
        for method in [None, Some("different kernel".into())] {
            let incompatible = ChartPoint { method, ..base.clone() };
            assert!(delta(&incompatible, &base, &b, &a, Metric::Latency).unwrap().amount.is_none());
        }
    }

    #[test]
    fn charts_report_condition_mismatch_partial_and_missing_series() {
        let a = run(vec![
            sample(ChartPanel::DramBandwidth, "Small · Read", 50.),
            sample(ChartPanel::DramBandwidth, "Small · Write", 90.),
            sample(ChartPanel::DramBandwidth, "Small · Copy", 75.),
            sample(ChartPanel::DramBandwidth, "Full · Read", 48.),
        ]);
        let mut b = a.clone();
        b.points[1].workers = Some(2);
        b.points[2].value = ChartValue::Measured { value: 70., partial: true };
        b.points.pop();
        let series =
            [Series { id: 1, colour: 1, letter: "A", label: "A", run: &a }, Series { id: 0, colour: 0, letter: "B", label: "B", run: &b }];
        let output = text(&series, Some(1), Some(Metric::Bandwidth), ChartOptions::default());
        for expected in
            ["Δ vs A +0.0 GiB/s (+0.0%)", "2 threads", "Test conditions differ", "70.0 GiB/s · partial", "Full · Read  Not recorded"]
        {
            assert!(output.contains(expected), "{output}");
        }
        assert_eq!(output.matches("Δ vs").count(), 2);
        assert!(text(&series, Some(1), Some(Metric::Latency), ChartOptions::default()).contains("No latency measurements recorded"));
    }

    #[test]
    fn bar_colours_labels_units_and_warning_follow_the_number_of_displayed_runs() {
        let a = run(vec![
            sample(ChartPanel::DramBandwidth, "Small · Read", 50.),
            sample(ChartPanel::DramBandwidth, "Small · Write", 90.),
            sample(ChartPanel::DramBandwidth, "Small · Copy", 75.),
            sample(ChartPanel::DramBandwidth, "Full · Read", 0.),
        ]);
        let mut b = a.clone();
        b.cpu = "Other CPU".into();
        b.platform = "HyperV VM".into();
        b.pages.large_2mib_gib = 4.0;
        b.started = "2026-12-18 14:06".into();
        b.points[0].value = ChartValue::Measured { value: 45., partial: false };
        b.points[0].workers = Some(2);
        b.points[1].method = Some("different measurement".into());
        b.points[2].width_bits = None;
        b.points[3].value = ChartValue::Measured { value: 12., partial: false };
        let runs = [Series { id: 1, colour: 1, letter: "A", label: "Baseline", run: &a }, Series {
            id: 0,
            colour: 0,
            letter: "B",
            label: "Compared",
            run: &b,
        }];
        assert_eq!(legend_label(&runs[..1], 0), "Test CPU · 2026-12-17 00:00");
        assert_eq!(legend_label(&runs, 0), "A · Test CPU · 2026-12-17 00:00");
        assert_eq!(legend_label(&runs, 1), "B · Other CPU · 2026-12-18 14:06");
        let single = rows(&runs[..1], None, Metric::Bandwidth, ChartPanel::DramBandwidth, BarOrder::Legend, None);
        assert_eq!(single.iter().map(|b| b.series).collect::<Vec<_>>(), [0, 1, 2, 0]);
        assert!(single.iter().all(|b| b.run.is_empty() && !b.label.is_empty()));
        let grouped = rows(&runs, Some(1), Metric::Bandwidth, ChartPanel::DramBandwidth, BarOrder::Legend, None);
        assert_eq!(grouped.iter().map(|b| b.series).collect::<Vec<_>>(), [1, 0, 1, 0, 1, 0, 1, 0]);
        assert!(grouped.iter().step_by(2).all(|b| b.run == "A" && !b.label.is_empty()));
        assert!(grouped.iter().skip(1).step_by(2).all(|b| b.run == "B" && b.label.is_empty()));
        let b = &grouped[1];
        assert_eq!((b.percent.as_str(), b.difference.as_str(), b.printed.as_str(), b.warning), ("-10.0%", "-5.0", "45.0", true));
        assert!(b.detail.starts_with("Other CPU · 2026-12-18 14:06\nCompared · Small · Read  45.0 GiB/s"));
        assert!(b.detail.contains("2 threads · 64 KiB/thread (min) · 256-bit"));
        assert!(b.detail.contains("HyperV VM · 4.00 GiB 2 MiB pages"));
        assert!(b.detail.contains("Δ vs Baseline -5.0 GiB/s (-10.0%) · Test conditions differ · workers, CPU"));
        for i in [3, 5] {
            assert!(grouped[i].warning && grouped[i].percent.is_empty() && grouped[i].difference.is_empty());
        }
        assert!(grouped[7].percent.is_empty());
        assert_eq!(grouped[7].difference, "+12.0");
        let same_cpu = [Series { id: 1, colour: 1, letter: "A", label: "Baseline", run: &a }, Series {
            id: 0,
            colour: 0,
            letter: "B",
            label: "Compared",
            run: &a,
        }];
        assert_eq!(legend_label(&same_cpu, 1), "B · Test CPU · 2026-12-17 00:00");
    }

    #[test]
    fn charts_keep_recorded_percentiles_and_the_same_view_between_ticks() {
        let panel = ChartPanel::DramLatency;
        let mut measured = run(vec![
            ChartPoint { p95_ns: Some(71.5), p99_ns: Some(122.375), ..sample(panel, "Read P50", 68.) },
            ChartPoint { p5_ns: Some(0.), p95_ns: Some(f64::NAN), p99_ns: Some(2.5), ..sample(panel, "Clean read P50", 2.) },
            sample(panel, "Full read P50", 113.),
        ]);
        measured.system = "Saved machine model".into();
        let series = [Series { id: 0, colour: 0, letter: "", label: "Current", run: &measured }];
        let output = text(&series, None, Some(Metric::Latency), ChartOptions::default());
        assert!(output.contains("P95 71.50 ns · P99 122.38 ns"));
        assert!(output.contains("P5 0.00 ns · P99 2.50 ns"));
        let rows = rows(&series, None, Metric::Latency, panel, BarOrder::Legend, None);
        assert_eq!(rows[0].columns, ["", "71.50", "122.38"]);
        assert_eq!(rows[1].columns, ["0.00", "", "2.50"]);
        assert!(rows[2].columns.is_empty());
        let row = &rows[0];
        assert!(row.hover.contains("P95 71.50 ns") && row.hover.contains("4 threads"));
        for context in ["Test CPU", "2026-12-17", "Saved machine model", "run elapsed"] {
            assert!(!row.hover.contains(context) && row.detail.contains(context), "{context}");
        }
        let appearance = crate::settings::Appearance::default();
        let p = Style::new(&appearance, false);
        let chart = view(&series, None, Some(Metric::Latency), 640., p, ChartOptions::default(), None);
        assert_eq!(chart, view(&series, None, Some(Metric::Latency), 640., p, ChartOptions::default(), None));
        assert_eq!(chart, view(&series, None, Some(Metric::Latency), 1200., p, ChartOptions::default(), None));
        assert_ne!(chart, view(&series, None, Some(Metric::Turnaround), 640., p, ChartOptions::default(), None));
    }

    #[test]
    fn clearing_middle_slots_preserves_letters_colours_and_the_comparison_baseline() {
        let at_load = |value| ChartPoint { target_mib_s: Some(4096.), ..sample(ChartPanel::Turnaround, "25%", value) };
        let before = run(vec![sample(ChartPanel::DramBandwidth, "DRAM · Read", 20.), at_load(-1.)]);
        let after = run(vec![sample(ChartPanel::DramBandwidth, "DRAM · Read", 30.), at_load(-2.)]);
        let runs = [Series { id: 0, colour: 0, letter: "B", label: "Baseline", run: &before }, Series {
            id: 3,
            colour: 3,
            letter: "D",
            label: "Reference 2",
            run: &after,
        }];
        let rows = rows(&runs, Some(0), Metric::Bandwidth, ChartPanel::DramBandwidth, BarOrder::Legend, None);
        assert_eq!((rows[0].run.as_str(), rows[0].series), ("B", 0));
        assert_eq!((rows[1].run.as_str(), rows[1].series, rows[1].difference.as_str()), ("D", 3, "+10.0"));
        assert!(legend_label(&runs, 1).starts_with("D · "));
        assert!(text(&runs, Some(0), Some(Metric::Bandwidth), ChartOptions::default()).starts_with("B · Baseline · "));
        let (_, traces, _) = turnaround_lines(&runs, Some(0), None);
        assert_eq!(traces[1].label, "D · Reference 2");
    }

    #[test]
    fn bars_rank_each_measurement_and_keep_the_baseline_when_colours_repeat() {
        let panel = ChartPanel::DramBandwidth;
        let mut data = [9., 12., 6., 12., 4.].map(|n| run(vec![sample(panel, "Read", n), sample(panel, "Write", 18. - n)]));
        data[4].points[0].value = ChartValue::Measured { value: 4., partial: true };
        let series = ["A", "B", "C", "D", "E"].map(|letter| {
            let id = usize::from(letter.as_bytes()[0] - b'A');
            Series { id, colour: [1, 0, 2, 3, 0][id], letter, label: letter, run: &data[id] }
        });
        for (order, expected) in
            [(BarOrder::Legend, "ABCDEABCDE"), (BarOrder::Ascending, "CABDEBDACE"), (BarOrder::Descending, "BDACEECABD")]
        {
            let sorted = rows(&series, Some(0), Metric::Bandwidth, panel, order, None);
            let letters: String = sorted.iter().map(|row| row.run.as_str()).collect();
            assert_eq!(letters, expected);
            assert_eq!((sorted[0].label.as_str(), sorted[5].label.as_str()), ("Read", "Write"));
            assert!(sorted.iter().filter(|row| row.run == "A").all(|row| row.difference.is_empty()));
            let compared = sorted[..5].iter().find(|row| row.run == "B").unwrap();
            assert_eq!((compared.difference.as_str(), compared.percent.as_str()), ("+3.0", "+33.3%"));
        }
    }
}
