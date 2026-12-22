use windows_reactor::*;

use super::{Action, Style, labels};
use crate::recording::{Recording, SensorUnit};

const PER_PAGE: usize = 12;

#[derive(Debug, Clone, Copy)]
pub(crate) enum SensorAction {
    Open,
    SelectGroup(SensorUnit),
    Toggle(usize),
    ToggleFeed(usize),
    ToggleAllChannels,
    Defaults,
    Page(bool),
}

struct Feed {
    name: String,
    enabled: bool,
    has_readings: bool,
    visible_channels: usize,
}

#[derive(Default)]
struct Group {
    visible: bool,
    selection_initialized: bool,
    channels: Vec<usize>,
}

struct Channel {
    selected: bool,
    feed: usize,
    unit: SensorUnit,
}

pub(super) struct Channels {
    channels: Vec<Channel>,
    feeds: Vec<Feed>,
    groups: Vec<Group>,
    pub slots: Vec<usize>,
    pub ranges: Vec<Option<(f64, f64)>>,
    pub ticks: Vec<[String; 5]>,
    pub tick_width: usize,
    open: bool,
    browsing: SensorUnit,
    page: usize,
}

impl Channels {
    pub fn new(r: &Recording) -> Self {
        let unit_count = r.units().count();
        let mut slots = vec![0; unit_count];
        let mut feeds: Vec<Feed> = Vec::new();
        let mut channels = Vec::with_capacity(r.series.len());
        let mut groups: Vec<Group> = r.units().map(|_| Group::default()).collect();
        for (i, series) in r.series.iter().enumerate() {
            let name = labels::provider(&series.source);
            let feed = feeds.iter().position(|f| f.name == name).unwrap_or_else(|| {
                feeds.push(Feed { name: name.into(), enabled: true, has_readings: false, visible_channels: 0 });
                feeds.len() - 1
            });
            feeds[feed].has_readings |= series.bounds.is_some();
            channels.push(Channel { selected: false, feed, unit: series.unit });
            groups[series.unit.index()].channels.push(i);
        }
        for group in &mut groups {
            group.channels.sort_by_cached_key(|&i| sort_key(&labels::sensor(&r.series[i], feeds.len() > 1)));
        }
        let mut channels = Self {
            channels,
            feeds,
            groups,
            slots: r
                .series
                .iter()
                .map(|s| {
                    let n = &mut slots[s.unit.index()];
                    let index = *n;
                    *n += usize::from(s.bounds.is_some());
                    index
                })
                .collect(),
            ranges: vec![None; unit_count],
            ticks: vec![Default::default(); unit_count],
            tick_width: 0,
            open: false,
            browsing: SensorUnit::Temperature,
            page: 0,
        };
        channels.apply(SensorAction::Defaults, r);
        channels
    }

    fn feed_enabled(&self, index: usize) -> bool {
        self.feeds[self.channels[index].feed].enabled
    }

    pub(super) fn group_visible(&self, unit: SensorUnit) -> bool {
        self.groups[unit.index()].visible
    }

    pub(super) fn visible(&self, index: usize) -> bool {
        let c = &self.channels[index];
        c.selected && self.feeds[c.feed].enabled && self.group_visible(c.unit)
    }

    pub(super) fn visible_in(&self, index: usize, focus: Option<SensorUnit>) -> bool {
        focus.is_none_or(|unit| self.channels[index].unit == unit) && self.visible(index)
    }

    pub(super) fn mixed_visible(&self, focus: Option<SensorUnit>) -> bool {
        let Some(unit) = focus else { return self.feeds.iter().filter(|f| f.visible_channels > 0).nth(1).is_some() };
        let mut feeds = self.groups[unit.index()].channels.iter().filter(|&&i| self.visible(i)).map(|&i| self.channels[i].feed);
        feeds.next().is_some_and(|first| feeds.any(|feed| feed != first))
    }

    pub(super) fn has_multiple_feeds(&self) -> bool {
        self.feeds.len() > 1
    }

