use std::time::Instant;

use tmr::frontend::{Companion, FeedStatus, HardwareView, HistoryStatus, Integrations};

use super::*;

pub(crate) enum Edit {
    Detect(bool),
    Timings(bool),
    Zen(bool),
    Libre(bool),
    Interval(Option<usize>),
    Browse,
    Chosen(Result<Vec<PathBuf>, String>),
    AutomaticPath,
}

#[derive(Default)]
struct Check {
    pending: Option<Instant>,
    next: Option<Instant>,
}

pub(super) struct Preview {
    view: HardwareView,
    checks: [Check; 2],
    generation: u64,
    pub(super) preparing_next_run: bool,
}

impl Preview {
    pub(super) fn new(settings: &Integrations) -> Self {
        Self { view: HardwareView::waiting(settings), checks: Default::default(), generation: 0, preparing_next_run: false }
    }

    fn reset(&mut self, settings: &Integrations) {
        self.generation += 1;
        self.view = HardwareView::waiting(settings);
        for check in &mut self.checks {
            // Keep an outstanding read accounted for even when the user changes settings while its OS call is blocked.
            check.next = None;
        }
    }

    pub(super) fn complete(&mut self, source: Companion, generation: u64, view: HardwareView) {
        self.checks[source as usize].pending = None;
        if generation == self.generation {
            match source {
                Companion::Zen => {
                    self.view.timings = view.timings;
                    self.view.timing_line = view.timing_line;
                    self.view.zen = view.zen;
                }
                Companion::Libre => self.view.libre = view.libre,
            }
        }
    }
}

impl Window {
    pub(super) fn previewing_integrations(&self) -> bool {
        self.can_edit() && (self.model.status == Status::Ready || self.integration_preview.preparing_next_run)
    }

    pub(super) fn check_integrations(&mut self, context: &ComponentContext<Self>) {
        if !self.previewing_integrations() || self.start_after_recovery_check {
            return;
        }
        let now = Instant::now();
        for source in [Companion::Zen, Companion::Libre] {
            let check = &mut self.integration_preview.checks[source as usize];
            if !source.enabled(&self.settings.integrations) {
                continue;
            }
            if let Some(started) = check.pending {
                if now.duration_since(started) >= Duration::from_secs(1) {
                    self.integration_preview.view.unavailable(source);
                }
                continue;
            }
            if check.next.is_some_and(|next| now < next) {
                continue;
            }
            let settings = self.settings.integrations.clone();
            let generation = self.integration_preview.generation;
            let previous = self.integration_preview.view.clone();
            check.pending = Some(now);
            check.next = Some(now + settings.period());
            context
                .spawn_background(move |_| Message::IntegrationPreview(source, generation, Box::new(source.preview(&settings, previous))));
        }
    }

    pub(super) fn integration_view(&self) -> HardwareView {
        if self.previewing_integrations() {
            self.integration_preview.view.clone()
        } else if let Some(progress) = self.model.progress() {
            progress.hardware_view()
        } else {
            HardwareView::waiting(&self.settings.integrations)
        }
    }

    pub(super) fn edit_integration(&mut self, edit: Edit, context: &ComponentContext<Self>) {
        let in_dialog = self.settings_open && self.settings_page == P::Integrations;
        let header_switch = !self.settings_open && matches!(edit, Edit::Timings(_) | Edit::Zen(_) | Edit::Libre(_));
        if !self.can_edit() || !(in_dialog || header_switch) {
            return;
        }
        let current = &self.settings.integrations;
        let mut next = current.clone();
        match edit {
            Edit::Detect(on) => next.auto_detect = on,
            Edit::Interval(index) => {
                let Some(seconds) = index.and_then(|i| Integrations::INTERVALS.get(i)) else { return };
                next.sample_seconds = *seconds;
            }
            _ if !current.auto_detect => return,
            Edit::Timings(on) => next.zen_timings = on,
            Edit::Zen(on) => next.zen_sensors = on,
            Edit::Libre(on) => next.libre_sensors = on,
            _ if !Companion::Zen.enabled(current) => return,
            Edit::Browse => {
                let title = self.tr(P::SnapshotFile);
                let ask = Open { title, filter: (title, "*.json"), folder: tmr::home::dir().to_owned(), multiple: false };
                let owner = dialogs::owner();
                context.spawn_background(move |_| Message::Integration(Edit::Chosen(dialogs::open(owner, ask))));
                return;
            }
            Edit::Chosen(Ok(paths)) => {
                let Some(path) = paths.into_iter().next() else { return };
                next.zen_file = Some(path);
            }
            Edit::Chosen(Err(error)) => {
                self.model.errors.push(error);
                return;
            }
            Edit::AutomaticPath => next.zen_file = None,
        }
        if &next != current {
            match self.settings.save_integrations(next) {
                Ok(()) => {
                    self.integration_preview.reset(&self.settings.integrations);
                    self.integration_preview.preparing_next_run = self.model.session_over();
                    self.check_integrations(context);
                }
                Err(error) => self.model.errors.push(error),
            }
        }
    }

