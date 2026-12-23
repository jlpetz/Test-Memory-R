//! Compact result rows with keyboard browsing. Follow appended steps only at the foot of an active run.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::ops::Range;
use std::rc::Rc;

use super::*;

struct Page {
    number: usize,
    steps: Range<usize>,
    summary: bool,
}

impl Page {
    fn new(count: usize, page: usize, summary: bool) -> Self {
        let end = count.saturating_sub(page.saturating_mul(SHOWN));
        Self { number: page, steps: end.saturating_sub(SHOWN)..end, summary: page == 0 && summary }
    }

    fn choices(&self) -> impl Iterator<Item = Opened> {
        self.steps.clone().map(Opened::Step).chain(self.summary.then_some(Opened::Summary))
    }
}

#[derive(Default)]
pub(super) struct ResultScroll {
    reference: ElementRef<ScrollView>,
    metrics: Rc<Cell<Option<ScrollViewMetrics>>>,
    following: Rc<Cell<bool>>,
    range: Cell<(usize, usize)>,
    page: Cell<usize>,
    buttons: RefCell<BTreeMap<u64, ElementRef<Button>>>,
    cursor: Rc<Cell<Option<Opened>>>,
    focus_on_layout: Cell<bool>,
    focus_generation: Cell<u64>,
    closed_row: Cell<Option<Opened>>,
    toggle: ElementRef<Button>,
}

fn bottom(view: ScrollViewMetrics) -> f64 {
    (view.extent_height - view.viewport_height).max(0.)
}

fn at_bottom(view: ScrollViewMetrics) -> bool {
    view.vertical_offset >= bottom(view) - 1.
}

/// Choose a row from the old viewport when there is no open report. Rows have equal measured height, including text scaling.
fn visible_cursor(rows: usize, cursor: Option<usize>, view: Option<ScrollViewMetrics>) -> usize {
    let last = rows - 1;
    let Some(view) = view.filter(|v| v.extent_height > 0. && v.viewport_height > 0.) else { return cursor.unwrap_or(last) };
    let height = view.extent_height / rows as f64;
    if let Some(index) = cursor {
        let middle = (index as f64 + 0.5) * height;
        if (view.vertical_offset..=view.vertical_offset + view.viewport_height).contains(&middle) {
            return index;
        }
    }
    if at_bottom(view) { last } else { ((view.vertical_offset / height).ceil() as usize).min(last) }
}

impl ResultScroll {
    fn buttons(&self, page: &Page) -> Vec<(Opened, ElementRef<Button>)> {
        let mut refs = self.buttons.borrow_mut();
        refs.retain(|&key, _| if key == u64::MAX { page.summary } else { page.steps.contains(&(key as usize)) });
        page.choices()
            .map(|which| {
                let key = match which {
                    Opened::Step(i) => i as u64,
                    Opened::Summary => u64::MAX,
                };
                (which, refs.entry(key).or_default().clone())
            })
            .collect()
    }

    pub(super) fn at_end(&self) -> bool {
        self.metrics.get().is_none_or(at_bottom)
    }

    pub(super) fn focus_after_layout(&self) {
        self.focus_on_layout.set(true);
        self.focus_generation.set(self.focus_generation.get().wrapping_add(1));
    }

    pub(super) fn focus_closed_row(&self, which: Opened) {
        self.closed_row.set(Some(which));
        self.focus_after_layout();
    }

