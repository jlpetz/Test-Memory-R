//! Post-run sensor and event timelines on the recorder's elapsed clock.

mod hover;
mod labels;
mod sensors;
mod traces;
use std::cell::{Cell, RefCell};
use std::fmt::Write;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use sensors::{Channels, SensorAction};
use traces::{TraceAppearance, render_trace};
use windows_reactor::*;

use super::Style;
use crate::model::hms;
use crate::palette::brush;
use crate::recording::{MarkerKind, MarkerOrigin, Recording, SensorPoint, SensorSeries, SensorUnit};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Span {
    from: u64,
    to: u64,
}

impl Span {
    fn width(self) -> u64 {
        self.to - self.from
    }

    fn at(self, fraction: f64) -> u64 {
        self.from.saturating_add((fraction.clamp(0., 1.) * self.width() as f64).round() as u64).min(self.to)
    }

    fn fraction(self, time: u64) -> f64 {
        time.saturating_sub(self.from).min(self.width()) as f64 / self.width().max(1) as f64
    }

    fn centered(center: u64, width: u64, total: u64) -> Self {
        let width = width.clamp(1, total);
        let from = center.saturating_sub(width / 2).min(total - width);
        Self { from, to: from + width }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Surface {
    Detail,
    Overview,
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum Action {
    Press(Surface, u32, f64, f64),
    Move(u32, f64),
    Release(u32, f64),
    Cancel,
    Zoom(bool),
    Pan(bool),
    Fit,
    FirstError,
    Back,
    Wheel(Surface, f64, i32),
    Trace(TraceAppearance),
    Sensors(SensorAction),
    Hover(SensorUnit, Option<hover::Reading>),
}

#[derive(Clone, Copy)]
struct Drag {
    surface: Surface,
    pointer: u32,
    anchor: f64,
    current: f64,
    original: Span,
    plot_width: f64,
}

// WinUI positions are in DIPs; pointer coordinates below are normalized to the plot itself.
const CLICK_TOLERANCE: f64 = 0.006;

/// Cache the unit panels and overview separately. Moving the cursor does not rebuild their traces.
#[derive(PartialEq)]
struct ImageKey {
    span: Span,
    unit: SensorUnit,
    width: f64,
    height: f64,
    series: [Color; 8],
    steps: Color,
    errors: Color,
    diagnostic: Color,
    trace: TraceAppearance,
}

#[derive(Clone)]
struct PlotImage {
    image: EncodedImage,
    observations: Arc<[(usize, Span)]>,
}

type ImageCache = RefCell<Option<(ImageKey, PlotImage)>>;

pub(crate) struct Viewport {
    span: Span,
    total: u64,
    previous: Vec<Span>,
    wheel_remainder: i32,
    minimum: u64,
    cursor: Option<u64>,
    hover: Option<hover::Reading>,
    trace: TraceAppearance,
    drag: Option<Drag>,
    channels: Channels,
    first_error: Option<usize>,
    has_log_error: bool,
    steps: Vec<usize>,
    detail_images: [ImageCache; 3],
    overview_image: ImageCache,
}

impl Viewport {
    pub(crate) fn new(recording: &Recording) -> Self {
        let total = recording.duration_ms.max(1);
        Self {
            span: Span { from: 0, to: total },
            total,
            previous: Vec::new(),
            wheel_remainder: 0,
            minimum: recording.period_ms.max(1).min(total),
            cursor: None,
            hover: None,
            trace: TraceAppearance::default(),
            drag: None,
            channels: Channels::new(recording),
            first_error: recording.markers.iter().position(|m| m.kind == MarkerKind::Error),
            has_log_error: recording.markers.iter().any(|m| m.kind == MarkerKind::LogError),
            steps: recording
                .markers
                .iter()
                .enumerate()
                .filter_map(|(i, m)| matches!(m.kind, MarkerKind::Start | MarkerKind::Step).then_some(i))
                .collect(),
            detail_images: Default::default(),
            overview_image: RefCell::default(),
        }
    }

    pub(super) fn clear_hover(&mut self) {
        self.hover = None;
    }

    pub(crate) fn apply(&mut self, action: Action, recording: &Recording) {
        let before = self.span;
        if !matches!(action, Action::Hover(..)) {
            self.hover = None;
        }
        match action {
            Action::Hover(unit, reading) => {
                if self.drag.is_none() && (reading.is_some() || self.hover.is_some_and(|h| recording.series[h.series].unit == unit)) {
                    self.hover = reading;
                }
            }
            Action::Trace(appearance) => self.trace = appearance,
            Action::Sensors(action) => {
                if self.channels.apply(action, recording) {
                    for cache in &mut self.detail_images {
                        cache.get_mut().take();
                    }
                    self.overview_image.get_mut().take();
                }
            }
            Action::Press(surface, pointer, fraction, plot_width) => {
                self.drag = Some(Drag { surface, pointer, anchor: fraction, current: fraction, original: self.span, plot_width });
            }
            Action::Move(pointer, fraction) => {
                if let Some(drag) = &mut self.drag
                    && drag.pointer == pointer
                {
                    drag.current = fraction;
                }
            }
            Action::Release(pointer, fraction) => {
                let Some(d) = self.drag.filter(|d| d.pointer == pointer) else { return };
                self.drag = None;
                match d.surface {
                    Surface::Detail => {
                        if let Some(selected) = self.detail_selection(d, fraction) {
                            self.span = selected;
                        } else {
                            let at = d.original.at(fraction);
                            let tolerance = (d.original.width() as f64 * CLICK_TOLERANCE) as u64;
                            let i = recording.markers.partition_point(|m| m.ms < at.saturating_sub(tolerance));
                            self.cursor = Some(
                                recording.markers[i..]
                                    .iter()
                                    .take_while(|m| m.ms <= at.saturating_add(tolerance))
                                    .min_by_key(|m| (m.ms.abs_diff(at), !matches!(m.kind, MarkerKind::Error | MarkerKind::LogError)))
                                    .map_or(at, |m| m.ms),
                            );
                        }
                    }
                    Surface::Overview => {
                        self.span = self.overview_selection(d, fraction);
                    }
                }
            }
            Action::Cancel => self.drag = None,
            Action::Zoom(closer) => {
                let width = self.span.width();
                let center = self.cursor.filter(|t| (self.span.from..=self.span.to).contains(t)).unwrap_or(self.span.from + width / 2);
                let width = if closer { width / 2 } else { width.saturating_mul(2) };
                self.span = Span::centered(center, width.max(self.minimum), self.total);
            }
            Action::Pan(forward) => {
                let width = self.span.width();
                let center = self.span.from + width / 2;
                let step = (width / 2).max(1);
                self.span =
                    Span::centered(if forward { center.saturating_add(step) } else { center.saturating_sub(step) }, width, self.total);
            }
            Action::Fit => {
                self.span = Span { from: 0, to: self.total };
                self.cursor = None;
            }
            Action::FirstError => {
                if let Some(m) = self.first_error.and_then(|i| recording.markers.get(i)) {
                    let start = match m.origin {
                        MarkerOrigin::Counter { since_ms, .. } => since_ms.min(m.ms),
                        _ => m.ms,
                    };
                    let width = (m.ms - start).saturating_add(recording.period_ms.saturating_mul(8).max(20_000));
                    self.span = Span::centered(start + (m.ms - start) / 2, width, self.total);
                    self.cursor = Some(m.ms);
                }
            }
            Action::Back => {
                self.drag = None;
                if let Some(span) = self.previous.pop() {
                    self.span = span;
                }
                self.wheel_remainder = 0;
                return;
            }
            Action::Wheel(surface, fraction, delta) => {
                if self.drag.is_some() {
                    return;
                }
                self.wheel_remainder = self.wheel_remainder.saturating_add(delta);
                let ticks = (self.wheel_remainder / 120).clamp(-12, 12);
                self.wheel_remainder %= 120;
                if ticks == 0 {
                    return;
                }
                let anchor = match surface {
                    Surface::Detail => before.at(fraction),
                    Surface::Overview => Span { from: 0, to: self.total }.at(fraction),
                };
                let ratio = before.fraction(anchor);
                let width = ((before.width() as f64 * 1.5_f64.powi(-ticks)).round() as u64).clamp(self.minimum, self.total);
                let from = anchor.saturating_sub((width as f64 * ratio).round() as u64).min(self.total - width);
                self.span = Span { from, to: from + width };
            }
        }
        if before != self.span {
            if self.previous.len() == 64 {
                self.previous.remove(0);
            }
            self.previous.push(before);
        }
    }

    fn detail_selection(&self, drag: Drag, fraction: f64) -> Option<Span> {
        if (fraction - drag.anchor).abs() * drag.plot_width < 3.5 {
            return None;
        }
        let start = drag.original.at(drag.anchor.min(fraction));
        let end = drag.original.at(drag.anchor.max(fraction));
        let width = (end - start).max(self.minimum).min(drag.original.width());
        let from = (start + (end - start) / 2).saturating_sub(width / 2).clamp(drag.original.from, drag.original.to - width);
        Some(Span { from, to: from + width })
    }

    /// Distinguish resizing an edge, moving the selected body, and drawing a fresh range in the empty track.
    fn overview_selection(&self, d: Drag, fraction: f64) -> Span {
        let full = Span { from: 0, to: self.total };
        let anchor = full.at(d.anchor);
        let target = full.at(fraction);
        let edge_tolerance = 7. / d.plot_width;
        let dragged = (fraction - d.anchor).abs() >= (edge_tolerance / 2.).min(CLICK_TOLERANCE);
        if d.original != full && dragged {
            let left = (d.anchor - full.fraction(d.original.from)).abs();
            let right = (d.anchor - full.fraction(d.original.to)).abs();
            // Leave a centre target for moving even a very narrow selection.
            let inside = (d.original.from..=d.original.to).contains(&anchor);
            let edge = if inside { edge_tolerance.min(d.original.width() as f64 / self.total as f64 / 3.) } else { edge_tolerance };
            if left.min(right) <= edge {
                return if left <= right {
                    Span { from: target.min(d.original.to - self.minimum), to: d.original.to }
                } else {
                    Span { from: d.original.from, to: target.max(d.original.from + self.minimum) }
                };
            }
        }
        let inside = (d.original.from..=d.original.to).contains(&anchor);
        if dragged && (d.original == full || !inside) {
            let width = target.abs_diff(anchor);
            return Span::centered(anchor.min(target) + width / 2, width.max(self.minimum), self.total);
        }
        let width = d.original.width();
        let center = if inside {
            let center = d.original.from + width / 2;
            if target >= anchor { center.saturating_add(target - anchor) } else { center.saturating_sub(anchor - target) }
        } else {
            target
        };
        Span::centered(center, width, self.total)
    }
}

fn time(ms: u64) -> String {
    hms(Duration::from_millis(ms))
}

fn precise_time(ms: u64) -> String {
    format!("{}.{:03}", time(ms), ms % 1000)
}

fn stroke(c: Color) -> String {
    format!(r##"stroke="#{:02x}{:02x}{:02x}" stroke-opacity="{:.3}""##, c.r, c.g, c.b, f64::from(c.a) / 255.)
}

/// Project only the visible samples and one neighbour either side, allowing the SVG viewport to clip crossing segments.
/// The second path marks actual observations with round-capped strokes. Missing observations break only the connecting line.
fn series_paths(series: &SensorSeries, span: Span, width: f64, height: f64, limits: (f64, f64)) -> (String, String) {
    let pts = &series.points;
    let first = pts.partition_point(|p| p.ms < span.from).saturating_sub(1);
    let last = (pts.partition_point(|p| p.ms <= span.to) + 1).min(pts.len());
    let scale = traces::PlotScale::new(span, width, height, limits);
    observation_paths(&pts[first..last], scale)
}

fn observation_paths(pts: &[SensorPoint], scale: traces::PlotScale) -> (String, String) {
    let mut path = String::new();
    let mut markers = String::new();
    let mut start = true;
    for point in pts {
        let Some(v) = point.value.filter(|v| v.is_finite()) else {
            start = true;
            continue;
        };
        let x = scale.x(point.ms);
        let y = scale.y(v);
        let command = if start { 'M' } else { 'L' };
        let _ = write!(path, "{command}{x:.2} {y:.2}");
        let _ = write!(markers, "M{x:.2} {y:.2}h0.01");
        start = false;
    }
    (path, markers)
}

fn plot_image(view: &Viewport, r: &Recording, key: ImageKey, overview: bool) -> PlotImage {
    let cell = if overview { &view.overview_image } else { &view.detail_images[key.unit as usize] };
    let mut cached = cell.borrow_mut();
    if let Some((prior, image)) = &*cached
        && *prior == key
    {
        return image.clone();
    }
    let (w, h, span) = (key.width, key.height, key.span);
    let mut svg = format!(r#"<svg xmlns="http://www.w3.org/2000/svg" width="{w}" height="{h}" viewBox="0 0 {w} {h}" fill="none">"#);
    let first = r.markers.partition_point(|m| m.ms < span.from);
    let last = r.markers.partition_point(|m| m.ms <= span.to);
    for (kind, colour) in [(MarkerKind::Step, key.steps), (MarkerKind::LogError, key.diagnostic), (MarkerKind::Error, key.errors)] {
        let mut path = String::new();
        let mut prior = f64::NEG_INFINITY;
        for m in &r.markers[first..last] {
            if m.kind != kind && !(kind == MarkerKind::Step && m.kind == MarkerKind::Start) {
                continue;
            }
            let x = (span.fraction(m.ms) * w).clamp(0.7, w - 0.7);
            if x - prior >= 1. {
                let _ = write!(path, "M{x:.1} 0V{h}");
                prior = x;
            }
        }
        if !path.is_empty() {
            let thick = if kind == MarkerKind::Step { 1. } else { 2. };
            let dash = if kind == MarkerKind::Step { r#" stroke-dasharray="5 4""# } else { "" };
            let _ = write!(svg, r#"<path d="{path}" {} stroke-width="{thick}"{dash}/>"#, stroke(colour));
        }
    }
    let mut observations = Vec::new();
    if let Some(limits) = view.channels.ranges[key.unit as usize] {
        for (i, s) in r.series.iter().enumerate().filter(|(i, s)| view.channels.visible(*i) && s.unit == key.unit) {
            let colour = key.series[view.channels.slots[i] % key.series.len()];
            let visible = render_trace(&mut svg, s, (span, w, h, limits), colour, key.trace, overview);
            if !overview {
                observations.extend(visible.into_iter().map(|span| (i, span)));
            }
        }
    }
    svg.push_str("</svg>");
    let image = PlotImage { image: EncodedImage::new(svg.into_bytes()), observations: observations.into() };
    *cached = Some((key, image.clone()));
    image
}

#[derive(Clone, Copy)]
struct Plot {
    left: f64,
    top: f64,
    width: f64,
    height: f64,
}

fn tint(colour: Color, alpha: u8) -> Color {
    Color::argb(alpha.min(colour.a), colour.r, colour.g, colour.b)
}

fn line(x1: f64, y1: f64, x2: f64, y2: f64, colour: Color) -> View {
    Line::new().x1(x1).y1(y1).x2(x2).y2(y2).stroke(brush(colour)).stroke_thickness(1.).into()
}

fn pointer_surface(
    (area, unit): (Surface, SensorUnit), plot: Plot, targets: Option<hover::Targets>, current: Option<hover::Reading>,
    callback: &Callback<Action>,
) -> View {
    let (press, mov, release, cancel) = (callback.clone(), callback.clone(), callback.clone(), callback.clone());
    let exit = callback.clone();
    let last = Rc::new(Cell::new(current));
    let last_move = Rc::clone(&last);
    let position = move |x: f64| (x / plot.width).clamp(0., 1.);
    let overview = area == Surface::Overview;
    Border::new()
        .background(brush(Color::transparent()))
        .width(plot.width)
        .height(plot.height)
        .canvas_left(plot.left)
        .canvas_top(plot.top)
        .automation_id(match (area, unit) {
            (Surface::Overview, _) => "tmr-overview-selection",
            (_, SensorUnit::Temperature) => "tmr-recording-selection",
            (_, SensorUnit::Voltage) => "tmr-recording-voltage-selection",
            (_, SensorUnit::Fan) => "tmr-recording-fan-selection",
        })
        .automation_name(if overview { "Recording overview timeline".into() } else { format!("{} and event timeline", unit.title()) })
        .pointer_cursor(if overview { InputSystemCursorShape::SizeWestEast } else { InputSystemCursorShape::Cross })
        .capture_pointer_on_press(true)
        .on_pointer_pressed(move |p: PointerEventInfo| {
            if p.is_right_button_pressed {
                press.call(Action::Back);
            } else if p.is_left_button_pressed {
                press.call(Action::Press(area, p.pointer_id, position(p.x), plot.width));
            }
        })
        .on_pointer_moved(move |p: PointerEventInfo| {
            // WinUI can deliver the captured pointer with is_captured false. The active drag already checks its pointer ID.
            if p.is_left_button_pressed {
                mov.call(Action::Move(p.pointer_id, position(p.x)));
            } else if !p.is_right_button_pressed
                && !p.is_middle_button_pressed
                && let Some(targets) = &targets
            {
                let hit = targets.nearest(p.x, p.y);
                if last_move.replace(hit) != hit {
                    mov.call(Action::Hover(unit, hit));
                }
            }
        })
        .on_pointer_exited(move |_: PointerEventInfo| {
            if last.take().is_some() {
                exit.call(Action::Hover(unit, None));
            }
        })
        .on_pointer_released(move |p: PointerEventInfo| release.call(Action::Release(p.pointer_id, position(p.x))))
        .on_pointer_canceled(move || cancel.call(Action::Cancel))
        .into()
}

fn horizontal_plot(width: f64, scale: f64) -> (f64, f64) {
    let left = (50. * scale).min(width * 0.18);
    (left, (width - left - 6.).max(3.))
}

fn timeline(
    (area, unit): (Surface, SensorUnit), p: Style<'_>, recording: &Arc<Recording>, state: &Viewport, width: f64, height: f64,
    callback: &Callback<Action>,
) -> View {
    let overview = area == Surface::Overview;
    let scale = p.appearance.ui_size / 14.;
    let span = if overview { Span { from: 0, to: state.total } } else { state.span };
    let (left, plot_width) = horizontal_plot(width, scale);
    let plot = Plot { left, top: if overview { 1. } else { 22. * scale }, width: plot_width, height };
    let bottom = plot.top + plot.height;
    let right = plot.left + plot.width;
    let mut layers: Vec<View> = vec![
        Rectangle::new().canvas_left(left).canvas_top(plot.top).width(plot.width).height(height).fill(brush(p.control_background)).into(),
    ];
    if !overview && let Some((lo, hi)) = state.channels.ranges[unit as usize] {
        for tick in 0..=4 {
            let frac = f64::from(tick) / 4.;
            let y = plot.top + (height - 1.) * (1. - frac);
            let value = (1. - frac) * lo + frac * hi;
            layers.push(line(left, y, right, y, p.chart_grid));
            layers.push(
                p.text_at(11.)
                    .text(sensors::amount(unit, value))
                    .width((left - 5.).max(1.))
                    .text_alignment(TextAlignment::Right)
                    .canvas_top(y - 8. * scale)
                    .foreground(brush(p.text_secondary))
                    .into(),
            );
        }
    }
    let key = ImageKey {
        span,
        unit,
        width: plot.width,
        height,
        series: p.chart_series(),
        steps: p.chart_transition,
        errors: p.error,
        diagnostic: p.warning,
        trace: state.trace,
    };
    let image = plot_image(state, recording, key, overview);
    layers.push(
        Image::new()
            .source_svg(image.image)
            .stretch(Stretch::Fill)
            .width(plot.width)
            .height(height)
            .canvas_left(left)
            .canvas_top(plot.top)
            .into(),
    );
    let x = |ms| left + span.fraction(ms) * plot.width;
    let fractional = span.width() < 10_000;
    let label_width = (if fractional { 85. } else { 65. }) * scale;
    let ticks = if overview { 1 } else { (plot.width / (label_width + 25.)).clamp(1., 8.).floor() as usize };
    for tick in 0..=ticks {
        let ms = span.at(tick as f64 / ticks as f64);
        let (offset, alignment) = if tick == 0 {
            (0., TextAlignment::Left)
        } else if tick == ticks {
            (label_width, TextAlignment::Right)
        } else {
            (label_width / 2., TextAlignment::Center)
        };
        layers.push(
            p.text_at(11.)
                .text(if fractional { precise_time(ms) } else { time(ms) })
                .width(label_width)
                .canvas_left((x(ms) - offset).max(0.))
                .canvas_top(bottom + 2.)
                .text_alignment(alignment)
                .foreground(brush(p.text_secondary))
                .into(),
        );
        layers.push(line(x(ms), bottom - 1., x(ms), bottom + 3., p.text_secondary));
    }
    if !overview {
        // Start and step names sit over the plot, on the same elapsed axis as the lines in the live throughput chart.
        // Pick at most one name per horizontal label cell; dense multi-hour runs do not allocate a control per step.
        let mut i = state.steps.partition_point(|&i| recording.markers[i].ms < span.from);
        let room = (145. * scale / plot.width * span.width() as f64).ceil().max(1.) as u64;
        while let Some(m) = state.steps.get(i).map(|&i| &recording.markers[i]).filter(|m| m.ms <= span.to) {
            let pixel = x(m.ms);
            layers.push(
                p.text_at(11.)
                    .text(&m.label)
                    .text_trimming(TextTrimming::CharacterEllipsis)
                    .width((right - pixel - 3.).clamp(1., 140. * scale))
                    .canvas_left(pixel + 2.)
                    .foreground(brush(p.chart_transition))
                    .into(),
            );
            let next = m.ms.saturating_add(room);
            i += 1 + state.steps[i + 1..].partition_point(|&i| recording.markers[i].ms < next);
        }
        if let Some(at) = state.cursor.filter(|t| (span.from..=span.to).contains(t)) {
            layers.push(line(x(at), plot.top, x(at), bottom, p.accent));
        }
    }
    let selected = if overview {
        Some(state.drag.filter(|d| d.surface == Surface::Overview).map_or(state.span, |d| state.overview_selection(d, d.current)))
    } else {
        state.drag.filter(|d| d.surface == Surface::Detail).and_then(|d| state.detail_selection(d, d.current))
    };
    if let Some(selection) = selected {
        layers.push(
            Rectangle::new()
                .canvas_left(x(selection.from))
                .canvas_top(plot.top)
                .width((x(selection.to) - x(selection.from)).max(1.))
                .height(height)
                .fill(brush(tint(p.accent, if overview { 30 } else { 72 })))
                .stroke(brush(p.accent))
                .stroke_thickness(1.5)
                .into(),
        );
        if overview && selection.width() < state.total {
            for edge in [selection.from, selection.to] {
                layers.push(
                    Rectangle::new()
                        .width(4.)
                        .height(height * 0.65)
                        .canvas_left((x(edge) - 2.).max(left).min(right - 2.))
                        .canvas_top(plot.top + height * 0.175)
                        .fill(brush(p.accent))
                        .into(),
                );
            }
        }
    }
    let targets = state.channels.ranges[unit as usize]
        .filter(|_| !overview)
        .map(|limits| hover::Targets::new(Arc::clone(recording), image.observations, span, plot, limits));
    let current = state.hover.filter(|h| !overview && recording.series[h.series].unit == unit);
    if let (Some(targets), Some(hit)) = (&targets, current) {
        layers.push(targets.tooltip(p, hit, state.channels.mixed_visible()));
    }
    // Keep the capturing Border at a stable child index when the selection rectangle or hover tooltip appears.
    Grid::new()
        .width(width)
        .height(bottom + 23. * scale)
        .horizontal_alignment(HorizontalAlignment::Left)
        .children((
            Canvas::new().children(layers),
            Canvas::new().children(vec![pointer_surface((area, unit), plot, targets, current, callback)]),
        ))
        .into()
}

fn legend(p: Style<'_>, r: &Recording, state: &Viewport, width: f64, unit: Option<SensorUnit>) -> View {
    let colours = p.chart_series();
    let mut entries: Vec<(String, String, Color)> = Vec::new();
    if let Some(unit) = unit {
        let include_source = state.channels.mixed_visible();
        for (i, s) in r.series.iter().enumerate().filter(|(i, s)| state.channels.visible(*i) && s.unit == unit) {
            let tooltip = format!("{} ({}) · {} · {}", s.label, unit.symbol(), s.source, s.id);
            entries.push((labels::sensor(s, include_source), tooltip, colours[state.channels.slots[i] % colours.len()]));
        }
    } else {
        entries.push(("Test transition".into(), "Test start or step change".into(), p.chart_transition));
        if state.first_error.is_some() {
            entries.push(("Test / seal / WHEA error".into(), "Test / seal / WHEA error".into(), p.error));
        }
        if state.has_log_error {
            entries.push(("Log error".into(), "Log error".into(), p.warning));
        }
    }
    let columns = ((width / (185. * p.appearance.ui_size / 14.)).floor() as usize).clamp(1, entries.len());
    let rows = entries.len().div_ceil(columns);
    let items: Vec<View> = entries
        .into_iter()
        .enumerate()
        .map(|(i, (label, tip, colour))| {
            let sample: View = if unit.is_none() && i == 0 {
                Canvas::new()
                    .width(12.)
                    .height(3.)
                    .vertical_alignment(VerticalAlignment::Center)
                    .children(vec![line(0., 1.5, 5., 1.5, colour), line(8., 1.5, 12., 1.5, colour)])
                    .into()
            } else {
                Rectangle::new().width(12.).height(3.).fill(brush(colour)).vertical_alignment(VerticalAlignment::Center).into()
            };
            Grid::new()
                .grid_row((i / columns) as i32)
                .grid_column((i % columns) as i32)
                .columns([GridLength::Auto, GridLength::STAR])
                .column_spacing(5.)
                .children((sample, p.text_at(12.).grid_column(1).text(label).text_trimming(TextTrimming::CharacterEllipsis).tooltip(tip)))
                .into()
        })
        .collect();
    Grid::new()
        .rows(vec![GridLength::Auto; rows])
        .columns(vec![GridLength::STAR; columns])
        .column_spacing(p.appearance.item_spacing)
        .children(items)
        .into()
}

fn reading(p: Option<&SensorPoint>, unit: SensorUnit) -> String {
    let Some(p) = p else { return "—".into() };
    let Some(value) = p.value else { return "No reading".into() };
    let mut text = format!("{} {} · {}", sensors::amount(unit, value), unit.symbol(), precise_time(p.ms));
    if let Some(age) = p.age_ms {
        let _ = write!(text, " · feed age {:.1} s", age as f64 / 1000.);
    }
    text
}

fn inspector(p: Style<'_>, r: &Recording, state: &Viewport, at: u64, plot_width: f64) -> View {
    let first = r.markers.partition_point(|m| m.ms < at);
    let end = r.markers.partition_point(|m| m.ms <= at);
    let setup = r.markers[first..end].iter().any(|m| matches!(m.origin, MarkerOrigin::Setup | MarkerOrigin::TranscriptSetup));
    let heading = if setup { "Before suite start".into() } else { format!("At {}", precise_time(at)) };
    let mut rows: Vec<View> = vec![p.text().text(heading).font_weight(FontWeight::SEMI_BOLD).into()];
    let steps = state.steps.partition_point(|&i| r.markers[i].ms <= at);
    if !setup && let Some(stage) = steps.checked_sub(1).map(|idx| &r.markers[state.steps[idx]]) {
        rows.push(p.text().text(&stage.label).text_wrapping(TextWrapping::Wrap).into());
    }
    let events = r.markers[first..end].iter().filter(|m| matches!(m.kind, MarkerKind::Error | MarkerKind::LogError));
    for m in events.clone().take(6) {
        let origin = match m.origin {
            MarkerOrigin::Counter { since_ms, .. } => format!("Counter interval {} – {}", precise_time(since_ms), precise_time(m.ms)),
            MarkerOrigin::TranscriptSetup => "Run log · Setup".into(),
            MarkerOrigin::Setup => "Recorder · Setup".into(),
            MarkerOrigin::Transcript => "Run log".into(),
            MarkerOrigin::Recorder | MarkerOrigin::Checked { .. } => "Recorder".into(),
        };
        let colour = if m.kind == MarkerKind::LogError { p.warning } else { p.error };
        rows.push(p.text().text(format!("{origin} · {}", m.label)).foreground(brush(colour)).text_wrapping(TextWrapping::Wrap).into());
    }
    let remaining = events.count().saturating_sub(6);
    if remaining > 0 {
        rows.push(p.text().text(format!("{remaining} more events at this time")).into());
    }
    if setup {
        rows.push(
            p.text()
                .text("Sensor readings use the suite clock, which started after the setup event.")
                .text_wrapping(TextWrapping::Wrap)
                .into(),
        );
    } else if state.channels.ranges.iter().any(Option::is_some) {
        let mut cells: Vec<View> = Vec::new();
        for (i, head) in ["Sensor", "Last before cursor", "First at / after cursor"].into_iter().enumerate() {
            cells.push(p.text_at(12.).text(head).grid_column(i as i32).font_weight(FontWeight::SEMI_BOLD).into());
        }
        let selected = r.series.iter().enumerate().filter(|(i, _)| state.channels.visible(*i));
        let include_source = state.channels.mixed_visible();
        let mut row = 1;
        for (_, series) in selected {
            let i = series.points.partition_point(|v| v.ms < at);
            let before = i.checked_sub(1).and_then(|i| series.points.get(i));
            cells.push(
                p.text_at(12.)
                    .grid_row(row)
                    .text(labels::sensor(series, include_source))
                    .text_wrapping(TextWrapping::Wrap)
                    .tooltip(&series.source),
            );
            cells.push(
                p.text_at(12.).grid_row(row).grid_column(1).text(reading(before, series.unit)).text_wrapping(TextWrapping::Wrap).into(),
            );
            cells.push(
                p.text_at(12.)
                    .grid_row(row)
                    .grid_column(2)
                    .text(reading(series.points.get(i), series.unit))
                    .text_wrapping(TextWrapping::Wrap)
                    .into(),
            );
            row += 1;
            if let Some(detail) = state.trace.range_at(series, state.span, plot_width, at) {
                cells.push(p.text_at(12.).grid_row(row).grid_column_span(3).text(detail).text_wrapping(TextWrapping::Wrap).into());
                row += 1;
            }
        }
        rows.push(
            Grid::new()
                .columns([GridLength::STAR; 3])
                .rows(vec![GridLength::Auto; row as usize])
                .column_spacing(p.appearance.group_spacing)
                .children(cells)
                .into(),
        );
    }
    StackPanel::new().spacing(p.appearance.item_spacing).children(rows).into()
}

pub(super) fn view(p: Style<'_>, (width, height): (f64, f64), r: &Arc<Recording>, state: &Viewport, callback: Callback<Action>) -> View {
    let width = (width - 16.).max(50.);
    let scale = p.appearance.ui_size / 14.;
    let mut info = format!("{} · {} samples · {} errors", time(r.duration_ms), r.sample_count, r.total_errors);
    if r.incomplete {
        info.push_str(" · Incomplete recording");
    }
    if !r.last_step.is_empty() {
        let _ = write!(info, " · Last: {}", r.last_step);
    }
    if r.downsampled {
        info.push_str(" · Long capture, condensed trace");
    }
    if r.omitted_markers > 0 {
        let _ = write!(info, " · {} additional markers omitted", r.omitted_markers);
    }
    let buttons = [
        ("First error", Action::FirstError, state.first_error.is_some()),
        ("Zoom in", Action::Zoom(true), state.span.width() > state.minimum),
        ("Zoom out", Action::Zoom(false), state.span.width() < state.total),
        ("Earlier", Action::Pan(false), state.span.from > 0),
        ("Later", Action::Pan(true), state.span.to < state.total),
        ("Full run", Action::Fit, state.span.width() < state.total || state.cursor.is_some()),
    ];
    let mut controls: Vec<View> = buttons
        .into_iter()
        .map(|(name, action, enabled)| {
            let change = callback.clone();
            p.button_when(Button::new(), name, ButtonStyle::Default, enabled)
                .padding(Thickness::xy(8., 2.))
                .margin(Thickness::new(0., 0., p.appearance.item_spacing, 0.))
                .on_click(move || change.call(action))
                .into()
        })
        .collect();
    if !r.series.is_empty() {
        controls.push(traces::style_menu(p, state.trace, &callback));
    }
    let header = StackPanel::new().spacing(p.appearance.item_spacing).children((
        p.text().text(info).text_wrapping(TextWrapping::Wrap),
        VariableSizedWrapGrid::new().orientation(Orientation::Horizontal).item_width(90. * scale).children(controls),
    ));
    let mut body = vec![sensors::controls(p, r, &state.channels, &callback), legend(p, r, state, width, None)];
    let mut panels: Vec<_> = SensorUnit::ALL.into_iter().filter(|&unit| state.channels.ranges[unit as usize].is_some()).collect();
    let has_readings = !panels.is_empty();
    if !has_readings {
        panels.push(SensorUnit::Temperature);
        let message = if !r.series.iter().any(|s| s.bounds.is_some()) {
            "No sensor readings were recorded."
        } else if state.channels.has_multiple_feeds() {
            "Under Sensors, enable a feed and select the channels to display."
        } else {
            "Select a recorded channel under Sensors to display its readings."
        };
        body.push(p.text().text(message).text_wrapping(TextWrapping::Wrap).into());
    }
    let allowance = if state.cursor.is_some() { 384. } else { 300. };
    let plot_height = ((height - allowance * scale) / panels.len() as f64).max(155. * scale);
    for &unit in &panels {
        let heading =
            if has_readings { format!("{} ({}) · Elapsed time", unit.title(), unit.symbol()) } else { "Events · Elapsed time".into() };
        body.push(p.text().text(heading).font_weight(FontWeight::SEMI_BOLD).into());
        if has_readings {
            body.push(legend(p, r, state, width, Some(unit)));
        }
        body.push(timeline((Surface::Detail, unit), p, r, state, width, plot_height, &callback));
    }
    body.push(
        p.text_at(12.)
            .text("Click to inspect · Drag to zoom · Ctrl+wheel to zoom at the pointer · Right-click to go back")
            .foreground(brush(p.text_secondary))
            .text_wrapping(TextWrapping::Wrap)
            .into(),
    );
    if let Some(at) = state.cursor {
        body.push(inspector(p, r, state, at, horizontal_plot(width, scale).1));
    }
    let selected = if state.span.width() < 10_000 { precise_time } else { time };
    let overview = Border::new()
        .automation_id("tmr-recording-overview")
        .automation_name("Recording overview timeline")
        .grid_row(2)
        .border_brush(brush(p.card_stroke))
        .border_thickness(Thickness::new(0., 1., 0., 0.))
        .padding(Thickness::new(0., p.appearance.item_spacing, 0., 0.))
        .content(
            StackPanel::new().children((
                p.text()
                    .text(format!("Overview · {} – {}", selected(state.span.from), selected(state.span.to)))
                    .font_weight(FontWeight::SEMI_BOLD),
                timeline((Surface::Overview, panels[0]), p, r, state, width, 36. * scale, &callback),
                p.text_at(12.)
                    .text("Drag an edge to resize or the middle to pan. Outside the selection, click to recenter or drag a new range.")
                    .foreground(brush(p.text_secondary))
                    .text_wrapping(TextWrapping::Wrap),
            )),
        );
    Grid::new()
        .rows([GridLength::Auto, GridLength::STAR, GridLength::Auto])
        .row_spacing(p.appearance.item_spacing)
        .children((
            header,
            ScrollViewer::new()
                .grid_row(1)
                .automation_id("tmr-recording-detail-scroll")
                .vertical_scroll_bar_visibility(ScrollBarVisibility::Auto)
                .horizontal_scroll_bar_visibility(ScrollBarVisibility::Disabled)
                .content(StackPanel::new().spacing(p.appearance.item_spacing).children(body)),
            overview,
        ))
        .into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::recording::{ErrorClass, Marker};

    fn trace() -> Recording {
        let mut r = Recording::default();
        r.period_ms = 2_000;
        r.duration_ms = 100_000;
        r.markers =
            vec![Marker::new(0, MarkerKind::Start, "Run start"), Marker::new(29_955, MarkerKind::LogError, "A sensor timed out"), Marker {
                ms: 76_000,
                kind: MarkerKind::Error,
                label: "First test error".into(),
                origin: MarkerOrigin::Counter { since_ms: 74_000, count: 1 },
                class: Some(ErrorClass::Test),
                counter_units: 0,
            }];
        r
    }

    fn drag(v: &mut Viewport, r: &Recording, surface: Surface, start: f64, end: f64) {
        v.apply(Action::Press(surface, 1, start, 1000.), r);
        v.apply(Action::Move(1, end), r);
        v.apply(Action::Release(1, end), r);
    }

    #[test]
    fn detail_drag_previews_the_zoom_before_release() {
        let r = trace();
        for (anchor, end, expected) in [
            (0.6, 0.4, Span { from: 40_000, to: 60_000 }),
            (0.0, 0.004, Span { from: 0, to: 2_000 }),
            (1.0, 0.996, Span { from: 98_000, to: 100_000 }),
        ] {
            let mut v = Viewport::new(&r);
            let initial = v.span;
            v.apply(Action::Press(Surface::Detail, 1, anchor, 1000.), &r);
            assert_eq!(v.detail_selection(v.drag.unwrap(), anchor), None);
            v.apply(Action::Move(1, end), &r);
            let held = v.drag.unwrap();
            assert_eq!(v.span, initial);
            assert_eq!(v.detail_selection(held, held.current), Some(expected));
            v.apply(Action::Release(1, end), &r);
            assert!(v.drag.is_none());
            assert_eq!(v.span, expected);
        }
    }

    #[test]
    fn recording_chart_selection_pan_fit_and_minimum_zoom() {
        let r = trace();
        let mut v = Viewport::new(&r);
        drag(&mut v, &r, Surface::Detail, 0.8, 0.4);
        assert_eq!(v.span, Span { from: 40_000, to: 80_000 });
        drag(&mut v, &r, Surface::Overview, 0.45, 0.30);
        assert_eq!(v.span, Span { from: 25_000, to: 65_000 });
        drag(&mut v, &r, Surface::Overview, 0.99, 0.99);
        assert_eq!(v.span, Span { from: 60_000, to: 100_000 });
        v.apply(Action::Pan(false), &r);
        assert_eq!(v.span, Span { from: 40_000, to: 80_000 });
        for _ in 0..16 {
            v.apply(Action::Zoom(true), &r);
        }
        assert_eq!(v.span, Span { from: 59_000, to: 61_000 });
        v.apply(Action::Fit, &r);
        drag(&mut v, &r, Surface::Overview, 0.8, 0.4);
        assert_eq!(v.span, Span { from: 40_000, to: 80_000 });
        let mut empty = Viewport::new(&Recording::default());
        empty.apply(Action::Zoom(true), &Recording::default());
        assert_eq!(empty.span, Span { from: 0, to: 1 });
    }

    #[test]
    fn overview_handles_new_ranges_and_wheel_anchor_follow_the_visible_time() {
        let r = trace();
        let mut v = Viewport::new(&r);
        drag(&mut v, &r, Surface::Detail, 0.20, 0.60);
        drag(&mut v, &r, Surface::Overview, 0.601, 0.72);
        assert_eq!(v.span, Span { from: 20_000, to: 72_000 });
        drag(&mut v, &r, Surface::Overview, 0.199, 0.40);
        assert_eq!(v.span, Span { from: 40_000, to: 72_000 });
        drag(&mut v, &r, Surface::Overview, 0.18, 0.1);
        let selected = Span { from: 10_000, to: 18_000 };
        assert_eq!(v.span, selected);
        v.apply(Action::Wheel(Surface::Detail, 0.75, 60), &r);
        assert_eq!(v.span, selected);
        v.apply(Action::Wheel(Surface::Detail, 0.75, 60), &r);
        assert!(v.span.width() < selected.width());
        assert_eq!(v.span.at(0.75), selected.at(0.75));
        v.apply(Action::Back, &r);
        assert_eq!(v.span, selected);
        v.apply(Action::Back, &r);
        assert_eq!(v.span, Span { from: 40_000, to: 72_000 });
    }

    #[test]
    fn recording_chart_snaps_to_log_events_and_preserves_first_failure_interval() {
        let r = trace();
        let mut v = Viewport::new(&r);
        v.apply(Action::Press(Surface::Detail, 1, 0.3, 1000.), &r);
        v.apply(Action::Release(2, 0.8), &r);
        assert!(v.drag.is_some());
        v.apply(Action::Cancel, &r);
        v.apply(Action::Release(1, 0.8), &r);
        assert_eq!(v.span.width(), 100_000);
        assert_eq!(v.cursor, None);
        drag(&mut v, &r, Surface::Detail, 0.30, 0.30);
        assert_eq!(v.cursor, Some(29_955));
        v.apply(Action::FirstError, &r);
        assert_eq!(v.cursor, Some(76_000));
        assert_eq!(v.span, Span { from: 64_000, to: 86_000 });
    }

    #[test]
    fn recording_chart_draws_gaps_and_single_observations_at_their_elapsed_times() {
        let series = SensorSeries {
            points: [(0, Some(20.)), (100, Some(30.)), (750, None), (800, Some(20.)), (900, None)]
                .map(|(ms, value)| SensorPoint { ms, value, age_ms: None })
                .into(),
            ..Default::default()
        };
        let (path, markers) = series_paths(&series, Span { from: 0, to: 1000 }, 100., 43., (20., 30.));
        assert_eq!(path, "M0.00 41.50L10.00 1.50M80.00 41.50");
        assert_eq!(markers, "M0.00 41.50h0.01M10.00 1.50h0.01M80.00 41.50h0.01");
        let (zoomed, _) = series_paths(&series, Span { from: 40, to: 80 }, 100., 43., (20., 30.));
        assert_eq!(zoomed, "M-100.00 41.50L150.00 1.50");
    }
}
