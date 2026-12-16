//! Turn saved Performance measurements into the same labelled chart rows for the run report, Compare and the clipboard.

use tmr::commands::{ChartPanel, ChartPoint, ChartRun, ChartValue};
use windows_reactor::*;

use crate::chart::bars::{self, Bar};
use crate::palette::brush;
use crate::window::Style;

pub(crate) struct Series<'a> {
    /// Stable palette slot. The order of the series in the slice determines the order within each group.
    pub id: usize,
    pub label: &'a str,
    pub run: &'a ChartRun,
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

fn metadata(point: &ChartPoint) -> Vec<String> {
    let mut details = Vec::new();
    if let Some(extent) = point.extent_bytes {
        let size = crate::sysinfo::size(extent as usize);
        details.push(if point.panel == ChartPanel::Turnaround { format!("{size} read chain") } else { format!("{size}/thread (min)") });
    }
    if let Some(workers) = point.workers {
        details.push(if workers == 1 { "1 thread".into() } else { format!("{workers} threads") });
    }
    if let Some(width) = point.width_bits {
        details.push(format!("{width}-bit"));
    }
    let percentiles: Vec<_> = [("P5", point.p5_ns), ("P95", point.p95_ns), ("P99", point.p99_ns)]
        .into_iter()
        .filter_map(|(label, ns)| ns.map(|ns| format!("{label} {ns:.2} ns")))
        .collect();
    if !percentiles.is_empty() {
        details.push(percentiles.join(" / "));
    }
    if point.panel == ChartPanel::Turnaround {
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

fn delta(point: &ChartPoint, base: &ChartPoint, base_label: &str, metric: Metric) -> Option<String> {
    let (value, reference) = (measured(point)?, measured(base)?);
    if metric == Metric::Turnaround && (point.target_range_mib_s.is_some() || base.target_range_mib_s.is_some()) {
        return Some("Target varied across cycles".into());
    }
    if !matches!(point.value, ChartValue::Measured { partial: false, .. })
        || !matches!(base.value, ChartValue::Measured { partial: false, .. })
    {
        return Some("Incomplete measurement".into());
    }
    if point.extent_bytes.is_none()
        || base.extent_bytes.is_none()
        || point.workers.is_none()
        || base.workers.is_none()
        || (metric == Metric::Bandwidth && (point.width_bits.is_none() || base.width_bits.is_none()))
    {
        return Some("Test conditions unavailable".into());
    }
    if point.method != base.method {
        return Some(format!(
            "Measurement setup changed · {} → {}",
            base.method.as_deref().unwrap_or("all workers"),
            point.method.as_deref().unwrap_or("all workers")
        ));
    }
    if point.extent_bytes != base.extent_bytes || point.workers != base.workers || point.width_bits != base.width_bits {
        return Some("Test conditions differ".into());
    }
    if metric == Metric::Turnaround && !point.target_mib_s.zip(base.target_mib_s).is_some_and(|(a, b)| same_rate(a, b)) {
        return None;
    }
    let difference = value - reference;
    let dp = if metric == Metric::Bandwidth { 1 } else { 2 };
    let mut change = format!("Δ vs {base_label} {difference:+.dp$} {}", metric.unit());
    // The signed paired difference can cross zero. A change in ns remains meaningful in both directions.
    if metric != Metric::Turnaround && reference > 0. {
        change.push_str(&format!(" ({:+.1}%)", difference / reference * 100.));
    }
    Some(change)
}

fn rows(series: &[Series<'_>], baseline: Option<usize>, metric: Metric, panel: ChartPanel) -> Vec<Bar> {
    let baseline = baseline.and_then(|id| series.iter().position(|s| s.id == id));
    let mut rows = Vec::new();
    for group in grouped(series, panel) {
        let Some(example) = group.iter().flatten().next() else { continue };
        for (i, (run, point)) in series.iter().zip(&group).enumerate() {
            let group_label = point.unwrap_or(example).label.as_str();
            let label = if series.len() > 1 { format!("{} · {group_label}", run.label) } else { group_label.to_owned() };
            let mut detail = point.map(metadata).unwrap_or_default();
            let value = point.and_then(measured);
            let printed = match point.map(|p| p.value) {
                Some(ChartValue::Measured { partial, .. }) if let Some(n) = value => {
                    let amount = match metric {
                        Metric::Bandwidth => format!("{n:.1}"),
                        Metric::Latency => format!("{n:.2}"),
                        Metric::Turnaround => format!("{n:+.2}"),
                    };
                    let state = if partial { " · partial" } else { "" };
                    format!("{amount} {}{state}", metric.unit())
                }
                Some(ChartValue::NotReached) => "Not reached".into(),
                Some(ChartValue::NotMatched) => "Unmatched load".into(),
                None if metric == Metric::Turnaround && example.target_mib_s.is_some() => "No matching target".into(),
                _ => "Not recorded".into(),
            };
            if let Some(base) = baseline.filter(|base| *base != i)
                && let (Some(point), Some(reference)) = (point, group[base])
                && let Some(change) = delta(point, reference, series[base].label, metric)
            {
                detail.push(change);
            }
            rows.push(Bar { series: run.id, label, value, printed, detail: detail.join(" · ") });
        }
    }
    rows
}

fn context(series: &Series<'_>) -> String {
    if series.run.context.is_empty() { series.label.to_string() } else { format!("{} · {}", series.label, series.run.context) }
}

fn missing(metric: Option<Metric>) -> String {
    format!("No {} measurements recorded.", metric.map_or("performance", Metric::label).to_lowercase())
}

/// Both the clipboard and the GUI traverse the same ordered panels. An empty filter shows every measured metric.
fn panels(
    series: &[Series<'_>], baseline: Option<usize>, filter: Option<Metric>,
) -> impl Iterator<Item = (Metric, &'static str, Vec<Bar>)> {
    Metric::ALL.into_iter().filter(move |metric| filter.is_none_or(|f| f == *metric)).flat_map(move |metric| {
        metric.panels().iter().filter_map(move |&(panel, title)| {
            let rows = rows(series, baseline, metric, panel);
            (!rows.is_empty()).then_some((metric, title, rows))
        })
    })
}

pub(crate) fn view(series: &[Series<'_>], baseline: Option<usize>, filter: Option<Metric>, p: Style<'_>) -> View {
    let note = |text: String| {
        p.text_at(12.)
            .foreground(brush(p.text_secondary))
            .text(text)
            .text_wrapping(TextWrapping::Wrap)
            .is_text_selection_enabled(true)
            .into()
    };
    let mut parts: Vec<View> = series.iter().map(|run| note(context(run))).collect();
    let first_panel = parts.len();
    for (metric, title, rows) in panels(series, baseline, filter) {
        parts.push(bars::panel(title, metric.unit(), metric == Metric::Turnaround, &rows, p));
    }
    if parts.len() == first_panel {
        parts.push(note(missing(filter)));
    }
    StackPanel::new().spacing(p.appearance.item_spacing).children(parts).into()
}

pub(crate) fn text(series: &[Series<'_>], baseline: Option<usize>, filter: Option<Metric>) -> String {
    let mut lines: Vec<String> = series.iter().map(context).collect();
    let first_panel = lines.len();
    for (_, title, rows) in panels(series, baseline, filter) {
        lines.push(String::new());
        lines.push(title.into());
        for row in rows {
            let mut line = format!("{}  {}", row.label, row.printed);
            if !row.detail.is_empty() {
                line.push_str("  ");
                line.push_str(&row.detail);
            }
            lines.push(line);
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
            method: None,
            actual_read_mib_s: None,
            actual_write_mib_s: None,
            p5_ns: None,
            p95_ns: None,
            p99_ns: None,
            value: ChartValue::Measured { value: n, partial: false },
        }
    }

    fn run(points: Vec<ChartPoint>) -> ChartRun {
        ChartRun { context: "test machine".into(), points }
    }

    #[test]
    fn all_charts_share_the_same_panel_order_and_units_as_the_individual_filters() {
        let measured = run(vec![
            sample(ChartPanel::DramLatency, "Read P50", 68.),
            sample(ChartPanel::Turnaround, "25%", -2.),
            sample(ChartPanel::DramBandwidth, "Read", 50.),
        ]);
        let series = [Series { id: 0, label: "Current", run: &measured }];
        let context = context(&series[0]);
        let all = text(&series, None, None);
        let mut expected = context.clone();
        for (metric, value) in Metric::ALL.into_iter().zip(["50.0 GiB/s", "68.00 ns", "-2.00 ns"]) {
            let filtered = text(&series, None, Some(metric));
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
        let series = [Series { id: 1, label: "A", run: &a }, Series { id: 0, label: "B", run: &b }];
        let output = text(&series, Some(1), Some(Metric::Turnaround));
        for expected in ["A · 25%  -2.00 ns", "B · 4000 MiB/s  +2.00 ns", "Δ vs A +4.00 ns", "reads 4040.0 MiB/s", "writes 3960.0 MiB/s"]
        {
            assert!(output.contains(expected), "{output}");
        }
        assert_eq!(output.matches("Δ vs").count(), 1);
        assert_eq!(output.matches("No matching target").count(), 2);
        let mut variable = a;
        variable.points[0].target_range_mib_s = Some((3900., 4100.));
        let series = [Series { id: 1, label: "A", run: &variable }, Series { id: 0, label: "B", run: &b }];
        let output = text(&series, Some(1), Some(Metric::Turnaround));
        assert!(output.contains("per-cycle targets 3900.00–4100.00 MiB/s"));
        assert!(output.contains("Target varied across cycles") && !output.contains("Δ vs"));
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
        let series = [Series { id: 1, label: "A", run: &a }, Series { id: 0, label: "B", run: &b }];
        let output = text(&series, Some(1), Some(Metric::Bandwidth));
        for expected in
            ["Δ vs A +0.0 GiB/s (+0.0%)", "2 threads", "Test conditions differ", "70.0 GiB/s · partial", "Full · Read  Not recorded"]
        {
            assert!(output.contains(expected), "{output}");
        }
        assert_eq!(output.matches("Δ vs").count(), 1);
        assert!(text(&series, Some(1), Some(Metric::Latency)).contains("No latency measurements recorded"));
    }

    #[test]
    fn charts_keep_recorded_percentiles_and_the_same_view_between_ticks() {
        let sample = ChartPoint { p95_ns: Some(71.5), ..sample(ChartPanel::DramLatency, "Read P50", 68.) };
        let measured = run(vec![sample]);
        let series = [Series { id: 0, label: "Current", run: &measured }];
        let output = text(&series, None, Some(Metric::Latency));
        assert!(output.contains("P95 71.50 ns"));
        assert!(!output.contains("P99"));
        let appearance = crate::settings::Appearance::default();
        let p = Style::new(&appearance, false);
        let chart = view(&series, None, Some(Metric::Latency), p);
        assert_eq!(chart, view(&series, None, Some(Metric::Latency), p));
        assert_ne!(chart, view(&series, None, Some(Metric::Turnaround), p));
    }
}
