use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use tmr::frontend::{Companion, FeedStatus, HardwareView, HistoryStatus, Integrations, LhmTransport, SensorScope, ZenTransport};

use super::resources::Dot;
use super::*;
use crate::palette::Palette;

mod companion;
pub(super) use companion::CompanionEdit;

pub(crate) enum Edit {
    Detect(bool),
    Wait(bool),
    WaitSeconds(u32),
    Fail(bool),
    Timings(bool),
    Zen(bool),
    Libre(bool),
    Scope(SensorScope),
    ZenTransport(ZenTransport),
    LhmTransport(LhmTransport),
    Companion(Companion, CompanionEdit),
    Interval(Option<usize>),
    ZenExpected(Option<usize>),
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
    generation: Arc<AtomicU64>,
    pub(super) feeds_edited: bool,
    pub(super) recorder_edited: bool,
    pub(super) last_calibration_history: Option<HistoryStatus>,
}

impl Preview {
    pub(super) fn new(settings: &Integrations) -> Self {
        Self {
            view: HardwareView::waiting(settings),
            checks: Default::default(),
            generation: Arc::default(),
            feeds_edited: false,
            recorder_edited: false,
            last_calibration_history: None,
        }
    }

    pub(super) fn reset(&mut self, settings: &Integrations) {
        self.view = HardwareView::waiting(settings);
        self.expire_pending();
    }

    /// Drop queued preview work. An in-flight read remains accounted for until its single OS request returns.
    pub(super) fn expire_pending(&mut self) {
        self.generation.fetch_add(1, Ordering::Relaxed);
        for check in &mut self.checks {
            check.next = None;
        }
    }

    fn recorder_status(&self, run: HistoryStatus, demo: bool) -> HistoryStatus {
        if demo {
            run
        } else if self.recorder_edited {
            HistoryStatus::Off
        } else {
            self.last_calibration_history.unwrap_or(run)
        }
    }

    pub(super) fn complete(&mut self, source: Companion, generation: u64, view: HardwareView) {
        self.checks[source as usize].pending = None;
        if generation == self.generation.load(Ordering::Relaxed) {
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
        self.can_edit() && (self.model.status == Status::Ready || self.integration_preview.feeds_edited)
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
            let current = Arc::clone(&self.integration_preview.generation);
            let generation = current.load(Ordering::Relaxed);
            let previous = self.integration_preview.view.clone();
            check.pending = Some(now);
            check.next = Some(now + settings.period());
            context.spawn_background(move |_| {
                let view = if generation == current.load(Ordering::Relaxed) { source.preview(&settings, previous) } else { previous };
                Message::IntegrationPreview(source, generation, Box::new(view))
            });
        }
    }

    pub(super) fn feeds_awaiting_discovery(&self) -> HardwareView {
        let (previous, at) = self.integration_view();
        let finished = self.model.status.ended() && !self.previewing_integrations();
        previous.awaiting_discovery(&self.settings.integrations, at, finished)
    }

    pub(super) fn integration_view(&self) -> (HardwareView, Instant) {
        let now = Instant::now();
        if let Some((progress, initial_feeds)) = &self.calibration_progress {
            let view = if progress.has_started() || self.settings.integrations.wait_for_feeds {
                progress.hardware_view()
            } else {
                initial_feeds.clone()
            };
            (view, now)
        } else if self.previewing_integrations() {
            (self.integration_preview.view.clone(), now)
        } else {
            (self.model.hardware_view(&self.settings.integrations), self.model.feed_time(now))
        }
    }

