//! Numeric XY series for report panels. A missing measurement breaks its line. Whiskers use the caller's recorded endpoints.

use std::collections::BTreeMap;

use windows_reactor::*;

use crate::palette::brush;
use crate::window::Style;

pub(crate) struct Point {
    pub x: Option<f64>,
    pub y: Option<f64>,
    pub whisker: Option<(f64, f64)>,
    pub label: String,
    /// The full point tooltip, including the series name when useful. An empty string uses the axis labels and position.
    pub detail: String,
}

pub(crate) struct Series {
    /// Stable marker identity. Multiple references can share a colour.
    pub id: usize,
    pub colour: usize,
    pub label: String,
    /// In drawing order. A missing coordinate breaks the line.
    pub points: Vec<Point>,
}

impl Point {
    fn position(&self) -> Option<(f64, f64)> {
        self.x.zip(self.y).filter(|(x, y)| x.is_finite() && y.is_finite())
    }

    fn range(&self) -> Option<(f64, f64)> {
        self.whisker.filter(|(lo, hi)| lo.is_finite() && hi.is_finite() && lo <= hi)
    }
}

#[derive(Clone, Copy)]
struct Axis {
    low: f64,
    high: f64,
    step: f64,
    intervals: usize,
}

impl Axis {
    /// Round the endpoints outwards to whole ticks, preserving proportional spacing on both axes.
    fn new(mut low: f64, mut high: f64, intervals: usize) -> Self {
        if low == high {
            let pad = (low.abs() * 0.1).max(1.);
            low -= pad;
            high += pad;
        }
        let raw = (high - low) / intervals as f64;
        let decade = 10_f64.powf(raw.log10().floor());
        let step = [1., 2., 2.5, 5., 10.].into_iter().map(|n| n * decade).find(|n| *n >= raw).unwrap_or(raw);
        let (low, high) = ((low / step).floor() * step, (high / step).ceil() * step);
        if !step.is_finite() || !low.is_finite() || !high.is_finite() || high <= low {
            return Self { low: 0., high: 1., step: 1., intervals: 1 };
        }
        Self { low, high, step, intervals: ((high - low) / step).round() as usize }
    }

    fn fraction(self, value: f64) -> f64 {
        ((value - self.low) / (self.high - self.low)).clamp(0., 1.)
    }

