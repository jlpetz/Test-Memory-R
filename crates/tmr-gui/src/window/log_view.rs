use std::borrow::Cow;
use std::cell::Cell;
use std::rc::Rc;

use tmr::language::{Language, Phrase as P};
use windows_reactor::*;

use super::{LOG_SHOWN, Style};
use crate::model::Lines;
use crate::palette::brush;

#[derive(Default)]
pub(super) struct LogScroll {
    reference: ElementRef<ScrollView>,
    metrics: Rc<Cell<Option<ScrollViewMetrics>>>,
    range: Rc<Cell<(u64, u64)>>,
    selection: Option<Selection>,
}

struct Selection {
    text: String,
    block: TextBlock,
    total: u64,
    position: Option<ScrollViewMetrics>,
}

impl LogScroll {
    pub(super) fn copy_text(&self, log: &Lines) -> Cow<'_, str> {
        match &self.selection {
            Some(snapshot) => Cow::Borrowed(&snapshot.text),
            None => Cow::Owned(log.last(LOG_SHOWN).map(|(_, line)| line).collect::<Vec<_>>().join("\r\n")),
        }
    }

    pub(super) fn selection_total(&self) -> Option<u64> {
        self.selection.as_ref().map(|snapshot| snapshot.total)
    }

    pub(super) fn resume(&mut self) {
        self.selection = None;
    }

    pub(super) fn toggle_selection(&mut self, log: &Lines) {
        if self.selection.is_some() || log.is_empty() {
            self.resume();
            return;
        }
        let text = self.copy_text(log).into_owned();
        // Keep one immutable TextBlock declaration while new events arrive. Changing its Text would clear WinUI's selected range.
        let block = TextBlock::new()
            .automation_id("tmr-log-selection")
            .text(&text)
            .text_wrapping(TextWrapping::NoWrap)
            .is_text_selection_enabled(true);
        self.selection = Some(Selection { text, block, total: log.total(), position: self.metrics.get() });
    }

    pub(super) fn view<C: Component>(&self, context: &mut ViewContext<C>, log: &Lines, style: Style<'_>) -> View {
        let size = style.appearance.mono_size;
        if let Some(snapshot) = &self.selection {
            let reference = self.reference.clone();
            let old = snapshot.position;
            let positioned = Cell::new(false);
            context.use_effect_guard("log-selection-viewport", (), move || {
                let scroll = reference.clone();
                reference.observe_view(move |view| {
                    if view.viewport_height > 0. && view.extent_height > 0. && !positioned.replace(true) {
                        // One multiline text block can measure shorter than individual live rows. Open at the same part of the log.
                        let end = (view.extent_height - view.viewport_height).max(0.);
                        let fraction = old.map_or(1., |m| {
                            let previous_end = (m.extent_height - m.viewport_height).max(0.);
                            if previous_end == 0. { 0. } else { (m.vertical_offset / previous_end).clamp(0., 1.) }
                        });
                        let _ = scroll.request_scroll_to(old.map_or(0., |m| m.horizontal_offset), end * fraction, false, |_| {});
                    }
                })
            });
            return self.scroll_view().content(style.mono(snapshot.block.clone(), size).foreground(brush(style.text_primary))).into();
        }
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
            let line = style
                .mono(TextBlock::new(), size)
                .text(text)
                .max_lines(1)
                .is_text_selection_enabled(true)
                .foreground(brush(if alarm { style.error } else { style.text_primary }));
            keyed(number, line)
        });
        self.scroll_view().vertical_anchor_ratio(1.).content(StackPanel::new().keyed_children(rows)).into()
    }

    fn scroll_view(&self) -> ScrollView {
        ScrollView::new()
            .element_ref(&self.reference)
            .automation_id("tmr-log-scroll")
            .content_orientation(ScrollingContentOrientation::Both)
            .horizontal_scroll_bar_visibility(ScrollingScrollBarVisibility::Auto)
            .vertical_scroll_bar_visibility(ScrollingScrollBarVisibility::Auto)
    }
}

pub(super) fn heading(
    style: Style<'_>, title: TextBlock, language: Language, frozen: bool, enabled: bool, (copy, toggle): (Callback<()>, Callback<()>),
    feedback: Option<P>,
) -> Grid {
    let copy =
        style.button_when(Button::new(), language.text(P::Copy), ButtonStyle::Subtle, enabled).automation_id("tmr-log-copy").on_click(copy);
    let mode = style
        .button_when(Button::new(), language.text(if frozen { P::ResumeLive } else { P::AsText }), ButtonStyle::Subtle, enabled)
        .automation_id("tmr-log-select-text")
        .on_click(toggle);
    let title = super::output_title(title, feedback.map(|phrase| language.text(phrase)));
    super::output_heading(style, title, copy, mode)
}
