//! Horizontal bars for report panels and skin previews. The caller supplies the labels and units. Every row in a panel shares one scale.

use windows_reactor::*;

use crate::palette::{brush, contrasting, luminance, surface_over};
use crate::window::Style;

#[derive(Default)]
pub(crate) struct Bar {
    /// Palette slot for the operation in a single run or the run in a comparison.
    pub series: usize,
    /// A continuation row leaves the label empty and inherits the previous row's group.
    pub label: String,
    pub run: String,
    /// A missing reading leaves a gap. The caller can still give its reason in `printed`.
    pub value: Option<f64>,
    pub printed: String,
    pub percent: String,
    pub difference: String,
    pub warning: bool,
    /// Secondary values in panel header order. An empty entry denotes an unrecorded value.
    pub columns: Vec<String>,
    /// Short measurement details for hover. Clicking the row opens the full detail.
    pub hover: String,
    pub detail: String,
}

/// The smallest round endpoint that contains every bar. A signed panel gets the same extent on either side of zero.
fn limit(rows: &[Bar]) -> f64 {
    let max = rows.iter().filter_map(|row| row.value).filter(|n| n.is_finite()).map(f64::abs).fold(0., f64::max);
    if max == 0. {
        return 1.;
    }
    let decade = 10_f64.powf(max.log10().floor());
    [1., 2., 2.5, 5., 10.].into_iter().map(|n| n * decade).find(|n| n.is_finite() && *n >= max).unwrap_or(max)
}

fn caption(p: Style<'_>, text: &str) -> TextBlock {
    p.text_at(12.).text(text).foreground(brush(p.text_secondary)).text_wrapping(TextWrapping::Wrap)
}

fn axis(unit: &str, end: f64, signed: bool, p: Style<'_>) -> Grid {
    let label = |value: f64| {
        let text = if unit.is_empty() { value.to_string() } else { format!("{value} {unit}") };
        caption(p, &text)
    };
    let mut labels: Vec<View> = vec![
        label(if signed { -end } else { 0. }).horizontal_alignment(HorizontalAlignment::Left).automation_id("tmr-bar-axis-start").into(),
        label(end).horizontal_alignment(HorizontalAlignment::Right).automation_id("tmr-bar-axis-end").into(),
    ];
    if signed {
        labels.push(caption(p, "0").horizontal_alignment(HorizontalAlignment::Center).into());
    }
    Grid::new().children(labels)
}

#[derive(Clone, Copy)]
struct BarColours {
    series: Color,
    tint: Color,
    primary: Color,
    secondary: Color,
}

fn text_contrast(ink: Color, surface: Color) -> f64 {
    let background = luminance(surface);
    let foreground = luminance(surface_over(ink, surface));
    (background.max(foreground) + 0.05) / (background.min(foreground) + 0.05)
}

impl BarColours {
    fn new(p: Style<'_>, series: Color) -> Self {
        let base_alpha = (f64::from(series.a) * 0.36).round() as u8;
        let mut colours = Self { series, tint: Color { a: base_alpha, ..series }, primary: p.text_primary, secondary: p.text_secondary };
        if p.vibrance == 0 {
            return colours;
        }
        let track = p.bar_surface();
        let amount = f64::from(p.vibrance) / 100.;
        // Labels cross the fill boundary. Move chart ink towards the contrasting neutral on the skin's actual, composited track.
        let ink = contrasting(track);
        let lift = |text: Color| {
            let towards = |channel, target| (f64::from(channel) + (f64::from(target) - f64::from(channel)) * amount).round() as u8;
            Color::argb(towards(text.a, 255), towards(text.r, ink.r), towards(text.g, ink.g), towards(text.b, ink.b))
        };
        colours.primary = lift(p.text_primary);
        colours.secondary = lift(p.text_secondary);
        let proposed_alpha = (f64::from(series.a) * (0.36 + 0.34 * amount)).round() as u8;
        // A few stock tints sit below 4.5:1 even with white ink. Approach the target from their starting contrast continuously.
        let base = surface_over(colours.tint, track);
        let required = |text| {
            let target = text_contrast(text, track).min(4.5);
            target - (target - text_contrast(text, base)).max(0.) * (1. - amount)
        };
        let (primary, secondary) = (required(colours.primary), required(colours.secondary));
        let readable = |alpha| {
            let surface = surface_over(Color { a: alpha, ..series }, track);
            text_contrast(colours.primary, surface) >= primary && text_contrast(colours.secondary, surface) >= secondary
        };
        let mut alpha = proposed_alpha;
        if !readable(alpha) {
            let mut low = 0_u8;
            while low + 1 < alpha {
                let mid = low.midpoint(alpha);
                if readable(mid) {
                    low = mid
                } else {
                    alpha = mid
                };
            }
            alpha = low;
        }
        colours.tint.a = alpha;
        colours
    }
}

