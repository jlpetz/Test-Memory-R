//! Turn saved Performance measurements into the same labelled chart rows for the run report, Compare and the clipboard.

use std::time::Duration;

use tmr::commands::{ChartPanel, ChartPoint, ChartRun, ChartValue};
use windows_reactor::*;

use crate::chart::bars::{self, Bar};
use crate::chart::lines;
use crate::palette::brush;
use crate::window::Style;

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

impl BarOrder {
    pub const ALL: [Self; 3] = [Self::Legend, Self::Ascending, Self::Descending];
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) enum Metric {
    #[default]
    Bandwidth,
    Latency,
    Turnaround,
}

impl Metric {
    pub const ALL: [Self; 3] = [Self::Bandwidth, Self::Latency, Self::Turnaround];

    pub fn label(self) -> &'static str {
        match self {
            Self::Bandwidth => "Bandwidth",
            Self::Latency => "Latency",
            Self::Turnaround => "Turnaround",
        }
    }

    fn panels(self) -> &'static [(ChartPanel, &'static str)] {
        match self {
            Self::Bandwidth => {
                &[(ChartPanel::DramBandwidth, "DRAM · sequential bandwidth"), (ChartPanel::CacheBandwidth, "Cache · sequential bandwidth")]
            }
            Self::Latency => &[(ChartPanel::DramLatency, "DRAM · latency"), (ChartPanel::CacheLatency, "Cache · latency")],
            Self::Turnaround => &[(ChartPanel::Turnaround, "Read latency under competing writes minus under competing reads")],
        }
    }

    fn unit(self) -> &'static str {
        if self == Self::Bandwidth { "GiB/s" } else { "ns" }
    }

    pub(crate) fn contains(self, panel: ChartPanel) -> bool {
        self.panels().iter().any(|&(candidate, _)| candidate == panel)
    }
}

fn same_rate(a: f64, b: f64) -> bool {
    (a - b).abs() <= f64::EPSILON * a.max(b) * 8.
}

fn same_measurement(a: &ChartPoint, b: &ChartPoint) -> bool {
    if a.panel == ChartPanel::Turnaround {
        match (a.target_mib_s, b.target_mib_s) {
            (Some(a), Some(b)) => same_rate(a, b),
            (None, None) => a.label == b.label,
            _ => false,
        }
    } else {
        a.label == b.label
    }
}