    fn update_ranges(&mut self, r: &Recording) {
        self.ranges.fill(None);
        self.tick_width = 0;
        for feed in &mut self.feeds {
            feed.visible_channels = 0;
        }
        for (index, s) in r.series.iter().enumerate() {
            if self.visible(index)
                && let Some((low, high)) = s.bounds
            {
                self.feeds[self.channels[index].feed].visible_channels += 1;
                let limits = &mut self.ranges[s.unit.index()];
                *limits = Some(limits.map_or((low, high), |(a, b)| (low.min(a), high.max(b))));
            }
        }
        for unit in r.units() {
            if let Some((low, high)) = self.ranges[unit.index()] {
                // Use the whole recording so panning does not move a flat rail or change the apparent size of a spike.
                let step = match unit {
                    SensorUnit::Temperature => 5.,
                    SensorUnit::Voltage => 0.05,
                    SensorUnit::Fan => 100.,
                    SensorUnit::Other(_) => {
                        let span = if low < high {
                            high - low
                        } else if low == 0. {
                            1.
                        } else {
                            low.abs() * 0.1
                        };
                        10_f64.powf((span / 4.).log10().floor()).max(f64::MIN_POSITIVE)
                    }
                };
                let bottom = (low / step).floor() * step;
                let top = ((high / step).ceil() * step).max(bottom + step);
                let limits = if bottom.is_finite() && top.is_finite() && (top - bottom).is_finite() && bottom < top {
                    (bottom, top)
                } else {
                    (low, high)
                };
                self.ranges[unit.index()] = Some(limits);
                let labels = axis_labels(unit, limits);
                self.tick_width = self.tick_width.max(labels.iter().map(String::len).max().unwrap_or(0));
                self.ticks[unit.index()] = labels;
            }
        }
    }

    pub fn apply(&mut self, action: SensorAction, r: &Recording) -> bool {
        match action {
            SensorAction::Open => {
                self.open = !self.open;
                return false;
            }
            SensorAction::SelectGroup(unit) => {
                let group = &mut self.groups[unit.index()];
                if group.visible && self.browsing != unit {
                    self.browsing = unit;
                    self.page = 0;
                    return false;
                }
                if !group.selection_initialized {
                    for &index in &group.channels {
                        self.channels[index].selected = r.series[index].bounds.is_some();
                    }
                    group.selection_initialized = true;
                }
                group.visible = !group.visible;
                if self.browsing != unit {
                    self.page = 0;
                }
                self.browsing = unit;
            }
            SensorAction::Page(forward) => {
                let count = self.groups[self.browsing.index()].channels.len();
                self.page = if forward { (self.page + 1).min(count.saturating_sub(1) / PER_PAGE) } else { self.page.saturating_sub(1) };
                return false;
            }
            SensorAction::Defaults => {
                for feed in &mut self.feeds {
                    feed.enabled = true;
                }
                for group in &mut self.groups {
                    group.visible = false;
                    for &index in &group.channels {
                        self.channels[index].selected = r.series[index].preferred && r.series[index].bounds.is_some();
                        group.visible |= self.channels[index].selected;
                    }
                    group.selection_initialized = group.visible;
                }
                self.browsing = r.series.first().map_or(SensorUnit::Temperature, |s| s.unit);
                self.page = 0;
            }
            SensorAction::ToggleFeed(i) => {
                let Some(feed) = self.feeds.get_mut(i).filter(|f| f.has_readings) else { return false };
                feed.enabled = !feed.enabled;
            }
            SensorAction::Toggle(i) => {
                if r.series.get(i).is_some_and(|s| s.bounds.is_some()) && self.feed_enabled(i) {
                    self.channels[i].selected = !self.channels[i].selected;
                    self.groups[r.series[i].unit.index()].selection_initialized = true;
                }
            }
            SensorAction::ToggleAllChannels => {
                let group = &mut self.groups[self.browsing.index()];
                let eligible = |c: &Channel, i: usize| r.series[i].bounds.is_some() && self.feeds[c.feed].enabled;
                let show = group.channels.iter().any(|&i| eligible(&self.channels[i], i) && !self.channels[i].selected);
                for &i in &group.channels {
                    let c = &mut self.channels[i];
                    if eligible(c, i) {
                        c.selected = show;
                    }
                }
                group.selection_initialized = true;
            }
        }
        self.update_ranges(r);
        true
    }
}