/// Star widths keep the chart proportional to its *actual* viewport, even inside the narrow summary pane or Appearance dialog.
fn track(row: &Bar, end: f64, signed: bool, p: Style<'_>, colours: BarColours) -> Border {
    const RADIUS: f64 = 4.;
    let middle = if signed { 0.5 } else { 0. };
    let value = row.value.filter(|v| v.is_finite());
    let fraction = value.unwrap_or_default() / end;
    let x = if signed { (1. + fraction.clamp(-1., 1.)) / 2. } else { fraction.clamp(0., 1.) };
    let grid =
        Grid::new().columns([GridLength::Star(x.min(middle)), GridLength::Star((x - middle).abs()), GridLength::Star(1. - x.max(middle))]);
    let fill = colours.series;
    let mut layers: Vec<View> = Vec::new();
    if x != middle {
        // Tint the surface beneath the text. A bottom border follows the same rounded outline when its highlight is enabled.
        let mut bar = Border::new().grid_column(1).corner_radius(RADIUS).background(brush(colours.tint));
        if p.appearance.bar_edge_highlight {
            bar = bar.border_brush(brush(fill)).border_thickness(Thickness::new(0., 0., 0., 2.));
        }
        layers.push(bar.into());
    }
    // Signed charts need a reference between directions. A true zero has a coloured tick, including on unsigned charts.
    let measured_zero = value == Some(0.);
    if signed || measured_zero {
        layers.push(
            Border::new()
                .width(if measured_zero { 3. } else { 1. })
                .corner_radius(1.5)
                .background(brush(if measured_zero { fill } else { p.text_secondary }))
                .grid_column_span(3)
                .horizontal_alignment(if signed { HorizontalAlignment::Center } else { HorizontalAlignment::Left })
                .into(),
        );
    }
    Border::new().corner_radius(RADIUS).background(brush(p.control_background)).content(grid.children(layers))
}

