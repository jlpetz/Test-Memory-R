//! The dashboard's one-line temperature banner. WinUI measures the actual caption and animates only an overflowing line.
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::HWND;
use windows::Win32::UI::WindowsAndMessaging::{KillTimer, SetTimer};
use windows_reactor::*;

use super::Style;
use super::temperature_strip::{TemperatureSource, TemperatureText};
use crate::chart;
use crate::palette::brush;

pub(super) fn view(
    row: i32, (zen, libre): (&[String], &[String]), p: Style<'_>, source: TemperatureSource, scrolling: bool,
    select: Callback<TemperatureSource>, pause: Callback<()>,
) -> View {
    let text = TemperatureText::new(source, zen, libre, scrolling);
    let next = source.next(!zen.is_empty(), !libre.is_empty());
    let pointer = pause.clone();
    let viewport = component::<Banner>(format!("temperature-{:?}", text.source), Caption {
        text: text.caption.clone(),
        family: p.appearance.mono_family().into_owned(),
        size: p.appearance.mono_size,
        colour: p.text_secondary,
        scrolling: scrolling && !crate::placement::minimized(),
    });
    let button = Button::new()
        .style(ButtonStyle::Subtle)
        .min_width(0.)
        .min_height(0.)
        .padding(Thickness::uniform(0.))
        .horizontal_alignment(HorizontalAlignment::Stretch)
        .horizontal_content_alignment(HorizontalAlignment::Stretch)
        .automation_id("tmr-temperature-banner")
        .automation_name(&text.caption)
        .automation_help_text(&text.tooltip)
        .on_click(move || select.call(next))
        // Key the native child too. A single Border content slot can retain the old feed's scrolled WinUI control.
        .content(
            Border::new()
                .background(brush(Color::transparent()))
                .content(Grid::new().keyed_children([viewport.keyed()]))
                .on_pointer_pressed(move |p: PointerEventInfo| {
                    if p.is_right_button_pressed {
                        pointer.call(());
                    }
                }),
        )
        .tooltip_with(chart::chart_tooltip(&text.tooltip));
    Border::new()
        .grid_row(row)
        .content(button)
        .on_preview_key_down(RoutedCallback::new(move |event: KeyEventInfo| {
            // The keyboard's context-menu key and Shift+F10 are the equivalents of right-click.
            if event.key == VirtualKey(0x5d) || (event.key == VirtualKey(0x79) && event.modifiers.contains(InputModifiers::SHIFT)) {
                if !event.status.was_down {
                    pause.call(());
                }
                return true;
            }
            false
        }))
        .into()
}

#[derive(Clone, PartialEq)]
struct Caption {
    text: String,
    family: String,
    size: f64,
    colour: Color,
    scrolling: bool,
}

const SPEED: f64 = 30.; // DIPs per second
const SEAM: f64 = 32.; // DIPs between the two copies
const INITIAL_HOLD: Duration = Duration::from_millis(650);

fn lap_width(viewport: f64, extent: f64) -> f64 {
    let width = (extent - SEAM) / 2.;
    if viewport > 0. && width > viewport + 0.5 { width + SEAM } else { 0. }
}

#[derive(Default)]
struct Motion {
    viewport: ElementRef<ScrollView>,
    lap: f64,
    offset: f64,
    previous: Option<Instant>,
}

impl Motion {
    fn advance(&mut self, now: Instant) -> bool {
        let Some(previous) = self.previous else { return false };
        if now <= previous || self.lap == 0. {
            return false;
        }
        self.previous = Some(now);
        self.offset = (self.offset + now.duration_since(previous).as_secs_f64() * SPEED) % self.lap;
        true
    }

    fn resize(&mut self, lap: f64, visible_offset: f64) -> bool {
        self.lap = lap;
        self.offset = if lap > 0. { self.offset % lap } else { 0. };
        self.offset != visible_offset
    }

    fn scroll(&self) {
        let _ = self.viewport.request_scroll_to(self.offset, 0., false, |_| {});
    }
}

// Reactor's imperative scroll uses the UI thread. This thread timer only updates the pixel offset; it never rebuilds the dashboard.
thread_local! {
    static TICKERS: RefCell<HashMap<usize, Weak<RefCell<Motion>>>> = RefCell::default();
}

struct Ticker(usize);

impl Ticker {
    fn start(motion: &Rc<RefCell<Motion>>) -> Option<Self> {
        // SAFETY: Windows assigns a distinct ID on this message-loop thread. The callback looks up a weak reference by ID.
        let id = unsafe { SetTimer(None, 0, 33, Some(tick)) };
        if id == 0 {
            return None;
        }
        TICKERS.with_borrow_mut(|running| running.insert(id, Rc::downgrade(motion)));
        Some(Self(id))
    }
}

