use tmr::frontend::FailingBits;

use super::*;

impl Window {
    /// The Errors heading has room for all 64 marks in a single row even at the window's minimum width.
    pub(super) fn word_bits_button(&self, context: &ViewContext<Self>) -> View {
        let p = self.style();
        let bits = &self.display_model().failing_bits;
        let peak = bits.entries().iter().map(|b| b.checks).max().unwrap_or(0);
        let mut reports = bits.entries().iter().peekable();
        let marks = (0..64u8).map(|bit| {
            let colour = match reports.next_if(|b| b.bit == bit) {
                Some(b) => {
                    // A rescan-only bit keeps a visible mark even when it has zero failed checks.
                    let scale = if peak > 0 { (b.checks as f64).ln_1p() / (peak as f64).ln_1p() } else { 0.0 };
                    Color::argb((70.0 + 185.0 * scale).round() as u8, p.critical.r, p.critical.g, p.critical.b)
                }
                None => p.chart_grid,
            };
            let gap = if bit > 0 && bit % 8 == 0 { 3.0 } else { 0.0 };
            let mark = Border::new().width(4.0).height(10.0).margin(Thickness::new(gap, 0.0, 0.0, 0.0)).background(brush(colour));
            keyed(u64::from(bit), mark)
        });
        let strip = StackPanel::new().vertical_alignment(VerticalAlignment::Center).orientation(Orientation::Horizontal).spacing(1.0);
        Button::new()
            .element_ref(&self.word_bits_focus)
            .style(ButtonStyle::Subtle)
            .grid_column(1)
            .margin(Thickness::xy(0.0, -4.0))
            .automation_name(self.language.reported_bits(bits.entries().len()))
            .automation_id("tmr-word-bits")
            .on_click(context.callback(|()| Message::OpenWordBits))
            .content(StackPanel::new().orientation(Orientation::Horizontal).spacing(p.appearance.item_spacing).children((
                legend_text(self.tr(P::WordBits), p),
                strip.keyed_children(marks),
                legend_text("›", p),
            )))
            .tooltip("Bits 0–63, low bit on the left, grouped in eights. Brighter marks mean more failed checks. Click for exact counts.")
    }
}

pub(super) fn bit_details(s: Style<'_>, bits: &FailingBits, language: Language) -> View {
    if bits.is_empty() {
        return s
            .text()
            .text("No word bits reported. Counts update at the end of each test step and after the final seal check.")
            .text_wrapping(TextWrapping::Wrap)
            .into();
    }
    let row = |cells: [String; 4], weight| {
        Grid::new()
            .columns([GridLength::Pixel(40.0 * s.appearance.ui_size / 14.), GridLength::Star(1.2), GridLength::STAR, GridLength::STAR])
            .column_spacing(s.appearance.item_spacing)
            .children(
                cells
                    .into_iter()
                    .enumerate()
                    .map(|(index, cell)| {
                        s.text().grid_column(index as i32).text(cell).font_weight(weight).text_wrapping(TextWrapping::Wrap).into()
                    })
                    .collect::<Vec<View>>(),
            )
    };
    let headings = row(
        [
            "Bit".into(),
            language.text(P::FailedChecks).into(),
            format!("{} 0→1", language.text(P::Words)),
            format!("{} 1→0", language.text(P::Words)),
        ],
        FontWeight::SEMI_BOLD,
    );
    let rows = bits.entries().iter().map(|b| {
        keyed(
            u64::from(b.bit),
            row([b.bit.to_string(), b.checks.to_string(), b.words_0to1.to_string(), b.words_1to0.to_string()], FontWeight::NORMAL),
        )
    });
    Grid::new()
        .rows([GridLength::Auto, GridLength::Auto, GridLength::STAR])
        .row_spacing(s.appearance.item_spacing)
        .children((
            s.text().text("Word counts show the direction of each mismatch found on a rescan.").text_wrapping(TextWrapping::Wrap),
            headings.grid_row(1),
            ScrollViewer::new()
                .grid_row(2)
                .vertical_scroll_bar_visibility(ScrollBarVisibility::Auto)
                .content(StackPanel::new().spacing(s.appearance.item_spacing / 3.).keyed_children(rows)),
        ))
        .into()
}
