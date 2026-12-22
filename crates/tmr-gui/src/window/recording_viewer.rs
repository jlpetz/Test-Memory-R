//! The flight recorder occupies the client area; leaving it restores the originating result or comparison.
use super::*;
use crate::recording_sources::{self, LoadedRecording};

type Snapshot = (LoadedRecording, recording_chart::Viewport);

pub(crate) enum Action {
    Run,
    Compare(Slot),
    Latest,
    Browse,
    Locate,
    Picked { generation: u64, match_current_run: bool, files: Result<Vec<PathBuf>, String> },
    Loaded(u64, Result<Box<Snapshot>, String>),
    View(u64, recording_chart::Action),
    Owner(u64, usize),
    Wheel(u64, recording_chart::Action),
    Size(f64, f64),
}

#[derive(Clone, Default)]
enum Origin {
    #[default]
    File,
    Result(PathBuf, Option<String>, Option<PathBuf>),
    Live(String, PathBuf),
}

#[derive(Default)]
pub(super) struct Page {
    generation: u64,
    origin: Origin,
    task: Option<(ComponentTask, Origin)>,
    snapshot: Option<Box<Snapshot>>,
    error: Option<String>,
    viewport_ref: ElementRef<ScrollView>,
    owner: Option<usize>,
    size: (f64, f64),
}

impl Page {
    fn cancel_load(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        if let Some((task, _)) = self.task.take() {
            task.cancel();
        }
        self.error = None;
        self.owner = None;
    }

    pub(super) fn close(&mut self) {
        self.cancel_load();
        self.origin = Origin::File;
        self.snapshot = None;
    }
}

impl Window {
    pub(super) fn recorded_result_path(&self) -> Option<&std::path::Path> {
        if let Some(history) = &self.history {
            Some(&history.run.path)
        } else {
            self.model.results_path().filter(|_| self.demo.is_none()).map(std::path::Path::new)
        }
    }

    pub(super) fn has_run_recording_entry(&self) -> bool {
        self.recorded_result_path().is_some() || (self.demo.is_none() && self.model.summary.is_some() && self.live_recording.is_some())
    }

    pub(super) fn recorder_action(&mut self, action: Action, context: &ComponentContext<Self>) {
        match action {
            Action::Run => {
                if let Some(path) = self.recorded_result_path().map(std::path::Path::to_path_buf) {
                    let (id, log) = match &self.history {
                        Some(view) => (view.run.run_id.clone(), view.run.model.log_path.clone()),
                        None => (self.live_recording.as_ref().map(|(id, _)| id.clone()), None),
                    };
                    self.load_recording(Origin::Result(path, id, log), None, context);
                } else if self.has_run_recording_entry()
                    && let Some((id, path)) = self.live_recording.clone()
                {
                    self.load_recording(Origin::Live(id, path), None, context);
                }
            }
            Action::Compare(slot) => {
                if let Some(path) = self.model.compare.path(slot).cloned() {
                    let source = self.model.compare.transcript(slot);
                    let id = source.map(|s| s.run_id.clone());
                    let log = source.map(|s| s.path.clone());
                    self.load_recording(Origin::Result(path, id, log), None, context);
                }
            }
            Action::Latest => self.load_recording(Origin::File, Some(tmr::home::logs().join(tmr::live_history::LATEST_FILE)), context),
            Action::Browse | Action::Locate => {
                let page = &self.recorder_viewer;
                let generation = page.generation;
                let match_current_run = matches!(action, Action::Locate);
                let title = self.tr(if match_current_run { P::LocateRecording } else { P::OpenRecording });
                let ask = Open {
                    title,
                    filters: vec![(self.tr(P::LiveHistory), "*.jsonl")],
                    folder: match &page.origin {
                        Origin::Result(path, ..) => path.parent().map_or_else(tmr::home::logs, |p| p.to_owned()),
                        _ => tmr::home::logs(),
                    },
                    multiple: false,
                };
                dialogs::open(context, ask, move |files| Message::Recording(Action::Picked { generation, match_current_run, files }));
            }
            Action::Picked { generation, match_current_run, files } if self.recorder_viewer.generation == generation => match files {
                Ok(paths) => {
                    if let Some(path) = paths.into_iter().next() {
                        let origin = if match_current_run { self.recorder_viewer.origin.clone() } else { Origin::File };
                        self.load_recording(origin, Some(path), context);
                    }
                }
                Err(error) => self.recorder_viewer.error = Some(error),
            },
            Action::Loaded(generation, snapshot) if self.recorder_viewer.generation == generation => {
                let page = &mut self.recorder_viewer;
                let Some((_, origin)) = page.task.take() else { return };
                match snapshot {
                    Ok(snapshot) => {
                        page.origin = origin;
                        page.snapshot = Some(snapshot);
                        page.error = None;
                    }
                    Err(error) => page.error = Some(error),
                }
                let _ = context.run_window(move |window| Message::Recording(Action::Owner(generation, window.as_raw() as usize)));
            }
            Action::Owner(generation, owner) if self.recorder_viewer.generation == generation => self.recorder_viewer.owner = Some(owner),
            Action::Wheel(generation, action) if self.recorder_viewer.generation == generation => {
                if let Some(snapshot) = &mut self.recorder_viewer.snapshot {
                    snapshot.1.apply(action, &snapshot.0.recording);
                }
            }
            Action::View(generation, action) if self.recorder_viewer.generation == generation => {
                if let Some(snapshot) = &mut self.recorder_viewer.snapshot {
                    snapshot.1.apply(action, &snapshot.0.recording);
                }
            }
            Action::Size(w, h) => {
                self.recorder_viewer.size = (w, h);
                if let Some(snapshot) = &mut self.recorder_viewer.snapshot {
                    snapshot.1.clear_hover();
                }
            }
            _ => {}
        }
    }

