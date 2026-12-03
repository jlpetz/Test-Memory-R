use tmr::system_load::SystemMonitor;

use super::*;
use crate::settings::MeterDisplay;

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
            .horizontal_alignment(HorizontalAlignment::Left)
            .automation_name(&about)
            .on_click(context.callback(move |()| Message::Meters(Some(next))))
            .content(StackPanel::new().orientation(Orientation::Horizontal).spacing(12.0).children((
                meter("CPU", self.load.cpu_percent, cpu, 58.0),
                meter(self.tr(P::Available), self.load.available_percent(), mem, 144.0),
            )))
            .tooltip(about);
        meter_controls(row, self.width < 1040., meters, self.notification_switch(context, true), self.integration_indicators(hardware, now))
    }
}

pub(super) fn meter_controls(row: i32, compact: bool, meters: View, master: View, integrations: View) -> View {
    let switches = StackPanel::new()
        .orientation(Orientation::Horizontal)
        .spacing(8.)
        .vertical_alignment(VerticalAlignment::Center)
        .children((master, integrations));
    StackPanel::new()
        .grid_row(row)
        .orientation(if compact { Orientation::Vertical } else { Orientation::Horizontal })
        .spacing(if compact { 0. } else { 6. })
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
