//! Pick a drawn event stroke or a recorded sensor observation in plot coordinates.
use traces::PlotScale;

use super::*;

const RADIUS: f64 = 8.;
const EVENT_RADIUS: f64 = 4.;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Hit {
    Reading { series: usize, point: usize },
    Event { span: Span, pointer_y: u32 },
}

impl Hit {
    pub(super) fn same_tooltip(self, other: Self) -> bool {
        match (self, other) {
            (Self::Event { span: a, pointer_y: ay }, Self::Event { span: b, pointer_y: by }) => a == b && ay.abs_diff(by) < 24,
            _ => self == other,
        }
    }
}

#[derive(Clone)]
pub(super) struct Targets {
    recording: Arc<Recording>,
    observations: Arc<[(usize, Span)]>,
    event_strokes: Arc<[Span]>,
    span: Span,
    plot: Plot,
    scale: Option<PlotScale>,
}

impl Targets {
    pub(super) fn new(
        recording: Arc<Recording>, observations: Arc<[(usize, Span)]>, event_strokes: Arc<[Span]>, span: Span, plot: Plot,
        limits: Option<(f64, f64)>,
    ) -> Self {
        Self { recording, observations, event_strokes, span, scale: limits.map(|v| PlotScale::new(span, plot.width, plot.height, v)), plot }
    }

    pub(super) fn event_at(&self, x: f64) -> Option<Span> {
        let position = |s: &Span| marker_x(self.span, self.plot.width, s.from);
        let i = self.event_strokes.partition_point(|s| position(s) < x);
        self.event_strokes[i.saturating_sub(1)..(i + 1).min(self.event_strokes.len())]
            .iter()
            .map(|s| (*s, (position(s) - x).abs()))
            .filter(|(_, distance)| *distance <= EVENT_RADIUS)
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(s, _)| s)
    }

    pub(super) fn nearest(&self, x: f64, y: f64) -> Option<Hit> {
        let mut nearest = None;
        let mut best_distance = f64::INFINITY;
        let event = self.event_at(x).map(|span| Hit::Event { span, pointer_y: y.clamp(0., self.plot.height).round() as u32 });
        let Some(scale) = self.scale else { return event };
        // Visit the frontmost trace first so a perfect overlap picks the point visible on top.
        for &(series, span) in self.observations.iter().rev() {
            let points = &self.recording.series[series].points;
            let first = points.partition_point(|p| p.ms < span.from || scale.x(p.ms) < x - RADIUS);
            for (offset, point) in points[first..].iter().enumerate() {
                let dx = scale.x(point.ms) - x;
                if point.ms > span.to || dx > RADIUS {
                    break;
                }
                if let Some(value) = point.value.filter(|v| v.is_finite()) {
                    let dy = scale.y(value) - y;
                    let distance = dx * dx + dy * dy;
                    if distance <= RADIUS * RADIUS && distance < best_distance {
                        nearest = Some(Hit::Reading { series, point: first + offset });
                        best_distance = distance;
                    }
                }
            }
        }
        // Sensor traces are drawn on top of events. A pointer directly on the dot can still inspect it.
        if nearest.is_some() && best_distance <= 2. * 2. { nearest } else { event.or(nearest) }
    }

    pub(super) fn tooltip(&self, p: Style<'_>, hit: Hit, include_source: bool) -> View {
        let (x, y, text, id, border) = match hit {
            Hit::Reading { series, point } => {
                let series = &self.recording.series[series];
                let point = series.points[point];
                let value = point.value.expect("a hover target has a recorded sensor reading");
                let scale = self.scale.expect("a visible observation has a scale");
                let name = labels::sensor(series, include_source);
                let text =
                    format!("{name} · {} {} · {}", sensors::amount(series.unit, value), series.unit.symbol(), precise_time(point.ms));
                (scale.x(point.ms), scale.y(value), text, "tmr-recording-reading-tooltip", p.accent)
            }
            Hit::Event { span, pointer_y } => {
                let events = marked_events(&self.recording, span);
                let border = if events.clone().any(|m| m.kind == MarkerKind::Error) { p.error } else { p.warning };
                let text = event_tip(&self.recording, span);
                (marker_x(self.span, self.plot.width, span.from), f64::from(pointer_y), text, "tmr-recording-event-tooltip", border)
            }
        };
        let plot = self.plot;
        // Anchor on the roomier side of the point. The tip can wrap without covering the mouse or leaving the panel.
        let (left, width, align_x) = if x < plot.width / 2. {
            (x + RADIUS, plot.width - x - RADIUS, HorizontalAlignment::Left)
        } else {
            (0., x - RADIUS, HorizontalAlignment::Right)
        };
        let (top, height, align_y) = if matches!(hit, Hit::Event { .. }) && plot.height < 250. {
            (0., plot.height, VerticalAlignment::Center)
        } else if y < plot.height / 2. {
            (y + RADIUS, plot.height - y - RADIUS, VerticalAlignment::Top)
        } else {
            (0., y - RADIUS, VerticalAlignment::Bottom)
        };
        let tip = Border::new()
            .horizontal_alignment(align_x)
            .vertical_alignment(align_y)
            .max_width(400. * p.appearance.ui_size / 14.)
            .padding(Thickness::xy(7., 3.))
            .corner_radius(3.)
            .background(brush(p.bar_surface()))
            .border_thickness(1.)
            .border_brush(brush(border))
            .content(p.text_at(12.).automation_id(id).text(text).text_wrapping(TextWrapping::Wrap));
        Grid::new()
            .canvas_left(plot.left + left)
            .canvas_top(plot.top + top)
            .width(width.max(1.))
            .height(height.max(1.))
            .is_hit_test_visible(false)
            .children((tip,))
            .into()
    }
}