    pub(super) fn integration_settings(&self, context: &ViewContext<Self>) -> View {
        settings_content(self.language, &self.settings.integrations, self.can_edit(), context.callback(Message::Integration))
    }

    pub(super) fn integration_indicators(&self, context: &ViewContext<Self>, view: &HardwareView, now: Instant) -> (View, View) {
        let palette = self.palette();
        let demo = self.demo.is_some();
        let idle = self.previewing_integrations();
        let finished = self.model.status.ended() && !idle;
        let history = match view.history {
            HistoryStatus::Off => P::NotifyOff,
            HistoryStatus::Opening => P::HistoryOpening,
            HistoryStatus::Writing => P::HistoryWriting,
            HistoryStatus::Finished => P::HistoryFinished,
            HistoryStatus::Failed => P::HistoryFailed,
        };
        let scope = if demo {
            self.tr(P::Simulated).into()
        } else if idle {
            self.tr(P::FeedPreview).into()
        } else {
            format!("{} · {}", self.tr(P::LiveHistory), self.tr(history))
        };
        let editable = self.can_edit();
        let settings = &self.settings.integrations;
        let feed = |short, name, state, on, edit: fn(bool) -> Edit| {
            let live = name != P::ZenTimingsStart;
            let (glyph, color, detail) = match state {
                FeedStatus::Off => ("○", palette.text_secondary, P::NotifyOff),
                _ if live && finished => ("○", palette.text_secondary, P::FeedEnded),
                FeedStatus::Waiting if finished => ("○", palette.text_secondary, P::FeedEnded),
                FeedStatus::Waiting => ("◌", palette.text_secondary, P::FeedWaiting),
                FeedStatus::Unavailable => ("⊗", palette.error, P::FeedUnavailable),
                FeedStatus::Delayed => ("⊗", palette.error, P::FeedDelayed),
                FeedStatus::Ready => ("●", palette.success, P::FeedReady),
                FeedStatus::Captured => ("●", palette.success, P::FeedCaptured),
                FeedStatus::Receiving => ("●", palette.success, P::FeedReceiving),
            };
            let mut tip = format!("{}\n{}", self.tr(name), self.tr(detail));
            if matches!(state, FeedStatus::Ready | FeedStatus::Captured) && !view.timing_line.is_empty() {
                tip.push('\n');
                tip.push_str(&view.timing_line);
            }
            tip.push_str(&format!("\n{scope}"));
            if editable {
                tip.push_str(&format!(
                    "\n{} · {}",
                    self.tr(P::NextRun),
                    self.tr(if settings.auto_detect && on { P::ToggleOn } else { P::NotifyOff })
                ));
            }
            if editable && !settings.auto_detect {
                tip.push_str(&format!("\n{} · {}", self.tr(P::AutoDetect), self.tr(P::NotifyOff)));
            }
            let toggle = (editable && settings.auto_detect).then(|| (on, context.callback(move |value| Message::Integration(edit(value)))));
            resources::dot(short, glyph, color, tip, toggle)
        };
        let record = self.settings.live_history;
        let (glyph, color) = match view.history {
            _ if idle && record => ("◌", palette.text_secondary),
            HistoryStatus::Writing => ("●", palette.success),
            HistoryStatus::Failed => ("⊗", palette.error),
            HistoryStatus::Opening => ("◌", palette.text_secondary),
            HistoryStatus::Finished | HistoryStatus::Off => ("○", palette.text_secondary),
        };
        let mut tip = if demo {
            format!("{}\n{}", self.tr(P::Simulated), self.tr(history))
        } else if idle {
            self.tr(P::FeedPreview).into()
        } else {
            self.tr(history).into()
        };
        if editable {
            tip.push_str(&format!("\n{} · {}", self.tr(P::NextRun), self.tr(if record { P::ToggleOn } else { P::NotifyOff })));
        }
        let rec = resources::dot(
            "Rec",
            glyph,
            color,
            format!("{}\n{tip}", self.tr(P::LiveHistory)),
            editable.then(|| (record, context.callback(Message::LiveHistory))),
        );
        let feeds = StackPanel::new().orientation(Orientation::Horizontal).spacing(2.).children((
            feed("ZT-T", P::ZenTimingsStart, view.timings, settings.zen_timings, Edit::Timings),
            feed("ZT-S", P::ZenSensors, view.zen.status(now), settings.zen_sensors, Edit::Zen),
            feed("LHM", P::LibreSensors, view.libre.status(now), settings.libre_sensors, Edit::Libre),
        ));
        (rec, feeds)
    }
}

