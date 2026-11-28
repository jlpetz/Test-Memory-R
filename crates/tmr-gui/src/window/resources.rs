use tmr::system_load::SystemSampler;

use super::*;
use crate::settings::MeterDisplay;

pub(super) fn sample(mut sampler: SystemSampler, delay: Duration, context: &ComponentContext<Window>) {
    context.spawn_background(move |_| {
        std::thread::sleep(delay);
        let load = sampler.sample();
        Message::LoadSample(sampler, load)
    });
}

impl Window {
    pub(super) fn resource_meters(&self, row: i32, context: &ViewContext<Self>) -> View {
        let mode = self.settings.meters;
        let next = (mode.index() + 1) % MeterDisplay::OPTIONS.len();
        let amount = self.load.available_gib().map(|n| format!(" ({n:.1} GiB)")).unwrap_or_default();
        let pct = |v: Option<u8>| v.map_or_else(|| "—".into(), |n| format!("{n}%"));
        let cpu = format!("CPU {}", pct(self.load.cpu_percent));
        let mem = format!("Mem free {}{amount}", pct(self.load.available_percent()));
        let about = format!("This PC · {cpu} · {mem}. Click to switch to {}.", MeterDisplay::OPTIONS[next].2);
        let meter = |key: &str, value, full: String| {
            let label = if mode == MeterDisplay::Gauges { key.to_string() } else { full };
            let text = TextBlock::new().text(label).font_size(12.0).foreground(brush(self.palette().text_primary));
            let panel = StackPanel::new().horizontal_alignment(HorizontalAlignment::Center);
            if mode == MeterDisplay::Text { panel.children((text,)) } else { panel.children((dial(value, self.palette()), text)) }
        };
        Button::new()
            .grid_row(row)
            .style(ButtonStyle::Subtle)
            .horizontal_alignment(HorizontalAlignment::Left)
            .automation_name(&about)
            .on_click(context.callback(move |()| Message::Meters(Some(next))))
            .content(
                StackPanel::new()
                    .orientation(Orientation::Horizontal)
                    .spacing(12.0)
                    .children((meter("CPU", self.load.cpu_percent, cpu), meter("Mem free", self.load.available_percent(), mem))),
            )
            .tooltip(about)
    }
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