fn event_tip(recording: &Recording, span: Span) -> String {
    let mut events = marked_events(recording, span);
    let mut lines: Vec<_> = events.by_ref().take(3).map(|m| format!("{} · {}", precise_time(m.ms), event_description(m))).collect();
    let remaining = events.count();
    if remaining > 0 {
        lines.push(format!("{remaining} more events here · Click to inspect"));
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recording_hover_picks_visible_observations_by_distance_in_both_dimensions() {
        let mut recording = Recording::default();
        let series = |values: &[(u64, Option<f64>)]| SensorSeries {
            points: values.iter().map(|&(ms, value)| SensorPoint { ms, value, age_ms: None }).collect(),
            ..Default::default()
        };
        recording.series = vec![
            series(&[(0, Some(50.)), (500, Some(25.)), (600, None), (1000, Some(70.))]),
            series(&[(125, Some(35.)), (510, Some(50.)), (1000, Some(70.))]),
            series(&[(200, Some(60.))]),
        ];
        let span = Span { from: 0, to: 1000 };
        let targets = Targets::new(
            Arc::new(recording),
            [(0, span), (1, Span { from: 500, to: 1000 })].into(),
            [].into(),
            span,
            Plot { left: 20., top: 10., width: 100., height: 103. },
            Some((0., 100.)),
        );
        assert_eq!(targets.nearest(51., 53.), Some(Hit::Reading { series: 1, point: 1 }));
        assert_eq!(targets.nearest(51., 74.), Some(Hit::Reading { series: 0, point: 1 }));
        assert_eq!(targets.nearest(100., 31.), Some(Hit::Reading { series: 1, point: 2 }), "frontmost overlapping dot");
        assert_eq!(targets.nearest(12.5, 66.), None, "this reading is inside an aggregated band");
        assert_eq!(targets.nearest(20., 42.), None, "hidden channel");
        assert_eq!(targets.nearest(60., 51.), None, "empty tick, outside the other observation's hit radius");
        assert_eq!(targets.nearest(30., 68.), None, "interpolated line is not a recorded observation");
    }

    #[test]
    fn event_strokes_show_each_failure_sharing_the_visible_line_even_without_sensors() {
        let mut r = Recording::default();
        r.markers = vec![
            Marker::new(1000, MarkerKind::Step, "Cycle 3 · Step 12"),
            Marker::new(1000, MarkerKind::Error, "Seal error · Worker 2"),
            Marker::new(1001, MarkerKind::Error, "Test error · Worker 3"),
            Marker::new(1100, MarkerKind::LogError, "Provider timeout"),
            Marker::new(9001, MarkerKind::Error, "Outside the plot"),
        ];
        let stroke = Span { from: 1000, to: 1001 };
        let plot = Plot { left: 19., top: 16., width: 100., height: 180. };
        let span = Span { from: 500, to: 5500 };
        let targets = Targets::new(Arc::new(r), [].into(), [stroke, Span::point(1100)].into(), span, plot, None);
        assert_eq!(targets.nearest(10., 90.), Some(Hit::Event { span: stroke, pointer_y: 90 }));
        assert_eq!(targets.nearest(12., 0.), Some(Hit::Event { span: Span::point(1100), pointer_y: 0 }));
        assert_eq!(targets.nearest(17., 8.), None);
        assert_eq!(
            event_tip(&targets.recording, stroke),
            "00:00:01.000 · Recorder · Seal error · Worker 2\n00:00:01.001 · Recorder · Test error · Worker 3"
        );
        let mut v = Viewport::new(&targets.recording);
        v.apply(Action::Press(Surface::Detail, 1, 0.1, plot.width), &targets.recording);
        v.apply(Action::Release(1, 0.1, targets.event_at(10.)), &targets.recording);
        assert_eq!(v.cursor, Some(stroke));
    }
}