pub(super) fn measurement(unit: SensorUnit, value: f64, r: &Recording) -> String {
    let mut text = amount(unit, value);
    let symbol = unit.symbol(r);
    if !symbol.is_empty() {
        text.push(' ');
        text.push_str(symbol);
    }
    text
}

pub(super) fn amount(unit: SensorUnit, value: f64) -> String {
    match unit {
        SensorUnit::Temperature => format!("{value:.1}"),
        SensorUnit::Voltage => format!("{value:.3}"),
        SensorUnit::Fan => format!("{value:.0}"),
        SensorUnit::Other(_) if value != 0. && (value.abs() < 1e-6 || value.abs() >= 1e18) => format!("{value:e}"),
        SensorUnit::Other(_) => value.to_string(),
    }
}

fn axis_labels(unit: SensorUnit, (lo, hi): (f64, f64)) -> [String; 5] {
    let values = std::array::from_fn(|tick| {
        let fraction = tick as f64 / 4.;
        lo * (1. - fraction) + hi * fraction
    });
    if !matches!(unit, SensorUnit::Other(_)) {
        return values.map(|v| amount(unit, v));
    }
    // Use one engineering scale on the entire axis. The tick spacing determines precision for a narrow range around a large value.
    let magnitude = lo.abs().max(hi.abs());
    let exponent = if magnitude == 0. || (0.001..1e6).contains(&magnitude) {
        0
    } else {
        (magnitude.log10() / 3.).floor().clamp(-102., 102.) as i32 * 3
    };
    let divisor = 10_f64.powi(exponent);
    let suffix = match exponent {
        -12 => "p".into(),
        -9 => "n".into(),
        -6 => "µ".into(),
        -3 => "m".into(),
        0 => String::new(),
        6 => "M".into(),
        9 => "G".into(),
        12 => "T".into(),
        15 => "P".into(),
        e => format!("e{e}"),
    };
    let step = (hi / divisor) * 0.25 - (lo / divisor) * 0.25;
    let precision = (1. - step.log10().floor()).clamp(0., 16.) as usize;
    values.map(|v| {
        let text = format!("{:.precision$}", v / divisor);
        let digits = if precision > 0 { text.trim_end_matches('0').trim_end_matches('.') } else { &text };
        format!("{digits}{suffix}")
    })
}

