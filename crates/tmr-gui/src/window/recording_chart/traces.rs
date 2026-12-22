//! Series appearance and aggregation for the detailed and overview plots.
use super::*;
use crate::recording::ObservationBucket;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Mode {
    Points,
    Line,
    #[default]
    MarkedLine,
    Range,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct TraceAppearance {
    mode: Mode,
    width: u8,
}

impl Default for TraceAppearance {
    fn default() -> Self {
        Self { mode: Mode::MarkedLine, width: 2 }
    }
}

impl TraceAppearance {
    /// Statistics for the observed range at the cursor, using the same visible pixel grouping as the plot.
    pub(super) fn range_at(self, series: &SensorSeries, recording: &Recording, span: Span, width: f64, at: u64) -> Option<String> {
        if self.mode != Mode::Range || at < span.from || at > span.to {
            return None;
        }
        let scale = PlotScale::new(span, width, 0., (0., 0.));
        let mut sample = None;
        visit_ranges(series, scale, Some(at), |item| {
            if let RangeItem::Bucket(b) = item
                && b.from <= at
                && at <= b.to
                && b.count > 1
            {
                sample = Some(b);
            }
        });
        let b = sample?;
        Some(format!(
            "{}–{} · {} readings · {}–{} · mean {}{}",
            precise_time(b.from),
            precise_time(b.to),
            b.count,
            sensors::amount(series.unit, b.min),
            sensors::measurement(series.unit, b.max, recording),
            sensors::measurement(series.unit, b.mean, recording),
            if b.has_gap { " · contains a gap" } else { "" }
        ))
    }
}

pub(super) fn style_menu(p: Style<'_>, appearance: TraceAppearance, change: &Callback<Action>) -> View {
    let change = change.clone();
    let mark = |name: &str, selected: bool| if selected { format!("✓ {name}") } else { name.to_owned() };
    let modes = [("Points", Mode::Points), ("Line", Mode::Line), ("Line + points", Mode::MarkedLine), ("Min–max + mean", Mode::Range)];
    let widths = [("Thin", 1), ("Medium", 2), ("Thick", 3)];
    let items = modes
        .map(|(name, m)| MenuItem::item(name, mark(name, appearance.mode == m)))
        .into_iter()
        .chain([MenuItem::separator(1usize)])
        .chain(widths.map(|(name, w)| MenuItem::item(name, mark(name, appearance.width == w))));
    p.button(Button::new(), "Traces ▾", ButtonStyle::Default)
        .padding(Thickness::xy(8., 2.))
        .automation_id("tmr-recording-traces")
        .automation_name("Trace style and width")
        .tooltip_with(crate::chart::chart_tooltip(
            "Points mark observations. Min–max + mean groups readings by screen pixel or retained time interval. Zooming into a single condensed interval shows its retained observations.",
        ))
        .menu(Menu::new(items, move |key: Key| {
            let name = key.as_str();
            if let Some((_, mode)) = modes.iter().find(|(k, _)| Some(*k) == name) {
                change.call(Action::Trace(TraceAppearance { mode: *mode, ..appearance }));
            } else if let Some((_, width)) = widths.iter().find(|(k, _)| Some(*k) == name) {
                change.call(Action::Trace(TraceAppearance { width: *width, ..appearance }));
            }
        }))
}

#[derive(Clone, Copy)]
pub(super) struct PlotScale {
    span: Span,
    width: f64,
    height: f64,
    limits: (f64, f64),
}

impl PlotScale {
    pub(super) fn new(span: Span, width: f64, height: f64, limits: (f64, f64)) -> Self {
        Self { span, width, height, limits }
    }

    pub(super) fn x(self, ms: u64) -> f64 {
        (ms as f64 - self.span.from as f64) / self.span.width().max(1) as f64 * self.width
    }

    pub(super) fn y(self, value: f64) -> f64 {
        // Normalize before subtraction so even widely separated finite sensor values map to finite coordinates.
        let (lo, hi) = self.limits;
        let magnitude = lo.abs().max(hi.abs()).max(1.);
        let (bottom, top) = (lo / magnitude, hi / magnitude);
        let ratio = if top > bottom { (value / magnitude - bottom) / (top - bottom) } else { 0.5 };
        1.5 + (self.height - 3.) * (1. - ratio.clamp(0., 1.))
    }
}

pub(super) fn render_trace(
    svg: &mut String, series: &SensorSeries, (span, w, h, limits): (Span, f64, f64, (f64, f64)), colour: Color, style: TraceAppearance,
    overview: bool,
) -> Vec<Span> {
    let width = f64::from(style.width) * if overview { 0.65 } else { 1. };
    if style.mode == Mode::Range
        && let Some(edges) = range_trace(svg, series, PlotScale::new(span, w, h, limits), colour, width, overview)
    {
        return edges;
    }
    let (line, points) = series_paths(series, span, w, h, limits);
    observations(svg, &line, &points, colour, style.mode, width, overview);
    vec![span]
}

fn observations(svg: &mut String, line: &str, points: &str, colour: Color, mode: Mode, width: f64, overview: bool) {
    let stroke = stroke(colour);
    if mode != Mode::Points {
        let _ = write!(svg, r#"<path d="{line}" {stroke} stroke-width="{width}" stroke-linecap="round" stroke-linejoin="round"/>"#);
    }
    if mode != Mode::Line {
        let diameter = width * 2. + if overview { 0. } else { 0.5 };
        let _ = write!(svg, r#"<path d="{points}" {stroke} stroke-width="{diameter}" stroke-linecap="round"/>"#);
    }
}

#[derive(Default)]
struct RangePaths {
    band: String,
    average: String,
    previous: Option<(f64, f64, f64)>,
    widest_count: u64,
}

impl RangePaths {
    fn emit(&mut self, b: ObservationBucket, scale: PlotScale) {
        let x = scale.x(b.from + (b.to - b.from) / 2);
        let (top, bottom) = (scale.y(b.max), scale.y(b.min));
        let y = scale.y(b.mean);
        if let Some((previous_x, previous_top, previous_bottom)) = self.previous {
            let _ =
                write!(self.band, "M{previous_x:.2} {previous_top:.2}L{x:.2} {top:.2}V{bottom:.2}L{previous_x:.2} {previous_bottom:.2}Z");
            let _ = write!(self.average, "L{x:.2} {y:.2}");
        } else {
            let _ = write!(self.average, "M{x:.2} {y:.2}h0.01");
        }
        // A vertical range also needs width when it is the sole interval between two gaps.
        if top < bottom {
            let left = x - 0.5;
            let _ = write!(self.band, "M{left:.2} {top:.2}h1V{bottom:.2}h-1Z");
        }
        self.previous = Some((x, top, bottom));
        self.widest_count = self.widest_count.max(b.count);
    }
}

enum RangeItem<'a> {
    Bucket(ObservationBucket),
    Gap,
    Edge(&'a [SensorPoint]),
}

/// Visit the same intervals for the plot and inspector. The latter only needs the pixel under its cursor.
fn visit_ranges<'a>(series: &'a SensorSeries, scale: PlotScale, focus: Option<u64>, mut visit: impl FnMut(RangeItem<'a>)) {
    let span = scale.span;
    let pixel = |ms| scale.x(ms).floor();
    let focused = focus.map(pixel);
    let before = |ms| ms < span.from || focused.is_some_and(|p| pixel(ms) < p);
    let through = |ms| ms <= span.to && focused.is_none_or(|p| pixel(ms) <= p);
    let mut pending = None::<ObservationBucket>;
    // Merge complete intervals in the same pixel. Preserve outages and keep a partial edge as individual retained observations.
    let mut push = |b: ObservationBucket, edge: Option<&'a [SensorPoint]>| {
        if let Some(last) = &mut pending
            && !b.has_gap
            && edge.is_none()
            && pixel(last.from) == pixel(b.to)
        {
            last.merge(b);
            return;
        }
        if let Some(previous) = pending.take() {
            visit(RangeItem::Bucket(previous));
        }
        if let Some(points) = edge {
            visit(RangeItem::Gap);
            visit(RangeItem::Edge(points));
        } else if b.has_gap {
            visit(RangeItem::Gap);
            if b.count > 0 {
                visit(RangeItem::Bucket(b));
                visit(RangeItem::Gap);
            }
        } else {
            pending = Some(b);
        }
    };
    if series.buckets.is_empty() {
        let first = series.points.partition_point(|p| before(p.ms));
        let last = series.points.partition_point(|p| through(p.ms));
        for point in &series.points[first..last] {
            push(ObservationBucket::from_point(*point), None);
        }
    } else {
        let first = series.buckets.partition_point(|b| before(b.to));
        let last = series.buckets.partition_point(|b| through(b.from));
        for &b in &series.buckets[first..last] {
            let edge = (b.from < span.from || b.to > span.to).then(|| {
                let from = series.points.partition_point(|p| p.ms < b.from.max(span.from));
                let to = series.points.partition_point(|p| p.ms <= b.to.min(span.to));
                &series.points[from..to]
            });
            push(b, edge);
        }
    }
    if let Some(last) = pending {
        visit(RangeItem::Bucket(last));
    }
}

fn range_trace(svg: &mut String, series: &SensorSeries, scale: PlotScale, colour: Color, width: f64, overview: bool) -> Option<Vec<Span>> {
    let mut range = RangePaths::default();
    let mut edges = Vec::new();
    visit_ranges(series, scale, None, |item| match item {
        RangeItem::Bucket(b) => range.emit(b, scale),
        RangeItem::Gap => range.previous = None,
        RangeItem::Edge(points) => edges.push(points),
    });
    if range.widest_count < 2 {
        // At observation-level zoom (or inside one condensed interval) draw retained observations with their markers.
        return None;
    }
    let fill =
        format!(r##"fill="#{:02x}{:02x}{:02x}" fill-opacity="{:.3}""##, colour.r, colour.g, colour.b, f64::from(colour.a) / 255. * 0.32);
    let _ = write!(
        svg,
        r#"<path d="{}" {fill}/><path d="{}" {} stroke-width="{width}" stroke-linecap="round" stroke-linejoin="round"/>"#,
        range.band,
        range.average,
        stroke(colour)
    );
    // An interval crossing the viewport edge cannot be split exactly. Show its actual retained observations at their own timestamps.
    let mut visible = Vec::new();
    for edge in edges {
        let (line, points) = observation_paths(edge, scale);
        observations(svg, &line, &points, colour, Mode::MarkedLine, width, overview);
        if let (Some(first), Some(last)) = (edge.first(), edge.last()) {
            visible.push(Span { from: first.ms, to: last.ms });
        }
    }
    Some(visible)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recording_chart_range_keeps_partial_edge_observations_and_aggregates_only_complete_intervals() {
        let points: Vec<_> = (0..=7).map(|i| SensorPoint { ms: i * 10, value: Some(i as f64 * 10.), age_ms: None }).collect();
        let bucket = |part: &[SensorPoint]| {
            let mut b = ObservationBucket::from_point(part[0]);
            for point in &part[1..] {
                b.merge(ObservationBucket::from_point(*point));
            }
            b
        };
        let buckets = vec![bucket(&points[0..3]), bucket(&points[3..5]), bucket(&points[5..8])];
        let series = SensorSeries { points, buckets, ..Default::default() };
        let mut svg = String::new();
        render_trace(
            &mut svg,
            &series,
            (Span { from: 10, to: 60 }, 100., 103., (0., 100.)),
            Color::rgb(10, 20, 30),
            TraceAppearance { mode: Mode::Range, width: 2 },
            false,
        );
        assert!(svg.contains("M0.00 91.50h0.01M20.00 81.50h0.01"));
        assert!(svg.contains("M80.00 51.50h0.01M100.00 41.50h0.01"));
        assert!(svg.contains("M50.00 66.50h0.01"), "weighted mean for the complete middle bucket");
        assert!(!svg.contains("M40.00 71.50h0.01"), "interior samples already belong to the middle bucket");
    }

    #[test]
    fn recording_chart_trace_modes_weight_and_break_condensed_buckets() {
        let scale = PlotScale::new(Span { from: 0, to: 100 }, 10., 103., (0., 100.));
        let sample = |ms, value| ObservationBucket::from_point(SensorPoint { ms, value, age_ms: None });
        let mut two = sample(1, Some(4.));
        two.merge(sample(2, Some(8.)));
        let condensed =
            SensorSeries { buckets: vec![two, sample(3, Some(24.)), sample(12, None), sample(21, Some(80.))], ..Default::default() };
        let mut svg = String::new();
        assert!(range_trace(&mut svg, &condensed, scale, Color::rgb(10, 20, 30), 2., false).is_some());
        assert!(svg.contains("M0.20 89.50h0.01M2.10 21.50h0.01"));
        assert!(svg.contains("77.50") && svg.contains("97.50"), "the extrema come from the raw observations");
        let appearance = TraceAppearance { mode: Mode::Range, width: 2 };
        let recording = Recording::default();
        assert!(appearance.range_at(&condensed, &recording, scale.span, scale.width, 2).unwrap().contains("3 readings"));
        assert!(appearance.range_at(&condensed, &recording, scale.span, scale.width, 12).is_none());

        let series = SensorSeries {
            points: [Some(4.), Some(8.), None, Some(10.)]
                .into_iter()
                .enumerate()
                .map(|(i, value)| SensorPoint { ms: i as u64, value, age_ms: None })
                .collect(),
            ..Default::default()
        };
        let draw = |mode| {
            let mut svg = String::new();
            render_trace(
                &mut svg,
                &series,
                (scale.span, 100., 103., scale.limits),
                Color::rgb(10, 20, 30),
                TraceAppearance { mode, width: 3 },
                false,
            );
            svg
        };
        assert!(draw(Mode::Line).contains("stroke-width=\"3\"") && !draw(Mode::Line).contains("h0.01"));
        assert!(draw(Mode::Points).contains("h0.01") && !draw(Mode::Points).contains('L'));
        assert!(draw(Mode::MarkedLine).contains("h0.01") && draw(Mode::MarkedLine).contains('L'));
    }
}