    fn list(
        &self, context: &mut ViewContext<Window>, rows: Vec<KeyedView>, page: &Page, live: bool, expanded: bool,
        focus_row: Option<(usize, ElementRef<Button>)>,
    ) -> View {
        let start = page.steps.start;
        let count = rows.len();
        let (previous_start, previous_count) = self.range.replace((start, count));
        if self.page.replace(page.number) != page.number {
            self.metrics.set(None);
        }
        let old = self.metrics.get();
        // Include a final batch of steps that arrives together with SuiteEnded.
        let tracking = live || self.following.get();
        let first_changed = if tracking && start > previous_start && previous_count > 0 {
            old.filter(|v| !at_bottom(*v)).map(|v| {
                let height = v.extent_height / previous_count as f64;
                (v.vertical_offset - (start - previous_start) as f64 * height).max(0.)
            })
        } else {
            None
        };
        // When the summary arrives, remember whether the reader was at the foot. WinUI can report its new extent several renders later.
        let follow_summary = if count > previous_count { old.is_some_and(at_bottom) } else { self.following.get() };
        let follow = live || (page.summary && follow_summary);
        let metrics = self.metrics.clone();
        self.following.set(follow);
        let following = self.following.clone();
        let reference = self.reference.clone();
        let (focus, focus_button) = focus_row.unzip();
        // The same OutputViews follows its live run across tab/expanded-layout changes. A newly opened saved run starts on the summary.
        let identity = (Rc::as_ptr(&metrics) as usize, page.number, expanded, self.focus_generation.get());
        let open_at_end = live || page.summary;
        context.use_effect_guard("results-viewport", identity, move || {
            let scroll = reference.clone();
            let initial = Cell::new(true);
            let pending = Rc::new(Cell::new(None::<f64>));
            let focus_button = Rc::new(Cell::new(focus_button));
            reference.observe_view(move |view| {
                if view.viewport_height <= 0. || view.extent_height <= 0. {
                    return;
                }
                let previous = metrics.get();
                let target = if initial.replace(false) {
                    let offset = match old {
                        Some(v) if !at_bottom(v) => first_changed.unwrap_or(v.vertical_offset).min(bottom(view)),
                        Some(_) => bottom(view),
                        None if open_at_end => bottom(view),
                        None => 0.,
                    };
                    Some(if let Some(i) = focus {
                        let height = view.extent_height / count as f64;
                        let last = bottom(view);
                        // A full-width report can be several arrow presses from the list's old viewport.
                        let top = (height * i as f64).min(last);
                        let low = (height * (i + 1) as f64 - view.viewport_height).clamp(0., top);
                        offset.clamp(low, top)
                    } else {
                        offset
                    })
                } else if following.get() && previous.is_some_and(|v| at_bottom(v) && bottom(view) != bottom(v)) {
                    // Appends and viewport resizes both move the foot of the list.
                    Some(bottom(view))
                } else {
                    pending.get().map(|v| v.min(bottom(view)))
                };
                if let Some(target) = target.filter(|y| (view.vertical_offset - y).abs() > 1.) {
                    // Publishing a newly mounted control's initial top here loses the reader's position if they change layout again
                    // before ScrollTo lands. Keep the previous accepted metrics until the destination or an interrupted scroll arrives.
                    if pending.replace(Some(target)) != Some(target) {
                        let pending = pending.clone();
                        let metrics = metrics.clone();
                        let focus_button = focus_button.clone();
                        let _ = scroll.request_scroll_to(view.horizontal_offset, target, false, move |result| {
                            if pending.get() == Some(target) {
                                pending.set(None);
                                if let Ok(final_view) = result {
                                    metrics.set(Some(final_view));
                                    if let Some(button) = focus_button.take() {
                                        let _ = button.request_focus();
                                    }
                                }
                            }
                        });
                    }
                    return;
                }
                pending.set(None);
                metrics.set(Some(view));
                if let Some(button) = focus_button.take() {
                    let _ = button.request_focus();
                }
            })
        });
        // Once SHOWN rows are visible, an append evicts a row at the top. Restore the first surviving row under the reader.
        let reference = self.reference.clone();
        context.use_effect("results-range", (identity, start, count), move || {
            if focus.is_none()
                && let (Some(v), Some(offset)) = (old, first_changed)
            {
                let _ = reference.request_scroll_to(v.horizontal_offset, offset, false, |_| {});
            }
            None
        });
        ScrollView::new()
            .element_ref(&self.reference)
            .automation_id("tmr-result-list")
            .content_orientation(ScrollingContentOrientation::Vertical)
            .vertical_scroll_bar_visibility(ScrollingScrollBarVisibility::Auto)
            .vertical_anchor_ratio(if follow { 1. } else { 0. })
            .content(StackPanel::new().margin(Thickness::new(0., 0., output_scroll::GUTTER, 0.)).keyed_children(rows))
            .into()
    }
}

