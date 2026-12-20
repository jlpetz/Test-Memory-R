use windows_reactor::*;

use super::{Action, Style};
use crate::recording::{Recording, SensorUnit};

const PER_PAGE: usize = 24;

#[derive(Debug, Clone, Copy)]
pub(crate) enum SensorAction {
    Open,
    Browse(SensorUnit),
    Toggle(usize),
    ToggleGroup,
    Defaults,
    Page(bool),
}

pub(super) struct Channels {
    pub selected: Vec<bool>,
    pub slots: Vec<usize>,
    pub ranges: [Option<(f64, f64)>; 3],
    open: bool,
    browsing: SensorUnit,
    page: usize,
}

impl Channels {
    pub fn new(r: &Recording) -> Self {
        let mut slots = [0; 3];
        let mut channels = Self {
            selected: r.series.iter().map(|s| s.preferred).collect(),
            slots: r
                .series
                .iter()
                .map(|s| {
                    let n = &mut slots[s.unit as usize];
                    let index = *n;
                    *n += usize::from(s.bounds.is_some());
                    index
                })
                .collect(),
            ranges: [None; 3],
            open: false,
            browsing: r.series.first().map_or(SensorUnit::Temperature, |s| s.unit),
            page: 0,
        };
        channels.update_ranges(r);
        channels
    }

    fn update_ranges(&mut self, r: &Recording) {
        self.ranges = [None; 3];
        for (s, &show) in r.series.iter().zip(&self.selected) {
            if show && let Some((low, high)) = s.bounds {
                let limits = &mut self.ranges[s.unit as usize];
                *limits = Some(limits.map_or((low, high), |(a, b)| (low.min(a), high.max(b))));
            }
        }
        for unit in SensorUnit::ALL {
            if let Some((low, high)) = self.ranges[unit as usize] {
                // Use the whole recording so panning does not move a flat rail or change the apparent size of a spike.
                let step = match unit {
                    SensorUnit::Temperature => 5.,
                    SensorUnit::Voltage => 0.05,
                    SensorUnit::Fan => 100.,
                };
                let bottom = (low / step).floor() * step;
                let top = ((high / step).ceil() * step).max(bottom + step);
                if bottom.is_finite() && top.is_finite() && (top - bottom).is_finite() && bottom < top {
                    self.ranges[unit as usize] = Some((bottom, top));
                }
            }
        }
    }

    pub fn apply(&mut self, action: SensorAction, r: &Recording) -> bool {
        match action {
            SensorAction::Open => {
                self.open = !self.open;
                return false;
            }
            SensorAction::Browse(unit) => {
                self.browsing = unit;
                self.page = 0;
                return false;
            }
            SensorAction::Page(forward) => {
                let count = r.series.iter().filter(|s| s.unit == self.browsing).count();
                self.page = if forward { (self.page + 1).min(count.saturating_sub(1) / PER_PAGE) } else { self.page.saturating_sub(1) };
                return false;
            }
            SensorAction::Defaults => {
                for (s, shown) in r.series.iter().zip(&mut self.selected) {
                    *shown = s.preferred;
                }
            }
            SensorAction::Toggle(i) => {
                if let Some(s) = r.series.get(i)
                    && s.bounds.is_some()
                {
                    self.selected[i] = !self.selected[i];
                }
            }
            SensorAction::ToggleGroup => {
                let show = r.series.iter().enumerate().any(|(i, s)| s.unit == self.browsing && s.bounds.is_some() && !self.selected[i]);
                for (s, selected) in r.series.iter().zip(&mut self.selected) {
                    if s.unit == self.browsing && s.bounds.is_some() {
                        *selected = show;
                    }
                }
            }
        }
        self.update_ranges(r);
        true
    }
}

pub(super) fn amount(unit: SensorUnit, value: f64) -> String {
    match unit {
        SensorUnit::Temperature => format!("{value:.1}"),
        SensorUnit::Voltage => format!("{value:.3}"),
        SensorUnit::Fan => format!("{value:.0}"),
    }
}

