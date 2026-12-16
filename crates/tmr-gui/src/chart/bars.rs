//! Horizontal bars for report panels and skin previews. The caller supplies the labels and units. Every row in a panel shares one scale.

use windows_reactor::*;

use crate::palette::brush;
use crate::window::Style;

pub(crate) struct Bar {
    /// Stable palette slot across reports: current, baseline, then additional references.
    pub series: usize,
    pub label: String,
    /// A missing reading leaves a gap. The caller can still give its reason in `printed`.
    pub value: Option<f64>,
    pub printed: String,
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
        label(if signed { -end } else { 0. }).horizontal_alignment(HorizontalAlignment::Left).into(),
        label(end).horizontal_alignment(HorizontalAlignment::Right).into(),
    ];
    if signed {
        labels.push(caption(p, "0").horizontal_alignment(HorizontalAlignment::Center).into());
    }
    Grid::new().children(labels)
}

/// Star widths keep the chart proportional to its *actual* viewport, even inside the narrow summary pane or Appearance dialog.
fn track(row: &Bar, end: f64, signed: bool, p: Style<'_>) -> Grid {
    let middle = if signed { 0.5 } else { 0. };
    let value = row.value.filter(|v| v.is_finite());
    let fraction = value.unwrap_or_default() / end;
    let x = if signed { (1. + fraction.clamp(-1., 1.)) / 2. } else { fraction.clamp(0., 1.) };
    let grid = Grid::new().height(8.).columns([
        GridLength::Star(x.min(middle)),
        GridLength::Star((x - middle).abs()),
        GridLength::Star(1. - x.max(middle)),
    ]);
    let colours = p.chart_series();
    let fill = colours[row.series % colours.len()];
    let mut layers: Vec<View> = vec![
        Border::new().height(1.).vertical_alignment(VerticalAlignment::Center).background(brush(p.chart_grid)).grid_column_span(3).into(),
    ];
    if value.is_some_and(|v| v != 0.) {
        layers.push(Border::new().grid_column(1).background(brush(fill)).corner_radius(2.).into());
    }
    // A measured zero gets its own coloured tick. The neutral origin stays visible even on rows with missing measurements.
    let measured_zero = value == Some(0.);
    layers.push(
        Border::new()
            .width(if measured_zero { 3. } else { 1. })
            .background(brush(if measured_zero { fill } else { p.text_secondary }))
            .grid_column_span(3)
            .horizontal_alignment(if signed { HorizontalAlignment::Center } else { HorizontalAlignment::Left })
            .into(),
    );
    grid.children(layers)
}

/// `signed` centres zero; otherwise bars start at the left. Print values outside the bar so short bars keep a legible value.
pub(crate) fn panel(title: &str, unit: &str, signed: bool, rows: &[Bar], p: Style<'_>) -> View {
    let end = limit(rows);
    let mut contents: Vec<View> = vec![
        p.text().text(title).font_weight(FontWeight::SEMI_BOLD).text_wrapping(TextWrapping::Wrap).into(),
        axis(unit, end, signed, p).into(),
    ];
    for row in rows {
        let captions =
            Grid::new().columns([GridLength::Star(3.), GridLength::Star(2.)]).column_spacing(p.appearance.item_spacing).children((
                p.text_at(13.).text(&row.label).text_wrapping(TextWrapping::Wrap),
                p.text_at(13.).grid_column(1).text(&row.printed).text_alignment(TextAlignment::Right).text_wrapping(TextWrapping::Wrap),
            ));
        let mut parts = vec![captions.into(), track(row, end, signed, p).into()];
        if !row.detail.is_empty() {
            parts.push(caption(p, &row.detail).is_text_selection_enabled(true).into());
        }
        contents.push(StackPanel::new().spacing(1.).children(parts).into());
    }
    Border::new()
        .background(brush(p.card_background))
        .border_brush(brush(p.card_stroke))
        .border_thickness(1.)
        .corner_radius(6.)
        .padding(p.appearance.item_spacing)
        .content(StackPanel::new().spacing(p.appearance.item_spacing / 2.).children(contents))
        .into()
}
