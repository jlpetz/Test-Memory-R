//! Keep the native scrollbar tracks outside the text viewport. Reactor 0.101 has no ScrollView.Padding or separate scroll controller.
use std::cell::Cell;
use std::rc::Rc;

use windows::UI::ViewManagement::UISettings;
use windows_reactor::*;

use crate::palette::brush;

// The WinUI ScrollView template has a 12 DIP expanded scrollbar with a 1 DIP margin on both sides.
pub(super) const GUTTER: f64 = 16.;
const TEXT: usize = 0;
const BARS: usize = 1;

#[derive(Clone, PartialEq)]
struct Input {
    content: View,
    id: &'static str,
    text_ref: Option<ElementRef<ScrollView>>,
    follow: bool,
    ink: Color,
}

pub(super) fn view(
    id: &'static str, text_ref: Option<&ElementRef<ScrollView>>, follow: bool, ink: Color, content: impl Into<View>,
) -> View {
    component::<OutputScroll>(id, Input { content: content.into(), id, text_ref: text_ref.cloned(), follow, ink }).into()
}

type Offset = (f64, f64);

fn position(view: ScrollViewMetrics) -> Offset {
    (view.horizontal_offset, view.vertical_offset)
}

fn range(view: ScrollViewMetrics) -> Offset {
    ((view.extent_width - view.viewport_width).max(0.), (view.extent_height - view.viewport_height).max(0.))
}

fn close(a: Offset, b: Offset) -> bool {
    (a.0 - b.0).abs() < 0.5 && (a.1 - b.1).abs() < 0.5
}

/// Keep the collapsed indicator in proportion to the visible fraction, with the native panning thumb's minimum length.
fn thumb(viewport: f64, extent: f64, offset: f64) -> (f64, f64) {
    if viewport <= 0. || extent <= viewport {
        return (0., 0.);
    }
    let length = (viewport * viewport / extent).max(32.).min(viewport);
    ((viewport - length) * (offset / (extent - viewport)).clamp(0., 1.), length)
}

#[derive(Default)]
struct ScrollPair {
    controls: [ElementRef<ScrollView>; 2],
    measured: [Cell<Option<ScrollViewMetrics>>; 2],
    requested: [Cell<Option<Offset>>; 2],
    queued: [Cell<Option<Offset>>; 2],
}

impl ScrollPair {
    fn scroll(self: &Rc<Self>, target: usize, current: Offset, offset: Offset) {
        // Allow one outstanding request per presenter. A wheel or thumb move during that request replaces the queued destination.
        if let Some(pending) = self.requested[target].get() {
            self.queued[target].set((!close(pending, offset)).then_some(offset));
            return;
        }
        if close(current, offset) {
            return;
        }
        self.requested[target].set(Some(offset));
        let pair = self.clone();
        let queued = self.controls[target].request_scroll_to(offset.0, offset.1, false, move |result| {
            pair.requested[target].set(None);
            if let Some(next) = pair.queued[target].take()
                && let Some(actual) = result.ok().or_else(|| pair.measured[target].get())
            {
                pair.scroll(target, position(actual), next);
            }
        });
        if !queued {
            self.requested[target].set(None);
        }
    }

    fn changed(self: &Rc<Self>, side: usize, view: ScrollViewMetrics) {
        let previous = self.measured[side].replace(Some(view));
        let (Some(text), Some(bars)) = (self.measured[TEXT].get(), self.measured[BARS].get()) else { return };
        if text.viewport_width <= 0. || bars.viewport_width <= 0. || self.requested[side].get().is_some_and(|p| close(p, position(view))) {
            return;
        }
        let text_position =
            if side == TEXT { position(text) } else { self.queued[TEXT].get().or(self.requested[TEXT].get()).unwrap_or(position(text)) };
        let bar_position = position(bars);
        let (tx, ty) = range(text);
        let (bx, by) = range(bars);
        // Only an offset change on an already laid-out native track can move the text. Initial layout, extent changes, and echoes of
        // our own requests always take the text position. Each axis settles independently while content grows or a window is resized.
        let axis = |text_pos: f64, text_range: f64, bar_pos: f64, bar_range: f64, prior: Option<(f64, f64)>| {
            // WinUI clamps a shrinking extent itself. Queueing a second reset while it is clamping can override the first input
            // after the track becomes scrollable again. A following extent observation will settle the axis if it still overflows.
            if text_range <= 0. || bar_range <= 0. || (text_range - bar_range).abs() >= 0.5 {
                return (text_pos, bar_pos);
            }
            let track_moved =
                prior.is_some_and(|(old_pos, old_range)| (old_range - bar_range).abs() < 0.5 && (old_pos - bar_pos).abs() >= 0.5);
            let coordinate = if side == BARS && track_moved { bar_pos } else { text_pos };
            (coordinate.clamp(0., text_range), coordinate.clamp(0., bar_range))
        };
        let x = axis(text_position.0, tx, bar_position.0, bx, previous.map(|v| (v.horizontal_offset, range(v).0)));
        let y = axis(text_position.1, ty, bar_position.1, by, previous.map(|v| (v.vertical_offset, range(v).1)));
        if side == BARS {
            self.scroll(TEXT, position(text), (x.0, y.0));
        } else if self.requested[TEXT].get().is_some() {
            self.scroll(TEXT, position(text), text_position);
        }
        self.scroll(BARS, bar_position, (x.1, y.1));
    }
}

enum Action {
    Measure(ScrollViewMetrics),
    OverTrack(bool),
    TrackFocus(bool),
}