fn settings_content(language: Language, settings: &Integrations, editable: bool, edit: Callback<Edit>) -> View {
    let tr = |p| language.text(p);
    let toggle = |key, on, enabled, change: fn(bool) -> Edit| {
        let edit = edit.clone();
        switch_row(
            tr(key),
            ToggleSwitch::new().is_on(on).is_enabled(enabled).on_toggled(move |value| {
                let _ = edit.call(change(value));
            }),
        )
    };
    let enabled = editable && settings.auto_detect;
    let file_enabled = editable && Companion::Zen.enabled(settings);
    let action = |key, enabled, change: fn() -> Edit| {
        let edit = edit.clone();
        Button::new()
            .is_enabled(enabled)
            .on_click(move || {
                let _ = edit.call(change());
            })
            .content(tr(key))
    };
    let path = settings.zen_file.as_ref().map_or_else(|| tr(P::AutomaticPath).into(), |p| p.display().to_string());
    let buttons = StackPanel::new().orientation(Orientation::Horizontal).spacing(6.).children((
        action(P::Choose, file_enabled, || Edit::Browse),
        action(P::AutomaticPath, file_enabled && settings.zen_file.is_some(), || Edit::AutomaticPath),
    ));
    let period = ComboBox::new()
        .automation_name(tr(P::IntegrationInterval))
        .is_enabled(editable)
        .items_source(Integrations::INTERVALS.map(|s| format!("{s} s")))
        .selected_index(Integrations::INTERVALS.iter().position(|s| *s == settings.sample_seconds).unwrap_or(1));
    let controls = StackPanel::new().spacing(8.).children((
        TextBlock::new().text(tr(P::IntegrationHelp)).text_wrapping(TextWrapping::Wrap),
        toggle(P::AutoDetect, settings.auto_detect, editable, Edit::Detect),
        toggle(P::ZenTimingsStart, settings.zen_timings, enabled, Edit::Timings),
        toggle(P::ZenSensors, settings.zen_sensors, enabled, Edit::Zen),
        toggle(P::LibreSensors, settings.libre_sensors, enabled, Edit::Libre),
        TextBlock::new().text(format!("{} · {path}", tr(P::SnapshotFile))).text_wrapping(TextWrapping::Wrap),
        buttons,
        TextBlock::new().text(tr(P::IntegrationInterval)).text_wrapping(TextWrapping::Wrap),
        period.on_selection_changed(move |i| {
            let _ = edit.call(Edit::Interval(i));
        }),
    ));
    ScrollViewer::new().vertical_scroll_bar_visibility(ScrollBarVisibility::Auto).content(controls)
}

#[cfg(test)]
mod tests {
    use windows_reactor::test::{Command, PropertyId, PropertyValue, Pump, RecordingRuntime};

    use super::*;

    #[test]
    fn integrations_dialog_keeps_individual_selections_when_auto_detection_is_off() {
        let mut runtime = RecordingRuntime::default();
        runtime.record_commands(true);
        let mut pump = Pump::new(runtime);
        let settings = Integrations { auto_detect: false, zen_sensors: false, sample_seconds: 5, ..Default::default() };
        let dialog = |settings: &Integrations| {
            let page = settings_content(Language::English, settings, true, Callback::new(|_| {}));
            let tabs = notifications::settings_pages(Language::English, P::Integrations, |_| {}, page);
            ContentDialog::new().is_open(true).content(tabs)
        };
        pump.mount_view(dialog(&settings)).unwrap();
        let on: Vec<_> = pump
            .runtime()
            .commands()
            .iter()
            .flatten()
            .filter_map(|command| match command {
                Command::SetProperty { property: PropertyId::ToggleSwitchIsOn, value: PropertyValue::Bool(on), .. } => Some(*on),
                _ => None,
            })
            .collect();
        assert_eq!(on, [false, true, false, true]);
        pump.update_view(dialog(&Integrations { auto_detect: true, ..settings })).unwrap();
    }
}