    pub(super) fn edit_integration(&mut self, edit: Edit, context: &ComponentContext<Self>) {
        let in_dialog = self.panel == Some(Panel::Settings) && self.settings_page == P::Integrations;
        let header_switch = self.panel.is_none() && matches!(edit, Edit::Timings(_) | Edit::Zen(_) | Edit::Libre(_));
        if !self.can_edit() || !(in_dialog || header_switch) {
            return;
        }
        let current = &self.settings.integrations;
        let mut next = current.clone();
        let changes_preview = match edit {
            Edit::Companion(source, ref change) => source == Companion::Zen && matches!(change, CompanionEdit::Refresh(_)),
            Edit::Wait(_) | Edit::WaitSeconds(_) | Edit::Fail(_) => false,
            _ => true,
        };
        match edit {
            Edit::Detect(on) => next.auto_detect = on,
            Edit::Wait(on) => next.wait_for_feeds = on,
            Edit::WaitSeconds(seconds) if current.wait_for_feeds => next.wait_seconds = seconds,
            Edit::Fail(on) if current.wait_for_feeds => next.fail_on_timeout = on,
            Edit::WaitSeconds(_) | Edit::Fail(_) => return,
            Edit::Scope(scope) => next.sensor_scope = scope,
            Edit::Interval(index) => {
                let Some(seconds) = index.and_then(|i| Integrations::INTERVALS.get(i)) else { return };
                next.sample_seconds = *seconds;
            }
            _ if !current.auto_detect => return,
            Edit::Timings(on) => next.zen_timings = on,
            Edit::Zen(on) => next.zen_sensors = on,
            Edit::Libre(on) => next.libre_sensors = on,
            Edit::ZenTransport(transport) if Companion::Zen.enabled(current) => next.zen_transport = transport,
            Edit::ZenTransport(_) => return,
            Edit::LhmTransport(transport) if current.libre_sensors => next.lhm_transport = transport,
            Edit::LhmTransport(_) => return,
            Edit::Companion(source, change) => change.apply(source, &mut next),
            Edit::ZenExpected(Some(i)) if current.zen_sensors && current.zen_transport == ZenTransport::File => {
                next.zen_expected_seconds = if i == 0 {
                    None
                } else {
                    let Some(&seconds) = Integrations::ZEN_EXPECTED_INTERVALS.get(i - 1) else { return };
                    Some(seconds)
                };
            }
            Edit::ZenExpected(_) => return,
            _ if !Companion::Zen.enabled(current) || current.zen_transport != ZenTransport::File => return,
            Edit::Browse => {
                let title = self.tr(P::SnapshotFile);
                let ask = Open { title, filters: vec![(title, "*.json")], folder: tmr::home::dir().to_owned(), multiple: false };
                dialogs::open(context, ask, |paths| Message::Integration(Edit::Chosen(paths)));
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
            let close_edits = [
                (Companion::Zen, current.zen_close_on_exit, next.zen_close_on_exit),
                (Companion::Libre, current.lhm_close_on_exit, next.lhm_close_on_exit),
            ];
            let result = self.settings.save_integrations(next);
            if !self.record_settings_save(result) {
                return;
            }
            for (source, before, after) in close_edits {
                if before != after {
                    tmr::companion_startup::edited_close(source, after);
                }
            }
            if changes_preview {
                self.integration_preview.reset(&self.settings.integrations);
                self.integration_preview.feeds_edited = self.model.session_over();
                self.check_integrations(context);
            }
        }
    }

    pub(super) fn integration_settings(&self, context: &ViewContext<Self>) -> View {
        settings_content(
            self.style(),
            self.language,
            &self.settings.integrations,
            self.cpu_setup.worker_priorities(),
            self.can_edit(),
            self.recorder_settings(context),
            context.callback(Message::Integration),
        )
    }

    pub(super) fn integration_indicators(&self, context: &ViewContext<Self>, view: &HardwareView, now: Instant) -> (View, View) {
        let s = self.style();
        let palette = &s.palette;
        let demo = self.demo.is_some();
        let idle = self.previewing_integrations();
        let finished = self.model.status.ended() && !idle && self.calibration_progress.is_none();
        let startup = self.model.startup_calibration().map(|(_, recording)| recording);
        let history = self.integration_preview.recorder_status(view.history, demo);
        let record = self.settings.live_history;
        let editable = self.can_edit();
        // A strict startup can fail before SuiteStarted supplies the progress handle. Keep the reported writer fault visible.
        let setting_only = !demo
            && startup.is_none()
            && self.calibration_progress.is_none()
            && (self.integration_preview.recorder_edited || self.model.progress().is_none() && history == HistoryStatus::Off);
        let armed = !demo && record && (editable || setting_only || history == HistoryStatus::Finished);
        let (rec_mark, rec_color) = recorder_dot(history, armed, startup, palette);
        let history_label = match history {
            HistoryStatus::Off if startup == Some(true) => P::RecorderAfterCalibration,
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
            format!("{} · {}", self.tr(P::LiveHistory), self.tr(history_label))
        };
        let settings = &self.settings.integrations;
        let phase = if startup.is_some() {
            FeedPhase::Calibration
        } else if finished {
            FeedPhase::Finished
        } else {
            FeedPhase::Live
        };
        let zen_cadence = if finished && view.zen.reliability().is_some() {
            self.language.zen_refresh_spacing(&view.zen)
        } else {
            self.language.zen_cadence(&view.zen)
        };
        let feed = |short, name, state, totals, on, edit: fn(bool) -> Edit| {
            let (mark, color, detail) = feed_dot(state, phase, palette);
            let detail = if detail == P::FeedReady && name != P::ZenTimingsStart { P::FeedNumericReady } else { detail };
            let mut tip = format!("{}\n{}", self.tr(name), self.tr(detail));
            if name == P::ZenTimingsStart && matches!(state, FeedStatus::Ready | FeedStatus::Captured) && !view.timing_line.is_empty() {
                tip.push('\n');
                tip.push_str(&view.timing_line);
            }
            if name == P::ZenSensors
                && let Some(cadence) = &zen_cadence
            {
                tip.push('\n');
                tip.push_str(cadence);
            }
            if finished && let Some(totals) = totals {
                tip.push('\n');
                tip.push_str(&self.language.feed_reliability(totals));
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
            resources::dot(s, short, mark, color, tip, toggle)
        };
        let mut tip = if demo {
            format!("{}\n{}", self.tr(P::Simulated), self.tr(history_label))
        } else if setting_only || idle && history == HistoryStatus::Off {
            self.tr(P::FeedPreview).into()
        } else {
            self.tr(history_label).into()
        };
        if editable {
            tip.push_str(&format!("\n{} · {}", self.tr(P::NextRun), self.tr(if record { P::ToggleOn } else { P::NotifyOff })));
        }
        let rec = resources::dot(
            s,
            "Rec",
            rec_mark,
            rec_color,
            format!("{}\n{tip}", self.tr(P::LiveHistory)),
            editable.then(|| (record, context.callback(Message::LiveHistory))),
        );
        let feeds = StackPanel::new().orientation(Orientation::Horizontal).spacing(s.appearance.item_spacing / 3.).children((
            feed("ZT-T", P::ZenTimingsStart, view.timings, None, settings.zen_timings, Edit::Timings),
            feed("ZT-S", P::ZenSensors, view.zen.status(now), view.zen.reliability(), settings.zen_sensors, Edit::Zen),
            feed("LHM", P::LibreSensors, view.libre.status(now), view.libre.reliability(), settings.libre_sensors, Edit::Libre),
        ));
        (rec, feeds.into())
    }
}

fn recorder_dot(history: HistoryStatus, armed: bool, startup: Option<bool>, palette: &Palette) -> (Dot, Color) {
    match history {
        HistoryStatus::Writing => (Dot::Solid, palette.success),
        HistoryStatus::Failed => (Dot::Fault, palette.error),
        HistoryStatus::Opening => (Dot::Solid, palette.accent),
        HistoryStatus::Off if startup == Some(true) => (Dot::Waiting, palette.text_secondary),
        HistoryStatus::Off if startup == Some(false) => (Dot::Hollow, palette.text_secondary),
        HistoryStatus::Off | HistoryStatus::Finished if armed => (Dot::Solid, palette.accent),
        HistoryStatus::Off | HistoryStatus::Finished => (Dot::Hollow, palette.text_secondary),
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FeedPhase {
    Live,
    Calibration,
    Finished,
}

fn feed_dot(state: FeedStatus, phase: FeedPhase, palette: &Palette) -> (Dot, Color, P) {
    let finished = phase == FeedPhase::Finished;
    match state {
        FeedStatus::Off => (Dot::Hollow, palette.text_secondary, P::NotifyOff),
        FeedStatus::Waiting if finished => (Dot::Fault, palette.error, P::FeedLastUnavailable),
        FeedStatus::Waiting if phase == FeedPhase::Calibration => (Dot::Waiting, palette.text_secondary, P::FeedAfterCalibration),
        FeedStatus::Ready if phase == FeedPhase::Calibration => (Dot::Waiting, palette.text_secondary, P::FeedReadyAfterCalibration),
        FeedStatus::Ready if finished => (Dot::Waiting, palette.text_secondary, P::FeedLastReady),
        FeedStatus::Waiting => (Dot::Waiting, palette.text_secondary, P::FeedWaiting),
        FeedStatus::Unavailable => (Dot::Fault, palette.error, if finished { P::FeedLastUnavailable } else { P::FeedUnavailable }),
        FeedStatus::Delayed => (Dot::Fault, palette.error, if finished { P::FeedLastDelayed } else { P::FeedDelayed }),
        FeedStatus::Receiving => (Dot::Solid, palette.success, if finished { P::FeedLastReceiving } else { P::FeedReceiving }),
        FeedStatus::SlowCadence => (Dot::Solid, palette.warning, if finished { P::FeedLastSlowCadence } else { P::FeedSlowCadence }),
        FeedStatus::Ready => (Dot::Solid, palette.success, P::FeedReady),
        FeedStatus::Captured => (Dot::Solid, palette.success, P::FeedCaptured),
    }
}

fn settings_content(
    s: Style<'_>, language: Language, settings: &Integrations, workers: Option<&[ThreadPriority]>, editable: bool, recorder: View,
    edit: Callback<Edit>,
) -> View {
    let tr = |p| language.text(p);
    let toggle = |key, on, enabled, change: fn(bool) -> Edit| {
        let edit = edit.clone();
        switch_row(
            s,
            tr(key),
            ToggleSwitch::new().is_on(on).is_enabled(enabled).on_toggled(move |value| {
                edit.call(change(value));
            }),
        )
    };
    let enabled = editable && settings.auto_detect;
    let zen_enabled = editable && Companion::Zen.enabled(settings);
    let file_enabled = zen_enabled && settings.zen_transport == ZenTransport::File;
    let action = |key, enabled, change: fn() -> Edit| {
        let edit = edit.clone();
        s.button_when(Button::new(), tr(key), ButtonStyle::Default, enabled).on_click(move || {
            edit.call(change());
        })
    };
    let path = settings.zen_file.as_ref().map_or_else(|| tr(P::AutomaticPath).to_owned(), |p| p.display().to_string());
    let file_label =
        s.text().text(format!("{} · {path}", tr(P::SnapshotFile))).text_trimming(TextTrimming::CharacterEllipsis).tooltip(path);
    let buttons = StackPanel::new().orientation(Orientation::Horizontal).spacing(s.appearance.item_spacing).children((
        action(P::Choose, file_enabled, || Edit::Browse),
        action(P::AutomaticPath, file_enabled && settings.zen_file.is_some(), || Edit::AutomaticPath),
    ));
    let period_edit = edit.clone();
    let scope_edit = edit.clone();
    let scope_help = tr(P::SensorCollectionHelp);
    let scope = ComboBox::new()
        .automation_id("tmr-sensor-collection")
        .automation_name(tr(P::SensorCollection))
        .automation_help_text(scope_help)
        .is_enabled(editable)
        .items_source([tr(P::SensorCollectionLight).to_owned(), tr(P::SensorCollectionFull).to_owned()])
        .selected_index(usize::from(settings.sensor_scope == SensorScope::Full))
        .on_selection_changed(move |i| match i {
            Some(0) => scope_edit.call(Edit::Scope(SensorScope::Light)),
            Some(1) => scope_edit.call(Edit::Scope(SensorScope::Full)),
            _ => {}
        })
        .tooltip_with(crate::chart::chart_tooltip(scope_help));
    let period = ComboBox::new()
        .automation_name(tr(P::IntegrationInterval))
        .is_enabled(editable)
        .items_source(Integrations::INTERVALS.map(|s| format!("{s} s")))
        .selected_index(Integrations::INTERVALS.iter().position(|s| *s == settings.sample_seconds).unwrap_or(1))
        .on_selection_changed(move |i| period_edit.call(Edit::Interval(i)));
    let zen_edit = edit.clone();
    let zen_transport = ComboBox::new()
        .automation_name(tr(P::ZenTransport))
        .is_enabled(zen_enabled)
        .items_source([tr(P::SnapshotFile).to_owned(), tr(P::LocalNamedPipe).to_owned()])
        .selected_index(usize::from(settings.zen_transport == ZenTransport::NamedPipe))
        .on_selection_changed(move |i| match i {
            Some(0) => zen_edit.call(Edit::ZenTransport(ZenTransport::File)),
            Some(1) => zen_edit.call(Edit::ZenTransport(ZenTransport::NamedPipe)),
            _ => {}
        });
    let transport_edit = edit.clone();
    let transport = ComboBox::new()
        .automation_name(tr(P::LibreTransport))
        .is_enabled(enabled && settings.libre_sensors)
        .items_source(["HTTP".to_owned(), tr(P::LocalNamedPipe).to_owned()])
        .selected_index(usize::from(settings.lhm_transport == LhmTransport::NamedPipe))
        .on_selection_changed(move |i| match i {
            Some(0) => transport_edit.call(Edit::LhmTransport(LhmTransport::Http)),
            Some(1) => transport_edit.call(Edit::LhmTransport(LhmTransport::NamedPipe)),
            _ => {}
        });
    let expected_edit = edit.clone();
    let expected = ComboBox::new()
        .automation_name(tr(P::ZenExpectedInterval))
        .is_enabled(enabled && settings.zen_sensors)
        .items_source(
            std::iter::once(tr(P::MatchTmrInterval).to_owned())
                .chain(Integrations::ZEN_EXPECTED_INTERVALS.map(|s| format!("{s} s")))
                .collect::<Vec<_>>(),
        )
        .selected_index(
            settings
                .zen_expected_seconds
                .and_then(|seconds| Integrations::ZEN_EXPECTED_INTERVALS.iter().position(|s| *s == seconds))
                .map_or(0, |i| i + 1),
        )
        .on_selection_changed(move |i| expected_edit.call(Edit::ZenExpected(i)));
    let waiting = editable && settings.wait_for_feeds;
    let timeout_edit = edit.clone();
    let timeout = NumberBox::new()
        .automation_name(tr(P::FeedWaitSeconds))
        .automation_id("tmr-feed-wait-seconds")
        .is_enabled(waiting)
        .minimum(1.)
        .maximum(f64::from(u32::MAX))
        .small_change(1.)
        .spin_button_placement_mode(NumberBoxSpinButtonPlacementMode::Inline)
        .value(f64::from(settings.wait_seconds))
        .on_value_changed(move |value: Option<f64>| {
            if let Some(seconds) = value.filter(|n| (1.0..=f64::from(u32::MAX)).contains(n)) {
                timeout_edit.call(Edit::WaitSeconds(seconds.round() as u32));
            }
        });
    let label = |key| s.text().text(tr(key)).text_wrapping(TextWrapping::Wrap);
    let rows = || StackPanel::new().spacing(s.appearance.item_spacing);
    let feeds = rows().children((
        label(P::IntegrationHelp),
        toggle(P::AutoDetect, settings.auto_detect, editable, Edit::Detect),
        toggle(P::ZenTimingsStart, settings.zen_timings, enabled, Edit::Timings),
        toggle(P::ZenSensors, settings.zen_sensors, enabled, Edit::Zen),
        toggle(P::LibreSensors, settings.libre_sensors, enabled, Edit::Libre),
        label(P::IntegrationWorkerPriorityHint).automation_id("tmr-integrations-priority-hint"),
    ));
    let startup = rows().children((
        toggle(P::WaitForFeeds, settings.wait_for_feeds, editable, Edit::Wait),
        settings_row(s, label(P::FeedWaitSeconds), s.native_surface(timeout)),
        toggle(P::FailStartup, settings.fail_on_timeout, waiting, Edit::Fail),
    ));
    let mut zen = vec![keyed("transport", settings_row(s, label(P::ZenTransport), s.native_surface(zen_transport)))];
    if settings.zen_transport == ZenTransport::File {
        zen.push(keyed("file", settings_row(s, file_label, buttons)));
        zen.push(keyed("expected", settings_row(s, label(P::ZenExpectedInterval), s.native_surface(expected))));
    }
    zen.push(keyed("companion", companion::controls(s, language, Companion::Zen, settings, workers, editable, &edit)));
    let libre = rows().children((
        settings_row(s, label(P::LibreTransport), s.native_surface(transport)),
        companion::controls(s, language, Companion::Libre, settings, workers, editable, &edit),
    ));
    let controls = StackPanel::new().spacing(s.appearance.group_spacing).children((
        settings_section(s, tr(P::SensorFeeds), feeds),
        settings_section(
            s,
            tr(P::Recording),
            rows().children((
                recorder,
                settings_row(s, label(P::SensorCollection), s.native_surface(scope)),
                settings_row(s, label(P::IntegrationInterval), s.native_surface(period)),
            )),
        ),
        settings_section(s, tr(P::RunStartup), startup),
        settings_section(s, "ZenTimings", rows().keyed_children(zen)),
        settings_section(s, "LibreHardwareMonitor", libre),
    ));
    ScrollViewer::new().vertical_scroll_bar_visibility(ScrollBarVisibility::Auto).content(controls).into()
}

#[cfg(test)]
pub(super) fn fixture_controls(
    s: Style<'_>, settings: &Integrations, worker: ThreadPriority, recorder: View, edit: Callback<Edit>,
) -> View {
    settings_content(s, Language::English, settings, Some(&[worker]), true, recorder, edit)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entering_a_run_invalidates_queued_previews_and_ignores_an_in_flight_reply() {
        let mut preview = Preview::new(&Integrations::default());
        let generation = Arc::clone(&preview.generation);
        let queued = generation.load(Ordering::Relaxed);
        let zen = Companion::Zen;
        preview.checks[zen as usize].pending = Some(Instant::now());
        preview.expire_pending();
        assert_ne!(queued, generation.load(Ordering::Relaxed), "a queued read will skip provider I/O");
        assert!(preview.checks[zen as usize].pending.is_some(), "account for a read already inside the OS");
        let mut stale = preview.view.clone();
        stale.timings = FeedStatus::Ready;
        preview.complete(zen, queued, stale);
        assert_eq!(preview.view.timings, FeedStatus::Waiting);
        assert!(preview.checks[zen as usize].pending.is_none());
    }

    #[test]
    fn recorder_shows_the_saved_switch_between_runs_and_actual_writer_activity_during_a_run() {
        let mut preview = Preview::new(&Integrations::default());
        preview.last_calibration_history = Some(HistoryStatus::Failed);
        assert_eq!(preview.recorder_status(HistoryStatus::Off, false), HistoryStatus::Failed);
        assert_eq!(preview.recorder_status(HistoryStatus::Writing, true), HistoryStatus::Writing);
        preview.recorder_edited = true;
        assert_eq!(preview.recorder_status(HistoryStatus::Failed, false), HistoryStatus::Off);
        for p in [&Palette::LIGHT, &Palette::DARK] {
            for history in [HistoryStatus::Off, HistoryStatus::Finished] {
                assert_eq!(recorder_dot(history, true, None, p), (Dot::Solid, p.accent));
                assert_eq!(recorder_dot(history, false, None, p), (Dot::Hollow, p.text_secondary));
            }
            for armed in [false, true] {
                assert_eq!(recorder_dot(HistoryStatus::Opening, armed, None, p), (Dot::Solid, p.accent));
                assert_eq!(recorder_dot(HistoryStatus::Writing, armed, None, p), (Dot::Solid, p.success));
                assert_eq!(recorder_dot(HistoryStatus::Failed, armed, None, p), (Dot::Fault, p.error));
            }
        }
    }

    #[test]
    fn stopping_preserves_feed_health_and_explains_when_it_was_observed() {
        let p = &Palette::LIGHT;
        for (state, mark, color, live, ended) in [
            (FeedStatus::Receiving, Dot::Solid, p.success, P::FeedReceiving, P::FeedLastReceiving),
            (FeedStatus::SlowCadence, Dot::Solid, p.warning, P::FeedSlowCadence, P::FeedLastSlowCadence),
            (FeedStatus::Unavailable, Dot::Fault, p.error, P::FeedUnavailable, P::FeedLastUnavailable),
            (FeedStatus::Delayed, Dot::Fault, p.error, P::FeedDelayed, P::FeedLastDelayed),
            (FeedStatus::Off, Dot::Hollow, p.text_secondary, P::NotifyOff, P::NotifyOff),
        ] {
            assert_eq!(feed_dot(state, FeedPhase::Live, p), (mark, color, live));
            assert_eq!(feed_dot(state, FeedPhase::Finished, p), (mark, color, ended));
        }
        assert_eq!(feed_dot(FeedStatus::Waiting, FeedPhase::Live, p), (Dot::Waiting, p.text_secondary, P::FeedWaiting));
        assert_eq!(feed_dot(FeedStatus::Waiting, FeedPhase::Finished, p), (Dot::Fault, p.error, P::FeedLastUnavailable));
        assert_eq!(feed_dot(FeedStatus::Ready, FeedPhase::Finished, p), (Dot::Waiting, p.text_secondary, P::FeedLastReady));
    }

    #[test]
    fn startup_calibration_distinguishes_pending_sampling_from_observed_feed_health() {
        for p in [&Palette::LIGHT, &Palette::DARK] {
            let dot = |state| feed_dot(state, FeedPhase::Calibration, p);
            assert_eq!(dot(FeedStatus::Ready), (Dot::Waiting, p.text_secondary, P::FeedReadyAfterCalibration));
            assert_eq!(dot(FeedStatus::Waiting), (Dot::Waiting, p.text_secondary, P::FeedAfterCalibration));
            assert_eq!(dot(FeedStatus::Captured), (Dot::Solid, p.success, P::FeedCaptured));
            assert_eq!(dot(FeedStatus::Unavailable), (Dot::Fault, p.error, P::FeedUnavailable));
            assert_eq!(dot(FeedStatus::Off), (Dot::Hollow, p.text_secondary, P::NotifyOff));
            assert_eq!(recorder_dot(HistoryStatus::Off, false, Some(true), p), (Dot::Waiting, p.text_secondary));
            assert_eq!(recorder_dot(HistoryStatus::Off, true, Some(false), p), (Dot::Hollow, p.text_secondary));
            assert_eq!(recorder_dot(HistoryStatus::Failed, true, Some(true), p), (Dot::Fault, p.error));
        }
    }
}
