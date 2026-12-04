use tmr::system_load::SystemMonitor;

use super::*;
use crate::settings::MeterDisplay;

// DIPs at the 720-wide minimum: 232 for both meters (including the button padding), 6 between groups and up to 168 for the feeds.
const METER_WIDTH: f64 = 232.;
const CONTROLS_GAP: f64 = 6.;
const FEED_ROW_WIDTH: f64 = 168.;
pub(super) const CONTROLS_WIDTH: f64 = METER_WIDTH + CONTROLS_GAP + FEED_ROW_WIDTH;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Dot {
    Hollow,
    Solid,
    Waiting,
    Fault,
}

/// The mark reports activity or health. A click toggles the saved preference, even when an enabled feed is red.
pub(super) fn dot(label: &str, mark: Dot, color: Color, tip: String, toggle: Option<(bool, Callback<bool>)>) -> View {
    let icon: View = match mark {
        Dot::Hollow | Dot::Solid => Ellipse::new()
            .width(8.)
            .height(8.)
            .horizontal_alignment(HorizontalAlignment::Center)
            .vertical_alignment(VerticalAlignment::Center)
            .stroke(brush(color))
            .stroke_thickness(1.)
            .fill_optional((mark == Dot::Solid).then(|| brush(color)))
            .into(),
        Dot::Waiting | Dot::Fault => TextBlock::new()
            .text(if mark == Dot::Waiting { "◌" } else { "⊗" })
            .font_size(12.)
            .foreground(brush(color))
            .horizontal_alignment(HorizontalAlignment::Center)
            .into(),
    };
    // WinUI's subtle button supplies 11/5/11/6 DIPs of padding. Use the same inset for an editable and a read-only dot.
    let margin = if toggle.is_some() { Thickness::new(-8., -3., -8., -4.) } else { Thickness::xy(4., 3.) };
    let content = Grid::new()
        .columns([GridLength::Pixel(12.), GridLength::Auto])
        .column_spacing(3.)
        .margin(margin)
        .children((icon, TextBlock::new().grid_column(1).text(label).font_size(12.).foreground(brush(color)).automation_name(&tip)));
    let Some((on, change)) = toggle else {
        // A read-only status still shows its full health colour and tooltip during a run or demo.
        return content.tooltip(tip);
    };
    Button::new()
        .style(ButtonStyle::Subtle)
        .min_width(0.)
        .min_height(0.)
        .on_click(move || {
            let _ = change.call(!on);
        })
        .automation_name(&tip)
        .content(content)
        .tooltip(tip)
}

pub(super) fn sample(monitor: SystemMonitor, delay: Duration, context: &ComponentContext<Window>) {
    context.spawn_background(move |_| {
        std::thread::sleep(delay);
        let load = monitor.latest().map(|(_, load)| load).unwrap_or_default();
        Message::LoadSample(monitor, load)
    });
}

impl Window {
    pub(super) fn resource_meters(
        &self, row: i32, context: &ViewContext<Self>, hardware: &tmr::frontend::HardwareView, now: std::time::Instant,
    ) -> View {
        let mode = self.settings.meters;
        let next = (mode.index() + 1) % MeterDisplay::OPTIONS.len();
        let amount = self.load.available_gib().map(|n| format!(" ({n:.1} GiB)")).unwrap_or_default();
        let pct = |v: Option<u8>| v.map_or_else(|| "—".into(), |n| format!("{n}%"));
        let cpu = format!("CPU {}", pct(self.load.cpu_percent));
        let mem = format!("{} {}{amount}", self.tr(P::Available), pct(self.load.available_percent()));
        let about = format!("This PC · {cpu} · {mem}. Click to switch to {}.", MeterDisplay::OPTIONS[next].2);
        let meter = |key: &str, value, full: String, width: f64| {
            let label = if mode == MeterDisplay::Gauges { key.to_string() } else { full };
            let text = TextBlock::new()
                .text(label)
                .font_size(12.0)
                .horizontal_alignment(HorizontalAlignment::Center)
                .text_trimming(TextTrimming::CharacterEllipsis)
                .foreground(brush(self.palette().text_primary));
            // Centre the dial in its own fixed slot. Neither reading can move either needle's pivot when a digit appears or disappears.
            let panel = StackPanel::new().width(width);
            if mode == MeterDisplay::Text { panel.children((text,)) } else { panel.children((dial(value, self.palette()), text)) }
        };
        let meters = Button::new()
            .style(ButtonStyle::Subtle)
            .width(METER_WIDTH)
            .vertical_alignment(VerticalAlignment::Center)
            .horizontal_alignment(HorizontalAlignment::Left)
            .automation_name(&about)
            .on_click(context.callback(move |()| Message::Meters(Some(next))))
            .content(StackPanel::new().orientation(Orientation::Horizontal).spacing(6.0).children((
                meter("CPU", self.load.cpu_percent, cpu, 58.0),
                meter(self.tr(P::Available), self.load.available_percent(), mem, 144.0),
            )))
            .tooltip(about);
        let (rec, feeds) = self.integration_indicators(context, hardware, now);
        meter_controls(row, meters, self.notification_switch(context, true), rec, feeds)
    }
}