    fn tick(self, i: usize) -> f64 {
        let value = self.low + self.step * i as f64;
        if value.abs() < self.step * 1e-9 { 0. } else { value }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum XScale {
    Numeric,
    WorkingSet,
}

impl XScale {
    fn coordinate(self, value: f64) -> Option<f64> {
        match self {
            Self::Numeric => Some(value),
            Self::WorkingSet => (value > 0.).then(|| value.log2()),
        }
        .filter(|x| x.is_finite())
    }
}

fn axes(series: &[Series], x_ticks: usize, scale: XScale) -> Option<(Axis, Axis)> {
    let (mut left, mut right) = (f64::INFINITY, f64::NEG_INFINITY);
    let (mut low, mut high) = (0_f64, 0_f64);
    let mut measured = false;
    for point in series.iter().flat_map(|s| &s.points) {
        let Some(x) = point.x.and_then(|x| scale.coordinate(x)) else { continue };
        left = left.min(x);
        right = right.max(x);
        if let Some((_, y)) = point.position() {
            measured = true;
            let (bottom, top) = point.range().unwrap_or((y, y));
            low = low.min(bottom).min(y);
            high = high.max(top).max(y);
        }
    }
    if !measured {
        return None;
    }
    let x = match scale {
        XScale::Numeric => Axis::new(left, right, x_ticks),
        XScale::WorkingSet => {
            let low = left.floor();
            let span = (right.ceil() - low).max(1.);
            let step = (span / x_ticks as f64).ceil();
            let intervals = (span / step).ceil() as usize;
            Axis { low, high: low + step * intervals as f64, step, intervals }
        }
    };
    Some((x, Axis::new(low, high, 4)))
}

fn tick_text(value: f64) -> String {
    if value == 0. {
        return "0".into();
    }
    if value.abs() < 1e-3 || value.abs() >= 1e7 {
        return format!("{value:.1e}");
    }
    format!("{value:.5}").trim_end_matches('0').trim_end_matches('.').into()
}

/// If the actual load levels fit, label them directly. Dense or interleaved A/B series keep evenly spaced numeric ticks.
fn x_labels(series: &[Series], axis: Axis, plot_width: f64, scale: f64) -> Vec<f64> {
    let mut values = Vec::new();
    for x in series.iter().flat_map(|s| &s.points).filter_map(|p| p.position().map(|(x, _)| x)) {
        if !values.contains(&x) {
            values.push(x);
            if values.len() > 8 {
                break;
            }
        }
    }
    values.sort_by(f64::total_cmp);
    let fits = values.windows(2).all(|pair| {
        let width = (tick_text(pair[0]).len() + tick_text(pair[1]).len()) as f64 * 4. * scale + 14. * scale;
        plot_width * (axis.fraction(pair[1]) - axis.fraction(pair[0])) >= width
    });
    if values.len() <= 8 && fits { values } else { (0..=axis.intervals).map(|i| axis.tick(i)).collect() }
}

fn line(from: (f64, f64), to: (f64, f64), colour: Color, thickness: f64) -> View {
    Line::new().x1(from.0).y1(from.1).x2(to.0).y2(to.1).stroke(brush(colour)).stroke_thickness(thickness).into()
}

/// Different outlines remain identifiable when exact values coincide. Plot and legend draw the same geometry.
fn marker(id: usize, colour: Color, radius: f64) -> Canvas {
    let size = radius * 2.;
    let shape: Vec<View> = match id % 4 {
        0 => vec![Ellipse::new().width(size).height(size).stroke(brush(colour)).stroke_thickness(2.).into()],
        1 => vec![Rectangle::new().width(size).height(size).stroke(brush(colour)).stroke_thickness(2.).into()],
        2 => vec![line((0., 0.), (size, size), colour, 2.), line((0., size), (size, 0.), colour, 2.)],
        _ => vec![line((0., radius), (size, radius), colour, 2.), line((radius, 0.), (radius, size), colour, 2.)],
    };
    Canvas::new().width(size).height(size).children(shape)
}

fn label(text: &str, p: Style<'_>) -> TextBlock {
    p.text_at(12.).text(text).foreground(brush(p.text_secondary))
}

/// Width includes the card's padding. Both coordinates and tick density follow the caller's available width.
pub(crate) fn panel(title: &str, x_axis: &str, y_axis: &str, series: &[Series], width: f64, p: Style<'_>) -> View {
    render(title, x_axis, y_axis, series, width, p, XScale::Numeric, &[])
}

/// Working-set charts accept byte coordinates. Equally spaced doublings make cache and DRAM points readable on one axis.
pub(crate) fn sizes_panel(title: &str, y_axis: &str, series: &[Series], width: f64, p: Style<'_>) -> View {
    render(title, "Payload working set per worker (log₂)", y_axis, series, width, p, XScale::WorkingSet, &[])
}

pub(crate) fn guided_sizes_panel(title: &str, y_axis: &str, series: &[Series], width: f64, p: Style<'_>, guides: &[(&str, usize)]) -> View {
    render(title, "Working set per worker (log2)", y_axis, series, width, p, XScale::WorkingSet, guides)
}

fn render(
    title: &str, x_axis: &str, y_axis: &str, series: &[Series], width: f64, p: Style<'_>, mode: XScale, guides: &[(&str, usize)],
) -> View {
    let scale = p.appearance.ui_size / 14.;
    let width = (width - 2. * (p.appearance.item_spacing + 1.)).max(1.);
    let left = (56. * scale).min(width * 0.2);
    let right = (width - 12. * scale).max(left + 1.);
    let (top, bottom) = (20. * scale, 170. * scale);
    let ticks = ((right - left) / (90. * scale)).clamp(2., 6.) as usize;
    let mut body: Vec<View> = vec![p.text().text(title).font_weight(FontWeight::SEMI_BOLD).text_wrapping(TextWrapping::Wrap).into()];
    let colours = p.chart_series();
    if let Some((xs, ys)) = axes(series, ticks, mode) {
        let x = |v| left + (right - left) * xs.fraction(v);
        let y = |v| bottom - (bottom - top) * ys.fraction(v);
        let mut shapes = Vec::new();
        for &(name, bytes) in guides {
            let Some(at) = mode.coordinate(bytes as f64).filter(|at| (xs.low..=xs.high).contains(at)) else { continue };
            let px = x(at);
            let mut from = top;
            while from < bottom {
                shapes.push(line((px, from), (px, (from + 3.).min(bottom)), p.text_secondary, 1.));
                from += 7.;
            }
            shapes.push(label(name, p).canvas_left((px + 2.).min((width - 55.).max(0.))).canvas_top(0.).into());
        }
        body.push(label(y_axis, p).into());
        for i in 0..=ys.intervals {
            let value = ys.tick(i);
            let at = y(value);
            let axis = value == 0.;
            shapes.push(line((left, at), (right, at), if axis { p.text_secondary } else { p.chart_grid }, if axis { 1.5 } else { 1. }));
            shapes.push(
                label(&tick_text(value), p)
                    .width((left - 5. * scale).max(1.))
                    .text_alignment(TextAlignment::Right)
                    .canvas_top(at - 9. * scale)
                    .into(),
            );
        }
        let ticks = match mode {
            XScale::Numeric => x_labels(series, xs, right - left, scale),
            XScale::WorkingSet => (0..=xs.intervals).map(|i| xs.tick(i)).collect(),
        };
        for value in ticks {
            let at = x(value);
            shapes.push(line((at, top), (at, bottom), p.chart_grid, 1.));
            let tick = if mode == XScale::WorkingSet {
                let bytes = 2_f64.powf(value);
                let (factor, unit) = if bytes >= 1073741824. {
                    (1073741824., "GiB")
                } else if bytes >= 1048576. {
                    (1048576., "MiB")
                } else if bytes >= 1024. {
                    (1024., "KiB")
                } else {
                    (1., "B")
                };
                format!("{} {unit}", tick_text(bytes / factor))
            } else {
                tick_text(value)
            };
            let label_width = ((tick.len() as f64 + 1.) * 8. * scale).min(width);
            let (offset, alignment) = if at + label_width / 2. > width {
                (at - label_width, TextAlignment::Right)
            } else if at - label_width / 2. < 0. {
                (at, TextAlignment::Left)
            } else {
                (at - label_width / 2., TextAlignment::Center)
            };
            shapes.push(
                label(&tick, p).width(label_width).text_alignment(alignment).canvas_left(offset).canvas_top(bottom + 3. * scale).into(),
            );
        }
        let mut markers = Vec::new();
        let mut hit_targets = BTreeMap::<_, String>::new();
        for s in series {
            let colour = colours[s.colour % colours.len()];
            let mut previous = None;
            let mut last_label = f64::NEG_INFINITY;
            for point in &s.points {
                let Some((x_value, y_value)) = point.position() else {
                    previous = None;
                    continue;
                };
                let Some(coord) = mode.coordinate(x_value) else {
                    previous = None;
                    continue;
                };
                let (px, py) = (x(coord), y(y_value));
                if let Some(from) = previous {
                    shapes.push(line(from, (px, py), colour, 2.));
                }
                previous = Some((px, py));
                if let Some((lo, hi)) = point.range() {
                    shapes.push(line((px, y(lo)), (px, y(hi)), colour, 1.));
                    for v in [lo, hi] {
                        shapes.push(line((px - 3., y(v)), (px + 3., y(v)), colour, 1.5));
                    }
                }
                let radius = (4. + (s.id % 2) as f64) * scale;
                markers.push(marker(s.id, colour, radius).canvas_left(px - radius).canvas_top(py - radius).into());
                if (series.len() == 1 || mode == XScale::WorkingSet) && !point.label.is_empty() {
                    let span = (point.label.chars().count() as f64 + 1.) * 7. * scale;
                    let offset = (px - span / 2.).clamp(0., (width - span).max(0.));
                    if offset >= last_label + 5. * scale && span < width {
                        markers.push(
                            label(&point.label, p)
                                .foreground(brush(colour))
                                .width(span)
                                .text_alignment(TextAlignment::Center)
                                .canvas_left(offset)
                                .canvas_top((py - 23. * scale).max(0.))
                                .into(),
                        );
                        last_label = offset + span;
                    }
                }
                let hit = hit_targets.entry((px.to_bits(), py.to_bits())).or_default();
                if !hit.is_empty() {
                    hit.push('\n');
                }
                if point.detail.is_empty() {
                    hit.push_str(&format!("{} · {x_axis} {} · {y_axis} {}", s.label, tick_text(x_value), tick_text(y_value)));
                } else {
                    hit.push_str(&point.detail);
                }
            }
        }
        shapes.extend(markers);
        for ((xbits, ybits), tip) in hit_targets {
            let (px, py) = (f64::from_bits(xbits), f64::from_bits(ybits));
            let size = 16. * scale;
            shapes.push(
                Border::new()
                    .width(size)
                    .height(size)
                    .background(brush(Color::transparent()))
                    .canvas_left(px - size / 2.)
                    .canvas_top(py - size / 2.)
                    .automation_name(&tip)
                    .tooltip_with(super::chart_tooltip(&tip))
                    .into(),
            );
        }
        body.push(
            Canvas::new().width(width).height(bottom + 23. * scale).horizontal_alignment(HorizontalAlignment::Left).children(shapes).into(),
        );
        body.push(label(x_axis, p).text_alignment(TextAlignment::Center).into());
    } else {
        body.push(label("No measured points", p).into());
    }
    for s in series {
        let radius = 4. * scale;
        body.push(
            Grid::new()
                .columns([GridLength::Auto, GridLength::STAR])
                .column_spacing(p.appearance.item_spacing)
                .children((
                    marker(s.id, colours[s.colour % colours.len()], radius).vertical_alignment(VerticalAlignment::Center),
                    label(&s.label, p).text_wrapping(TextWrapping::Wrap).grid_column(1),
                ))
                .into(),
        );
    }
    Border::new()
        .background(brush(p.card_background))
        .border_brush(brush(p.card_stroke))
        .border_thickness(1.)
        .corner_radius(6.)
        .padding(p.appearance.item_spacing)
        .content(StackPanel::new().spacing(p.appearance.item_spacing / 2.).children(body))
        .into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn line_chart_uses_numeric_positions_and_actual_range_across_series() {
        let sample = |x, y, whisker| Point { x: Some(x), y, whisker, label: String::new(), detail: String::new() };
        let runs = [
            Series { id: 1, colour: 1, label: "A".into(), points: vec![sample(10., Some(-2.), Some((-4., 1.))), sample(11., None, None)] },
            Series { id: 0, colour: 0, label: "B".into(), points: vec![sample(20., Some(3.), None)] },
        ];
        let (x, y) = axes(&runs, 5, XScale::Numeric).unwrap();
        assert_eq!(x.fraction(11.) - x.fraction(10.), (x.fraction(20.) - x.fraction(10.)) / 10.);
        assert!(y.low <= -4. && y.high >= 3.);
        assert!((0..=y.intervals).any(|i| y.tick(i) == 0.));
        assert!(runs[0].points[1].position().is_none());
        assert_eq!(x_labels(&runs, x, 500., 1.), [10., 20.]);
        let levels =
            [Series { id: 0, colour: 0, label: "Targets".into(), points: [25., 50., 75.].map(|x| sample(x, Some(1.), None)).into() }];
        let (axis, _) = axes(&levels, 4, XScale::Numeric).unwrap();
        assert_eq!(x_labels(&levels, axis, 400., 1.), [25., 50., 75.]);
        assert_eq!(x_labels(&levels, axis, 35., 1.), (0..=axis.intervals).map(|i| axis.tick(i)).collect::<Vec<_>>());
    }

    #[test]
    fn lone_point_and_missing_whiskers_keep_their_meaning() {
        let mut runs = [Series {
            id: 1,
            colour: 1,
            label: "A".into(),
            points: vec![Point { x: Some(4.), y: Some(0.), whisker: None, label: "0 ns".into(), detail: String::new() }],
        }];
        let (x, y) = axes(&runs, 4, XScale::Numeric).unwrap();
        assert!(x.low < 4. && x.high > 4. && y.high > 0.);
        assert_eq!(runs[0].points[0].range(), None);
        runs[0].points[0].y = Some(-16.55);
        let (_, y) = axes(&runs, 4, XScale::Numeric).unwrap();
        assert_eq!((y.low, y.high), (-20., 0.));
        runs[0].points[0].y = Some(f64::NAN);
        assert!(axes(&runs, 4, XScale::Numeric).is_none());
    }
}