/// Rows share one native grid, so each column follows the widest actual caption in the selected font.
/// Optional headers cover the secondary values followed by the primary value that sets the bar length.
pub(crate) fn panel(title: &str, unit: &str, signed: bool, rows: &[Bar], headers: &[&str], p: Style<'_>) -> View {
    let end = limit(rows);
    // Group | run | percent | absolute difference | warning | flexible space | secondary values | primary value.
    const FIRST_FIGURE: i32 = 6;
    let secondary_count = headers.len().saturating_sub(1);
    let primary = FIRST_FIGURE + secondary_count as i32;
    let (start, span) = if p.appearance.bar_labels_outside { (1, primary - 1) } else { (0, primary + 1) };
    let scale = p.appearance.ui_size / 14.;
    let mut cells: Vec<View> = vec![
        p.text()
            .text(title)
            .font_weight(FontWeight::SEMI_BOLD)
            .text_wrapping(TextWrapping::Wrap)
            .grid_column_span(if headers.is_empty() { primary + 1 } else { FIRST_FIGURE })
            .into(),
        axis(unit, end, signed, p).grid_row(1).grid_column(start).grid_column_span(span).into(),
    ];
    for (col, &heading) in headers.iter().enumerate() {
        cells.push(
            caption(p, heading)
                .text_alignment(TextAlignment::Right)
                .vertical_alignment(VerticalAlignment::Center)
                .padding(Thickness::xy(3. * scale, 0.))
                .grid_column(FIRST_FIGURE + col as i32)
                .automation_id(format!("tmr-bar-column-heading-{col}"))
                .into(),
        );
    }
    let mut group = "";
    let series = p.chart_series().map(|colour| BarColours::new(p, colour));
    for (index, row) in rows.iter().enumerate() {
        let colours = series[row.series % series.len()];
        let line = index as i32 + 2;
        if !row.label.is_empty() {
            group = &row.label;
        }
        cells.push(
            track(row, end, signed, p, colours)
                .grid_row(line)
                .grid_column(start)
                .grid_column_span(span)
                .automation_id(format!("tmr-bar-track-{index}"))
                .into(),
        );
        let name = if row.run.is_empty() { group.to_owned() } else { format!("{} · {group}", row.run) };
        let mut name = format!("{name} · {}", row.printed);
        if row.value.is_some() && !unit.is_empty() {
            name.push_str(&format!(" {unit}"));
        }
        if !row.percent.is_empty() {
            name.push_str(&format!(" · {}", row.percent));
        }
        if !row.difference.is_empty() {
            name.push_str(&format!(" · {} {unit}", row.difference));
        }
        let detail = if row.detail.is_empty() { &name } else { &row.detail };
        let hover = if row.hover.is_empty() { detail } else { &row.hover };
        let cell = |text: &str, col, align| {
            let ink = if (start..start + span).contains(&col) { colours.primary } else { p.text_primary };
            p.text_at(13.)
                .foreground(brush(ink))
                .text(text)
                .grid_row(line)
                .grid_column(col)
                .vertical_alignment(VerticalAlignment::Center)
                .text_alignment(align)
                .text_trimming(TextTrimming::CharacterEllipsis)
                .padding(Thickness::xy(3. * scale, 2. * scale))
        };
        if !row.label.is_empty() {
            cells.push(
                cell(&row.label, 0, TextAlignment::Left).max_width(180. * scale).automation_id(format!("tmr-bar-label-{index}")).into(),
            );
        }
        for (col, text) in [(1, &row.run), (2, &row.percent), (3, &row.difference)] {
            if !text.is_empty() {
                cells.push(cell(text, col, TextAlignment::Right).into());
            }
        }
        if row.warning {
            cells.push(cell("⚠", 4, TextAlignment::Center).into());
        }
        for col in 0..secondary_count {
            let value = row.columns.get(col).filter(|s| !s.is_empty()).map_or("–", String::as_str);
            cells.push(
                cell(value, FIRST_FIGURE + col as i32, TextAlignment::Right)
                    .font_family(p.appearance.mono_family())
                    .foreground(brush(colours.secondary))
                    .automation_id(format!("tmr-bar-column-{index}-{col}"))
                    .into(),
            );
        }
        let mut raw = cell(&row.printed, primary, TextAlignment::Right);
        if !headers.is_empty() {
            raw = raw.font_family(p.appearance.mono_family());
        }
        cells.push(raw.automation_id(format!("tmr-bar-value-{index}")).into());
        // A button supplies the row's UI Automation peer and focus cue. Keyboard, touch and mouse can open the same details.
        cells.push(
            Button::new()
                .grid_row(line)
                .grid_column_span(primary + 1)
                .horizontal_alignment(HorizontalAlignment::Stretch)
                .vertical_alignment(VerticalAlignment::Stretch)
                .min_height(0.)
                .min_width(0.)
                .padding(0.)
                .background(brush(Color::transparent()))
                .resource_overrides(
                    ResourceOverrides::new()
                        .set("ButtonBorderThemeThickness", Thickness::uniform(0.))
                        .set("ButtonBackgroundPointerOver", Color::transparent())
                        .set("ButtonBackgroundPressed", Color::transparent()),
                )
                .automation_id(format!("tmr-bar-row-{index}"))
                .automation_name(&name)
                .automation_help_text(detail)
                .tooltip_with(super::chart_tooltip(hover))
                .flyout_with(Flyout::rich(
                    TextBlock::new().automation_id("tmr-bar-detail").text(detail).max_width(440.).text_wrapping(TextWrapping::Wrap),
                )),
        );
    }
    let layout = [GridLength::Auto, GridLength::Auto, GridLength::Auto, GridLength::Auto, GridLength::Auto, GridLength::STAR]
        .into_iter()
        .chain(std::iter::repeat_n(GridLength::Auto, secondary_count + 1));
    let grid =
        Grid::new().columns(layout).rows(std::iter::repeat_n(GridLength::Auto, rows.len() + 2)).row_spacing(2. * scale).children(cells);
    Border::new()
        .background(brush(p.card_background))
        .border_brush(brush(p.card_stroke))
        .border_thickness(1.)
        .corner_radius(6.)
        .padding(p.appearance.item_spacing)
        .content(grid)
        .into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::Skin;

    #[test]
    fn vibrance_preserves_original_bars_at_zero_and_reads_on_fill_and_track_at_max() {
        for (name, appearance) in Skin::ALL.iter().filter_map(|skin| Some((skin.name(), skin.appearance()?))) {
            for dark in [false, true] {
                let base = Style::new(appearance, dark);
                let first = Style::with_vibrance(appearance, dark, 1);
                for colour in first.chart_series() {
                    let original = (0.36 * f64::from(colour.a)).round() as u8;
                    assert!(BarColours::new(first, colour).tint.a.abs_diff(original) <= 4, "{name} dark={dark} jumped at 1%");
                }
                let boosted = Style::with_vibrance(appearance, dark, 100);
                let track = boosted.bar_surface();
                for (original, series) in base.chart_series().into_iter().zip(boosted.chart_series()) {
                    let zero = BarColours::new(base, original);
                    assert_eq!(zero.tint, Color { a: (f64::from(original.a) * 0.36).round() as u8, ..original });
                    assert_eq!((zero.primary, zero.secondary), (base.text_primary, base.text_secondary));
                    let colours = BarColours::new(boosted, series);
                    for ink in [colours.primary, colours.secondary] {
                        assert!(text_contrast(ink, track) >= 4.5);
                        assert!(text_contrast(ink, surface_over(colours.tint, track)) >= 4.5, "{name} dark={dark} ink={ink:?}");
                    }
                }
            }
        }
    }
}