pub(super) fn meter_controls(row: i32, meters: View, notify: View, rec: View, feeds: View) -> View {
    let switches = StackPanel::new()
        .vertical_alignment(VerticalAlignment::Center)
        .spacing(2.)
        .children((StackPanel::new().orientation(Orientation::Horizontal).spacing(2.).children((notify, rec)), feeds));
    StackPanel::new()
        .grid_row(row)
        .orientation(Orientation::Horizontal)
        .spacing(CONTROLS_GAP)
        .horizontal_alignment(HorizontalAlignment::Left)
        .children((meters, switches))
}

/// A fixed-size dial. Its eight arc segments stay put; a refresh only moves the needle.
fn dial(value: Option<u8>, p: &Palette) -> View {
    let point = |fraction: f64, radius| {
        let a = (1.0 - fraction) * std::f64::consts::PI;
        (15.0 + radius * a.cos(), 15.0 - radius * a.sin())
    };
    let line = |(x1, y1), (x2, y2), color| Line::new().x1(x1).y1(y1).x2(x2).y2(y2).stroke(brush(color)).stroke_thickness(2.0).into();
    let mut parts: Vec<(u64, View)> =
        (0..8).map(|i| (i, line(point(i as f64 / 8., 13.), point((i + 1) as f64 / 8., 13.), p.text_secondary))).collect();
    if let Some(value) = value {
        parts.push((8, line((15., 15.), point(f64::from(value) / 100., 12.), p.accent)));
    }
    Canvas::new().width(30.0).height(17.0).horizontal_alignment(HorizontalAlignment::Center).keyed_children(parts)
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::rc::Rc;

    use windows_reactor::test::{Command, EventId, EventPayload, PropertyId, PropertyValue, Pump, QueuedEvent, RecordingRuntime};

    use super::*;

    #[test]
    fn toggling_rec_clears_and_refills_the_same_eight_dip_circle() {
        let rec = |on| {
            let (mark, color) = if on { (Dot::Solid, Palette::LIGHT.accent) } else { (Dot::Hollow, Palette::LIGHT.text_secondary) };
            dot("Rec", mark, color, "Flight recorder".into(), Some((on, Callback::new(|_| {}))))
        };
        let mut runtime = RecordingRuntime::default();
        runtime.record_commands(true);
        let mut pump = Pump::new(runtime);
        pump.mount_view(rec(true)).unwrap();
        let circle = pump
            .runtime()
            .commands()
            .iter()
            .flatten()
            .find_map(|cmd| match cmd {
                Command::SetProperty { node, property: PropertyId::EllipseFill, .. } => Some(*node),
                _ => None,
            })
            .expect("filled recorder circle");
        for on in [false, true] {
            pump.update_view(rec(on)).unwrap();
            let node = pump.runtime().node(circle).unwrap();
            assert_eq!(node.property(PropertyId::Width), Some(&PropertyValue::F64(8.)));
            assert_eq!(node.property(PropertyId::Height), Some(&PropertyValue::F64(8.)));
            assert_eq!(node.property(PropertyId::EllipseFill), on.then(|| PropertyValue::Brush(brush(Palette::LIGHT.accent))).as_ref());
        }
    }

    #[test]
    fn a_red_feed_click_disables_the_preference_and_a_read_only_dot_has_no_action() {
        for (mark, preference) in [(Dot::Fault, Some(true)), (Dot::Hollow, Some(false)), (Dot::Fault, None)] {
            let clicked = Rc::new(Cell::new(None));
            let toggle = preference.map(|on| {
                let clicked = clicked.clone();
                (on, Callback::new(move |value| clicked.set(Some(value))))
            });
            let mut runtime = RecordingRuntime::default();
            runtime.record_commands(true);
            let mut pump = Pump::new(runtime);
            pump.mount_view(dot("LHM", mark, Palette::LIGHT.error, "LibreHardwareMonitor".into(), toggle)).unwrap();
            let click = pump.runtime().commands().iter().flatten().find_map(|cmd| match *cmd {
                Command::SubscribeEvent { node, event: EventId::ButtonClick, revision } => {
                    Some(QueuedEvent::new(node, EventId::ButtonClick, revision, EventPayload::Unit))
                }
                _ => None,
            });
            assert_eq!(click.is_some(), preference.is_some());
            if let Some(event) = click {
                pump.queue_event(event);
                pump.dispatch_events().unwrap();
            }
            assert_eq!(clicked.get(), preference.map(|on| !on));
        }
    }
}
