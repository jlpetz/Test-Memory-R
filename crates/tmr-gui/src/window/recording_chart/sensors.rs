use windows_reactor::*;

use super::{Action, Style, labels};
use crate::recording::{Recording, SensorUnit};

const PER_PAGE: usize = 24;

#[derive(Debug, Clone, Copy)]
pub(crate) enum SensorAction {
    Open,
    Browse(SensorUnit),
    Toggle(usize),
    ToggleFeed(usize),
    ToggleGroup,
    Defaults,
    Page(bool),
}

struct Feed {
    name: String,
    enabled: bool,
    has_readings: bool,
    visible_channels: usize,
}

pub(super) struct Channels {
    selected: Vec<bool>,
    feeds: Vec<Feed>,
    feed_for_channel: Vec<usize>,
    pub slots: Vec<usize>,
    pub ranges: [Option<(f64, f64)>; 3],
    open: bool,
    browsing: SensorUnit,
    page: usize,
}

impl Channels {
    pub fn new(r: &Recording) -> Self {
        let mut slots = [0; 3];
        let mut feeds: Vec<Feed> = Vec::new();
        let mut feed_for_channel = Vec::with_capacity(r.series.len());
        for series in &r.series {
            let name = labels::provider(&series.source);
            let feed = feeds.iter().position(|f| f.name == name).unwrap_or_else(|| {
                feeds.push(Feed { name: name.into(), enabled: true, has_readings: false, visible_channels: 0 });
                feeds.len() - 1
            });
            feeds[feed].has_readings |= series.bounds.is_some();
            feed_for_channel.push(feed);
        }
        let mut channels = Self {
            selected: r.series.iter().map(|s| s.preferred && s.bounds.is_some()).collect(),
            feeds,
            feed_for_channel,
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

    fn feed_enabled(&self, index: usize) -> bool {
        self.feeds[self.feed_for_channel[index]].enabled
    }

    pub(super) fn visible(&self, index: usize) -> bool {
        self.selected[index] && self.feed_enabled(index)
    }

    pub(super) fn mixed_visible(&self) -> bool {
        self.feeds.iter().filter(|f| f.visible_channels > 0).nth(1).is_some()
    }

    pub(super) fn has_multiple_feeds(&self) -> bool {
        self.feeds.len() > 1
    }

    fn update_ranges(&mut self, r: &Recording) {
        self.ranges = [None; 3];
        for feed in &mut self.feeds {
            feed.visible_channels = 0;
        }
        for (index, s) in r.series.iter().enumerate() {
            if self.visible(index)
                && let Some((low, high)) = s.bounds
            {
                self.feeds[self.feed_for_channel[index]].visible_channels += 1;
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
                for feed in &mut self.feeds {
                    feed.enabled = true;
                }
                for (s, shown) in r.series.iter().zip(&mut self.selected) {
                    *shown = s.preferred && s.bounds.is_some();
                }
            }
            SensorAction::ToggleFeed(i) => {
                let Some(feed) = self.feeds.get_mut(i).filter(|f| f.has_readings) else { return false };
                feed.enabled = !feed.enabled;
            }
            SensorAction::Toggle(i) => {
                if r.series.get(i).is_some_and(|s| s.bounds.is_some()) && self.feed_enabled(i) {
                    self.selected[i] = !self.selected[i];
                }
            }
            SensorAction::ToggleGroup => {
                let eligible = r
                    .series
                    .iter()
                    .enumerate()
                    .filter(|(i, s)| s.unit == self.browsing && s.bounds.is_some() && self.feeds[self.feed_for_channel[*i]].enabled);
                let show = eligible.clone().any(|(i, _)| !self.selected[i]);
                for (i, _) in eligible {
                    self.selected[i] = show;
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
    let count: usize = c.feeds.iter().map(|f| f.visible_channels).sum();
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
        if c.has_multiple_feeds() {
            let toggles: Vec<View> = c
                .feeds
                .iter()
                .enumerate()
                .map(|(i, f)| {
                    let change = callback.clone();
                    CheckBox::new()
                        .content(p.text().text(&f.name).text_trimming(TextTrimming::CharacterEllipsis))
                        .is_checked(f.enabled && f.has_readings)
                        .is_enabled(f.has_readings)
                        .automation_id(format!("tmr-recording-feed-{}", f.name))
                        .automation_name(format!("Show {} channels", f.name))
                        .on_click(move || change.call(Action::Sensors(SensorAction::ToggleFeed(i))))
                        .tooltip(format!("Show or hide {}. Your channel selections are kept.", f.name))
                })
                .collect();
            rows.push(
                Grid::new()
                    .columns([GridLength::Auto, GridLength::STAR])
                    .column_spacing(spacing)
                    .children((
                        p.text().text("Feeds").vertical_alignment(VerticalAlignment::Center),
                        VariableSizedWrapGrid::new()
                            .grid_column(1)
                            .orientation(Orientation::Horizontal)
                            .item_width(105. * p.appearance.ui_size / 14.)
                            .children(toggles),
                    ))
                    .into(),
            );
        }
        let entries: Vec<_> = r.series.iter().enumerate().filter(|(_, s)| s.unit == c.browsing).collect();
        let enabled = entries.iter().filter(|(i, s)| s.bounds.is_some() && c.feed_enabled(*i)).count();
        let shown = entries.iter().filter(|(i, _)| c.visible(*i)).count();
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
                let mut label = labels::sensor(s, c.has_multiple_feeds());
                if s.bounds.is_none() {
                    label.push_str(" · no readings");
                }
                let name = format!("{} · {} · {}", s.source, s.label, s.id);
                button(&label, SensorAction::Toggle(i), c.selected[i], s.bounds.is_some() && c.feed_enabled(i))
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
    fn recording_feed_switch_preserves_channels_and_limits_ranges_to_visible_feeds() {
        let series = |source: &str, unit, bounds, preferred| SensorSeries {
            source: source.into(),
            label: "Sensor".into(),
            unit,
            bounds,
            preferred,
            ..Default::default()
        };
        let mut r = Recording::default();
        r.series = vec![
            series("LibreHardwareMonitor", SensorUnit::Temperature, Some((32., 39.)), true),
            series("LHM", SensorUnit::Voltage, Some((1.25, 1.31)), false),
            series("ZenTimings", SensorUnit::Temperature, Some((41., 49.)), true),
            series("ZenTimings", SensorUnit::Temperature, Some((37., 48.)), false),
            series("Other provider", SensorUnit::Fan, None, false),
        ];
        let mut c = Channels::new(&r);
        assert_eq!(c.feeds.len(), 3);
        assert!(c.has_multiple_feeds() && c.mixed_visible());
        c.apply(SensorAction::Toggle(1), &r);
        c.apply(SensorAction::ToggleFeed(0), &r);
        assert!(!c.mixed_visible());
        assert_eq!(c.ranges, [Some((40., 50.)), None, None]);
        c.apply(SensorAction::ToggleGroup, &r);
        assert!(c.visible(3));
        c.apply(SensorAction::ToggleFeed(1), &r);
        assert_eq!(c.ranges, [None; 3]);
        c.apply(SensorAction::ToggleFeed(0), &r);
        assert!(c.visible(0) && c.visible(1));
        assert!(!c.visible(2) && !c.visible(3));
        assert_eq!(c.ranges[0], Some((30., 40.)));
        c.apply(SensorAction::ToggleFeed(1), &r);
        assert!(c.visible(3) && c.mixed_visible());
        c.apply(SensorAction::ToggleFeed(1), &r);
        c.apply(SensorAction::Defaults, &r);
        assert!(c.mixed_visible());
        assert!(c.visible(0) && c.visible(2));
        assert!(!c.visible(1) && !c.visible(3));
    }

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
