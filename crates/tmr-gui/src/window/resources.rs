use tmr::system_load::SystemMonitor;

use super::*;
use crate::palette::Palette;
use crate::settings::MeterDisplay;

// The meter's native button padding and the three dot icons keep their sizes when the user changes the text size.
fn meter_width(s: Style<'_>) -> f64 {
    24. + 202. * s.appearance.ui_size / 14. + s.appearance.item_spacing
}

pub(super) fn controls_width(s: Style<'_>) -> f64 {
    let feeds = 60. + 104. * s.appearance.ui_size / 14. + 2. * s.appearance.item_spacing / 3.;
    meter_width(s) + s.appearance.item_spacing + feeds
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Dot {
    Hollow,
    Solid,
    Waiting,
    Fault,
}

fn dot_icon(s: Style<'_>, mark: Dot, color: Color) -> View {
    match mark {
        Dot::Hollow | Dot::Solid => {
            let circle = Ellipse::new()
                .width(8.)
                .height(8.)
                .horizontal_alignment(HorizontalAlignment::Center)
                .vertical_alignment(VerticalAlignment::Center)
                .stroke(brush(color))
                .stroke_thickness(1.);
            if mark == Dot::Solid { circle.fill(brush(color)) } else { circle }.into()
        }
        Dot::Waiting | Dot::Fault => s
            .text_at(12.)
            .text(if mark == Dot::Waiting { "◌" } else { "⊗" })
            .foreground(brush(color))
            .horizontal_alignment(HorizontalAlignment::Center)
            .into(),
    }
}

/// The mark reports activity or health. A click toggles the saved preference, even when an enabled feed is red.
pub(super) fn dot(s: Style<'_>, label: &str, mark: Dot, color: Color, tip: String, toggle: Option<(bool, Callback<bool>)>) -> View {
    let icon = dot_icon(s, mark, color);
    // WinUI's subtle button supplies 11/5/11/6 DIPs of padding. Use the same inset for an editable and a read-only dot.
    let margin = if toggle.is_some() { Thickness::new(-8., -3., -8., -4.) } else { Thickness::xy(4., 3.) };
    let content = Grid::new()
        .columns([GridLength::Auto, GridLength::Auto])
        .column_spacing(s.appearance.item_spacing / 2.)
        .margin(margin)
        .children((icon, s.text_at(12.).grid_column(1).text(label).foreground(brush(color)).automation_name(&tip)));
    let tooltip = crate::chart::chart_tooltip(&tip);
    let Some((on, change)) = toggle else {
        // A read-only status still shows its full health colour and tooltip during a run or demo.
        return content.tooltip_with(tooltip);
    };
    Button::new()
        .style(ButtonStyle::Subtle)
        .min_width(0.)
        .min_height(0.)
        .on_click(move || {
            change.call(!on);
        })
        .automation_name(&tip)
        .content(content)
        .tooltip_with(tooltip)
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
        let s = self.style();
        let mode = self.settings.meters;
        let next = (mode.index() + 1) % MeterDisplay::OPTIONS.len();
        let free_label = self.tr(P::MemoryFree);
        let free_pct = self.load.available_percent();
        let pct = |v: Option<u8>| v.map_or_else(|| "—".into(), |n| format!("{n}%"));
        let cpu = format!("CPU {}", pct(self.load.cpu_percent));
        let mem = match (free_pct, self.load.available_amount()) {
            (Some(n), Some(amount)) => format!("{free_label} {n}%  {amount}"),
            _ => format!("{free_label} —"),
        };
        let about = format!("This PC · {cpu} · {mem}. Click to switch to {}.", MeterDisplay::OPTIONS[next].2);
        let meter = |key: &str, value, full: String, width: f64| {
            let label = if mode == MeterDisplay::Gauges { key.to_string() } else { full };
            let text =
                s.text_at(12.).text(label).horizontal_alignment(HorizontalAlignment::Center).text_trimming(TextTrimming::CharacterEllipsis);
            // Centre the dial in its own fixed slot. Neither reading can move either needle's pivot when a digit appears or disappears.
            let panel = StackPanel::new().width(width * s.appearance.ui_size / 14.);
            if mode == MeterDisplay::Text { panel.children((text,)) } else { panel.children((dial(value, &s.palette), text)) }
        };
        let meters = Button::new()
            .style(ButtonStyle::Subtle)
            .width(meter_width(s))
            .vertical_alignment(VerticalAlignment::Center)
            .horizontal_alignment(HorizontalAlignment::Left)
            .automation_id("tmr-resource-meters")
            .automation_name(&about)
            .on_click(context.callback(move |()| Message::Meters(Some(next))))
            .content(
                StackPanel::new()
                    .orientation(Orientation::Horizontal)
                    .spacing(s.appearance.item_spacing)
                    .children((meter("CPU", self.load.cpu_percent, cpu, 58.0), meter(free_label, free_pct, mem, 144.0))),
            )
            .tooltip(about);
        let (rec, feeds) = self.integration_indicators(context, hardware, now);
        meter_controls(s, row, self.width, meters, self.notification_switch(context, true), rec, feeds)
    }
}

fn meter_controls(s: Style<'_>, row: i32, width: f64, meters: View, notify: View, rec: View, feeds: View) -> View {
    let gap = s.appearance.item_spacing / 3.;
    let switches = StackPanel::new()
        .vertical_alignment(VerticalAlignment::Center)
        .spacing(gap)
        .children((StackPanel::new().orientation(Orientation::Horizontal).spacing(gap).children((notify, rec)), feeds));
    let available = width - 2. * s.appearance.outer_margin - 2. * s.appearance.group_spacing - 1.;
    StackPanel::new()
        .grid_row(row)
        .orientation(if available < controls_width(s) { Orientation::Vertical } else { Orientation::Horizontal })
        .spacing(s.appearance.item_spacing)
        .horizontal_alignment(HorizontalAlignment::Left)
        .children((meters, switches))
        .into()
}

/// A fixed-size dial. Its eight arc segments stay put; a refresh only moves the needle.
fn dial(value: Option<u8>, p: &Palette) -> View {
    let point = |fraction: f64, radius| {
        let a = (1.0 - fraction) * std::f64::consts::PI;
        (15.0 + radius * a.cos(), 15.0 - radius * a.sin())
    };
    let line = |(x1, y1), (x2, y2), color| Line::new().x1(x1).y1(y1).x2(x2).y2(y2).stroke(brush(color)).stroke_thickness(2.0).into();
    let mut parts: Vec<View> =
        (0..8).map(|i| line(point(f64::from(i) / 8., 13.), point(f64::from(i + 1) / 8., 13.), p.text_secondary)).collect();
    if let Some(value) = value {
        parts.push(line((15., 15.), point(f64::from(value) / 100., 12.), p.accent));
    }
    Canvas::new().width(30.0).height(17.0).horizontal_alignment(HorizontalAlignment::Center).children(parts).into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn changing_rec_only_changes_the_fill_of_the_eight_dip_circle() {
        let color = Palette::LIGHT.accent;
        let appearance = crate::settings::Appearance::default();
        let s = Style::new(&appearance, false);
        let circle = Ellipse::new()
            .width(8.)
            .height(8.)
            .horizontal_alignment(HorizontalAlignment::Center)
            .vertical_alignment(VerticalAlignment::Center)
            .stroke(brush(color))
            .stroke_thickness(1.);
        assert_eq!(dot_icon(s, Dot::Hollow, color), View::from(circle.clone()));
        assert_eq!(dot_icon(s, Dot::Solid, color), View::from(circle.fill(brush(color))));
    }
}