impl Window {
    fn result_list(&self, page: &Page, context: &mut ViewContext<Self>) -> View {
        let p = self.style();
        let model = self.display_model();
        let compact = model.opened.is_some();
        let header = table_row(&StepRow::HEADINGS.map(str::to_string), p, None, true, [false; StepRow::COLUMNS], compact, false);
        let stripe = brush(p.stripe);
        let scroll = &self.output_views().results;
        let buttons = scroll.buttons(page);
        // A new ScrollView can mount before its rows can take focus. Restore focus after its viewport has reached the target row.
        let focus = if scroll.focus_on_layout.take() && !buttons.is_empty() {
            let index_of = |row| buttons.iter().position(|(which, _)| Some(*which) == row);
            let index = index_of(scroll.closed_row.take().or(model.opened))
                .unwrap_or_else(|| visible_cursor(buttons.len(), index_of(scroll.cursor.get()), scroll.metrics.get()));
            Some((index, buttons[index].1.clone()))
        } else {
            None
        };
        let mut rows = Vec::with_capacity(buttons.len());
        for (index, (which, reference)) in buttons.iter().enumerate() {
            let which = *which;
            let selected = model.opened == Some(which);
            let (key, id, name, line) = match which {
                Opened::Step(i) => {
                    let r = &model.rows[i];
                    let line = table_row(&r.cells(), p, (i % 2 == 1).then_some(stripe), false, r.flagged(), compact, selected);
                    (i as u64, format!("tmr-result-step-{i}"), format!("Cycle {} · step {} · {}", r.cycle, r.step, r.label), line)
                }
                Opened::Summary => {
                    let s = model.summary.as_ref().expect("the page includes its summary");
                    let line = table_row(&s.cells, p, None, false, s.flagged, compact, selected);
                    (u64::MAX, "tmr-result-summary".into(), s.cells[2].clone(), line)
                }
            };
            let button = Button::new()
                .element_ref(reference)
                .automation_id(id)
                .automation_name(name)
                .style(ButtonStyle::Subtle)
                .min_height(0.)
                .min_width(0.)
                .padding(0.)
                .horizontal_alignment(HorizontalAlignment::Stretch)
                .horizontal_content_alignment(HorizontalAlignment::Stretch)
                .on_click(context.callback(move |()| Message::Open(which)))
                .content(line);
            let previous = index.checked_sub(1).map(|i| buttons[i].clone());
            let next = buttons.get(index + 1).cloned();
            let select = context.callback(Message::SelectResult);
            let cursor = scroll.cursor.clone();
            let row = Border::new()
                .on_got_focus(move |_: FocusEventInfo| cursor.set(Some(which)))
                .on_preview_key_down(RoutedCallback::new(move |event: KeyEventInfo| {
                    let target = match event.key {
                        VirtualKey::UP => &previous,
                        VirtualKey::DOWN => &next,
                        _ => return false,
                    };
                    if let Some((which, reference)) = target {
                        let _ = reference.request_focus();
                        select.call(*which);
                    }
                    true
                }))
                .content(button);
            rows.push(keyed(key, row));
        }
        let body: View = if rows.is_empty() {
            p.text().text(self.tr(P::NoSteps)).foreground(brush(p.text_secondary)).margin(Thickness::xy(8.0, 6.0)).into()
        } else {
            let live = self.history.is_none() && matches!(model.status, Status::Running | Status::Stopping);
            scroll.list(context, rows, page, live, self.live_results_expanded(), focus)
        };
        Grid::new()
            .rows([GridLength::Auto, GridLength::STAR])
            .row_spacing(p.appearance.item_spacing / 3.)
            .children((
                Border::new().margin(Thickness::new(0., 0., output_scroll::GUTTER, 0.)).content(header),
                Border::new().grid_row(1).content(body),
            ))
            .into()
    }

    fn steps_toggle(&self, which: Opened, hidden: bool, context: &mut ViewContext<Self>) -> View {
        let model = self.display_model();
        let steps = model.rows.len();
        let index = match which {
            Opened::Step(i) => i,
            Opened::Summary => steps,
        };
        let previous = index.checked_sub(1).map(Opened::Step);
        let next = match index + 1 {
            i if i < steps => Some(Opened::Step(i)),
            i if i == steps && model.summary.is_some() => Some(Opened::Summary),
            _ => None,
        };
        let scroll = &self.output_views().results;
        let button = title_button(self.style().button(
            Button::new(),
            self.tr(if hidden { P::ShowSteps } else { P::HideSteps }),
            ButtonStyle::Subtle,
        ))
        .automation_id("tmr-result-toggle-steps")
        .element_ref(&scroll.toggle)
        .on_click(context.callback(|()| Message::ToggleSteps));
        if hidden && scroll.focus_on_layout.take() {
            let target = scroll.toggle.clone();
            context.use_effect("results-browse-focus", self.live_results_expanded(), move || {
                let _ = target.request_focus();
                None
            });
        }
        // Only the browse button owns these keys. The report's text, scroller and metric picker retain their native keyboard input.
        let select = context.callback(Message::SelectResult);
        Border::new()
            .grid_column(1)
            .on_preview_key_down(RoutedCallback::new(move |event: KeyEventInfo| {
                if !hidden {
                    return false;
                }
                let which = match event.key {
                    VirtualKey::UP => previous,
                    VirtualKey::DOWN => next,
                    _ => return false,
                };
                if let Some(which) = which {
                    select.call(which);
                }
                true
            }))
            .content(button)
            .into()
    }