/// Preserve the first run's order, inserting a tier or operation present in another run beside the measurements it follows there.
/// A turnaround level is identified by its resolved traffic rate, which may differ between two runs at the same percentage.
fn grouped<'a>(series: &[Series<'a>], panel: ChartPanel) -> Vec<Vec<Option<&'a ChartPoint>>> {
    let mut groups: Vec<Vec<Option<&ChartPoint>>> = Vec::new();
    for (index, item) in series.iter().enumerate() {
        let mut insert_at = 0;
        for point in item.run.points.iter().filter(|p| p.panel == panel) {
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

fn metadata(point: &ChartPoint) -> Vec<String> {
    let mut details = Vec::new();
    if let Some(workers) = point.workers {
        details.push(if workers == 1 { "1 thread".into() } else { format!("{workers} threads") });
    }
    if let Some(extent) = point.extent_bytes {
        let size = crate::sysinfo::size(extent as usize);
        details.push(if point.panel == ChartPanel::Turnaround { format!("{size} read chain") } else { format!("{size}/thread (min)") });
    }
    if let Some(width) = point.width_bits {
        details.push(format!("{width}-bit"));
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
    if !run.pages.same_proportions(&reference_run.pages) {
        differing.push("page-size mix".to_string());
    }
    let difference = value - reference;
    let percent = (metric != Metric::Turnaround && reference > 0.).then(|| difference / reference * 100.).filter(|n| n.is_finite());
    let note = if differing.is_empty() { String::new() } else { format!("Test conditions differ · {}", differing.join(", ")) };
    difference.is_finite().then_some(Change { amount: Some(difference), percent, note })
}

const BANDWIDTH_OPS: [&str; 3] = ["Read", "Write", "Copy"];

fn operation(label: &str) -> Option<usize> {
    let op = label.rsplit(" · ").next()?;
    BANDWIDTH_OPS.iter().position(|&name| name == op)
}

fn machine_label(run: &ChartRun) -> &str {
    if run.cpu.trim().is_empty() { "CPU unavailable" } else { run.cpu.trim() }
}

fn system_details(run: &ChartRun) -> String {
    [run.system.as_str(), &run.platform, &run.pages.describe()].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" · ")
}

fn rows(series: &[Series<'_>], baseline: Option<usize>, metric: Metric, panel: ChartPanel, order: BarOrder) -> Vec<Bar> {
    let baseline = baseline.and_then(|id| series.iter().position(|s| s.id == id));
    let mut rows = Vec::new();
    for group in grouped(series, panel) {
        let Some(example) = group.iter().flatten().next() else { continue };
        let mut indices: Vec<_> = (0..series.len()).collect();
        if order != BarOrder::Legend && metric != Metric::Turnaround {
            // Stable sort keeps ties in legend order. Incomplete and missing measurements follow the ranked runs.
            let rank = |index: usize| match group[index]?.value {
                ChartValue::Measured { value, partial: false } if value.is_finite() => Some(value),
                _ => None,
            };
            indices.sort_by(|&a, &b| match (rank(a), rank(b)) {
                (Some(a), Some(b)) if order == BarOrder::Ascending => a.total_cmp(&b),
                (Some(a), Some(b)) => b.total_cmp(&a),
                (a, b) => b.is_some().cmp(&a.is_some()),
            });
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
                let percentiles = LATENCY_COLUMNS
                    .iter()
                    .zip(&columns)
                    .filter(|(_, value)| !value.is_empty())
                    .map(|(label, value)| format!("{label} {value} ns"))
                    .collect::<Vec<_>>()
                    .join(" · ");
                for line in [metadata(p).join(" · "), percentiles] {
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
                if series.len() == 1 && metric == Metric::Bandwidth { operation(group_label).unwrap_or(run.colour) } else { run.colour };
            rows.push(Bar {
                series: colour,
                run: if series.len() > 1 { run.letter.into() } else { String::new() },
                label: if position == 0 { group_label.to_string() } else { String::new() },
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
                Metric::Bandwidth => format!("{value:.1}"),
                Metric::Latency => format!("{value:.2}"),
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
fn turnaround_lines(series: &[Series<'_>], baseline: Option<usize>) -> (&'static str, Vec<lines::Series>, Vec<String>) {
    let percent =
        |p: &ChartPoint| p.label.strip_suffix('%')?.trim().parse::<f64>().ok().filter(|n| n.is_finite() && (0.0..=100.).contains(n));
    let percent_axis =
        series.len() == 1 && series[0].run.points.iter().filter(|p| p.panel == ChartPanel::Turnaround).all(|p| percent(p).is_some());
    let axis = if percent_axis { "Offered load (% of lower peak)" } else { "Offered load (MiB/s)" };
    let reference = baseline.and_then(|id| series.iter().find(|s| s.id == id));
    let mut notes = Vec::new();
    let mut traces = Vec::new();
    for run in series {
        let mut points = Vec::new();
        for point in run.run.points.iter().filter(|p| p.panel == ChartPanel::Turnaround) {
            let x = if percent_axis { percent(point) } else { point.target_mib_s.filter(|v| v.is_finite() && *v > 0.) };
            let value = measured(point);
            let printed = printed(point, Metric::Turnaround, true);
            let mut details = vec![format!("{} · {} · {printed}", run.label, point.label)];
            details.extend(metadata(point));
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
            stretch.sort_by(|a, b| a.x.unwrap().total_cmp(&b.x.unwrap()));
        }
        let label =
            if series.len() > 1 && run.letter != run.label { format!("{} · {}", run.letter, run.label) } else { run.label.to_owned() };
        traces.push(lines::Series { id: run.id, colour: run.colour, label, points });
    }
    (axis, traces, notes)
}

fn missing(metric: Option<Metric>) -> String {
    format!("No {} measurements recorded.", metric.map_or("performance", Metric::label).to_lowercase())
}

/// Both the clipboard and the GUI traverse the same ordered panels. An empty filter shows every measured metric.
fn panels(series: &[Series<'_>], filter: Option<Metric>) -> impl Iterator<Item = (Metric, ChartPanel, &'static str)> {
    Metric::ALL.into_iter().filter(move |metric| filter.is_none_or(|f| f == *metric)).flat_map(move |metric| {
        metric.panels().iter().filter_map(move |&(panel, title)| {
            series.iter().any(|s| s.run.points.iter().any(|p| p.panel == panel)).then_some((metric, panel, title))
        })
    })
}

pub(crate) fn view(
    series: &[Series<'_>], baseline: Option<usize>, filter: Option<Metric>, width: f64, p: Style<'_>, order: BarOrder,
) -> View {
    let note = |text: String| {
        p.text_at(12.)
            .foreground(brush(p.text_secondary))
            .text(text)
            .text_wrapping(TextWrapping::Wrap)
            .is_text_selection_enabled(true)
            .into()
    };
    let mut parts: Vec<View> = Vec::new();
    for (i, run) in series.iter().enumerate() {
        let caption = legend_label(series, i);
        if series.len() == 1 {
            let has_ops =
                filter.is_none_or(|f| f == Metric::Bandwidth) && run.run.points.iter().any(|point| Metric::Bandwidth.contains(point.panel));
            let mut header =
                vec![p.text_at(12.).text(caption).text_wrapping(TextWrapping::Wrap).foreground(brush(p.text_secondary)).into()];
            if has_ops {
                header.push(
                    StackPanel::new()
                        .grid_column(1)
                        .orientation(Orientation::Horizontal)
                        .spacing(8.)
                        .children(BANDWIDTH_OPS.iter().enumerate().map(|(i, label)| key(label, i, p).into()).collect::<Vec<View>>())
                        .into(),
                );
            }
            parts.push(
                Grid::new()
                    .columns([GridLength::STAR, GridLength::Auto])
                    .column_spacing(8.)
                    .children(header)
                    .tooltip_with(crate::chart::chart_tooltip(&context(run))),
            );
        } else {
            parts.push(key(&caption, run.colour, p).tooltip_with(crate::chart::chart_tooltip(&context(run))));
        }
    }
    let first_panel = parts.len();
    for (metric, panel, title) in panels(series, filter) {
        if metric == Metric::Turnaround {
            let (axis, traces, notes) = turnaround_lines(series, baseline);
            parts.push(lines::panel(title, axis, "Paired latency difference (ns)", &traces, width, p));
            if traces.iter().flat_map(|s| &s.points).any(|p| p.x.is_some() && p.y.is_some() && p.whisker.is_some()) {
                parts.push(note("Whiskers show the range of recorded paired windows.".into()));
            }
            parts.extend(notes.into_iter().map(note));
        } else {
            let rows = rows(series, baseline, metric, panel, order);
            let headers = if rows.iter().any(|row| !row.columns.is_empty()) { LATENCY_COLUMNS.as_slice() } else { &[] };
            parts.push(bars::panel(title, metric.unit(), false, &rows, headers, p));
        }
    }
    if parts.len() == first_panel {
        parts.push(note(missing(filter)));
    }
    StackPanel::new().spacing(p.appearance.item_spacing).children(parts).into()
}

pub(crate) fn text(series: &[Series<'_>], baseline: Option<usize>, filter: Option<Metric>, order: BarOrder) -> String {
    let mut lines: Vec<String> = series.iter().map(context).collect();
    let first_panel = lines.len();
    for (metric, panel, title) in panels(series, filter) {
        lines.push(String::new());
        lines.push(title.into());
        for row in rows(series, baseline, metric, panel, order) {
            // Run identities are already in the clipboard header. Every row keeps its full operation, units, conditions and delta.
            lines.push(row.detail.lines().skip(1).collect::<Vec<_>>().join("  "));
        }
    }
    if lines.len() == first_panel {
        lines.push(missing(filter));
    }
    lines.join("\r\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(panel: ChartPanel, label: &str, n: f64) -> ChartPoint {
        ChartPoint {
            panel,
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
    fn all_charts_share_the_same_panel_order_and_units_as_the_individual_filters() {
        let measured = run(vec![
            sample(ChartPanel::DramLatency, "Read P50", 68.),
            sample(ChartPanel::Turnaround, "25%", -2.),
            sample(ChartPanel::DramBandwidth, "Read", 50.),
        ]);
        let series = [Series { id: 0, colour: 0, letter: "", label: "Current", run: &measured }];
        let context = context(&series[0]);
        let all = text(&series, None, None, BarOrder::Legend);
        let mut expected = context.clone();
        for (metric, value) in Metric::ALL.into_iter().zip(["50.0 GiB/s", "68.00 ns", "-2.00 ns"]) {
            let filtered = text(&series, None, Some(metric), BarOrder::Legend);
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
        let output = text(&series, Some(1), Some(Metric::Turnaround), BarOrder::Legend);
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
        let output = text(&series, Some(1), Some(Metric::Turnaround), BarOrder::Legend);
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
        let (axis, single, _) = turnaround_lines(&runs[..1], None);
        assert_eq!(axis, "Offered load (% of lower peak)");
        assert_eq!(single[0].points.iter().filter_map(|p| p.x).collect::<Vec<_>>(), [25., 50., 75.]);
        let (axis, traces, notes) = turnaround_lines(&runs, Some(1));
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
        let (_, traces, _) = turnaround_lines(&runs, Some(1));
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
        let output = text(&series, Some(1), Some(Metric::Bandwidth), BarOrder::Legend);
        for expected in
            ["Δ vs A +0.0 GiB/s (+0.0%)", "2 threads", "Test conditions differ", "70.0 GiB/s · partial", "Full · Read  Not recorded"]
        {
            assert!(output.contains(expected), "{output}");
        }
        assert_eq!(output.matches("Δ vs").count(), 2);
        assert!(text(&series, Some(1), Some(Metric::Latency), BarOrder::Legend).contains("No latency measurements recorded"));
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
        let single = rows(&runs[..1], None, Metric::Bandwidth, ChartPanel::DramBandwidth, BarOrder::Legend);
        assert_eq!(single.iter().map(|b| b.series).collect::<Vec<_>>(), [0, 1, 2, 0]);
        assert!(single.iter().all(|b| b.run.is_empty() && !b.label.is_empty()));
        let grouped = rows(&runs, Some(1), Metric::Bandwidth, ChartPanel::DramBandwidth, BarOrder::Legend);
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
        let output = text(&series, None, Some(Metric::Latency), BarOrder::Legend);
        assert!(output.contains("P95 71.50 ns · P99 122.38 ns"));
        assert!(output.contains("P5 0.00 ns · P99 2.50 ns"));
        let rows = rows(&series, None, Metric::Latency, panel, BarOrder::Legend);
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
        let chart = view(&series, None, Some(Metric::Latency), 640., p, BarOrder::Legend);
        assert_eq!(chart, view(&series, None, Some(Metric::Latency), 640., p, BarOrder::Legend));
        assert_eq!(chart, view(&series, None, Some(Metric::Latency), 1200., p, BarOrder::Legend));
        assert_ne!(chart, view(&series, None, Some(Metric::Turnaround), 640., p, BarOrder::Legend));
    }

    #[test]
    fn clearing_middle_slots_preserves_letters_colours_and_the_comparison_baseline() {
        let before = run(vec![sample(ChartPanel::DramBandwidth, "DRAM · Read", 20.)]);
        let after = run(vec![sample(ChartPanel::DramBandwidth, "DRAM · Read", 30.)]);
        let runs = [Series { id: 0, colour: 0, letter: "B", label: "Baseline", run: &before }, Series {
            id: 3,
            colour: 3,
            letter: "D",
            label: "Reference 2",
            run: &after,
        }];
        let rows = rows(&runs, Some(0), Metric::Bandwidth, ChartPanel::DramBandwidth, BarOrder::Legend);
        assert_eq!((rows[0].run.as_str(), rows[0].series), ("B", 0));
        assert_eq!((rows[1].run.as_str(), rows[1].series, rows[1].difference.as_str()), ("D", 3, "+10.0"));
        assert!(legend_label(&runs, 1).starts_with("D · "));
        assert!(text(&runs, Some(0), Some(Metric::Bandwidth), BarOrder::Legend).starts_with("B · Baseline · "));
        let (_, traces, _) = turnaround_lines(&runs, Some(0));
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
            let sorted = rows(&series, Some(0), Metric::Bandwidth, panel, order);
            let letters: String = sorted.iter().map(|row| row.run.as_str()).collect();
            assert_eq!(letters, expected);
            assert_eq!((sorted[0].label.as_str(), sorted[5].label.as_str()), ("Read", "Write"));
            assert!(sorted.iter().filter(|row| row.run == "A").all(|row| row.difference.is_empty()));
            let compared = sorted[..5].iter().find(|row| row.run == "B").unwrap();
            assert_eq!((compared.difference.as_str(), compared.percent.as_str()), ("+3.0", "+33.3%"));
        }
    }
}