    fn load_recording(&mut self, origin: Origin, path: Option<PathBuf>, context: &ComponentContext<Self>) {
        // Retain the requested run for Locate even if the first lookup fails. An open from within the viewer changes origin on success.
        if self.panel != Some(Panel::Recording) {
            self.recorder_viewer.origin.clone_from(&origin);
        }
        self.panel = Some(Panel::Recording);
        self.recorder_viewer.cancel_load();
        let generation = self.recorder_viewer.generation;
        let archive = if let Origin::Result(result, ..) = &origin { self.archive_for_result(result) } else { None };
        let source = origin.clone();
        let task = context.spawn_background(move |task| {
            let _archive = archive;
            let cancelled = || task.is_cancelled();
            let parsed = match source {
                Origin::File => recording_sources::load(None, path.as_deref(), &cancelled),
                Origin::Result(result, id, log) => {
                    recording_sources::load_with_log(Some((&result, id.as_deref())), path.as_deref(), log.as_deref(), &cancelled)
                }
                Origin::Live(id, log) => recording_sources::load_live(&id, &log, path.as_deref(), &cancelled),
            }
            .map(|loaded| {
                let viewport = recording_chart::Viewport::new(&loaded.recording);
                Box::new((loaded, viewport))
            });
            Message::Recording(Action::Loaded(generation, parsed))
        });
        self.recorder_viewer.task = Some((task, origin));
    }