    pub(super) fn results(&self, row: i32, context: &mut ViewContext<Self>) -> View {
        let p = self.style();
        let model = self.display_model();
        let report = model.opened_report();
        let steps = model.rows.len();
        let page_number = self.history.as_ref().map_or(0, |h| h.page);
        let page = Page::new(steps, page_number, model.summary.is_some());
        let hidden = report.is_some() && self.output_views().steps_hidden;
        let shown = if hidden || steps <= SHOWN {
            String::new()
        } else if self.history.is_some() {
            format!(" · {}–{}", page.steps.start + 1, page.steps.end)
        } else {
            format!(", the newest {SHOWN} shown")
        };
        let hint = if steps > 0 && report.is_none() { " · a row opens its report" } else { "" };
        let title = card_title(format!("{} · {}: {steps}{shown}{hint}", self.tr(P::Results), self.tr(P::Steps)), p);
        let title: View = if let Some(history) = &self.history
            && steps > SHOWN
            && !hidden
        {
            history.page_heading(title, p, self.language, context)
        } else {
            title.into()
        };
        let title = if let Some(which) = model.opened {
            Grid::new().columns([GridLength::STAR, GridLength::Auto]).children((title, self.steps_toggle(which, hidden, context))).into()
        } else {
            title
        };
        let title = if self.has_run_recording_entry() {
            let open = title_button(p.button(Button::new(), self.tr(P::LiveHistory), ButtonStyle::Default))
                .automation_id("tmr-run-recording")
                .grid_column(1)
                .on_click(context.callback(|()| Message::Recording(recording_viewer::Action::Run)));
            let mut actions: Vec<View> = vec![title, open.into()];
            if self.recorded_result_path().is_some() {
                actions.push(
                    title_button(p.button(Button::new(), self.tr(P::ShareRun), ButtonStyle::Default))
                        .automation_id("tmr-run-share")
                        .grid_column(2)
                        .on_click(context.callback(|()| Message::Share(sharing::Action::Run)))
                        .into(),
                );
            }
            Grid::new()
                .columns([GridLength::STAR, GridLength::Auto, GridLength::Auto])
                .column_spacing(p.appearance.item_spacing)
                .children(actions)
                .into()
        } else {
            title
        };
        let mut children = Vec::new();
        let mut columns = vec![GridLength::STAR];
        if !hidden {
            children.push(keyed(0u64, Border::new().grid_column(0).content(self.result_list(&page, context))));
        }
        if let Some(report) = report {
            let column = if hidden {
                0
            } else {
                columns.extend([GridLength::Auto, GridLength::Star(1.8)]);
                children.push(keyed(1u64, Border::new().grid_column(1).width(1.0).background(brush(p.chart_grid))));
                2
            };
            let close = context.callback(|()| Message::Close);
            let panel = if self.report_view().chart && self.has_performance() {
                let mode = self.report_mode(context);
                let heading = self.with_metric_picker(mode.heading(mode.title(self.tr(P::PerformanceCharts))), context);
                detail_panel(heading, self.performance_body(context), p, self.language, close)
            } else {
                report_panel(report, p, self.report_mode(context), close)
            };
            children.push(keyed(2u64, Border::new().grid_column(column).content(panel)));
        }
        card(row, p, title, Grid::new().columns(columns).column_spacing(p.appearance.group_spacing).keyed_children(children))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout_switch_uses_a_visible_cursor_or_the_current_part_of_the_list() {
        let view =
            |offset| Some(ScrollViewMetrics { vertical_offset: offset, extent_height: 200., viewport_height: 50., ..Default::default() });
        assert_eq!(visible_cursor(20, Some(7), view(53.)), 7);
        assert_eq!(visible_cursor(20, Some(0), view(53.)), 6);
        assert_eq!(visible_cursor(20, None, view(150.)), 19);
        assert_eq!(visible_cursor(20, Some(16), view(150.)), 16);
        assert_eq!(visible_cursor(1, None, None), 0);
    }

    #[test]
    fn results_follow_chronological_steps_and_the_summary_only_closes_the_newest_page() {
        let newest = Page::new(SHOWN + 2, 0, true);
        assert_eq!(newest.steps, 2..SHOWN + 2);
        assert_eq!(newest.choices().next(), Some(Opened::Step(2)));
        assert_eq!(newest.choices().last(), Some(Opened::Summary));
        let older = Page::new(SHOWN + 2, 1, true);
        assert_eq!(older.choices().collect::<Vec<_>>(), [Opened::Step(0), Opened::Step(1)]);
        assert_eq!(Page::new(0, 0, true).choices().collect::<Vec<_>>(), [Opened::Summary]);
        assert!(!at_bottom(ScrollViewMetrics { vertical_offset: 20., extent_height: 100., viewport_height: 50., ..Default::default() }));
        assert!(at_bottom(ScrollViewMetrics { vertical_offset: 50., extent_height: 100., viewport_height: 50., ..Default::default() }));
    }
}
