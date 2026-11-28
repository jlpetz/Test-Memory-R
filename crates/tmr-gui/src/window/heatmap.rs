use super::*;

impl Window {
    pub(super) fn bit_map(&self) -> View {
        let p = self.palette();
        let bits = self.model.failing_bits.entries();
        let peak = bits.iter().map(|b| b.checks).max().unwrap_or(0);
        let columns: usize = if self.width >= 1080. { 32 } else { 16 };
        let tiles = (0..64u8).map(|bit| {
            let entry = bits.iter().find(|b| b.bit == bit);
            let (checks, up, down) = entry.map_or((0, 0, 0), |b| (b.checks, b.words_0to1, b.words_1to0));
            // A rescan can reveal a bit absent from the initial check. Give it a visible mark and keep its check count at zero.
            let fill = if entry.is_none() {
                p.chart_grid
            } else {
                let scale = if peak > 0 { (checks as f64).ln_1p() / (peak as f64).ln_1p() } else { 0.0 };
                Color::argb((70.0 + 185.0 * scale).round() as u8, p.critical.r, p.critical.g, p.critical.b)
            };
            let detail = format!("Word bit {bit}: {checks} failed checks; rescanned words 0→1: {up}, 1→0: {down}.");
            let tile = StackPanel::new().spacing(1.0).children((
                TextBlock::new()
                    .text(bit.to_string())
                    .font_size(11.0)
                    .horizontal_alignment(HorizontalAlignment::Center)
                    .foreground(brush(p.text_primary)),
                Border::new().height(5.0).corner_radius(2.0).background(brush(fill)),
            ));
            (
                u64::from(bit),
                Border::new()
                    .grid_row(i32::from(bit) / columns as i32)
                    .grid_column(i32::from(bit) % columns as i32)
                    .automation_name(&detail)
                    .content(tile)
                    .tooltip(detail),
            )
        });
        let grid = Grid::new()
            .column_spacing(2.0)
            .row_spacing(2.0)
            .columns(vec![GridLength::STAR; columns])
            .rows(vec![GridLength::Auto; 64 / columns])
            .keyed_children(tiles);
        StackPanel::new().spacing(2.0).children((
            TextBlock::new()
                .text(format!("Failing word bits · brighter = more failed checks · peak {peak}"))
                .foreground(brush(p.text_secondary)),
            grid,
        ))
    }
}