impl Drop for Ticker {
    fn drop(&mut self) {
        TICKERS.with_borrow_mut(|running| running.remove(&self.0));
        // SAFETY: The owning component creates and drops its timer on the same UI thread.
        let _ = unsafe { KillTimer(None, self.0) };
    }
}

unsafe extern "system" fn tick(_: HWND, _: u32, id: usize, _: u32) {
    if let Some(motion) = TICKERS.with_borrow(|running| running.get(&id).and_then(Weak::upgrade))
        && let Ok(mut motion) = motion.try_borrow_mut()
        && motion.advance(Instant::now())
    {
        motion.scroll();
    }
}

#[derive(Default)]
struct Banner {
    motion: Rc<RefCell<Motion>>,
    timer: Option<Ticker>,
}

impl Banner {
    fn sync(&mut self, scrolling: bool) {
        let mut motion = self.motion.borrow_mut();
        if scrolling && motion.lap > 0. {
            if self.timer.is_none() {
                motion.previous = Some(Instant::now() + INITIAL_HOLD);
                self.timer = Ticker::start(&self.motion);
            }
        } else {
            self.timer = None;
            motion.previous = None;
        }
    }
}

impl Component for Banner {
    type Input = Caption;
    type Message = (f64, f64);

    fn create(_: &Caption, _: &ComponentContext<Self>) -> Self {
        Self::default()
    }

    fn input_changed(&mut self, input: &Caption, _: &ComponentContext<Self>) {
        self.sync(input.scrolling);
    }

    fn update(&mut self, (lap, visible_offset): Self::Message, ctx: &ComponentContext<Self>) {
        {
            let mut motion = self.motion.borrow_mut();
            if motion.resize(lap, visible_offset) {
                motion.scroll();
            }
        }
        self.sync(ctx.input().scrolling);
    }

    fn view(&self, input: &Caption, ctx: &mut ViewContext<Self>) -> View {
        let reference = self.motion.borrow().viewport.clone();
        let observation = reference.clone();
        let measured = ctx.forward();
        ctx.use_effect_guard("temperature-caption-width", (), move || {
            let old = std::cell::Cell::new(0.);
            observation.observe_view(move |v| {
                if v.viewport_width <= 0. {
                    return;
                }
                let lap = lap_width(v.viewport_width, v.extent_width);
                // WinUI may finish a pending scroll after a resize, even while the ticker is paused.
                if old.replace(lap) != lap || (lap == 0. && v.horizontal_offset != 0.) {
                    measured.call((lap, v.horizontal_offset));
                }
            })
        });
        let label = TextBlock::new()
            .text(&input.text)
            .font_family(&input.family)
            .font_size(input.size)
            .foreground(brush(input.colour))
            .text_wrapping(TextWrapping::NoWrap);
        let copies = StackPanel::new().orientation(Orientation::Horizontal).spacing(SEAM).children((
            label.clone().automation_id("tmr-temperature-banner-text"),
            label.opacity(if self.motion.borrow().lap > 0. { 1. } else { 0. }),
        ));
        ScrollView::new()
            .element_ref(&reference)
            .automation_id("tmr-temperature-viewport")
            .is_hit_test_visible(false)
            .content_orientation(ScrollingContentOrientation::Horizontal)
            .horizontal_scroll_bar_visibility(ScrollingScrollBarVisibility::Hidden)
            .vertical_scroll_bar_visibility(ScrollingScrollBarVisibility::Hidden)
            .content(copies)
            .into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_single_overwide_caption_needs_a_marquee() {
        assert_eq!(lap_width(0., 900.), 0.);
        assert_eq!(lap_width(700., 700.), 0.);
        assert_eq!(lap_width(400., 2. * 400. + SEAM), 0.);
        assert_eq!(lap_width(400., 2. * 405. + SEAM), 405. + SEAM);
    }

    #[test]
    fn marquee_holds_pauses_and_wraps_with_a_changed_sensor_list() {
        let start = Instant::now();
        let mut motion = Motion { previous: Some(start), lap: 300., ..Motion::default() };
        assert!(!motion.advance(start));
        assert!(motion.advance(start + Duration::from_secs(8)));
        assert_eq!(motion.offset, 240.);
        assert!(motion.resize(150., 240.));
        assert_eq!(motion.offset, 90.);
        motion.previous = None;
        assert!(!motion.advance(start + Duration::from_secs(20)));
        assert_eq!(motion.offset, 90.);
        motion.previous = Some(start + Duration::from_secs(21));
        assert!(motion.advance(start + Duration::from_secs(24)));
        assert_eq!(motion.offset, 30.);
        assert!(motion.resize(0., 30.));
        assert_eq!(motion.offset, 0.);
        // A late change to the native viewport must still return to the origin when the caption fits.
        assert!(motion.resize(0., 30.));
        assert!(!motion.resize(0., 0.));
    }
}
