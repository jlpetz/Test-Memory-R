//! The saved run's tabs have their own report selections and frozen Log. The session continues to feed the live model.

use super::*;

pub(super) struct Inspection {
    pub run: Box<HistoricalRun>,
    pub output: OutputViews,
    pub selected: Option<Opened>,
    pub page: usize,
}

impl Inspection {
    pub(super) fn page_heading(&self, title: TextBlock, style: Style<'_>, language: Language, context: &ViewContext<Window>) -> View {
        let pages = self.run.model.rows.len().div_ceil(SHOWN);
        let button = |label, page: Option<usize>| {
            style
                .button(Button::new(), language.text(label), ButtonStyle::Subtle)
                .is_enabled(page.is_some_and(|index| index < pages))
                .on_click(context.callback(move |()| Message::HistoryPage(page.unwrap_or_default())))
        };
        Grid::new()
            .columns([GridLength::STAR, GridLength::Auto])
            .children((
                title.vertical_alignment(VerticalAlignment::Center).text_trimming(TextTrimming::CharacterEllipsis),
                StackPanel::new()
                    .grid_column(1)
                    .orientation(Orientation::Horizontal)
                    .children((button(P::NewerSteps, self.page.checked_sub(1)), button(P::OlderSteps, Some(self.page + 1)))),
            ))
            .into()
    }
}

#[derive(Default)]
pub(super) struct FileLoad {
    generation: u64,
    pub loading: bool,
    pub error: Option<String>,
}

impl FileLoad {
    pub fn cancel(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.loading = false;
        self.error = None;
    }
}

impl Window {
    pub(super) fn display_model(&self) -> &Model {
        self.history.as_ref().map_or(&self.model, |h| &h.run.model)
    }

    pub(super) fn display_model_mut(&mut self) -> &mut Model {
        self.history.as_mut().map_or(&mut self.model, |h| &mut h.run.model)
    }

    pub(super) fn output_views(&self) -> &OutputViews {
        match (&self.history, self.tab) {
            (Some(h), tab) if tab != Tab::Compare => &h.output,
            _ => &self.output,
        }
    }

    pub(super) fn report_view(&self) -> &ReportView {
        let output = self.output_views();
        if self.tab == Tab::Run && self.display_model().opened == Some(Opened::Summary) {
            &output.summary
        } else {
            &output.reports[self.tab as usize]
        }
    }

    pub(super) fn output_views_mut(&mut self) -> &mut OutputViews {
        match (&mut self.history, self.tab) {
            (Some(h), tab) if tab != Tab::Compare => &mut h.output,
            _ => &mut self.output,
        }
    }

    pub(super) fn report_view_mut(&mut self) -> &mut ReportView {
        let tab = self.tab;
        let summary = tab == Tab::Run && self.display_model().opened == Some(Opened::Summary);
        let output = self.output_views_mut();
        if summary { &mut output.summary } else { &mut output.reports[tab as usize] }
    }

    pub(super) fn inspect_file(&mut self, slot: Slot, context: &ComponentContext<Self>) {
        if self.tab != Tab::Compare {
            return;
        }
        let Some(path) = self.model.compare.path(slot).cloned() else { return };
        self.history_load.cancel();
        self.history_load.loading = true;
        let generation = self.history_load.generation;
        let transcript = self.model.compare.transcript(slot).cloned();
        let archive = self.archive_for_result(&path);
        context.spawn_background(move |_| {
            let _archive = archive;
            Message::Inspected(generation, HistoricalRun::load_with_log(path, transcript.as_ref()).map(Box::new))
        });
    }

    pub(super) fn inspected(&mut self, generation: u64, result: Result<Box<HistoricalRun>, String>) {
        if !self.history_load.loading || self.history_load.generation != generation {
            return;
        }
        self.history_load.loading = false;
        match result {
            Ok(run) => {
                self.calibration_curve.reset();
                self.history = Some(Inspection { selected: run.model.opened, run, output: OutputViews::default(), page: 0 });
                self.forget_closed_archives();
                self.tab = Tab::Run;
                self.copy_feedback = None;
            }
            Err(error) => self.history_load.error = Some(error),
        }
    }

    pub(super) fn leave_history(&mut self) {
        self.calibration_curve.reset();
        self.history_load.cancel();
        self.history = None;
        self.forget_closed_archives();
        self.copy_feedback = None;
    }
}
