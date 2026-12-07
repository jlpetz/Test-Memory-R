use std::cell::Cell;
use std::rc::Rc;

use windows_reactor::*;

use super::LOG_SHOWN;
use crate::model::Lines;
use crate::palette::{Palette, brush};

pub(super) const FONT: &str = "Consolas";

#[derive(Default)]
pub(super) struct LogScroll {
    reference: ElementRef<ScrollView>,
    metrics: Rc<Cell<Option<ScrollViewMetrics>>>,
    range: Rc<Cell<(u64, u64)>>,
}

impl LogScroll {
    pub(super) fn view<C: Component>(&self, context: &mut ViewContext<C>, log: &Lines, palette: &Palette) -> View {
        let first = log.last(LOG_SHOWN).next().map_or(0, |(number, _)| number);
        let count = log.total() - first;
        let metrics = self.metrics.clone();
        let range = self.range.clone();
        let reference = self.reference.clone();
        context.use_effect_guard("log-viewport", (), move || {
            metrics.set(None);
            range.set((first, count));
            let scroll = reference.clone();
            reference.observe_view(move |view| {
                if view.viewport_height > 0. && view.extent_height > 0. && metrics.replace(Some(view)).is_none() {
                    // A newly opened Log tab starts at the latest entry. WinUI follows subsequent appends while at the bottom.
                    let bottom = (view.extent_height - view.viewport_height).max(0.);
                    if bottom > 0. {
                        let _ = scroll.request_scroll_to(view.horizontal_offset, bottom, false, |_| {});
                    }
                }
            })
        });
        // Capture the old viewport before Reactor reconciles this batch, which can grow the list and evict rows in one update.
        let old_view = self.metrics.get();
        let range = self.range.clone();
        let reference = self.reference.clone();
        context.use_effect("log-range", (first, count), move || {
            let (previous, previous_count) = range.replace((first, count));
            if first > previous
                && previous_count > 0
                && let Some(view) = old_view
                && view.vertical_offset + view.viewport_height < view.extent_height - 1.
            {
                // The capped list's extent stays constant as rows rotate. Keep the same surviving line under the reader.
                // All rows are a single line in the same font. Use their measured height, which includes Windows text scaling.
                let row_height = view.extent_height / previous_count as f64;
                let offset = (view.vertical_offset - (first - previous) as f64 * row_height).max(0.);
                let _ = reference.request_scroll_to(view.horizontal_offset, offset, false, |_| {});
            }
            None
        });
        let rows = log.last(LOG_SHOWN).map(|(number, text)| {
            let alarm = text.get(10..).is_some_and(|rest| rest.starts_with("WARN") || rest.starts_with("ERROR"));
            let line = TextBlock::new()
                .text(text)
                .font_family(FONT)
                .max_lines(1)
                .is_text_selection_enabled(true)
                .foreground(brush(if alarm { palette.error } else { palette.text_primary }));
            keyed(number, line)
        });
        ScrollView::new()
            .element_ref(&self.reference)
            .automation_id("tmr-log-scroll")
            .content_orientation(ScrollingContentOrientation::Both)
            .vertical_anchor_ratio(1.)
            .horizontal_scroll_bar_visibility(ScrollingScrollBarVisibility::Auto)
            .vertical_scroll_bar_visibility(ScrollingScrollBarVisibility::Auto)
            .content(StackPanel::new().keyed_children(rows))
            .into()
    }
}