pub(super) fn controls(p: Style<'_>, r: &Recording, c: &Channels, callback: &Callback<Action>) -> View {
    let spacing = p.appearance.item_spacing;
    let button = |label: &str, action: SensorAction, on: bool, enabled: bool| {
        let callback = callback.clone();
        p.button_when(Button::new(), label, if on { ButtonStyle::Accent } else { ButtonStyle::Default }, enabled)
            .padding(Thickness::xy(7., 2.))
            .on_click(move || callback.call(Action::Sensors(action)))
    };
    let count = c.selected.iter().filter(|x| **x).count();
    let mut header: Vec<View> = vec![
        button(&format!("{} Sensors ({count})", if c.open { "▾" } else { "▸" }), SensorAction::Open, false, !r.series.is_empty())
            .automation_id("tmr-recording-sensors")
            .into(),
    ];
    let mut rows: Vec<View> = Vec::new();
    if c.open {
        for unit in SensorUnit::ALL {
            if r.series.iter().any(|s| s.unit == unit) {
                header.push(button(unit.title(), SensorAction::Browse(unit), unit == c.browsing, true).into());
            }
        }
        header
            .push(button("Defaults", SensorAction::Defaults, false, true).tooltip("Show the recorded CPU and DIMM representatives").into());
        let entries: Vec<_> = r.series.iter().enumerate().filter(|(_, s)| s.unit == c.browsing).collect();
        let enabled = entries.iter().filter(|(_, s)| s.bounds.is_some()).count();
        let shown = entries.iter().filter(|(i, _)| c.selected[*i]).count();
        let mut paging: Vec<View> =
            vec![button(if shown < enabled { "Show all" } else { "Hide all" }, SensorAction::ToggleGroup, false, enabled > 0).into()];
        if entries.len() > PER_PAGE {
            paging.push(button("Previous", SensorAction::Page(false), false, c.page > 0).into());
            paging.push(
                p.text()
                    .text(format!("{} / {}", c.page + 1, entries.len().div_ceil(PER_PAGE)))
                    .vertical_alignment(VerticalAlignment::Center)
                    .into(),
            );
            paging.push(button("Next", SensorAction::Page(true), false, (c.page + 1) * PER_PAGE < entries.len()).into());
        }
        rows.push(StackPanel::new().orientation(Orientation::Horizontal).spacing(spacing).children(paging).into());
        let choices: Vec<View> = entries
            .into_iter()
            .skip(c.page * PER_PAGE)
            .take(PER_PAGE)
            .map(|(i, s)| {
                let label = if s.bounds.is_some() { s.label.clone() } else { format!("{} · no readings", s.label) };
                let name = format!("{} · {} · {}", s.source, s.label, s.id);
                button(&label, SensorAction::Toggle(i), c.selected[i], s.bounds.is_some())
                    .automation_name(&name)
                    .margin(Thickness::new(0., 0., spacing, spacing))
                    .tooltip(&name)
                    .into()
            })
            .collect();
        rows.push(
            VariableSizedWrapGrid::new()
                .orientation(Orientation::Horizontal)
                .item_width(188. * p.appearance.ui_size / 14.)
                .children(choices)
                .into(),
        );
    }
    rows.insert(0, StackPanel::new().orientation(Orientation::Horizontal).spacing(spacing).children(header).into());
    StackPanel::new().spacing(spacing).children(rows).into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::recording::SensorSeries;

    #[test]
    fn recording_sensor_panels_toggle_independent_scales_and_restore_default_selection() {
        let series = |unit, bounds, preferred| SensorSeries { unit, bounds, preferred, ..Default::default() };
        let mut r = Recording::default();
        r.series = vec![
            series(SensorUnit::Temperature, Some((36., 42.)), true),
            series(SensorUnit::Voltage, Some((1.013, 1.354)), false),
            series(SensorUnit::Voltage, None, false),
            series(SensorUnit::Fan, Some((1200., 2250.)), false),
        ];
        let mut c = Channels::new(&r);
        assert_eq!(c.ranges, [Some((35., 45.)), None, None]);
        c.apply(SensorAction::Browse(SensorUnit::Voltage), &r);
        c.apply(SensorAction::ToggleGroup, &r);
        assert_eq!(c.selected, [true, true, false, false]);
        let (lo, hi) = c.ranges[1].unwrap();
        assert!(lo <= 1.013 && hi >= 1.354);
        c.apply(SensorAction::Toggle(3), &r);
        assert_eq!(c.ranges[2], Some((1200., 2300.)));
        c.apply(SensorAction::Toggle(1), &r);
        assert_eq!(c.ranges[1], None);
        c.apply(SensorAction::Defaults, &r);
        assert_eq!(c.ranges, [Some((35., 45.)), None, None]);
    }
}