// A numeric run sorts by digit count then value, so "DIMM #2" precedes "DIMM #10" even for very long IDs.
fn sort_key(label: &str) -> Vec<(usize, Vec<u8>)> {
    label
        .to_lowercase()
        .as_bytes()
        .chunk_by(|a, b| a.is_ascii_digit() == b.is_ascii_digit())
        .map(|run| {
            if run[0].is_ascii_digit() {
                let significant = &run[run.iter().position(|&c| c != b'0').unwrap_or(run.len() - 1)..];
                (significant.len(), significant.to_vec())
            } else {
                (0, run.to_vec())
            }
        })
        .collect()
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
        for unit in r.units() {
            let group = &c.groups[unit.index()];
            if group.channels.is_empty() {
                continue;
            }
            let name = unit.title(r);
            let editing = group.visible && unit == c.browsing;
            let help = match (group.visible, editing) {
                (false, _) => "Hidden. Show this chart and edit its channels.",
                (true, true) => "Shown. Editing this group. Hide the chart and keep its channel choices.",
                (true, false) => "Shown. Edit this chart's channels.",
            };
            let mut group_button = button(name, SensorAction::SelectGroup(unit), editing, true);
            if group.visible && !editing {
                // Tint only the background. The label and native keyboard focus stay fully opaque, including in Windows contrast themes.
                let tint = Border::new().background(ThemeBrush::Accent).corner_radius(3.).opacity(0.30).is_hit_test_visible(false);
                let caption = p
                    .label()
                    .text(name)
                    .font_weight(FontWeight::SEMI_BOLD)
                    .text_wrapping(TextWrapping::Wrap)
                    .horizontal_alignment(HorizontalAlignment::Center)
                    .margin(Thickness::xy(7., 2.));
                group_button = group_button
                    .padding(0.)
                    .horizontal_content_alignment(HorizontalAlignment::Stretch)
                    .content(Grid::new().children((tint, caption)));
            }
            header.push(
                group_button
                    .automation_id(format!("tmr-recording-group-{}", unit.key()))
                    .automation_name(name)
                    .automation_help_text(help)
                    .tooltip(help),
            );
        }
        header.push(button("Defaults", SensorAction::Defaults, false, true).tooltip("Show the recorded CPU and DIMM representatives"));
        if c.has_multiple_feeds() {
            let toggles: Vec<View> = c
                .feeds
                .iter()
                .enumerate()
                .map(|(i, f)| {
                    let change = callback.clone();
                    CheckBox::new()
                        .horizontal_alignment(HorizontalAlignment::Left)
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
        let entries = &c.groups[c.browsing.index()].channels;
        let eligible = entries.iter().copied().filter(|&i| r.series[i].bounds.is_some() && c.feed_enabled(i));
        let any = eligible.clone().next().is_some();
        let select = eligible.clone().any(|i| !c.channels[i].selected);
        let mut paging: Vec<View> = vec![
            button(if select { "Select all" } else { "Clear all" }, SensorAction::ToggleAllChannels, false, any)
                .automation_id("tmr-recording-select-all-channels")
                .into(),
        ];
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
        let choices = entries.iter().copied().skip(c.page * PER_PAGE).take(PER_PAGE).map(|i| {
            let s = &r.series[i];
            let mut label = labels::sensor(s, c.has_multiple_feeds());
            if s.bounds.is_none() {
                label.push_str(" · no readings");
            }
            let name = format!("{} · {} · {}", s.source, s.label, s.id);
            let change = callback.clone();
            keyed(
                i,
                CheckBox::new()
                    .content(p.text().text(label).text_wrapping(TextWrapping::Wrap).text_trimming(TextTrimming::None))
                    .horizontal_alignment(HorizontalAlignment::Stretch)
                    .min_height(24. * p.appearance.ui_size / 14.)
                    .is_checked(c.channels[i].selected)
                    .is_enabled(s.bounds.is_some() && c.feed_enabled(i))
                    .automation_id(format!("tmr-recording-sensor-{i}"))
                    .automation_name(&name)
                    .margin(Thickness::new(0., 0., spacing, 0.))
                    .on_click(move || change.call(Action::Sensors(SensorAction::Toggle(i))))
                    .tooltip(&name),
            )
        });
        rows.push(
            ScrollViewer::new()
                .automation_id("tmr-recording-channel-list")
                .automation_name("Sensor channels")
                .max_height(192. * p.appearance.ui_size / 14.)
                .horizontal_scroll_bar_visibility(ScrollBarVisibility::Disabled)
                .vertical_scroll_bar_visibility(ScrollBarVisibility::Auto)
                .content(StackPanel::new().orientation(Orientation::Vertical).keyed_children(choices))
                .into(),
        );
    }
    let header =
        VariableSizedWrapGrid::new().orientation(Orientation::Horizontal).item_width(145. * p.appearance.ui_size / 14.).children(header);
    rows.insert(
        0,
        ScrollViewer::new()
            .max_height(110. * p.appearance.ui_size / 14.)
            .horizontal_scroll_bar_visibility(ScrollBarVisibility::Disabled)
            .vertical_scroll_bar_visibility(ScrollBarVisibility::Auto)
            .content(header)
            .into(),
    );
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
        assert!(c.has_multiple_feeds() && c.mixed_visible(None));
        c.apply(SensorAction::SelectGroup(SensorUnit::Voltage), &r);
        c.apply(SensorAction::SelectGroup(SensorUnit::Temperature), &r);
        c.apply(SensorAction::ToggleFeed(0), &r);
        assert!(!c.mixed_visible(None));
        assert_eq!(c.ranges, [Some((40., 50.)), None, None]);
        c.apply(SensorAction::ToggleAllChannels, &r);
        assert!(c.visible(3));
        c.apply(SensorAction::ToggleFeed(1), &r);
        assert_eq!(c.ranges, [None; 3]);
        c.apply(SensorAction::ToggleFeed(0), &r);
        assert!(c.visible(0) && c.visible(1));
        assert!(!c.visible(2) && !c.visible(3));
        assert_eq!(c.ranges[0], Some((30., 40.)));
        c.apply(SensorAction::ToggleFeed(1), &r);
        assert!(c.visible(3) && c.mixed_visible(None));
        c.apply(SensorAction::ToggleFeed(1), &r);
        c.apply(SensorAction::Defaults, &r);
        assert!(c.mixed_visible(None));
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
        c.apply(SensorAction::SelectGroup(SensorUnit::Voltage), &r);
        assert!(c.visible(0) && c.visible(1) && !c.visible(2) && !c.visible(3));
        let (lo, hi) = c.ranges[1].unwrap();
        assert!(lo <= 1.013 && hi >= 1.354);
        c.apply(SensorAction::SelectGroup(SensorUnit::Fan), &r);
        assert_eq!(c.ranges[2], Some((1200., 2300.)));
        c.apply(SensorAction::Toggle(1), &r);
        assert_eq!(c.ranges[1], None);
        c.apply(SensorAction::Defaults, &r);
        assert_eq!(c.ranges, [Some((35., 45.)), None, None]);
    }

    #[test]
    fn selecting_groups_preserves_the_checked_subset_even_when_it_is_empty() {
        let mut r = Recording::default();
        for (unit, label) in [
            (SensorUnit::Temperature, "DIMM #10"),
            (SensorUnit::Temperature, "dimm #2"),
            (SensorUnit::Voltage, "VDD"),
            (SensorUnit::Voltage, "VDDQ"),
        ] {
            r.series.push(SensorSeries {
                unit,
                label: label.into(),
                bounds: Some((1., 2.)),
                preferred: unit == SensorUnit::Temperature,
                ..Default::default()
            });
        }
        let mut c = Channels::new(&r);
        assert_eq!(c.groups[SensorUnit::Temperature.index()].channels, [1, 0]);
        c.apply(SensorAction::SelectGroup(SensorUnit::Voltage), &r);
        assert!(c.visible(2) && c.visible(3));
        c.apply(SensorAction::Toggle(2), &r);
        c.apply(SensorAction::SelectGroup(SensorUnit::Temperature), &r);
        assert!(c.visible(0) && c.visible(3)); // browsing another shown group preserves both plots
        c.apply(SensorAction::SelectGroup(SensorUnit::Voltage), &r);
        c.apply(SensorAction::SelectGroup(SensorUnit::Voltage), &r);
        assert!(!c.group_visible(SensorUnit::Voltage) && c.channels[3].selected);
        c.apply(SensorAction::SelectGroup(SensorUnit::Voltage), &r);
        assert!(!c.visible(2) && c.visible(3));
        c.apply(SensorAction::Toggle(3), &r);
        c.apply(SensorAction::SelectGroup(SensorUnit::Voltage), &r);
        c.apply(SensorAction::SelectGroup(SensorUnit::Voltage), &r);
        assert!(c.group_visible(SensorUnit::Voltage) && !c.visible(2) && !c.visible(3));
        c.apply(SensorAction::Defaults, &r);
        assert!(c.visible(0) && c.visible(1) && !c.group_visible(SensorUnit::Voltage));
    }

    #[test]
    fn arbitrary_scales_keep_close_large_readings_distinguishable_in_the_axis_and_tooltip() {
        let unit = SensorUnit::Other(0);
        let mut r = Recording::default();
        r.other_units.push("B".into());
        assert_eq!(axis_labels(unit, (16_000_000_000., 16_010_000_000.)), ["16G", "16.0025G", "16.005G", "16.0075G", "16.01G"]);
        assert_eq!(measurement(unit, 16_000_000_000., &r), "16000000000 B");
        assert_eq!(measurement(unit, 16_010_000_000., &r), "16010000000 B");
        assert_eq!(measurement(unit, 0.000_031_055, &r), "0.000031055 B");
    }
}