struct OutputScroll {
    pair: Rc<ScrollPair>,
    measured: ScrollViewMetrics,
    over_track: bool,
    track_focus: bool,
    auto_hide: bool,
}

impl Component for OutputScroll {
    type Input = Input;
    type Message = Action;

    fn create(input: &Input, _: &ComponentContext<Self>) -> Self {
        let pair = ScrollPair { controls: [input.text_ref.clone().unwrap_or_default(), Default::default()], ..Default::default() };
        let auto_hide = UISettings::new().and_then(|settings| settings.AutoHideScrollBars()).unwrap_or(false);
        Self { pair: Rc::new(pair), measured: Default::default(), over_track: false, track_focus: false, auto_hide }
    }

    fn input_changed(&mut self, input: &Input, _: &ComponentContext<Self>) {
        if let Some(reference) = &input.text_ref
            && reference != &self.pair.controls[TEXT]
        {
            self.pair = Rc::new(ScrollPair { controls: [reference.clone(), Default::default()], ..Default::default() });
            self.measured = Default::default();
        }
    }

    fn update(&mut self, action: Action, _: &ComponentContext<Self>) {
        match action {
            Action::Measure(view) => self.measured = view,
            Action::OverTrack(on) => self.over_track = on,
            Action::TrackFocus(on) => self.track_focus = on,
        }
    }

    fn view(&self, input: &Input, ctx: &mut ViewContext<Self>) -> View {
        let changes = ctx.callback(Action::Measure);
        let pair = self.pair.clone();
        ctx.use_effect_guard("output-scroll-offsets", pair.controls[TEXT].clone(), move || {
            let content = pair.clone();
            let text = pair.controls[TEXT].observe_view(move |view| {
                if content.measured[TEXT].get() != Some(view) {
                    changes.call(view);
                }
                content.changed(TEXT, view);
            });
            let controls = pair.clone();
            let bars = pair.controls[BARS].observe_view(move |view| controls.changed(BARS, view));
            (text, bars)
        });
        let text = ScrollView::new()
            .element_ref(&self.pair.controls[TEXT])
            .automation_id(input.id)
            .content_orientation(ScrollingContentOrientation::Both)
            .horizontal_scroll_bar_visibility(ScrollingScrollBarVisibility::Hidden)
            .vertical_scroll_bar_visibility(ScrollingScrollBarVisibility::Hidden)
            .vertical_anchor_ratio(if input.follow { 1. } else { 0. })
            .content(input.content.clone());
        let native_visible = !self.auto_hide || self.over_track || self.track_focus;
        let bars = ScrollView::new()
            .element_ref(&self.pair.controls[BARS])
            .automation_id("tmr-output-scrollbars")
            .content_orientation(ScrollingContentOrientation::Both)
            .horizontal_scroll_bar_visibility(ScrollingScrollBarVisibility::Auto)
            .vertical_scroll_bar_visibility(ScrollingScrollBarVisibility::Auto)
            // Both viewports must have the same scrollable range. Only the text viewport has rows and selectable text.
            .content(Border::new().width(self.measured.extent_width + GUTTER).height(self.measured.extent_height + GUTTER))
            .opacity(if native_visible { 1. } else { 0. });
        let tracks = Border::new()
            .grid_column_span(2)
            .grid_row_span(2)
            .background(brush(Color::transparent()))
            .on_pointer_entered(ctx.callback(|_| Action::OverTrack(true)))
            .on_pointer_exited(ctx.callback(|_| Action::OverTrack(false)))
            .on_got_focus(ctx.callback(|_| Action::TrackFocus(true)))
            .on_lost_focus(ctx.callback(|_| Action::TrackFocus(false)))
            .content(bars);
        let text = Border::new().background(brush(Color::transparent())).content(text);
        let mut layers = vec![keyed("tracks", tracks), keyed("text", text)];
        if !native_visible {
            // The steady indicator locates the track, including during wheel/key scrolling. Passive appends never flash an expanded bar.
            let indicator = Border::new().background(brush(input.ink)).corner_radius(1.).is_hit_test_visible(false);
            let v = self.measured;
            let (top, height) = thumb(v.viewport_height, v.extent_height, v.vertical_offset);
            let (left, width) = thumb(v.viewport_width, v.extent_width, v.horizontal_offset);
            if height > 0. {
                layers.push(keyed(
                    "vertical",
                    indicator
                        .clone()
                        .grid_column(1)
                        .width(2.)
                        .height(height)
                        .vertical_alignment(VerticalAlignment::Top)
                        .translation(0., top),
                ));
            }
            if width > 0. {
                layers.push(keyed(
                    "horizontal",
                    indicator.grid_row(1).height(2.).width(width).horizontal_alignment(HorizontalAlignment::Left).translation(left, 0.),
                ));
            }
        }
        Grid::new()
            .columns([GridLength::STAR, GridLength::Pixel(GUTTER)])
            .rows([GridLength::STAR, GridLength::Pixel(GUTTER)])
            .keyed_children(layers)
            .into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steady_indicator_reaches_both_ends_and_tracks_a_wheel_scroll() {
        assert_eq!(thumb(300., 1000., 0.), (0., 90.));
        assert_eq!(thumb(300., 1000., 350.), (105., 90.));
        assert_eq!(thumb(300., 1000., 700.), (210., 90.));
        assert_eq!(thumb(100., 10000., 9900.), (68., 32.));
        assert_eq!(thumb(100., 100., 0.), (0., 0.));
    }
}