    pub(super) fn recording_panel(&self, context: &mut ViewContext<Self>) -> View {
        let style = self.style();
        let page = &self.recorder_viewer;
        let close = context.callback(|()| Message::ClosePanel(Panel::Recording));
        let related = match page.origin {
            Origin::File => style
                .button(Button::new(), self.tr(P::LatestRecording), ButtonStyle::Default)
                .automation_id("tmr-recording-latest")
                .on_click(context.callback(|()| Message::Recording(Action::Latest))),
            _ => style
                .button(Button::new(), self.tr(P::LocateRecording), ButtonStyle::Default)
                .automation_id("tmr-recording-locate")
                .on_click(context.callback(|()| Message::Recording(Action::Locate))),
        };
        let actions = (
            style
                .button(Button::new(), self.tr(P::OpenRecording), ButtonStyle::Default)
                .automation_id("tmr-recording-open")
                .on_click(context.callback(|()| Message::Recording(Action::Browse))),
            related,
            style
                .button(Button::new().element_ref(&self.panel_close_focus), self.tr(P::Close), ButtonStyle::Default)
                .automation_id("tmr-panel-close")
                .on_click(close.clone()),
        );

        let heading = Grid::new().columns([GridLength::STAR, GridLength::Auto]).children((
            style
                .text_at(20.)
                .font_weight(FontWeight::SEMI_BOLD)
                .text(self.tr(P::LiveHistory))
                .vertical_alignment(VerticalAlignment::Center)
                .automation_heading_level(AutomationHeadingLevel::Level1),
            StackPanel::new().grid_column(1).orientation(Orientation::Horizontal).spacing(style.appearance.item_spacing).children(actions),
        ));
        let mut header: Vec<View> = vec![heading.into()];
        if let Some(error) = &page.error {
            header.push(
                style
                    .text()
                    .text(error)
                    .foreground(brush(style.error))
                    .is_text_selection_enabled(true)
                    .text_wrapping(TextWrapping::Wrap)
                    .automation_id("tmr-recording-error")
                    .into(),
            );
        }
        let header = StackPanel::new().spacing(style.appearance.item_spacing).children(header);
        let body: View = match &page.snapshot {
            _ if page.task.is_some() => style.text().text(self.tr(P::ReadingRecording)).into(),
            None => Border::new().into(),
            Some(snapshot) => {
                let (loaded, viewport) = &**snapshot;
                let filename = |p: &std::path::Path| p.file_name().unwrap_or_default().to_string_lossy().into_owned();
                let log = loaded.log_path.as_deref().map_or_else(|| self.tr(P::NoMatchingLog).to_owned(), filename);
                let mut short = format!("{} · {log}", filename(&loaded.path));
                if let Some(result) = loaded.outcome {
                    short.push_str(" · ");
                    short.push_str(self.tr(Status::of(result).phrase()));
                }
                let mut paths = loaded.path.display().to_string();
                if let Some(log) = &loaded.log_path {
                    paths.push_str(&format!("\n{}", log.display()));
                }
                let file_line = style.text().text(short).text_trimming(TextTrimming::CharacterEllipsis).tooltip(paths);

                let reference = page.viewport_ref.clone();
                let changed = context.callback(|(w, h)| Message::Recording(Action::Size(w, h)));
                let observed = std::cell::Cell::new(page.size);
                context.use_effect_guard("recording-viewport", page.generation, move || {
                    reference.observe_view(move |v| {
                        let size = (v.viewport_width.floor(), v.viewport_height.floor());
                        if size.0 > 0. && size.1 > 0. && observed.replace(size) != size {
                            changed.call(size);
                        }
                    })
                });
                let size = if page.size.0 > 0. { page.size } else { (self.width - 48., self.initial_client_size.1 - 130.) };
                if let Some(owner) = page.owner {
                    let generation = page.generation;
                    let wheel = context.completion();
                    context
                        .use_effect_guard("recording-wheel", generation, move || super::recording_wheel::install(owner, generation, wheel));
                }
                let generation = page.generation;
                let chart = recording_chart::view(
                    style,
                    size,
                    &loaded.recording,
                    viewport,
                    context.callback(move |v| Message::Recording(Action::View(generation, v))),
                );
                Grid::new()
                    .rows([GridLength::Auto, GridLength::STAR])
                    .row_spacing(style.appearance.item_spacing)
                    .children((
                        file_line,
                        ScrollView::new()
                            .grid_row(1)
                            .element_ref(&page.viewport_ref)
                            .content_orientation(ScrollingContentOrientation::None)
                            .vertical_scroll_bar_visibility(ScrollingScrollBarVisibility::Hidden)
                            .horizontal_scroll_bar_visibility(ScrollingScrollBarVisibility::Hidden)
                            .content(chart),
                    ))
                    .into()
            }
        };
        let escape = match &page.snapshot {
            Some(snapshot) if page.task.is_none() && snapshot.1.is_expanded() => {
                let generation = page.generation;
                context.callback(move |()| Message::Recording(Action::View(generation, recording_chart::Action::Expand(None))))
            }
            _ => close,
        };
        Border::new()
            .automation_id("tmr-recording-viewer")
            .padding(style.appearance.group_spacing)
            .on_key_up(RoutedCallback::new(move |e: KeyEventInfo| {
                if e.key == VirtualKey::ESCAPE {
                    escape.call(());
                    true
                } else {
                    false
                }
            }))
            .content(
                Grid::new()
                    .rows([GridLength::Auto, GridLength::STAR])
                    .row_spacing(style.appearance.group_spacing)
                    .children((header, Border::new().grid_row(1).content(body))),
            )
            .into()
    }
}
