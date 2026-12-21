//! Pick genuine observations in plot coordinates. The same projected scale positions the dot and its tooltip.
use traces::PlotScale;

use super::*;

const RADIUS: f64 = 8.;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Reading {
    pub(super) series: usize,
    point: usize,
}

pub(super) struct Targets {
    recording: Arc<Recording>,
    observations: Arc<[(usize, Span)]>,
    plot: Plot,
    scale: PlotScale,
}

impl Targets {
    pub(super) fn new(recording: Arc<Recording>, observations: Arc<[(usize, Span)]>, span: Span, plot: Plot, limits: (f64, f64)) -> Self {
        Self { recording, observations, scale: PlotScale::new(span, plot.width, plot.height, limits), plot }
    }

    pub(super) fn nearest(&self, x: f64, y: f64) -> Option<Reading> {
        let mut nearest = None;
        let mut best_distance = f64::INFINITY;
        // Visit the frontmost trace first so a perfect overlap picks the point visible on top.
        for &(series, span) in self.observations.iter().rev() {
            let points = &self.recording.series[series].points;
            let first = points.partition_point(|p| p.ms < span.from || self.scale.x(p.ms) < x - RADIUS);
            for (offset, point) in points[first..].iter().enumerate() {
                let dx = self.scale.x(point.ms) - x;
                if point.ms > span.to || dx > RADIUS {
                    break;
                }
                if let Some(value) = point.value.filter(|v| v.is_finite()) {
                    let dy = self.scale.y(value) - y;
                    let distance = dx * dx + dy * dy;
                    if distance <= RADIUS * RADIUS && distance < best_distance {
                        nearest = Some(Reading { series, point: first + offset });
                        best_distance = distance;
                    }
                }
            }
        }
        nearest
    }

    pub(super) fn tooltip(&self, p: Style<'_>, hit: Reading, include_source: bool) -> View {
        let series = &self.recording.series[hit.series];
        let point = series.points[hit.point];
        let value = point.value.expect("a hover target has a recorded sensor reading");
        let x = self.scale.x(point.ms);
        let y = self.scale.y(value);
        let plot = self.plot;
        // Anchor on the roomier side of the point. The tip can wrap without covering the mouse or leaving the panel.
        let (left, width, align_x) = if x < plot.width / 2. {
            (x + RADIUS, plot.width - x - RADIUS, HorizontalAlignment::Left)
        } else {
            (0., x - RADIUS, HorizontalAlignment::Right)
        };
        let (top, height, align_y) = if y < plot.height / 2. {
            (y + RADIUS, plot.height - y - RADIUS, VerticalAlignment::Top)
        } else {
            (0., y - RADIUS, VerticalAlignment::Bottom)
        };
        let name = labels::sensor(series, include_source);
        let text = format!("{name} · {} {} · {}", sensors::amount(series.unit, value), series.unit.symbol(), precise_time(point.ms));
        let tip = Border::new()
            .horizontal_alignment(align_x)
            .vertical_alignment(align_y)
            .max_width(400. * p.appearance.ui_size / 14.)
            .padding(Thickness::xy(7., 3.))
            .corner_radius(3.)
            .background(brush(p.bar_surface()))
            .border_thickness(1.)
            .border_brush(brush(p.accent))
            .content(p.text_at(12.).automation_id("tmr-recording-reading-tooltip").text(text).text_wrapping(TextWrapping::Wrap));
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
            span,
            Plot { left: 20., top: 10., width: 100., height: 103. },
            (0., 100.),
        );
        assert_eq!(targets.nearest(51., 53.), Some(Reading { series: 1, point: 1 }));
        assert_eq!(targets.nearest(51., 74.), Some(Reading { series: 0, point: 1 }));
        assert_eq!(targets.nearest(100., 31.), Some(Reading { series: 1, point: 2 }), "frontmost overlapping dot");
        assert_eq!(targets.nearest(12.5, 66.), None, "this reading is inside an aggregated band");
        assert_eq!(targets.nearest(20., 42.), None, "hidden channel");
        assert_eq!(targets.nearest(60., 51.), None, "empty tick, outside the other observation's hit radius");
        assert_eq!(targets.nearest(30., 68.), None, "interpolated line is not a recorded observation");
    }
}
