//! The native window draws the same run events as the CLI. Its header shows status, runtime, system load and machine information.
//! The command bar opens Run setup, starts or stops a test, and offers the main menu. The Run tab shows progress, throughput, results
//! and errors. Log, Plan, System, Threads and Memory show the console's sections. Compare opens saved results files.
//! A session and the demo both feed `Model`. Resource updates run on a separate timer, including when the window is idle.

mod about;
mod appearance;
mod appearance_style;
mod calibration_curve;
mod compare_files;
mod configuration;
mod cpus;
mod heatmap;
mod history;
mod integrations;
mod log_view;
mod native_theme;
mod notifications;
mod output_scroll;
mod plan_builder;
pub(crate) use notifications::PendingMaster;
mod recording_chart;
mod recording_viewer;
mod recording_wheel;
mod replay;
mod reset;
mod resources;
mod results;
mod sharing;
mod startup;
mod temperature_strip;
mod temperature_view;
use std::borrow::Cow;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

pub(crate) use appearance_style::Style;
use tmr::frontend::{ColumnAlignment, Event, Priorities, ProgressSnapshot, ProgressTracker, Run, TableData, ThreadPriority};
use tmr::language::{LANGUAGES, Language, LanguagePreference, Phrase as P, system_language};
use windows_reactor::*;

use crate::dialogs::{self, Open};
use crate::logger::{self, LogLine, LogLines};
use crate::model::history::HistoricalRun;
use crate::model::{Bar, DialogButton, FileReport, Model, Opened, Slot, Status, StepRow};
use crate::palette::brush;
use crate::perf_chart::{self, BarOrder, ChartOptions, Metric, SweepOperation};
use crate::report::{Block, Report};
use crate::settings::{Settings, Theme};
use crate::{Feed, GuiFrontend, chart, placement, recovery, update};

const SETTINGS_PAGES: [P; 4] = [P::GeneralSettings, P::RunNotifications, P::Integrations, P::Appearance];
/// Includes the track's two hairlines around the 24 px chart button.
const PROGRESS_HEIGHT: f64 = 26.0;
/// The window's clock: the waiter returns at least this often while the session runs
const TICK: Duration = Duration::from_millis(500);
/// The rows and error lines drawn, the newest: a night's run has thousands, and every redraw builds the ones drawn. Every row drawn opens
/// its report: the model keeps as many.
const SHOWN: usize = crate::model::REPORTS_KEPT;
/// The log lines the Log tab draws, the newest, in their order (TODO 109)
const LOG_SHOWN: usize = 1_000;

fn system_panel_width(window: f64, style: Style<'_>) -> f64 {
    let header = window - 2. * style.appearance.outer_margin;
    let beside_controls = header - resources::controls_width(style) - 2. * style.appearance.group_spacing - 1.; // divider
    (header * 0.45).min(beside_controls).max(0.)
}

/// The title bar's icon (TODO 7), the exe's own (`main`'s, crates/tmr-app/tmr.ico for tmr.exe). WinUI's AppWindow takes an icon only as an
/// .ico file's path, so it is written once to the temp directory; `None` when it can't be, and the window keeps Windows' default.
fn icon_path() -> Option<&'static str> {
    static PATH: OnceLock<Option<String>> = OnceLock::new();
    PATH.get_or_init(|| {
        let folder = if tmr::home::elevated() { tmr::home::dir().join(tmr::settings_file::FOLDER) } else { std::env::temp_dir() };
        let path = folder.join("tmr-icon.ico");
        tmr::atomic_file::write(&path, crate::ICON.get()?).ok()?;
        Some(path.to_string_lossy().into_owned())
    })
    .as_deref()
}

pub(crate) enum Message {
    #[cfg(test)]
    FixtureResults(ui_fixture::ResultsAction),
    CalibrationCurve(calibration_curve::Action),
    Recording(recording_viewer::Action),
    Share(sharing::Action),
    PickerStarted,
    PickerFinished(Box<Message>),
    CompanionLaunch(Arc<logger::DesktopLaunch>, Vec<String>),
    Feed(Box<Batch>),
    DemoTick(u64),
    DemoSpeed(String),
    NotificationMaster(Option<u64>, bool),
    DemoSoundsFinished {
        generation: u64,
        failed: bool,
    },
    ExitDemo,
    ToggleConfig,
    ToggleRounding,
    PlanBuilder(plan_builder::Edit),
    TemperatureSource(temperature_strip::TemperatureSource),
    ToggleTemperatureScrolling,
    Preset(&'static str, String),
    MemoryMode(Option<configuration::MemoryMode>),
    MemoryAmount(configuration::MemoryMode, Option<f64>),
    Host(Box<tmr::frontend::preflight::Host>),
    ReadCpuSource(u64),
    CpuSource(u64, Box<cpus::Source>),
    CpuSlider(cpus::SliderKind, usize),
    LoadSample(tmr::system_load::SystemMonitor, tmr::system_load::SystemLoad),
    Meters(Option<usize>),
    OpenWordBits,
    Start,
    Stop,
    /// The parameters box's text, as typed
    Args(String),
    /// The large-page dialog's answer, by the button that closed it (`Model::answer_large_pages`): its primary, its secondary (4 KiB
    /// pages this time), else its close button, Esc or nothing, which quit
    LargePages(ContentDialogResult),
    /// The grant's radio buttons' selection, none when the control has none
    LargePageTarget(Option<usize>),
    /// The second dialog's answer, after a broad pick: its secondary button grants; its primary button (the first, and focused) and Esc,
    /// the default, go back to the first dialog
    LargePageBroad(ContentDialogResult),
    /// A DIMM chosen in the system panel's selector: its menu item
    Dimm(String),
    /// A results row clicked: its report opens beside the list, or closes when it is open (TODO 109)
    Open(Opened),
    SelectResult(Opened),
    ToggleSteps,
    EscapeReport,
    ExpandResults(bool),
    /// The report's close button
    Close,
    ToggleReportText,
    TogglePerfChart,
    PerfMetric(Option<Metric>),
    SweepOperation(SweepOperation),
    ChartOrder(BarOrder),
    PerformanceWidth(f64),
    CopyOutput,
    ClearCopyFeedback,
    /// A tab chosen: its label
    Tab(Option<String>),
    ToggleLogSelection,
    /// Load config: the Open dialog, for a config to go into the parameters box (TODO 109)
    LoadConfig,
    /// The config the Open dialog gave, none when it was cancelled
    ConfigChosen(Result<Vec<PathBuf>, String>),
    /// Run again, once the session is over: the window closes, and tmr.exe starts again with the box's parameters (TODO 109)
    RunAgain,
    /// The Compare tab's Choose…: the Open dialog, for one of its files
    Choose(Slot),
    Chosen(Slot, Result<Vec<PathBuf>, String>),
    ToggleCompareFiles,
    /// Choose a group of saved results in the same Open dialog.
    ChooseFiles,
    ChosenFiles(Result<Vec<PathBuf>, String>),
    /// Its This run: the run's own results file, once saved
    ThisRun(Slot),
    ClearSlot(Slot),
    CopyComparePath(Slot, compare_files::PathPart),
    ShareCompareResult(Slot),
    InspectFile(Slot),
    Inspected(u64, Result<Box<HistoricalRun>, String>),
    HistoryPage(usize),
    BackToLive,
    MakeBaseline(Slot),
    /// Report for the selected results files.
    Compared(u64, Result<Box<FileReport>, String>),
    /// The chart's ▾: shown or hidden, which `window.json` keeps (TODO 109)
    Chart,
    /// The selected main menu item's label
    Menu(String),
    /// A file or a folder opened, or why the shell couldn't
    Opened(Result<(), String>),
    /// The ••• menu's Sanitize, or with `true` its Sanitize one file: the results file or the log the Open dialog gave, none when it was
    /// cancelled
    SanitizeChosen(bool, Result<Vec<PathBuf>, String>),
    /// The pair sanitized, or the one file alone, on a pool thread: what it wrote and replaced, or why it wrote nothing
    /// (`tmr::sanitize::sanitize`, `sanitize_single`)
    Sanitized(Result<String, String>),
    SanitizedClosed,
    CopyBuildInfo(String),
    ClosePanel(Panel),
    Language(Option<usize>),
    LiveHistory(bool),
    KeepEachRun(bool),
    KeepLanguage,
    AutoUpdate(bool),
    CheckVersion,
    Version(update::Status),
    Previous(Option<Box<recovery::Observation>>),
    PreviousFile(bool),
    DismissPrevious,
    SettingsPage(Option<String>),
    Priority(PriorityEdit),
    Appearance(appearance::Edit),
    ResetSettings(reset::Action),
    Integration(integrations::Edit),
    IntegrationPreview(tmr::frontend::Companion, u64, Box<tmr::frontend::HardwareView>),
    Notification(notifications::Edit),
    CancelPower,
    DismissActionNotice,
    PowerTick,
    StartOnOpen(bool),
    OpenAtSignIn(bool),
    AllowAdmin(bool),
    AllowUnprotected(bool),
    CheckUnprotected,
    UnprotectedChecked(Result<Option<bool>, String>),
    AdminAnswer(ContentDialogResult),
    SaveCalibration(ContentDialogResult),
    KeepSerials(bool),
    Scheme(ColorScheme),
    Size(WindowSize),
    Placement(WindowPlacement),
    CaptionApplied(Caption),
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub(crate) struct Caption {
    colours: Option<(Color, Color)>,
    revision: u64,
}

/// What the window waits on: the session's feed, and the warnings and errors it logs
pub(crate) struct Feeds {
    events: Receiver<Feed>,
    log: LogLines,
}

/// What a wait on the feed brought: everything queued (nothing, at a tick), where the suite stood then and what WHEA reported, the lines
/// logged and how many of them the logger dropped so far, and the feeds, back for the next wait. `closed` when the session's thread is
/// gone.
pub(crate) struct Batch {
    feed: Vec<Feed>,
    snapshot: Option<ProgressSnapshot>,
    whea: Vec<String>,
    log: Vec<LogLine>,
    dropped: u64,
    feeds: Feeds,
    closed: bool,
}

impl Feed {
    /// The suite's progress, when this is the suite's start
    fn progress(&self) -> Option<Arc<ProgressTracker>> {
        match self {
            Feed::Event(Event::Run(Run::SuiteStarted { progress, .. })) => Some(Arc::clone(progress)),
            _ => None,
        }
    }
}

pub(crate) struct Window {
    model: Model,
    demo: Option<replay::Demo>,
    demo_generation: u64,
    load: tmr::system_load::SystemLoad,
    settings_pending: bool,
    language: Language,
    launch_language: Option<LanguagePreference>,
    windows_language: Option<Language>,
    version: update::Status,
    previous: Option<Box<recovery::Observation>>,
    start_after_recovery_check: bool,
    desktop_companion_launch: bool,
    desktop_launch_report: Option<Arc<logger::DesktopLaunch>>,
    config_open: bool,
    rounding_open: bool,
    /// Selecting or saving the next plan can replace the recipe without changing its config= argument.
    next_plan_selected: bool,
    plan_builder: plan_builder::Builder,
    compare_files_open: bool,
    temperature_source: temperature_strip::TemperatureSource,
    live_results_layout: LiveResultsLayout,
    cpu_setup: cpus::Setup,
    /// The logger's window side, between runs (TODO 109): the logger is the process's, and a run's waiter holds this while it runs
    log: Option<LogLines>,
    tab: Tab,
    output: OutputViews,
    performance_scroll: ElementRef<ScrollView>,
    performance_width: f64,
    history: Option<history::Inspection>,
    history_load: history::FileLoad,
    /// Brief clipboard feedback beside the same output. Replacing or dropping its timer cancels the old message.
    copy_feedback: Option<(P, ComponentTimer)>,
    about_copy_feedback: Option<P>,
    panel: Option<Panel>,
    menu_focus: ElementRef<Button>,
    word_bits_focus: ElementRef<Button>,
    panel_close_focus: ElementRef<Button>,
    settings_page: P,
    settings_save_error: Option<String>,
    appearance_page: appearance::Page,
    reset: reset::State,
    initial_client_size: (f64, f64),
    initial_placement: Option<WindowPlacement>,
    last_placement: Option<WindowPlacement>,
    applied_caption: Option<Caption>,
    caption_pending: bool,
    integration_preview: integrations::Preview,
    notifications: notifications::Page,
    _app_notifications: Option<tmr::session::AppNotifications>,
    power_countdown: Option<(tmr::power_actions::PowerAction, u64)>,
    last_action_message: Option<String>,
    power_timer: Option<ComponentTimer>,
    startup_registered: bool,
    startup_error: Option<String>,
    launch_allows_admin: bool,
    /// A window that isn't elevated is checking Allow unprotected locations as administrator (`Message::CheckUnprotected`)
    checking_unprotected: bool,
    admin_answer: Option<mpsc::SyncSender<bool>>,
    calibration_curve: calibration_curve::Page,
    recorder_viewer: recording_viewer::Page,
    sharing: sharing::Page,
    live_recording: Option<(String, PathBuf)>,
    calibration_question: Option<(String, mpsc::SyncSender<bool>)>,
    calibration_stopping: bool,
    calibration_progress: Option<(Arc<ProgressTracker>, tmr::frontend::HardwareView)>,
    /// The ••• menu's Sanitize came back: its dialog is open with what it wrote, or why it wrote nothing, until it closes
    sanitized: Option<Result<String, String>>,
    /// `window.json`'s (TODO 109): the chart shown or hidden, the theme, the parameters, the size and where the window is
    settings: Settings,
    native_theme: native_theme::NativeTheme,
    dark: bool,
    width: f64,
    /// The priority this thread, the UI's, was last set to (`follow_priority`): normal as it starts
    priority: ThreadPriority,
}

/// Pages which occupy the client area while the dashboard stays mounted underneath.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Panel {
    Settings,
    About,
    WordBits,
    Recording,
}

/// The window's tabs (TODO 109): Run, the one it opens on, then the log, the console's startup sections, and Compare
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tab {
    Run,
    Log,
    Plan,
    System,
    Threads,
    Memory,
    Compare,
}

impl Tab {
    const ALL: [Tab; 7] = [Tab::Run, Tab::Log, Tab::Plan, Tab::System, Tab::Threads, Tab::Memory, Tab::Compare];

    fn label(self, language: Language) -> &'static str {
        language.text(match self {
            Tab::Run => P::TabRun,
            Tab::Log => P::TabLog,
            Tab::Plan => P::TabPlan,
            Tab::System => P::TabSystem,
            Tab::Threads => P::TabThreads,
            Tab::Memory => P::TabMemory,
            Tab::Compare => P::TabCompare,
        })
    }
}

/// Tab changes keep the presentation and frozen text of each report. Replacing its data invalidates just that report.
#[derive(Default)]
struct ReportView {
    text: Option<ReportSnapshot>,
    chart: bool,
    metric: Option<Metric>,
    options: ChartOptions,
}

impl ReportView {
    fn chart_options(&self, operations: &[SweepOperation]) -> ChartOptions {
        let operation = self.options.operation;
        ChartOptions { operation: if operations.contains(&operation) { operation } else { SweepOperation::All }, ..self.options }
    }
}

#[derive(Default)]
struct OutputViews {
    reports: [ReportView; Tab::ALL.len()],
    /// The final summary keeps its presentation and metric while the reader visits individual steps.
    summary: ReportView,
    steps_hidden: bool,
    log: log_view::LogScroll,
    results: results::ResultScroll,
}

/// An explicit expansion lasts while browsing steps. A chart opened on the dashboard returns there when closed.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
enum LiveResultsLayout {
    #[default]
    Dashboard,
    Expanded,
    Chart,
}

impl LiveResultsLayout {
    fn chart(&mut self, open: bool) {
        if *self != Self::Expanded {
            *self = if open { Self::Chart } else { Self::Dashboard };
        }
    }
}

/// The window's size as it opens the first time, before `window.json` has one
const WIDTH: f64 = 860.0;
const HEIGHT: f64 = 960.0;

/// The run button's width: it says Start, Stop, Stopping…, Finishing… or Run again, and keeps its place
const RUN_BUTTON: f64 = 112.0;

/// `--start`, which the window takes out of its parameters: it starts the run as it opens (TODO 109), as Run again asks
pub(crate) const START: &str = "--start";

/// Waits on a thread-pool thread for the feed, up to `TICK`, then returns everything queued as one message, with where the suite stands
/// then and the lines logged. An empty wait still advances the window's clock.
/// Re-armed from `update` after each delivery, so there is one waiter at a time, and the feeds travel with it. Each wait sets its pool
/// thread to the window's `priority`, and leaves it there (TODO 7): with a worker on every logical CPU, a pool thread at Normal waits for
/// Windows' starvation boost before it even starts the task, and the window's figures froze for 6-10 s at a time while its own thread
/// answered in milliseconds. Raised inside the task and put back after, the next task started low again. The pool reuses the thread
/// for the next wait, so it stays ready; once the window is at Normal again, so is the waiter's next thread.
fn listen(feeds: Feeds, progress: Option<Arc<ProgressTracker>>, priority: ThreadPriority, context: &ComponentContext<Window>) {
    context.spawn_background(move |_| {
        let _ = priority.apply();
        let mut feed = Vec::new();
        let closed = match feeds.events.recv_timeout(TICK) {
            Ok(first) => {
                feed.push(first);
                feed.extend(feeds.events.try_iter());
                false
            }
            Err(RecvTimeoutError::Timeout) => false,
            Err(RecvTimeoutError::Disconnected) => true,
        };
        // From this batch's start, when it is in it. The WHEA lines are the window's to show: the CLI's ticker, which takes them otherwise,
        // isn't running.
        let progress = progress.or_else(|| feed.iter().find_map(Feed::progress));
        let (snapshot, whea) = progress.map_or((None, Vec::new()), |p| (p.snapshot(), p.take_whea_descriptions()));
        let (log, dropped) = feeds.log.take();
        Message::Feed(Box::new(Batch { feed, snapshot, whea, log, dropped, feeds, closed }))
    });
}

impl Window {
    fn tr(&self, phrase: P) -> &'static str {
        self.language.text(phrase)
    }

    fn language_offer(&self) -> Option<Language> {
        if self.launch_language.is_some() {
            return None;
        }
        self.settings.language.offer_windows(self.settings.language_windows, self.windows_language)
    }

    fn select_language(&mut self, preference: LanguagePreference) {
        self.launch_language = None;
        self.settings.language = preference;
        self.settings.language_windows = match preference {
            LanguagePreference::Fixed(_) => self.windows_language,
            LanguagePreference::System => None,
        };
        self.language = preference.resolve(self.windows_language);
        self.save_settings();
    }

    fn check_version(&mut self, context: &ComponentContext<Self>) {
        if !matches!(self.version, update::Status::Checking) {
            self.version = update::Status::Checking;
            context.spawn_background(|_| Message::Version(update::check()));
        }
    }

    fn start_desktop_companions(&mut self, context: &ComponentContext<Self>) {
        if !cfg!(test) && tmr::companion_startup::enabled(&self.settings.integrations) {
            let integrations = self.settings.integrations.clone();
            let worker = self.settings.priorities.worker;
            let launch = Arc::new(logger::DesktopLaunch::default());
            self.desktop_launch_report = Some(Arc::clone(&launch));
            context.spawn_background(move |_| {
                let report = tmr::companion_startup::open_window(&integrations, worker);
                launch.completed(&report);
                Message::CompanionLaunch(launch, report)
            });
        }
    }

    fn bind_desktop_launch(&mut self) -> Option<Arc<logger::DesktopLaunch>> {
        let launch = self.desktop_launch_report.take()?;
        launch.start_run(self.model.log_path.is_some());
        Some(launch)
    }

    fn style(&self) -> Style<'_> {
        let vibrance = if placement::high_contrast() { 0 } else { self.settings.vibrance };
        Style::with_vibrance(self.settings.active_appearance(), self.dark, vibrance)
            .with_bar_options(self.settings.bar_labels_outside, self.settings.bar_edge_highlight)
    }

    /// Runs the parameters box's command line on the session's own thread, its events to the window's feed. The log file opens now, with
    /// the window's logger, so its name pairs with the run's results.
    fn start(&mut self, context: &ComponentContext<Self>, save_parameters: bool) {
        tmr::session::cancel_pending_power();
        self.clear_output_view();
        self.model.prepare_run(self.feeds_awaiting_discovery());
        self.integration_preview.expire_pending();
        if save_parameters && self.plan_builder.applied_draft().is_none() {
            self.settings.parameters = Some(self.model.saved_parameters());
            self.save_settings();
        }
        self.start_after_recovery_check = false;
        self.next_plan_selected = false;
        self.integration_preview.feeds_edited = false;
        self.integration_preview.recorder_edited = false;
        self.integration_preview.last_calibration_history = None;
        self.config_open = false;
        // A run as a new process's first (TODO 109): the last run's settings, stamp and stop cleared, then a log file of its own
        tmr::session::reset_run();
        self.live_recording = Some((tmr::frontend::run_id(), tmr::logfile::path()));
        let log = self.log.take().unwrap_or_else(logger::install);
        let mut args = self.model.command();
        let gate = self.notifications.start_run();
        // Only the process flag, the protected Settings switch or this launch's answer supplies consent. The parameter box is saved.
        tmr::session::take_admin_flag(&mut args);
        if self.launch_allows_admin || tmr::home::window_consent() {
            args.push("--allow-admin".into());
        }
        // No log file under record=off in the box (TODO 105), as the console has none
        self.model.log_path = tmr::logfile::wanted(&args).then(|| {
            let path = tmr::logfile::path();
            logger::open_log_file(&path);
            path
        });
        let launch = self.bind_desktop_launch();
        let worker_launch = launch.clone();
        let (tx, rx) = mpsc::channel();
        let fe = Arc::new(GuiFrontend { feed: tx.clone(), transcript: Some(log.transcript()) });
        // Serials kept in the Settings dialog: the run keeps them, as --serials does; off, the default, it leaves them out (TODO 105)
        if self.settings.keep_serials && !args.iter().any(|arg| arg == "--serials") {
            args.push("--serials".to_string());
        }
        let applied = self.plan_builder.applied_draft();
        let session = std::thread::Builder::new().name("tmr-engine".to_string()).spawn(move || {
            let result = tmr::session::run_with_applied_plan(args, fe, Some(gate), applied).map_err(|e| {
                // In the log file, as the CLI has it; the window shows it as the session's end
                log::error!(target: tmr::logfile::FILE_ONLY_TARGET, "{e}");
                e.to_string()
            });
            logger::DesktopLaunch::end_run(worker_launch.as_deref());
            crate::session_ended(&result);
            // The window closed: the run is over all the same
            let _ = tx.send(Feed::Ended(result));
        });
        match session {
            Ok(session) => {
                crate::session_started(session);
                self.model.start();
                listen(Feeds { events: rx, log }, None, self.priority, context);
            }
            // As calibrate()'s: the logger's side waits for the next run, and the log file is done with
            Err(e) => {
                self.notifications.run_ended();
                self.log = Some(log);
                logger::DesktopLaunch::end_run(launch.as_deref());
                tmr::logfile::close();
                self.model.ended(Err(format!("the engine's thread didn't start: {e}")));
            }
        }
    }

    /// The ••• menu's Calibrate (TODO 110): `--calibrate-all` on a thread of its own, the caches then the seal's width (the fastest
    /// here, which `seal-width=auto` takes), as the console runs it, what it writes and logs in the Log tab and a log file of its own; it
    /// asks before replacing either stored measurement, and the position line says how it did. Before a run the info line says
    /// the new one once it ends; after one it keeps that run's facts, and Run again reads the new one. Start waits for it.
    fn calibrate(&mut self, context: &ComponentContext<Self>) {
        self.calibration_curve.reset();
        self.clear_output_view();
        self.integration_preview.expire_pending();
        self.integration_preview.recorder_edited = false;
        self.integration_preview.last_calibration_history = None;
        self.start_after_recovery_check = false;
        tmr::session::reset_run();
        let log = self.log.take().unwrap_or_else(logger::install);
        let path = tmr::logfile::calibration_path();
        logger::open_log_file(&path);
        self.model.log_path = Some(path);
        let launch = self.bind_desktop_launch();
        let worker_launch = launch.clone();
        let (tx, rx) = mpsc::channel();
        let transcript = log.transcript();
        let exe = self.model.command().first().cloned().unwrap_or_else(|| "tmr.exe".to_string());
        let mut line = vec![exe, "--calibrate-all".to_string()];
        // Serials kept in the Settings dialog: in what it shows and logs, as start()'s run has them (TODO 105)
        if self.settings.keep_serials {
            line.push("--serials".to_string());
        }
        let allow_admin = self.launch_allows_admin || tmr::home::window_consent();
        let frontend = GuiFrontend { feed: tx.clone(), transcript: None };
        self.notifications.start_run();
        let progress = Arc::new(ProgressTracker::new());
        let initial_feeds = self.feeds_awaiting_discovery();
        let worker_progress = Arc::clone(&progress);
        let calibration = std::thread::Builder::new().name("tmr-calibrate".to_string()).spawn(move || {
            if let Err(e) = tmr::session::authorize_run(allow_admin, &frontend) {
                logger::DesktopLaunch::end_run(worker_launch.as_deref());
                let _ = tx.send(Feed::Calibrated(Err(e.to_string())));
                return;
            }
            let mut out = logger::TranscriptWriter::new(transcript);
            let result = tmr::commands::calibrate(
                &line,
                &mut out,
                &mut |q| frontend.confirm_calibration(q),
                &worker_progress,
                Some(&crate::WINDOW_CLOSED_NORMALLY),
            )
            .map_err(|e| e.to_string());
            out.finish();
            logger::DesktopLaunch::end_run(worker_launch.as_deref());
            let _ = tx.send(Feed::Calibrated(result));
        });
        match calibration {
            Ok(worker) => {
                *crate::CALIBRATION.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(worker);
                self.calibration_stopping = false;
                self.calibration_progress = Some((progress, initial_feeds));
                self.model.calibration_started();
                listen(Feeds { events: rx, log }, None, self.priority, context);
            }
            Err(e) => {
                self.notifications.run_ended();
                self.log = Some(log);
                logger::DesktopLaunch::end_run(launch.as_deref());
                tmr::logfile::close();
                self.model.calibration_ended(Err(format!("its thread didn't start: {e}")));
            }
        }
    }

    fn take(&mut self, batch: Batch, context: &ComponentContext<Self>) {
        let Batch { feed, snapshot, whea, log, dropped, feeds, closed } = batch;
        let mut ended = false;
        for item in feed {
            match item {
                Feed::Event(event) => self.model.apply(event),
                Feed::Ask { question, reply } => self.model.ask_large_pages(question, reply),
                Feed::AskAdmin(reply) => self.admin_answer = Some(reply),
                Feed::SaveCalibration { question, reply } => {
                    if self.calibration_stopping {
                        let _ = reply.send(false);
                    } else {
                        self.calibration_question = Some((question, reply));
                    }
                }
                Feed::Ended(result) => {
                    self.model.ended(result);
                    ended = true;
                }
                Feed::Calibrated(result) => {
                    self.model.calibration_ended(result);
                    self.model.refresh_stored_calibration();
                    ended = true;
                }
            }
        }
        self.model.logged(log, dropped);
        self.model.tick(snapshot, whea);
        if closed && !ended {
            // A panic ends the thread before it says how it went (a release build aborts). Whose thread: the window's own calibration's
            // feed is the only one read while the box takes parameters (before a run, or after one); a session's is read with it not
            if self.model.takes_parameters() {
                self.model.calibration_ended(Err("its thread ended without a result: the log file has why".to_string()));
            } else {
                self.model.ended(Err("the session's thread ended without a result: the log file has why".to_string()));
            }
            ended = true;
        }
        // Raised at setup's selection, normal again as the session ends: here, as the model changes it, and before the log file closes
        self.follow_priority();
        if ended {
            if let Some((progress, _)) = self.calibration_progress.take() {
                self.integration_preview.last_calibration_history = Some(progress.hardware_view().history);
            }
            self.notifications.run_ended();
            // The lines logged since the waiter took the batch's, the priority's line among them: this run's Log tab's, not the next's
            let (log, dropped) = feeds.log.take();
            self.model.logged(log, dropped);
            // The run's log file is done with, and the logger's side waits for the next run (TODO 109)
            tmr::logfile::close();
            self.log = Some(feeds.log);
            if self.settings_pending {
                self.save_settings();
            }
        } else {
            listen(feeds, self.model.progress().cloned(), self.priority, context);
        }
    }

    /// During a run, the window follows the workers (Above normal by default) or takes its separately configured priority.
    /// The model restores Normal when the session ends. Report each change once, including any failure.
    fn follow_priority(&mut self) {
        let wanted = self.model.window_priority();
        if wanted == self.priority {
            return;
        }
        // While a run is on, its outcome is a line of the run's output, the Log tab's and the log file's, beside the Workers line (TODO 7);
        // back to Normal as the session ends, only the debug log says so
        let line = match wanted.apply() {
            Ok(()) => format!("🪟  Window: {wanted} priority ({}), with its feed's thread", wanted.win32_name()),
            Err(e) => {
                self.model.errors.push(format!("The window's thread at {wanted} priority: {e}"));
                format!("⚠️  Window: {wanted} priority ({}) not set (window-priority=): {e}", wanted.win32_name())
            }
        };
        if self.model.session_over() {
            log::debug!("{line}");
        } else {
            tmr::logfile::write_text(&format!("{line}\n"));
            self.model.log.push(line);
        }
        self.priority = wanted;
    }

    /// Writes `window.json`, or says in the errors list why it couldn't
    fn save_settings(&mut self) {
        if !self.settings_writable() {
            self.settings_pending = true;
            return;
        }
        self.settings_pending = false;
        let result = self.settings.save();
        self.record_settings_save(result);
    }

    /// Keep the latest save failure visible in Settings, including while its page is scrolled.
    fn record_settings_save(&mut self, result: Result<(), String>) -> bool {
        self.settings_save_error = result.err();
        if let Some(error) = &self.settings_save_error {
            self.model.errors.push(format!("{} · {error}", self.tr(P::SettingsSaveFailed)));
        }
        self.settings_save_error.is_none()
    }

    fn observe_placement(&mut self, placement: WindowPlacement) {
        // Keep reset defaults until the restored geometry actually changes again.
        if self.last_placement != Some(placement) {
            self.last_placement = Some(placement);
            self.settings.position = Some((placement.x, placement.y));
            self.settings.maximized = placement.maximized;
            if let Some(size) = placement::client_size(placement) {
                self.settings.size = Some(size);
                self.settings.frame_size = Some((placement.width, placement.height));
            }
        }
    }

    fn settings_writable(&self) -> bool {
        self.demo.is_some() || (self.model.takes_parameters() && !self.model.calibrating())
    }

    /// Read the selected results on a pool thread while the file pickers remain available.
    fn compare(&mut self, context: &ComponentContext<Self>) {
        self.sharing.generation = self.sharing.generation.wrapping_add(1);
        self.forget_closed_archives();
        self.history_load.cancel();
        let view = &mut self.output.reports[Tab::Compare as usize];
        view.chart = true;
        view.text = None;
        if self.model.compare.expanded.is_none() {
            view.metric = None;
            view.options.operation = SweepOperation::All;
        }
        self.copy_feedback = None;
        if let Some((generation, selection)) = self.model.compare.next() {
            let archives = self.archives_in_selection();
            context.spawn_background(move |_| {
                let _archives = archives;
                let result = crate::model::compare(&selection).map(Box::new);
                Message::Compared(generation, result)
            });
        }
    }

    /// Dispatch a main menu action. Opening a file or folder runs on a background thread.
    fn menu(&mut self, label: &str, context: &ComponentContext<Self>) {
        let Some(action) = MENU_ACTIONS.into_iter().find(|&key| self.tr(key) == label) else { return };
        let path = match action {
            P::Demo if self.demo.is_some() || self.can_edit() => {
                self.start_demo(context);
                None
            }
            P::LiveHistory => {
                self.recorder_action(recording_viewer::Action::Latest, context);
                None
            }
            P::OpenLog => self.model.log_path.clone(),
            P::OpenLogs => Some(tmr::home::logs()),
            P::OpenResults => self.model.results_path().map(PathBuf::from),
            P::OpenResultsFolder => Some(tmr::home::results()),
            P::Calibrate if self.can_edit() => {
                self.calibrate(context);
                None
            }
            P::Sanitize | P::SanitizeSingle => {
                let single = action == P::SanitizeSingle;
                let ask = Open {
                    title: if single {
                        "Sanitize one file: a results file or a log, alone, its pair not looked for"
                    } else {
                        "Sanitize: a run's results file or its log, either names the pair"
                    },
                    filters: vec![("TMR results and logs", "*.json;*.log")],
                    folder: tmr::home::results(),
                    multiple: false,
                };
                dialogs::open(context, ask, move |paths| Message::SanitizeChosen(single, paths));
                None
            }
            P::Settings => {
                if let Some(current) = system_language() {
                    self.windows_language = Some(current);
                    self.language = self.launch_language.unwrap_or(self.settings.language).resolve(Some(current));
                    if self.launch_language.is_none() && matches!(self.settings.language, LanguagePreference::Fixed(_)) {
                        self.settings.language_windows.get_or_insert(current);
                    }
                }
                self.panel = Some(Panel::Settings);
                if self.settings_page == P::GeneralSettings {
                    self.refresh_startup();
                }
                if self.settings_page == P::Appearance {
                    self.appearance_page.open(context);
                }
                if self.settings_page == P::RunNotifications && self.demo.is_none() {
                    self.notifications.open();
                }
                None
            }
            P::About => {
                self.panel = Some(Panel::About);
                None
            }
            _ => None,
        };
        if let Some(path) = path {
            context.spawn_background(move |_| Message::Opened(dialogs::shell_open(path)));
        }
    }
}

/// The Open dialog's filter for results files
const RESULTS_FILES_PATTERN: &str = "*.json;*.log;*.zip";

const MENU_ACTIONS: [P; 11] = [
    P::Demo,
    P::OpenLog,
    P::OpenLogs,
    P::OpenResults,
    P::OpenResultsFolder,
    P::LiveHistory,
    P::Calibrate,
    P::Sanitize,
    P::SanitizeSingle,
    P::Settings,
    P::About,
];

/// The window's size and place, as it closes, into `window.json` (TODO 109): the next window opens as this one was
impl Drop for Window {
    fn drop(&mut self) {
        tmr::session::cancel_run_power();
        if let Some(placement) = placement::take_closing_placement() {
            self.observe_placement(placement);
        }
        if self.model.calibrating() {
            tmr::request_stop();
        }
        if self.settings_writable() {
            let _ = self.settings.save();
        } else if let Err(error) = self.settings.save_appearance() {
            log::warn!("Could not save GUI appearance on close: {error}");
        }
    }
}

impl Component for Window {
    type Input = (Vec<String>, Option<LanguagePreference>, PendingMaster);
    type Message = Message;

    fn create((args, requested, pending_master): &Self::Input, context: &ComponentContext<Self>) -> Self {
        crate::window_opened();
        tmr::frontend::WindowsVersion::detect();
        tmr::runtime_versions::capture_vc();
        tmr::runtime_versions::capture_gui(crate::runtime_version::windows_app_runtime_version);
        let (mut settings, problems) = Settings::load();
        settings.allow_admin = tmr::home::window_consent();
        settings.allow_unprotected = tmr::home::unprotected_consent();
        let windows_language = system_language();
        if requested.is_none() && matches!(settings.language, LanguagePreference::Fixed(_)) && settings.language_windows.is_none() {
            settings.language_windows = windows_language;
        }
        let demo = args.iter().any(|arg| arg == "--demo");
        let start = args.iter().any(|arg| arg == START);
        let check = settings.auto_update && !args.iter().any(|arg| arg == "--no-update-check");
        let mut args: Vec<String> =
            args.iter().filter(|arg| *arg != START && *arg != "--demo" && *arg != "--no-update-check").cloned().collect();
        let launch_allows_admin = tmr::session::take_admin_flag(&mut args);
        let idle_launch = args.len() <= 1;
        let (args, app_launch) = initial_plan(args, settings.parameters.as_deref());
        let mut model = Model::new(&args);
        // The cache calibration a run finds, from tmr-cfg.json (TODO 110): the info line says it before Start
        model.refresh_stored_calibration();
        // Before Start there is no log file to take them, and maybe no console
        model.errors.extend(problems.into_iter().map(|problem| format!("window.json: {problem}")));
        let initial_client_size = settings.size.unwrap_or((WIDTH, HEIGHT));
        let initial_placement = placement::initial(settings.position, initial_client_size, settings.frame_size, settings.maximized);
        let dark = settings.theme == Theme::Dark;
        let priority = ThreadPriority::Normal;
        let notifications = notifications::Page::load(pending_master.clone());
        let app_notifications = (!cfg!(test) && !demo && app_launch).then(|| notifications.app_started());
        let mut window = Self {
            model,
            demo: None,
            demo_generation: 0,
            load: Default::default(),
            settings_pending: false,
            language: requested.unwrap_or(settings.language).resolve(windows_language),
            windows_language,
            launch_language: *requested,
            version: Default::default(),
            previous: None,
            start_after_recovery_check: settings.start_on_open && !start && !demo,
            desktop_companion_launch: idle_launch && !start && !demo,
            desktop_launch_report: None,
            config_open: false,
            rounding_open: false,
            next_plan_selected: false,
            plan_builder: Default::default(),
            compare_files_open: false,
            temperature_source: Default::default(),
            live_results_layout: LiveResultsLayout::Dashboard,
            cpu_setup: Default::default(),
            log: None,
            tab: Tab::Run,
            output: Default::default(),
            performance_scroll: ElementRef::new(),
            performance_width: 0.,
            history: None,
            history_load: Default::default(),
            copy_feedback: None,
            about_copy_feedback: None,
            panel: None,
            menu_focus: ElementRef::new(),
            word_bits_focus: ElementRef::new(),
            panel_close_focus: ElementRef::new(),
            settings_page: P::GeneralSettings,
            settings_save_error: None,
            appearance_page: Default::default(),
            reset: Default::default(),
            initial_client_size,
            initial_placement,
            last_placement: None,
            applied_caption: None,
            caption_pending: false,
            integration_preview: integrations::Preview::new(&settings.integrations),
            notifications,
            _app_notifications: app_notifications,
            power_timer: None,
            power_countdown: None,
            last_action_message: None,
            startup_registered: false,
            startup_error: None,
            launch_allows_admin,
            checking_unprotected: false,
            admin_answer: None,
            calibration_curve: Default::default(),
            recorder_viewer: Default::default(),
            sharing: Default::default(),
            live_recording: None,
            calibration_question: None,
            calibration_stopping: false,
            calibration_progress: None,
            sanitized: None,
            settings,
            native_theme: Default::default(),
            dark,
            width: initial_client_size.0,
            priority,
        };
        resources::sample(tmr::system_load::SystemMonitor::subscribe(), Duration::ZERO, context);
        context.spawn_background(|_| Message::Host(Box::new(tmr::frontend::preflight::Host::detect())));
        if check {
            window.check_version(context);
        }
        context.spawn_background(|_| Message::Previous(recovery::previous(&tmr::home::logs(), &tmr::home::results()).map(Box::new)));
        if demo {
            window.start_demo(context);
        } else if start {
            window.start(context, false);
        } else if idle_launch && !window.start_after_recovery_check {
            window.start_desktop_companions(context);
        }
        window
    }

    fn update(&mut self, message: Message, context: &ComponentContext<Self>) {
        let message = if let Message::PickerFinished(result) = message {
            if dialogs::finished() {
                let _ = context.close_window();
                return;
            }
            *result
        } else {
            message
        };
        let (previous_tab, previous_report) = (self.tab, self.model.opened);
        let had_summary = self.model.summary.is_some();
        match message {
            Message::PlanBuilder(edit) => self.edit_plan(edit, context),
            #[cfg(test)]
            Message::FixtureResults(action) => ui_fixture::apply_results(self, action),
            Message::PickerStarted | Message::PickerFinished(_) => {}
            Message::CompanionLaunch(launch, report) => {
                if launch.visible() {
                    let model = self.demo.as_mut().map_or(&mut self.model, |demo| &mut *demo.saved);
                    model.log.extend(report);
                }
            }
            Message::Previous(note) => {
                self.previous = note.filter(|n| Some(&n.id) != self.settings.dismissed_run.as_ref());
                if std::mem::take(&mut self.start_after_recovery_check) && self.can_edit() {
                    if self.previous.is_none() {
                        self.start(context, false);
                    } else if self.desktop_companion_launch {
                        self.start_desktop_companions(context);
                    }
                }
            }
            Message::DismissPrevious => {
                if let Some(note) = self.previous.take() {
                    self.settings.dismissed_run = Some(note.id);
                    self.save_settings();
                }
            }
            Message::PreviousFile(results) => {
                if let Some(note) = &self.previous {
                    let path = if results {
                        note.results.clone()
                    } else if note.history_only {
                        note.source.parent().map(std::path::Path::to_path_buf)
                    } else {
                        Some(note.source.clone())
                    };
                    if let Some(path) = path {
                        let id = note.id.clone();
                        context.spawn_background(move |_| {
                            Message::Opened(if results && !tmr::commands::has_run_id(&path, &id) {
                                Err("The results file could not be matched to this log.".into())
                            } else {
                                dialogs::shell_open(path)
                            })
                        });
                    }
                }
            }
            Message::Language(index) => {
                let selected = match index {
                    Some(0) => Some(LanguagePreference::System),
                    Some(i) => LANGUAGES.get(i - 1).map(|&(l, ..)| LanguagePreference::Fixed(l)),
                    None => None,
                };
                if let Some(selected) = selected
                    && self.settings.language != selected
                {
                    self.select_language(selected);
                }
            }
            Message::KeepLanguage => {
                if let Some(current) = self.language_offer() {
                    self.settings.language_windows = Some(current);
                    self.save_settings();
                }
            }
            Message::AutoUpdate(on) => {
                if self.settings.auto_update != on {
                    self.settings.auto_update = on;
                    self.save_settings();
                }
            }
            Message::KeepEachRun(on) => {
                use tmr::live_history::Retention;
                let keep = if on { Retention::Paired } else { Retention::Latest };
                if self.panel == Some(Panel::Settings) && self.settings_writable() && keep != self.settings.live_keep {
                    self.settings.live_keep = keep;
                    self.settings_pending = true;
                }
            }
            Message::LiveHistory(on) => {
                let editable = match self.panel {
                    Some(Panel::Settings) => matches!(self.settings_page, P::GeneralSettings | P::Integrations) && self.settings_writable(),
                    None => self.can_edit(),
                    _ => false,
                };
                if editable && on != self.settings.live_history {
                    let result = self.settings.set_live_history(on);
                    if self.record_settings_save(result) && self.demo.is_none() {
                        self.integration_preview.last_calibration_history = None;
                        self.integration_preview.recorder_edited = self.model.session_over();
                    }
                }
            }
            Message::CheckVersion => self.check_version(context),
            Message::Version(version) => self.version = version,
            Message::ToggleConfig if self.demo.is_none() => {
                let must_open = self.history.is_some() || self.tab != Tab::Run || self.live_results_expanded() || self.report_view().chart;
                self.leave_history();
                self.live_results_layout = LiveResultsLayout::Dashboard;
                self.config_open = must_open || !self.config_open;
                self.output.summary.chart = false;
                self.output.steps_hidden = false;
                self.tab = Tab::Run;
                self.refresh_cpus(context, self.config_open && self.can_edit());
            }
            Message::Preset(key, value) if self.can_edit() => {
                self.apply_preset(key, &value);
                self.refresh_cpus(context, false);
            }
            Message::ToggleRounding => self.rounding_open = !self.rounding_open,
            Message::Host(host) => {
                let real = self.demo.as_mut().map_or(&mut self.model, |d| &mut *d.saved);
                let tmr::frontend::preflight::Host { cpu, cache, modules, ram_bytes, inventory, installed_bytes } = *host;
                real.system
                    .get_or_insert_with(|| crate::sysinfo::SystemPanel::of(&crate::sysinfo::Machine::from_hardware(&cpu, &cache, modules)));
                real.ram_bytes = real.ram_bytes.or(ram_bytes);
                self.cpu_setup.host = Some(inventory);
                self.cpu_setup.installed_bytes = installed_bytes;
                self.refresh_cpus(context, false);
            }
            Message::ReadCpuSource(id) => self.read_cpu_source(id, context),
            Message::CpuSource(id, result) if id == self.cpu_setup.generation => {
                self.cpu_setup.receive(*result);
                self.refresh_cpus(context, false);
            }
            Message::CpuSource(..) => {}
            Message::CpuSlider(kind, n) if self.can_edit() => {
                self.cpu_setup.move_slider(&mut self.model.args, kind, n);
                self.refresh_cpus(context, false);
            }
            Message::MemoryMode(mode) if self.can_edit() => {
                self.memory_mode(mode);
                self.refresh_cpus(context, false);
            }
            Message::MemoryAmount(mode, Some(n)) if self.can_edit() => {
                if self.memory_amount(mode, n) {
                    self.refresh_cpus(context, false);
                }
            }
            Message::ToggleConfig | Message::Preset(..) | Message::MemoryMode(_) | Message::MemoryAmount(..) | Message::CpuSlider(..) => {}
            Message::LoadSample(sampler, sample) => {
                #[cfg(test)]
                let sample = ui_fixture::gallery_load().unwrap_or(sample);
                self.load = sample;
                self.check_integrations(context);
                resources::sample(sampler, Duration::from_secs(3), context);
            }
            Message::Recording(action) => self.recorder_action(action, context),
            Message::Share(action) => self.share_action(action, context),
            Message::CalibrationCurve(action) => self.curve_action(action, context),
            Message::OpenWordBits => self.panel = Some(Panel::WordBits),
            Message::TemperatureSource(source) => self.temperature_source = source,
            Message::ToggleTemperatureScrolling => {
                self.settings.scroll_temperatures = !self.settings.scroll_temperatures;
                self.save_settings();
            }
            Message::Meters(index) => {
                if let Some(&(mode, _, _)) = index.and_then(|i| crate::settings::MeterDisplay::OPTIONS.get(i))
                    && self.settings.meters != mode
                {
                    self.settings.meters = mode;
                    self.save_settings();
                }
            }
            Message::DemoTick(generation) => self.advance_demo(generation, context),
            Message::NotificationMaster(scope, enabled) if scope == self.demo.as_ref().map(|_| self.demo_generation) => {
                if self.demo.is_some() {
                    self.set_demo_notifications(enabled, context);
                } else {
                    self.notifications.set_master(enabled);
                }
            }
            Message::NotificationMaster(..) => {}
            Message::DemoSoundsFinished { generation, failed } => {
                if failed && self.demo.is_some() && self.demo_generation == generation {
                    self.model.log.extend([self.language.text(P::DemoSoundFailed).to_owned()]);
                }
            }
            Message::DemoSpeed(speed) => {
                if let Some(demo) = &mut self.demo {
                    demo.change_speed(&speed);
                }
            }
            Message::ExitDemo | Message::Stop if self.demo.is_some() => {
                self.exit_demo();
                self.refresh_cpus(context, true);
            }
            Message::ExitDemo => {}
            Message::Feed(batch) => self.take(*batch, context),
            Message::Start if self.model.status == Status::Ready && self.can_edit() && !self.showing_plan_builder() => {
                self.start(context, true);
            }
            Message::Start => {}
            Message::RunAgain if self.model.session_over() && self.can_edit() && !self.showing_plan_builder() => {
                self.start(context, true);
            }
            Message::RunAgain => {}
            Message::Stop => {
                if self.model.calibrating() && self.model.takes_parameters() {
                    tmr::request_stop();
                    self.calibration_stopping = true;
                    self.model.position = "Stopping the calibration…".to_string();
                    if let Some((_, reply)) = self.calibration_question.take() {
                        let _ = reply.send(false);
                    }
                } else if self.model.status == Status::Running {
                    tmr::request_stop();
                    self.model.stop();
                }
            }
            Message::SaveCalibration(answer) => {
                if let Some((_, reply)) = self.calibration_question.take() {
                    let _ = reply.send(answer == ContentDialogResult::Secondary);
                }
            }
            Message::Args(text) if self.can_edit() && self.model.args != text => {
                self.model.args = text;
                self.refresh_cpus(context, false);
            }
            Message::Args(_) => {}
            Message::LargePages(result) => self.model.answer_large_pages(match result {
                ContentDialogResult::Primary => DialogButton::Primary,
                ContentDialogResult::Secondary => DialogButton::Secondary,
                _ => DialogButton::Close,
            }),
            Message::LargePageTarget(chosen) => self.model.choose_target(chosen),
            Message::LargePageBroad(result) => self.model.confirm_broad(result == ContentDialogResult::Secondary),
            Message::Dimm(choice) => self.model.choose_dimm(&choice),
            Message::Open(which) if self.display_model().opened == Some(which) => self.close_result(),
            Message::Open(which) => self.display_model_mut().open(which),
            Message::SelectResult(which) => {
                let model = self.display_model_mut();
                if model.has_report(which) {
                    model.opened = Some(which);
                    if let Some(history) = &mut self.history {
                        history.page = match which {
                            Opened::Step(i) => (history.run.model.rows.len() - 1 - i) / SHOWN,
                            Opened::Summary => 0,
                        };
                    }
                }
            }
            Message::ToggleSteps => {
                if self.tab == Tab::Run && self.display_model().opened.is_some() {
                    let output = self.output_views_mut();
                    output.steps_hidden = !output.steps_hidden;
                    output.results.focus_after_layout();
                }
            }
            Message::Close => self.close_result(),
            Message::EscapeReport => {
                if self.panel.is_none() {
                    if self.report_view().chart {
                        self.report_view_mut().chart = false;
                        if self.tab == Tab::Run {
                            self.set_result_chart(false);
                        }
                    } else if self.tab == Tab::Run && self.display_model().opened.is_some() {
                        self.close_result();
                    } else if self.live_results_expanded() {
                        self.live_results_layout = LiveResultsLayout::Dashboard;
                    } else if self.compare_expanded() {
                        self.model.compare.expanded = Some(false);
                    }
                    self.copy_feedback = None;
                }
            }
            Message::ExpandResults(expand) => {
                if self.tab == Tab::Compare && self.history.is_none() && self.model.compare.expanded.is_some() {
                    self.model.compare.expanded = Some(expand);
                } else if self.tab == Tab::Run && self.history.is_none() {
                    self.output.results.focus_after_layout();
                    self.live_results_layout = if expand { LiveResultsLayout::Expanded } else { LiveResultsLayout::Dashboard };
                    self.config_open = false;
                }
            }
            Message::ToggleReportText => {
                let text = if self.report_view().text.is_none() { self.current_report_text().map(ReportSnapshot::new) } else { None };
                let view = self.report_view_mut();
                let was_chart = view.chart;
                view.chart = false;
                view.text = text;
                if self.tab == Tab::Run && was_chart {
                    self.set_result_chart(false);
                }
            }
            Message::TogglePerfChart => {
                let view = self.report_view_mut();
                view.text = None;
                view.chart = !view.chart;
                if self.tab == Tab::Run {
                    let open = self.report_view().chart;
                    self.set_result_chart(open);
                }
                self.copy_feedback = None;
            }
            Message::PerfMetric(choice) => {
                self.report_view_mut().metric = choice;
                self.copy_feedback = None;
            }
            Message::SweepOperation(operation) => {
                self.report_view_mut().options.operation = operation;
                self.copy_feedback = None;
            }
            Message::ChartOrder(order) => {
                self.output.reports[Tab::Compare as usize].options.order = order;
                self.copy_feedback = None;
            }
            Message::PerformanceWidth(width) => self.performance_width = width,
            Message::CopyOutput => {
                if let Some(text) = self.output_text() {
                    let result = copy_to_clipboard(&text);
                    self.report_copy_feedback(result, context);
                }
            }
            Message::CopyComparePath(slot, part) => {
                if let Some(path) = self.compare_source_path(slot)
                    && let Some(text) = part.value(path)
                {
                    self.report_copy_feedback(copy_to_clipboard(&text), context);
                }
            }
            Message::ShareCompareResult(slot) => self.share_compare_result(slot, context),
            Message::ClearCopyFeedback => self.copy_feedback = None,
            // Only while the parameters box takes one
            Message::LoadConfig if self.can_edit() => {
                let ask = Open {
                    title: self.tr(P::LoadConfigTitle),
                    filters: vec![
                        (self.tr(P::AllSupportedFiles), "*.json;*.cfg"),
                        (self.tr(P::TmrPlansFilter), "*.tmrplan.json"),
                        (self.tr(P::TmrConfigsFilter), "*.json"),
                        (self.tr(P::Tm5ConfigsFilter), "*.cfg"),
                    ],
                    folder: tmr::home::configs(),
                    multiple: false,
                };
                dialogs::open(context, ask, Message::ConfigChosen);
            }
            Message::LoadConfig => {}
            Message::ConfigChosen(Ok(paths)) => {
                if let Some(path) = paths.first()
                    && self.can_edit()
                {
                    self.plan_builder.forget_run_draft();
                    self.next_plan_selected = true;
                    self.model.select_plan_file(Some(path));
                    self.refresh_cpus(context, true);
                }
            }
            Message::ConfigChosen(Err(e)) => self.model.errors.push(format!("Load config: the Open dialog failed: {e}")),
            Message::Choose(slot) => {
                let title = self.tr(if slot == Slot::Baseline { P::CompareBaseline } else { P::CompareOther });
                let ask = Open {
                    title,
                    filters: vec![(self.tr(P::ResultsAndBundlesFilter), RESULTS_FILES_PATTERN)],
                    folder: tmr::home::results(),
                    multiple: false,
                };
                dialogs::open(context, ask, move |paths| Message::Chosen(slot, paths));
            }
            Message::Chosen(slot, Ok(paths)) => {
                self.pick_comparison(Some(slot), paths, context);
            }
            Message::ToggleCompareFiles => self.compare_files_open = !self.compare_files_open,
            Message::ChooseFiles => {
                let ask = Open {
                    title: self.tr(P::CompareFilesTitle),
                    filters: vec![(self.tr(P::ResultsAndBundlesFilter), RESULTS_FILES_PATTERN)],
                    folder: tmr::home::results(),
                    multiple: true,
                };
                dialogs::open(context, ask, Message::ChosenFiles);
            }
            Message::ChosenFiles(Ok(files)) => {
                self.pick_comparison(None, files, context);
            }
            Message::Chosen(_, Err(e)) | Message::ChosenFiles(Err(e)) => {
                self.model.errors.push(format!("Compare: the Open dialog failed: {e}"))
            }
            Message::ThisRun(slot) => {
                if let Some(path) = self.display_model().results_path().map(PathBuf::from) {
                    self.model.compare.set(slot, path);
                    self.compare(context);
                }
            }
            Message::MakeBaseline(slot) => {
                self.model.compare.swap_with_baseline(slot);
                self.compare(context);
            }
            Message::ClearSlot(slot) => {
                self.model.compare.clear(slot);
                self.compare(context);
            }
            Message::Compared(generation, result) => self.model.compare.finished(generation, result.map(|report| *report)),
            Message::InspectFile(slot) => self.inspect_file(slot, context),
            Message::Inspected(generation, result) => self.inspected(generation, result),
            Message::HistoryPage(page) => {
                if let Some(history) = &mut self.history
                    && page < history.run.model.rows.len().div_ceil(SHOWN)
                {
                    history.page = page;
                    history.run.model.opened = None;
                }
            }
            Message::BackToLive => {
                self.leave_history();
                self.tab = Tab::Run;
            }
            Message::Chart => {
                self.settings.chart = !self.settings.chart;
                self.save_settings();
            }
            Message::Menu(label) => self.menu(&label, context),
            Message::Opened(Ok(())) => {}
            Message::Opened(Err(e)) => self.model.errors.push(e),
            // Copies of the pair the file names, or of the file alone, beside it, on a pool thread: reading and scrubbing a long run's
            // files takes a moment
            Message::SanitizeChosen(single, Ok(paths)) => {
                if let Some(path) = paths.into_iter().next() {
                    let file = path.display().to_string();
                    let sanitize = if single { tmr::sanitize::sanitize_single } else { tmr::sanitize::sanitize };
                    context.spawn_background(move |_| Message::Sanitized(sanitize(&file).map(|done| done.text())));
                }
            }
            Message::SanitizeChosen(_, Err(e)) => self.model.errors.push(format!("Sanitize: the Open dialog failed: {e}")),
            Message::Sanitized(outcome) => self.sanitized = Some(outcome),
            Message::SanitizedClosed => self.sanitized = None,
            Message::CopyBuildInfo(text) => {
                self.about_copy_feedback = Some(copy_to_clipboard(&text));
            }
            Message::ClosePanel(panel) if self.panel == Some(panel) => {
                match panel {
                    Panel::Settings => {
                        if matches!(self.reset, reset::State::Saving) {
                            return;
                        }
                        self.reset = reset::State::Idle;
                        if self.settings_pending && self.settings_writable() {
                            self.save_settings();
                        } else if let Err(error) = self.settings.save_appearance() {
                            self.record_settings_save(Err(error));
                        }
                    }
                    Panel::About => self.about_copy_feedback = None,
                    Panel::Recording => self.recorder_viewer.close(),
                    Panel::WordBits => {}
                }
                self.panel = None;
            }
            Message::ClosePanel(_) => {}
            Message::SettingsPage(Some(label)) if self.panel == Some(Panel::Settings) => {
                if let Some(page) = SETTINGS_PAGES.into_iter().find(|p| self.tr(*p) == label) {
                    if page == P::GeneralSettings && self.settings_page != page {
                        self.refresh_startup();
                    }
                    if page == P::Appearance && self.settings_page != page {
                        self.appearance_page.open(context);
                    }
                    if page == P::RunNotifications && self.settings_page != page && self.demo.is_none() {
                        self.notifications.open();
                    }
                    self.settings_page = page;
                }
            }
            Message::SettingsPage(_) => {}
            Message::Priority(edit) => {
                if self.panel == Some(Panel::Settings)
                    && self.settings_page == P::GeneralSettings
                    && self.settings_writable()
                    && self.settings.can_save()
                {
                    let saved = self.settings.priorities;
                    edit.apply(&mut self.settings.priorities);
                    if saved != self.settings.priorities {
                        let result = self.settings.save();
                        if !self.record_settings_save(result) {
                            self.settings.priorities = saved;
                        } else if saved.worker != self.settings.priorities.worker {
                            self.refresh_cpus(context, true);
                        }
                    }
                }
            }
            Message::Appearance(edit) => self.edit_appearance(edit, context),
            Message::ResetSettings(action) => self.edit_reset(action, context),
            Message::Integration(edit) => self.edit_integration(edit, context),
            Message::IntegrationPreview(source, generation, view) => self.integration_preview.complete(source, generation, *view),
            Message::Notification(edit) => self.edit_notification(edit, context),
            Message::CancelPower => {
                tmr::session::cancel_pending_power();
            }
            Message::DismissActionNotice => self.last_action_message = None,
            Message::PowerTick => self.power_timer = None,
            Message::OpenAtSignIn(on) => {
                if self.panel == Some(Panel::Settings)
                    && self.settings_page == P::GeneralSettings
                    && !cfg!(test)
                    && self.demo.is_none()
                    && on != self.startup_registered
                {
                    self.show_startup(startup::set(on));
                }
            }
            Message::AdminAnswer(result) => {
                if let Some(reply) = self.admin_answer.take() {
                    let yes = result == ContentDialogResult::Secondary;
                    self.launch_allows_admin |= yes;
                    let _ = reply.send(yes);
                    if !yes {
                        crate::session_ended(&Err("Administrator run declined".into()));
                        if !dialogs::defer_close() {
                            let _ = context.close_window();
                        }
                    }
                }
            }
            Message::AllowAdmin(on) => {
                if tmr::home::elevated() {
                    if let Err(e) = tmr::home::set_window_consent(on) {
                        self.model.errors.push(e);
                    }
                    self.settings.allow_admin = tmr::home::window_consent();
                }
            }
            Message::AllowUnprotected(on) => {
                if tmr::home::elevated() {
                    if let Err(e) = tmr::home::set_unprotected_consent(on) {
                        self.model.errors.push(e);
                    }
                    self.settings.allow_unprotected = tmr::home::unprotected_consent();
                }
            }
            // Without elevation the switch is the administrator's: TMR started as administrator shows it and asks there, then reports back
            Message::CheckUnprotected if !tmr::home::elevated() && !self.checking_unprotected => {
                self.checking_unprotected = true;
                context.spawn_background(|_| Message::UnprotectedChecked(tmr::home::check_unprotected_as_administrator()));
            }
            Message::CheckUnprotected => {}
            Message::UnprotectedChecked(result) => {
                self.checking_unprotected = false;
                match result {
                    Ok(Some(on)) => self.settings.allow_unprotected = on,
                    Ok(None) => {}
                    Err(e) => self.model.errors.push(e),
                }
            }
            Message::StartOnOpen(on) => {
                self.settings.start_on_open = on;
                self.save_settings();
            }
            Message::KeepSerials(on) => {
                self.settings.keep_serials = on;
                self.save_settings();
            }
            Message::Tab(label) => {
                if let Some(tab) = Tab::ALL.into_iter().find(|tab| label.as_deref() == Some(tab.label(self.language))) {
                    if self.tab == Tab::Compare && tab != Tab::Compare && self.history_load.loading {
                        self.history_load.cancel();
                    }
                    self.tab = tab;
                    if tab == Tab::Plan && self.history.is_none() && self.can_edit() {
                        self.refresh_cpus(context, true);
                    }
                }
            }
            Message::ToggleLogSelection => {
                if self.tab == Tab::Log {
                    if let Some(h) = &mut self.history {
                        h.output.log.toggle_selection(&h.run.model.log);
                    } else {
                        self.output.log.toggle_selection(&self.model.log);
                    }
                }
            }
            Message::Scheme(scheme) => {
                self.dark = match self.settings.theme {
                    Theme::System => scheme == ColorScheme::Dark,
                    Theme::Light => false,
                    Theme::Dark => true,
                }
            }
            Message::Size(size) => {
                self.width = size.width;
            }
            Message::Placement(placement) => self.observe_placement(placement),
            Message::CaptionApplied(caption) => {
                self.applied_caption = Some(caption);
                self.caption_pending = false;
            }
        }
        self.power_countdown = tmr::session::pending_power();
        if self.power_countdown.is_some() && self.power_timer.is_none() {
            self.power_timer = Some(context.set_timeout(Duration::from_secs(1), Message::PowerTick));
        }
        let messages = tmr::session::take_action_messages();
        if self.power_countdown.is_some() {
            self.last_action_message = None;
        } else if let Some(last) = messages.last() {
            self.last_action_message = Some(last.clone());
        }
        self.model.log.extend(messages);
        // Receiving the summary also respects a reader who scrolled back without opening a step.
        if !had_summary && self.model.opened == Some(Opened::Summary) && !self.output.results.at_end() {
            self.model.opened = None;
        }
        if previous_report != self.model.opened {
            self.output.reports[Tab::Run as usize] = ReportView::default();
            if self.model.opened.is_none() {
                self.output.steps_hidden = false;
                self.live_results_layout.chart(false);
            }
        }
        if let Some(history) = &mut self.history
            && history.selected != history.run.model.opened
        {
            history.selected = history.run.model.opened;
            history.output.reports[Tab::Run as usize] = ReportView::default();
            if history.selected.is_none() {
                history.output.steps_hidden = false;
            }
        }
        if previous_tab != self.tab {
            self.history_load.cancel();
            self.copy_feedback = None;
        }
        // The first size/placement callback arrives with the live window. If Reactor declines the operation, a later update retries.
        let caption = Caption { colours: self.style().caption_colours(), revision: placement::theme_revision() };
        if !self.caption_pending && self.applied_caption != Some(caption) {
            self.caption_pending = context.run_window(move |window| {
                placement::attach(&window);
                placement::caption_colours(&window, caption.colours);
                Message::CaptionApplied(caption)
            });
        }
    }

    fn view(&self, _args: &Self::Input, context: &mut ViewContext<Self>) -> View {
        let mut title = format!("Test Memory R (TMR) v{}", env!("CARGO_PKG_VERSION"));
        if let Some(label) = self.version.label() {
            title.push_str(" — ");
            title.push_str(self.tr(label));
            if let update::Status::Available(v) = &self.version {
                title.push(' ');
                title.push_str(v);
            }
        }
        context.window_title(title);
        let (width, height) = self.initial_client_size;
        let theme = match self.settings.theme {
            Theme::System => WindowTheme::System,
            Theme::Light => WindowTheme::Light,
            Theme::Dark => WindowTheme::Dark,
        };
        let visuals = WindowVisuals::new()
            .backdrop(SystemBackdrop::Mica)
            .theme(theme)
            .client_size(width, height)
            .constraints(WindowConstraints { min_width: Some(720.0), min_height: Some(680.0), ..Default::default() });
        let visuals = match self.initial_placement {
            Some(placement) => visuals.initial_placement(placement),
            None => visuals,
        };
        context.window_visuals(match icon_path() {
            Some(path) => visuals.icon(path),
            None => visuals,
        });
        context.on_color_scheme(context.callback(Message::Scheme));
        context.on_window_size(context.callback(Message::Size));
        context.on_window_placement(context.callback(Message::Placement));

        let style = self.style();
        self.native_theme.apply(&style.appearance.palettes, placement::high_contrast(), self.settings.vibrance);
        // Keep the dashboard's native controls mounted across panel visits, including their scroll positions and text selections.
        // The stock pane has an opaque fill. Paint the same Mica and skin layers behind the dashboard as the surrounding window.
        let dashboard = Grid::new().children((
            SystemBackdropElement::new().system_backdrop(SystemBackdrop::Mica).is_hit_test_visible(false),
            Border::new().background(brush(style.window_background)).content(self.dashboard(context)),
        ));
        let dashboard = SplitView::new()
            .display_mode(SplitViewDisplayMode::Inline)
            .open_pane_length((self.width - 2. * style.appearance.outer_margin).max(0.))
            .is_pane_open(self.panel.is_none())
            .pane(dashboard);
        // A maximized SplitView can leave its content at zero width as the full-width pane closes. Give each panel the whole Grid cell.
        let dashboard = if self.panel.is_some() { dashboard.width(0.).is_hit_test_visible(false) } else { dashboard };
        let mut pages = vec![keyed("dashboard", dashboard)];
        if let Some(panel) = self.panel {
            pages.push(keyed(panel as u64, self.panel_view(panel, context)));
            let opener = if panel == Panel::WordBits { &self.word_bits_focus } else { &self.menu_focus }.clone();
            let close = self.panel_close_focus.clone();
            context.use_effect("panel-focus", panel, move || {
                let _ = close.request_focus();
                Some(Box::new(move || {
                    let _ = opener.request_focus();
                }))
            });
        }
        let page = Grid::new().keyed_children(pages);
        // Keep native confirmation hosts mounted across page changes, including prompts arriving from a running test.
        let dialog_host = |dialog| Grid::new().width(0.0).height(0.0).content_dialog(dialog);
        let content = Grid::new().children((
            Grid::new().rows([GridLength::Auto, GridLength::Auto, GridLength::STAR]).children((
                self.power_banner(context),
                self.calibration_banner(),
                Border::new().grid_row(2).content(page),
            )),
            dialog_host(self.large_page_dialog(context)),
            dialog_host(self.broad_dialog(context)),
            dialog_host(self.admin_dialog(context)),
            dialog_host(self.calibration_dialog(context)),
            dialog_host(self.reset_dialog(context)),
            dialog_host(self.sanitized_dialog(context)),
            dialog_host(self.share_dialog(context)),
        ));
        #[cfg(test)]
        let content = if _args.0.first().is_some_and(|arg| arg == ui_fixture::RESULTS_FIXTURE) {
            ui_fixture::results_commands(content, context)
        } else {
            content
        };
        Border::new().background(brush(style.window_background)).padding(style.appearance.outer_margin).content(content).into()
    }
}

// ---- view pieces -------------------------------------------------------------------------

/// Only the arguments that opened the window classify the application-start event. Saved parameters populate the next test's editor.
fn initial_plan(mut args: Vec<String>, saved: Option<&str>) -> (Vec<String>, bool) {
    let app_launch = tmr::commands::allows_app_start(&args);
    if args.len() <= 1
        && let Some(parameters) = saved
    {
        args.extend(crate::model::args_of(parameters).into_iter().filter(|arg| arg != "--allow-admin"));
    }
    (args, app_launch)
}

impl Window {
    fn refresh_startup(&mut self) {
        if !cfg!(test) && self.demo.is_none() {
            self.show_startup(startup::read());
        }
    }

    fn show_startup(&mut self, result: Result<bool, String>) {
        self.startup_error = match result {
            Ok(on) => {
                self.startup_registered = on;
                None
            }
            Err(error) => Some(error),
        };
    }

    fn power_banner(&self, context: &ViewContext<Self>) -> View {
        let cancel = self.power_countdown.is_some();
        let (label, button) = if let Some((action, seconds)) = self.power_countdown {
            (format!("{} · {} · {seconds} s", self.tr(P::PowerCountdown), self.tr(notifications::power_label(action))), P::Cancel)
        } else if let Some(message) = &self.last_action_message {
            (message.clone(), P::Dismiss)
        } else {
            return Border::new().into();
        };
        let style = self.style();
        Grid::new()
            .columns([GridLength::STAR, GridLength::Auto])
            .column_spacing(style.appearance.group_spacing)
            .children((
                style.text().text(label).text_wrapping(TextWrapping::Wrap).vertical_alignment(VerticalAlignment::Center),
                style
                    .button(Button::new(), self.tr(button), if cancel { ButtonStyle::Accent } else { ButtonStyle::Default })
                    .grid_column(1)
                    .on_click(context.callback(move |()| if cancel { Message::CancelPower } else { Message::DismissActionNotice })),
            ))
            .into()
    }

    fn startup_calibration_message(&self) -> Option<&'static str> {
        use tmr::frontend::CalibrateFirst;
        if self.model.status == Status::Stopping || self.history.is_some() {
            return None;
        }
        Some(self.tr(match self.model.startup_calibration()?.0 {
            CalibrateFirst::Measure => P::StartupCacheMeasure,
            CalibrateFirst::Recheck => P::StartupCacheRecheck,
        }))
    }

    fn calibration_banner(&self) -> View {
        let Some(message) = self.startup_calibration_message() else { return Border::new().into() };
        let s = self.style();
        Border::new()
            .grid_row(1)
            .margin(Thickness::new(0., 0., 0., s.appearance.item_spacing))
            .padding(Thickness::xy(12., 8.))
            .background(brush(s.card_background))
            .border_brush(brush(s.accent))
            .border_thickness(Thickness::new(4., 0., 0., 0.))
            .content(
                Grid::new().columns([GridLength::Auto, GridLength::STAR]).column_spacing(s.appearance.item_spacing).children((
                    ProgressRing::new().width(20.).height(20.).is_active(true),
                    s.text_at(16.)
                        .grid_column(1)
                        .automation_id("tmr-startup-calibration")
                        .text(message)
                        .text_wrapping(TextWrapping::Wrap)
                        .font_weight(FontWeight::SEMI_BOLD)
                        .foreground(brush(s.text_primary))
                        .vertical_alignment(VerticalAlignment::Center),
                )),
            )
            .into()
    }

    fn live_results_expanded(&self) -> bool {
        self.tab == Tab::Run && self.history.is_none() && self.live_results_layout != LiveResultsLayout::Dashboard
    }

    fn compare_expanded(&self) -> bool {
        self.tab == Tab::Compare && self.history.is_none() && self.model.compare.expanded == Some(true)
    }

    fn set_result_chart(&mut self, open: bool) {
        let output = self.output_views_mut();
        output.steps_hidden = open;
        output.results.focus_after_layout();
        if self.history.is_none() {
            self.live_results_layout.chart(open);
            if open {
                self.config_open = false;
            }
        }
    }

    fn close_result(&mut self) {
        if self.tab == Tab::Run
            && let Some(which) = self.display_model().opened
        {
            self.output_views().results.focus_closed_row(which);
            self.output_views_mut().summary.chart = false;
            self.display_model_mut().opened = None;
        }
    }

    fn dashboard(&self, context: &mut ViewContext<Self>) -> View {
        let style = self.style();
        let compact = self.live_results_expanded() || self.compare_expanded();
        let layout = if self.history.is_some() || compact {
            Grid::new().rows([GridLength::Auto, GridLength::Auto, GridLength::STAR]).row_spacing(style.appearance.group_spacing).children((
                self.results_header(context),
                self.tab_bar(1, context),
                self.tab_view(2, context),
            ))
        } else {
            let offer_row = 2 + i32::from(self.previous.is_some());
            let tabs = offer_row + i32::from(self.language_offer().is_some());
            let mut rows = vec![GridLength::Auto; tabs as usize + 1];
            rows.push(GridLength::STAR);
            Grid::new().row_spacing(style.appearance.group_spacing).rows(rows).children((
                self.header(0, context),
                self.command_bar(1, context),
                self.recovery_note(2, context),
                self.language_note(offer_row, context),
                self.tab_bar(tabs, context),
                self.tab_view(tabs + 1, context),
            ))
        };
        let dashboard = Border::new().content(layout);
        let report_open = self.tab == Tab::Run && self.display_model().opened.is_some();
        if self.panel.is_none() && (report_open || compact || (self.tab == Tab::Compare && self.report_view().chart)) {
            let escape = context.callback(|()| Message::EscapeReport);
            dashboard
                .on_key_up(RoutedCallback::new(move |event: KeyEventInfo| {
                    if event.key == VirtualKey::ESCAPE {
                        escape.call(());
                        return true;
                    }
                    false
                }))
                .into()
        } else {
            dashboard.into()
        }
    }

    fn language_note(&self, row: i32, context: &ViewContext<Self>) -> View {
        let Some(current) = self.language_offer() else { return Border::new().grid_row(row).into() };
        let p = self.style();
        let buttons = StackPanel::new().orientation(Orientation::Horizontal).spacing(p.appearance.item_spacing).children((
            p.button(Button::new(), self.language.follow_windows(current), ButtonStyle::Default)
                .on_click(context.callback(|()| Message::Language(Some(0)))),
            p.button(Button::new(), self.language.keep_language(self.language), ButtonStyle::Default)
                .on_click(context.callback(|()| Message::KeepLanguage)),
        ));
        StackPanel::new()
            .grid_row(row)
            .spacing(self.settings.active_appearance().item_spacing / 2.)
            .children((self.style().text().text(self.language.windows_changed(current)), buttons))
            .into()
    }

    fn recovery_note(&self, row: i32, context: &ViewContext<Self>) -> View {
        let Some(note) = &self.previous else { return Border::new().grid_row(row).into() };
        let name = note.source.file_name().unwrap_or_default().to_string_lossy();
        let mut line = format!("{} · {}", self.tr(P::Previous), self.tr(P::NoEnd));
        if let Some(sample) = &note.sample {
            line.push_str(&format!(" · {}", sample.summary()));
        }
        if !note.last_line.is_empty() {
            line.push_str(&format!(" · {}", note.last_line));
        }
        line.push_str(&format!(" · {name}"));
        let p = self.style();
        let buttons = StackPanel::new().orientation(Orientation::Horizontal).spacing(p.appearance.item_spacing).children((
            p.button(Button::new(), self.tr(if note.history_only { P::OpenLogs } else { P::OpenLog }), ButtonStyle::Default)
                .on_click(context.callback(|()| Message::PreviousFile(false))),
            p.button_when(Button::new(), self.tr(P::OpenTheResults), ButtonStyle::Default, note.results.is_some())
                .on_click(context.callback(|()| Message::PreviousFile(true))),
            p.button(Button::new(), self.tr(P::Dismiss), ButtonStyle::Default).on_click(context.callback(|()| Message::DismissPrevious)),
        ));
        StackPanel::new()
            .grid_row(row)
            .spacing(self.settings.active_appearance().item_spacing / 2.)
            .children((self.style().text().text(&line).text_trimming(TextTrimming::CharacterEllipsis).tooltip(line), buttons))
            .into()
    }

    /// Green is a completed pass. A running test changes from the accent to the error colour as soon as a count arrives.
    fn status_badge(&self, column: i32) -> Border {
        let model = self.display_model();
        let p = self.style();
        let fill = match model.status {
            _ if model.calibrating() && model.status != Status::Stopping => p.accent,
            Status::Passed => p.success,
            Status::Running if model.error_count.alarm => p.critical,
            Status::Running => p.accent,
            Status::Failed => p.critical,
            Status::Ready | Status::Stopping | Status::Interrupted | Status::NotRun | Status::SavedMidRun | Status::NoFinalVerdict => {
                p.neutral
            }
        };
        let label = if self.history.is_none() && self.demo.is_some() {
            format!("{} · {}", self.tr(P::Demo), self.tr(model.status.phrase()))
        } else if model.calibrating() && model.status != Status::Stopping {
            self.tr(P::Calibrating).into()
        } else {
            self.tr(model.status.phrase()).into()
        };
        Border::new()
            .grid_column(column)
            .vertical_alignment(VerticalAlignment::Center)
            .corner_radius(12.)
            .padding(Thickness::new(10., 3., 10., 4.))
            .background(brush(fill))
            .content(
                p.text_at(12.)
                    .automation_id("tmr-run-status")
                    .automation_live_setting(AutomationLiveSetting::Polite)
                    .automation_name(self.startup_calibration_message().unwrap_or(&label))
                    .text(label)
                    .font_weight(FontWeight::SEMI_BOLD)
                    .foreground(brush(p.on_status)),
            )
    }

    fn results_header(&self, context: &ViewContext<Self>) -> View {
        let p = self.style();
        let model = self.display_model();
        let count = &model.error_count;
        let (label, id, back) = if self.history.is_some() {
            (P::BackToLive, "tmr-history-back", context.callback(|()| Message::BackToLive))
        } else {
            (P::Dashboard, "tmr-results-dashboard", context.callback(|()| Message::ExpandResults(false)))
        };
        let details = format!("{}\n{}", model.position, count.text);
        let (heading_id, details) = match &self.history {
            Some(history) => (
                "tmr-history-heading",
                format!("{} · {}\n{details}", self.tr(P::SavedRunTitle), self.source_path_for_result(&history.run.path).display()),
            ),
            None => ("tmr-live-results-heading", details),
        };
        let heading = p
            .text()
            .text(format!("{} · {}", model.runtime_line(), count.text))
            .automation_id(heading_id)
            .text_trimming(TextTrimming::CharacterEllipsis)
            .foreground(brush(if count.alarm { p.error } else { p.text_primary }))
            .vertical_alignment(VerticalAlignment::Center)
            .grid_column(1)
            .tooltip(details);
        let mut actions: Vec<View> =
            vec![p.button(Button::new(), self.tr(label), ButtonStyle::Default).automation_id(id).on_click(back).into()];
        if self.demo.is_none() {
            actions.push(
                p.button(Button::new(), self.tr(P::RunSetup), ButtonStyle::Default)
                    .automation_id("tmr-results-setup")
                    .on_click(context.callback(|()| Message::ToggleConfig))
                    .into(),
            );
        }
        if self.history.is_none() {
            actions.push(self.run_button(0, context));
        } else if self.model.status == Status::Running || self.model.calibrating() {
            actions.push(p.stop_button(Button::new(), self.tr(P::StopLiveRun)).on_click(context.callback(|()| Message::Stop)).into());
        }
        if self.compare_expanded() {
            actions.push(self.main_menu_button(0, context));
        }
        Grid::new()
            .columns([GridLength::Auto, GridLength::STAR, GridLength::Auto])
            .column_spacing(p.appearance.item_spacing)
            .children((
                self.status_badge(0),
                heading,
                StackPanel::new().grid_column(2).orientation(Orientation::Horizontal).spacing(p.appearance.item_spacing).children(actions),
            ))
            .into()
    }

    /// The error count sits between the status row and the gauges on every tab. System details occupy the right column.
    fn header(&self, row: i32, context: &ViewContext<Self>) -> View {
        let p = self.style();
        let info = self.model.info_line();
        let (hardware, now) = self.integration_view();
        let top = Grid::new()
            .grid_row(0)
            .column_spacing(p.appearance.group_spacing)
            .columns([
                GridLength::Auto, // title
                GridLength::Auto, // badge
                GridLength::Auto, // runtime
                GridLength::STAR,
            ])
            .children((
                p.text_at(28.)
                    .automation_id("tmr-app-heading")
                    .text(if self.width < 850. { "TMR" } else { "Test Memory R" })
                    .font_weight(FontWeight::SEMI_BOLD)
                    .foreground(brush(p.text_primary))
                    .vertical_alignment(VerticalAlignment::Center)
                    .grid_column(0),
                self.status_badge(1),
                p.mono(TextBlock::new(), p.appearance.timer_size)
                    .text(self.model.runtime_line())
                    .font_weight(FontWeight::SEMI_LIGHT)
                    .foreground(brush(p.text_primary))
                    .vertical_alignment(VerticalAlignment::Center)
                    .grid_column(2)
                    .tooltip(self.tr(P::RuntimeTip)),
            ));
        // The count stays visible on every tab. The tooltip keeps the full split on narrow windows.
        let count = &self.model.error_count;
        let (weight, colour) = if count.alarm { (FontWeight::SEMI_BOLD, p.error) } else { (FontWeight::NORMAL, p.text_secondary) };
        let about =
            format!("{}\nIncludes test, seal and hardware errors. WHEA reports C for corrected and UC for uncorrected.", count.text);
        let text = p.text().text(count.text.clone()).font_weight(weight).foreground(brush(colour));
        let mut counts = vec![keyed(0_u64, text.text_trimming(TextTrimming::CharacterEllipsis).grid_column(0).tooltip(about))];
        if let Some(time_left) = &self.model.time_left {
            let text = p
                .text()
                .text(time_left.clone())
                .foreground(brush(p.text_secondary))
                .text_trimming(TextTrimming::CharacterEllipsis)
                .horizontal_alignment(HorizontalAlignment::Right);
            let about = format!("{time_left}\nThe suite's time limit: the cycle running when it is reached finishes");
            counts.push(keyed(1u64, text.grid_column(1).tooltip(about)));
        }
        let mut rows = vec![
            keyed(0u32, top),
            keyed(
                1u64,
                Grid::new()
                    .grid_row(1)
                    .column_spacing(p.appearance.group_spacing)
                    .columns([GridLength::STAR, GridLength::Auto])
                    .keyed_children(counts),
            ),
            keyed(2u64, self.resource_meters(2, context, &hardware, now)),
            keyed(
                3u64,
                p.text()
                    .text(info.clone())
                    .foreground(brush(p.text_secondary))
                    .text_trimming(TextTrimming::CharacterEllipsis)
                    .grid_row(3)
                    .tooltip(info),
            ),
        ];
        if hardware.zen.status(now) != tmr::frontend::FeedStatus::Off || hardware.libre.status(now) != tmr::frontend::FeedStatus::Off {
            let (zen, libre) = if self.model.status.ended() && !self.previewing_integrations() {
                (&[][..], &[][..])
            } else {
                (hardware.zen.temperatures(now), hardware.libre.temperatures(now))
            };
            rows.push(keyed(
                4u64,
                temperature_view::view(
                    4,
                    (zen, libre),
                    p,
                    self.temperature_source,
                    self.settings.scroll_temperatures,
                    context.callback(Message::TemperatureSource),
                    context.callback(|()| Message::ToggleTemperatureScrolling),
                ),
            ));
        }
        let left = Grid::new()
            .grid_column(0)
            .vertical_alignment(VerticalAlignment::Center)
            .row_spacing(p.appearance.item_spacing / 3.)
            .rows(vec![GridLength::Auto; rows.len()])
            .keyed_children(rows);
        let system_width = system_panel_width(self.width, p);
        if system_width < 120. * p.appearance.ui_size / 14. {
            return Grid::new()
                .grid_row(row)
                .rows([GridLength::Auto; 2])
                .row_spacing(p.appearance.item_spacing)
                .children((left, Border::new().grid_row(1).content(self.system_info(context))))
                .into();
        }
        Grid::new()
            .grid_row(row)
            .column_spacing(p.appearance.group_spacing)
            .columns([
                GridLength::STAR, // title, errors, info line
                GridLength::Auto, // divider
                GridLength::Auto, // system info
            ])
            .children((
                left,
                Border::new().grid_column(1).width(1.0).margin(Thickness::xy(0.0, 4.0)).background(brush(p.chart_grid)),
                Border::new()
                    .grid_column(2)
                    .max_width(system_width)
                    .vertical_alignment(VerticalAlignment::Center)
                    .content(self.system_info(context)),
            ))
            .into()
    }

    /// The CPU make and model, caches, memory total and DIMM selector. Detection starts when the window opens.
    fn system_info(&self, context: &ViewContext<Self>) -> View {
        let p = self.style();
        let (Some(s), Some(memory)) = (&self.model.system, self.model.memory_line()) else {
            return p
                .text()
                .text("Detecting hardware…")
                .foreground(brush(p.text_secondary))
                .horizontal_alignment(HorizontalAlignment::Right)
                .into();
        };
        let secondary =
            |text: String| p.text().text(text).foreground(brush(p.text_secondary)).vertical_alignment(VerticalAlignment::Center);
        let line = || {
            StackPanel::new()
                .orientation(Orientation::Horizontal)
                .horizontal_alignment(HorizontalAlignment::Right)
                .spacing(p.appearance.item_spacing)
        };
        let (make, model) = s.cpu_lines();
        let mut cpu: Vec<KeyedView> = Vec::new();
        if !make.is_empty() {
            cpu.push(keyed(
                0u64,
                secondary(make.to_owned()).font_size(p.appearance.ui_size * 12. / 14.).horizontal_alignment(HorizontalAlignment::Right),
            ));
        }
        cpu.push(keyed(
            1u64,
            p.text_at(13.)
                .text(model)
                .font_weight(FontWeight::SEMI_BOLD)
                .foreground(brush(p.text_primary))
                .text_wrapping(TextWrapping::Wrap)
                .max_lines(2)
                .text_trimming(TextTrimming::CharacterEllipsis)
                .horizontal_alignment(HorizontalAlignment::Right),
        ));
        let mut lines: Vec<KeyedView> = vec![
            keyed(
                0u64,
                StackPanel::new().horizontal_alignment(HorizontalAlignment::Right).keyed_children(cpu).tooltip(s.cpu_detail.clone()),
            ),
            keyed(
                1u64,
                secondary(s.cache_line.clone())
                    .font_size(p.appearance.ui_size * 12. / 14.)
                    .text_wrapping(TextWrapping::Wrap)
                    .max_lines(2)
                    .horizontal_alignment(HorizontalAlignment::Right)
                    .tooltip(s.cache_detail.clone()),
            ),
        ];
        let count = |dimms: String| secondary(dimms).tooltip("The memory modules SMBIOS lists");
        let memory_line = match memory.total {
            Some(total) => line().children((secondary(total).tooltip(memory.about), secondary("·".to_string()), count(memory.dimms))),
            None => line().children((count(memory.dimms),)),
        };
        lines.push(keyed(2u64, memory_line));
        if let Some(dimm) = s.chosen() {
            // Both cut short past a width, so a long locator or part number leaves the header's left side its room; the tooltip has it all
            let name = p
                .text()
                .text(dimm.name.clone())
                .foreground(brush(p.text_primary))
                .max_width(120.0)
                .text_trimming(TextTrimming::CharacterEllipsis)
                .vertical_alignment(VerticalAlignment::Center);
            // The subtle button and negative margin keep the selector the same height as the details beside it.
            // sysinfo::named_apart gives each module a unique name, so its full label can also identify its menu item.
            let selector: View = if s.choosable() {
                let choices = s.dimms.iter().map(|dimm| {
                    let label = dimm.choice();
                    MenuItem::item(label.clone(), label)
                });
                let chevron = p.text().text("▾").foreground(brush(p.text_primary)).vertical_alignment(VerticalAlignment::Center);
                Button::new()
                    .style(ButtonStyle::Subtle)
                    .margin(Thickness::new(0.0, -5.0, -11.0, -6.0))
                    .vertical_alignment(VerticalAlignment::Center)
                    .content(
                        StackPanel::new()
                            .orientation(Orientation::Horizontal)
                            .spacing(p.appearance.item_spacing / 2.)
                            .children((name, chevron)),
                    )
                    .menu(Menu::new(choices, context.callback(|key: Key| Message::Dimm(key.as_str().unwrap_or_default().to_owned()))))
            } else {
                name.into()
            };
            let details =
                secondary(dimm.details.clone()).max_width(280.0).text_trimming(TextTrimming::CharacterEllipsis).tooltip(dimm.choice());
            lines.push(keyed(
                3u64,
                Grid::new()
                    .columns([GridLength::Auto, GridLength::STAR])
                    .column_spacing(p.appearance.item_spacing)
                    .horizontal_alignment(HorizontalAlignment::Right)
                    .children((selector, Border::new().grid_column(1).content(details))),
            ));
        }
        StackPanel::new()
            .spacing(p.appearance.item_spacing / 3.)
            .horizontal_alignment(HorizontalAlignment::Right)
            .keyed_children(lines)
            .into()
    }

    /// Where the run is, as the console's ticker has it, its two lines together (TODO 109): the cycle, the run's errors beside it, in the
    /// error colour once there are any; under it the test, its stage and figures beside it. Then the progress bar. A line's left part keeps
    /// its width beside its right, which gives way when the window is narrow; alone, it takes the line, and is cut short past it, its
    /// tooltip having it all.
    fn position(&self, row: i32, context: &ViewContext<Self>) -> View {
        let p = self.style();
        let line = |left: TextBlock, about: String, right: Option<View>| -> View {
            let left = left.text_trimming(TextTrimming::CharacterEllipsis).vertical_alignment(VerticalAlignment::Center);
            let mut parts: Vec<KeyedView> = vec![keyed(0u64, left.grid_column(0).tooltip(about))];
            let columns = match right {
                Some(right) => {
                    parts.push(keyed(1u64, right));
                    vec![GridLength::Auto, GridLength::STAR]
                }
                None => vec![GridLength::STAR],
            };
            Grid::new().column_spacing(p.appearance.item_spacing).columns(columns).keyed_children(parts).into()
        };
        let right = |text: TextBlock, about: String| -> View {
            let text = text.text_trimming(TextTrimming::CharacterEllipsis).horizontal_alignment(HorizontalAlignment::Right);
            text.vertical_alignment(VerticalAlignment::Center).grid_column(1).tooltip(about)
        };
        let position = if self.model.position == "Ready" { self.tr(P::Ready).to_owned() } else { self.model.position.clone() };
        let cycle = p.text_at(16.).text(position.clone()).font_weight(FontWeight::SEMI_BOLD).foreground(brush(p.text_primary));
        let mut lines: Vec<KeyedView> = vec![keyed(0u64, line(cycle, position.clone(), None))];
        if let Some(test) = &self.model.test_position {
            let figures = self.model.step_throughput(self.language).map(|(label, tip)| {
                right(p.text().automation_id("tmr-step-throughput").text(label).foreground(brush(p.text_secondary)), tip)
            });
            lines.push(keyed(1u64, line(p.text().text(test.clone()).foreground(brush(p.text_primary)), test.clone(), figures)));
        }
        lines.push(keyed(2u64, self.progress_bar(context)));
        if self.settings.chart {
            lines.push(keyed(3u64, self.chart_card()));
        }
        StackPanel::new().grid_row(row).spacing(p.appearance.item_spacing).keyed_children(lines).into()
    }

    fn progress_bar(&self, context: &ViewContext<Self>) -> View {
        let p = self.style();
        let rate = self.model.recent_throughput(self.language);
        let (chevron, action) = if self.settings.chart { ("▾", P::HideThroughput) } else { ("▸", P::ShowThroughput) };
        let name = format!("{} · {rate}", self.tr(action));
        let toggle = Button::new()
            .automation_id("tmr-throughput-toggle")
            .automation_name(&name)
            .style(ButtonStyle::Subtle)
            .min_height(24.)
            .min_width(0.)
            .padding(Thickness::xy(8., 0.))
            .horizontal_alignment(HorizontalAlignment::Left)
            .horizontal_content_alignment(HorizontalAlignment::Stretch)
            .content(
                p.text_at(12.)
                    .text(format!("{chevron}  {rate}"))
                    .foreground(brush(p.progress_text))
                    .text_trimming(TextTrimming::CharacterEllipsis),
            )
            .on_click(context.callback(|()| Message::Chart))
            .tooltip(format!("{name}\n{}", self.tr(P::RecentThroughputTip)));
        let paused = matches!(self.model.status, Status::Stopping | Status::Interrupted);
        progress_bar(&self.model.bar, paused, self.width - 2. * p.appearance.outer_margin, p, Some(toggle))
    }

    fn main_menu_button(&self, column: i32, context: &ViewContext<Self>) -> View {
        let takes = self.can_edit();
        let item = |on: bool, phrase: P| {
            let label = self.tr(phrase);
            if on { MenuItem::item(label, label) } else { MenuItem::disabled(label, label) }
        };
        let menu = [
            item(self.model.log_path.is_some(), P::OpenLog),
            item(true, P::OpenLogs),
            MenuItem::separator(2usize),
            item(self.model.results_path().is_some(), P::OpenResults),
            item(true, P::OpenResultsFolder),
            item(true, P::LiveHistory),
            item(true, P::Sanitize),
            item(true, P::SanitizeSingle),
            MenuItem::separator(5usize),
            item(takes, P::Calibrate),
            item(takes || self.demo.is_some(), P::Demo),
            item(true, P::Settings),
            item(true, P::About),
        ];
        self.style()
            .button(Button::new().element_ref(&self.menu_focus), "☰", ButtonStyle::Subtle)
            .grid_column(column)
            .vertical_alignment(VerticalAlignment::Center)
            .automation_name(self.tr(P::MenuButton))
            .menu(Menu::new(menu, context.callback(|key: Key| Message::Menu(key.as_str().unwrap_or_default().to_owned()))))
    }

    /// Show the run's configuration caption across tabs. The setup button returns to the Run tab to edit the next run.
    fn command_bar(&self, row: i32, context: &ViewContext<Self>) -> View {
        let expand = (self.tab == Tab::Run && (self.model.status != Status::Ready || self.model.summary.is_some()))
            || (self.tab == Tab::Compare && self.model.compare.expanded == Some(false));
        let run_column = if expand { 3 } else { 2 };
        let mut actions = vec![self.config_button(context), self.config_caption()];
        let mut columns = vec![GridLength::Auto, GridLength::STAR];
        if expand {
            columns.push(GridLength::Auto);
            actions.push(
                self.style()
                    .button(Button::new(), self.tr(P::ExpandResults), ButtonStyle::Default)
                    .automation_id("tmr-expand-results")
                    .grid_column(2)
                    .on_click(context.callback(|()| Message::ExpandResults(true)))
                    .into(),
            );
        }
        columns.extend([GridLength::Auto, GridLength::Auto]);
        actions.extend([self.run_button(run_column, context), self.main_menu_button(run_column + 1, context)]);
        let bar = Grid::new().column_spacing(self.settings.active_appearance().item_spacing).columns(columns).children(actions);
        let mut rows = vec![keyed(0_u64, bar)];
        if let Some(notice) = self.demo.as_ref().and_then(|demo| demo.latest_notice(self.language)) {
            rows.push(keyed(1u64, self.style().text().text(notice).font_weight(FontWeight::SEMI_BOLD)));
        }
        StackPanel::new().grid_row(row).spacing(self.settings.active_appearance().item_spacing / 2.).keyed_children(rows).into()
    }

    /// The run button (TODO 109): Start, then Stop in the error colour, Stopping… while the step ends, Finishing… while the session saves
    /// its results, then Run again. One button, its width fixed, so the bar doesn't move as it changes.
    fn run_button(&self, column: i32, context: &ViewContext<Self>) -> View {
        let p = self.style();
        let button = Button::new().min_width(RUN_BUTTON).grid_column(column);
        if self.demo.is_some() {
            return p.button(button, self.tr(P::ExitDemo), ButtonStyle::Default).on_click(context.callback(|()| Message::ExitDemo)).into();
        }
        let button = match self.model.status {
            // A calibration of the window's own first (TODO 110)
            _ if self.model.calibrating() && self.model.takes_parameters() => {
                if self.calibration_stopping {
                    p.button_when(button, self.tr(P::Stopping), ButtonStyle::Default, false)
                } else {
                    p.stop_button(button, self.tr(P::Stop)).on_click(context.callback(|()| Message::Stop))
                }
            }
            Status::Ready => p
                .button_when(button, self.tr(P::Start), ButtonStyle::Accent, !self.showing_plan_builder())
                .on_click(context.callback(|()| Message::Start)),
            Status::Running => p.stop_button(button, self.tr(P::Stop)).on_click(context.callback(|()| Message::Stop)),
            Status::Stopping => p.button_when(button, self.tr(P::Stopping), ButtonStyle::Default, false),
            _ if self.model.session_over() => p
                .button_when(button, self.tr(P::RunAgain), ButtonStyle::Accent, !self.showing_plan_builder())
                .on_click(context.callback(|()| Message::RunAgain)),
            _ => p.button_when(button, self.tr(P::Finishing), ButtonStyle::Default, false),
        };
        button.into()
    }

    /// Selecting a tab builds its view below the selector. Inactive tabs need no views.
    fn tab_bar(&self, row: i32, context: &ViewContext<Self>) -> View {
        let items = Tab::ALL
            .iter()
            .enumerate()
            .map(|(i, &tab)| keyed(i, SelectorBarItem::new().text(tab.label(self.language)).is_selected(tab == self.tab)));
        self.style()
            .native_surface(
                SelectorBar::new()
                    .on_selected_text_changed(
                        context.callback(|label: Option<std::rc::Rc<str>>| Message::Tab(label.map(|s| s.to_string()))),
                    )
                    .keyed_items(items),
            )
            .grid_row(row)
            .into()
    }

    fn showing_plan_builder(&self) -> bool {
        self.tab == Tab::Run && self.plan_builder.open && self.config_open && self.can_edit()
    }

    /// The tab chosen, below the tabs
    fn tab_view(&self, row: i32, context: &mut ViewContext<Self>) -> View {
        match self.tab {
            Tab::Run if self.showing_plan_builder() => self.plan_editor(row, context),
            // Browsing back from the chart to a step keeps the same list and browse button mounted, including under dashboard chrome.
            Tab::Run if self.output_views().summary.chart && self.display_model().opened.is_some() => self.results(row, context),
            Tab::Run if (self.history.is_some() || self.live_results_expanded()) && !self.display_model().errors.is_empty() => Grid::new()
                .grid_row(row)
                .row_spacing(self.settings.active_appearance().group_spacing)
                .rows([GridLength::Star(3.), GridLength::STAR])
                .children((self.results(0, context), self.error_list(1, context)))
                .into(),
            Tab::Run if self.history.is_some() || self.live_results_expanded() => self.results(row, context),
            Tab::Run => Grid::new()
                .grid_row(row)
                .row_spacing(self.settings.active_appearance().group_spacing)
                .rows([
                    GridLength::Auto,      // expanded run configuration
                    GridLength::Auto,      // position, progress and optional chart
                    GridLength::Star(3.0), // results
                    GridLength::Star(1.4), // errors
                ])
                .children((self.config_panel(context), self.position(1, context), self.results(2, context), self.error_list(3, context)))
                .into(),
            Tab::Log => self.log_card(row, context),
            Tab::Compare => self.compare_card(row, context),
            Tab::System => self.system_with_calibration(row, context),
            _ => {
                let (title, blocks) = self.startup_section().expect("startup section tab");
                section_card(row, title, &blocks, self.style(), self.report_mode(context))
            }
        }
    }

    fn startup_section(&self) -> Option<(&'static str, Cow<'_, [Block]>)> {
        let model = self.display_model();
        let sections = &model.sections;
        let (title, blocks) = match self.tab {
            Tab::Plan
                if self.history.is_none()
                    && model.sections.plan.is_empty()
                    && let Some(lines) = self.cpu_setup.manifest_preview() =>
            {
                return Some(("Plan manifest", Cow::Owned(lines.iter().cloned().map(Block::Text).collect())));
            }
            Tab::Plan => ("Plan · the plan, its tests' configuration, the memory channels, the patterns' seed", &sections.plan),
            Tab::System => {
                if sections.system.is_empty()
                    && let Some(panel) = &model.system
                {
                    return Some(("System", Cow::Owned(panel.idle_report(model.ram_bytes))));
                }
                ("System · the CPU, its caches and calibration, the TSC, the memory modules", &sections.system)
            }
            Tab::Threads => ("Threads · the CPUs chosen, the cores and each thread's CPU, then the run's work", &sections.threads),
            Tab::Memory => ("Memory · Windows' memory, the large pages, the plan, each thread's allocation", &sections.memory),
            _ => return None,
        };
        Some((title, Cow::Borrowed(blocks)))
    }

    fn current_report_text(&self) -> Option<String> {
        match self.tab {
            Tab::Run => self.display_model().opened_report().map(Report::text),
            Tab::Compare => match self.model.compare.result()?.as_ref().ok()? {
                FileReport::One { report, .. } => Some(report.text()),
                FileReport::Many { slots, comparisons, .. } => {
                    let mut sections = Vec::new();
                    for (slot, report) in slots.iter().skip(1).zip(comparisons) {
                        let mut text = format!("{} → {}\n{}\n\n", slots[0].letter(), slot.letter(), report.text.trim_end());
                        crate::report::write_table(&mut text, &report.per_test);
                        sections.push(text);
                    }
                    Some(sections.join("\n\n"))
                }
            },
            _ => {
                let (title, blocks) = self.startup_section()?;
                if blocks.is_empty() {
                    return None;
                }
                let mut text = format!("{title}\n");
                crate::report::write_blocks(&mut text, &blocks);
                Some(text)
            }
        }
    }

    fn performance_series(&self) -> (Vec<perf_chart::Series<'_>>, Option<usize>) {
        use perf_chart::Series;
        match self.tab {
            Tab::Run if self.display_model().opened == Some(Opened::Summary) => {
                let label = self.tr(if self.history.is_some() { P::SavedRunTitle } else { P::ThisRun });
                let series =
                    self.display_model().summary.iter().map(|s| Series { id: 0, colour: 0, letter: "", label, run: &s.chart }).collect();
                (series, None)
            }
            Tab::Compare => match self.model.compare.result().and_then(|r| r.as_ref().ok()) {
                Some(FileReport::One { slot, chart, .. }) => (vec![self.compare_series(*slot, *slot, chart)], None),
                Some(FileReport::Many { slots, charts, .. }) => {
                    let series: Vec<_> = slots.iter().zip(charts).map(|(&slot, run)| self.compare_series(slot, slots[0], run)).collect();
                    let baseline = series.first().map(|s| s.id);
                    (series, baseline)
                }
                _ => (Vec::new(), None),
            },
            _ => (Vec::new(), None),
        }
    }

    fn compare_series<'a>(&self, slot: Slot, baseline: Slot, chart: &'a tmr::commands::ChartRun) -> perf_chart::Series<'a> {
        let id = slot.index();
        let colour = slot.chart_colour(baseline);
        let label = self.compare_role(slot, baseline);
        perf_chart::Series { id, colour, letter: slot.letter(), label, run: chart }
    }

    fn compare_role(&self, slot: Slot, baseline: Slot) -> &'static str {
        if slot == baseline {
            return self.tr(P::Baseline);
        }
        if slot == Slot::Compared { self.tr(P::Compared) } else { slot.letter() }
    }

    fn timing_changes(&self) -> Option<String> {
        if self.tab != Tab::Compare {
            return None;
        }
        let FileReport::Many { slots, comparisons, .. } = self.model.compare.result()?.as_ref().ok()? else { return None };
        let mut changes = Vec::new();
        for (slot, report) in slots.iter().skip(1).zip(comparisons).filter(|(_, r)| !r.timing_changes.is_empty()) {
            if comparisons.len() > 1 {
                changes.push(format!("{} → {}", slots[0].letter(), slot.letter()));
            }
            changes.extend(report.timing_changes.iter().cloned());
        }
        (!changes.is_empty()).then(|| changes.join("\n"))
    }

    fn has_performance(&self) -> bool {
        self.performance_series().0.iter().any(|s| !s.run.points.is_empty())
    }

    fn active_metric(&self, series: &[perf_chart::Series<'_>]) -> Option<Metric> {
        self.report_view().metric.filter(|m| m.available(series))
    }

    fn with_metric_picker(&self, heading: Grid, context: &ViewContext<Self>) -> Grid {
        let p = self.style();
        let (series, _) = self.performance_series();
        let metric = self.active_metric(&series);
        let preferred = matches!(series.as_slice(), [s] if s.run.preferred.is_some());
        let metrics: Vec<_> = std::iter::once(None)
            .chain(preferred.then_some(Some(Metric::All)))
            .chain(Metric::CHOICES.into_iter().filter(|m| m.available(&series)).map(Some))
            .collect();
        let has_bars = perf_chart::has_bars(&series, metric);
        let selector = ComboBox::new()
            .automation_id("tmr-performance-metric")
            .automation_name(self.tr(P::ChartMetric))
            .grid_column(1)
            .items_source(metrics.iter().map(|m| {
                if m.is_none() && preferred {
                    return "Plan report";
                }
                self.tr(match m {
                    None | Some(Metric::All) => P::AllChartMetrics,
                    Some(Metric::Bandwidth) => P::BandwidthMetric,
                    Some(Metric::Latency) => P::LatencyMetric,
                    Some(Metric::Turnaround) => P::TurnaroundMetric,
                    Some(Metric::BandwidthBySize) => P::BandwidthBySize,
                    Some(Metric::BandwidthByTier) => P::BandwidthByTier,
                    Some(Metric::LatencyBySize) => P::LatencyBySize,
                    Some(Metric::LatencyByTier) => P::LatencyByTier,
                })
            }))
            .selected_index(metrics.iter().position(|m| *m == metric).unwrap_or(0))
            .on_selection_changed(
                context.callback(move |index: Option<usize>| Message::PerfMetric(index.and_then(|i| metrics.get(i).copied()).flatten())),
            );
        let toolbar = Grid::new().column_spacing(p.appearance.item_spacing);
        if self.tab != Tab::Compare || series.len() < 2 || !has_bars {
            return toolbar.columns([GridLength::STAR, GridLength::Auto]).children((heading, selector));
        }
        let order = self.report_view().options.order;
        let sorting = ComboBox::new()
            .automation_id("tmr-compare-sort")
            .automation_name(self.tr(P::ChartOrder))
            .grid_column(2)
            .items_source(BarOrder::ALL.iter().map(|choice| {
                self.tr(match choice {
                    BarOrder::Legend => P::SortLegend,
                    BarOrder::Ascending => P::SortAscending,
                    BarOrder::Descending => P::SortDescending,
                })
            }))
            .selected_index(BarOrder::ALL.iter().position(|&choice| choice == order).unwrap_or(0))
            .on_selection_changed(context.callback(move |index: Option<usize>| {
                Message::ChartOrder(index.and_then(|i| BarOrder::ALL.get(i).copied()).unwrap_or(order))
            }))
            .tooltip(self.tr(P::ChartOrder));
        toolbar.columns([GridLength::STAR, GridLength::Auto, GridLength::Auto]).children((heading, selector, sorting))
    }

    fn performance_body(&self, context: &mut ViewContext<Self>) -> View {
        let p = self.style();
        let (series, baseline) = self.performance_series();
        let metric = self.active_metric(&series);
        let mut blocks = Vec::new();
        if let Some(changes) = self.timing_changes() {
            blocks.push(keyed(
                1u64,
                p.text().text(changes).text_wrapping(TextWrapping::Wrap).is_text_selection_enabled(true).foreground(brush(p.text_primary)),
            ));
        }
        // The turnaround canvas follows the report pane's measured width.
        let reference = self.performance_scroll.clone();
        let resized = context.callback(Message::PerformanceWidth);
        let width = std::cell::Cell::new(self.performance_width);
        context.use_effect_guard("performance-viewport", (), move || {
            reference.observe_view(move |view| {
                if view.viewport_width > 0. && width.replace(view.viewport_width) != view.viewport_width {
                    resized.call(view.viewport_width);
                }
            })
        });
        let operations = perf_chart::sweep_operations(&series, metric);
        let options = self.report_view().chart_options(&operations);
        let operation_picker = (operations.len() > 1).then(|| {
            ComboBox::new()
                .automation_id("tmr-sweep-operation")
                .automation_name(self.tr(P::SweepOperation))
                .grid_column(1)
                .items_source(operations.iter().map(|operation| {
                    self.tr(match operation {
                        SweepOperation::All => P::SweepAllOperations,
                        SweepOperation::Read => P::SweepRead,
                        SweepOperation::Write => P::SweepWrite,
                        SweepOperation::Copy => P::SweepCopy,
                    })
                }))
                .selected_index(operations.iter().position(|op| *op == options.operation).unwrap_or(0))
                .on_selection_changed(context.callback(move |index: Option<usize>| {
                    Message::SweepOperation(index.and_then(|i| operations.get(i).copied()).unwrap_or(options.operation))
                }))
                .tooltip(self.tr(P::SweepOperation))
        });
        blocks.push(keyed(2u64, perf_chart::view(&series, baseline, metric, self.performance_width, p, options, operation_picker)));
        ScrollView::new()
            .element_ref(&self.performance_scroll)
            .content_orientation(ScrollingContentOrientation::Vertical)
            .vertical_scroll_bar_visibility(ScrollingScrollBarVisibility::Auto)
            .content(StackPanel::new().spacing(p.appearance.item_spacing).keyed_children(blocks))
            .into()
    }

    fn clear_output_view(&mut self) {
        self.leave_history();
        self.live_results_layout = LiveResultsLayout::Dashboard;
        // A new run replaces every live report. Compare keeps its independent local-file selection.
        let compare = std::mem::take(&mut self.output.reports[Tab::Compare as usize]);
        self.output = OutputViews::default();
        self.output.reports[Tab::Compare as usize] = compare;
    }

    fn output_text(&self) -> Option<Cow<'_, str>> {
        if self.tab == Tab::Log {
            let log = &self.display_model().log;
            return (!log.is_empty()).then(|| self.output_views().log.copy_text(log));
        }
        if let Some(snapshot) = &self.report_view().text {
            return Some(Cow::Borrowed(&snapshot.text));
        }
        if self.report_view().chart && self.has_performance() {
            let (series, baseline) = self.performance_series();
            let metric = self.active_metric(&series);
            let options = self.report_view().chart_options(&perf_chart::sweep_operations(&series, metric));
            let mut text = perf_chart::text(&series, baseline, metric, options);
            if let Some(changes) = self.timing_changes() {
                text.push('\n');
                text.push_str(&changes);
            }
            return Some(Cow::Owned(ReportSnapshot::text(&text)));
        }
        self.current_report_text().map(|text| Cow::Owned(ReportSnapshot::text(&text)))
    }

    fn report_mode(&self, context: &ViewContext<Self>) -> ReportMode<'_> {
        ReportMode {
            style: self.style(),
            text: self.report_view().text.as_ref().map(|snapshot| &snapshot.block),
            language: self.language,
            feedback: self.copy_feedback.as_ref().map(|(phrase, _)| *phrase),
            copy: context.callback(|()| Message::CopyOutput),
            toggle: context.callback(|()| Message::ToggleReportText),
            chart: self.has_performance().then(|| (self.report_view().chart, context.callback(|()| Message::TogglePerfChart))),
        }
    }

    /// Console events and logger output in recording order, with the lifetime count even after older rows leave the window.
    fn log_card(&self, row: i32, context: &mut ViewContext<Self>) -> View {
        let p = self.style();
        let log = &self.display_model().log;
        let scroll = &self.output_views().log;
        let body: View = if log.is_empty() {
            p.text().text(self.tr(P::LogHint)).foreground(brush(p.text_secondary)).into()
        } else {
            scroll.view(context, log, p)
        };
        let snapshot = scroll.selection_total();
        let total = snapshot.unwrap_or_else(|| log.total());
        let shown = if total > LOG_SHOWN as u64 { format!(" · the last {LOG_SHOWN} shown") } else { String::new() };
        let dropped = self.display_model().dropped_line().map_or(String::new(), |line| format!(" · {line}"));
        let title = card_title(format!("Log · {total} line{}{shown}{dropped}", if total == 1 { "" } else { "s" }), p);
        let header = log_view::heading(
            p,
            title,
            self.language,
            snapshot.is_some(),
            !log.is_empty(),
            (context.callback(|()| Message::CopyOutput), context.callback(|()| Message::ToggleLogSelection)),
            self.copy_feedback.as_ref().map(|(phrase, _)| *phrase),
        );
        card(row, p, header, body)
    }

    fn chart_card(&self) -> View {
        let p = self.style();
        let series = &self.model.series;
        let marks = series.marks().count();
        let title = format!("{} · 60 s", self.tr(P::Throughput));
        let header = Grid::new().columns([GridLength::STAR, GridLength::Auto]).column_spacing(p.appearance.item_spacing / 2.).children((
            card_title(title, p).automation_id("tmr-throughput-chart").vertical_alignment(VerticalAlignment::Center),
            StackPanel::new().grid_column(1).orientation(Orientation::Horizontal).spacing(p.appearance.item_spacing).children((
                Border::new().width(16.0).height(2.0).vertical_alignment(VerticalAlignment::Center).background(brush(p.accent)),
                legend_text("MiB/s", p),
                Border::new()
                    .width(16.0)
                    .height(2.0)
                    .margin(Thickness::new(8.0, 0.0, 0.0, 0.0))
                    .vertical_alignment(VerticalAlignment::Center)
                    .background(brush(p.chart_seal)),
                legend_text(self.tr(P::Seal), p).tooltip(
                    "The seal's work, and a step's first pass while the seal wraps each chunk: the check before a chunk leaves it in cache \
                     for the test's first touch, so that pass can run apart from the rest",
                ),
                Border::new()
                    .width(2.0)
                    .height(12.0)
                    .margin(Thickness::new(8.0, 0.0, 0.0, 0.0))
                    .vertical_alignment(VerticalAlignment::Center)
                    .background(brush(p.error)),
                legend_text(&if marks == 0 { "errors".to_owned() } else { format!("errors ({marks} shown)") }, p),
            )),
        ));
        let width = (self.width - 2.0 * p.appearance.outer_margin - 2.0 * p.appearance.group_spacing - 2.0).max(100.0);
        card(0, p, header, chart::shapes_chart(series, width, p))
    }

    fn error_list(&self, row: i32, context: &ViewContext<Self>) -> View {
        let p = self.style();
        let model = self.display_model();
        let body: View = if model.errors.is_empty() {
            p.text().text(self.tr(P::NoErrors)).foreground(brush(p.text_secondary)).into()
        } else {
            let entries = model.errors.newest(SHOWN).map(|(number, text)| {
                keyed(
                    number,
                    Grid::new()
                        .column_spacing(p.appearance.item_spacing)
                        .margin(Thickness::xy(0.0, 3.0))
                        .columns([GridLength::Auto, GridLength::STAR])
                        .children((
                            p.text().text("●").foreground(brush(p.error)).grid_column(0),
                            p.text()
                                .text(text)
                                .foreground(brush(p.text_primary))
                                .text_wrapping(TextWrapping::Wrap)
                                .is_text_selection_enabled(true)
                                .grid_column(1),
                        )),
                )
            });
            ScrollViewer::new()
                .vertical_scroll_bar_visibility(ScrollBarVisibility::Auto)
                .content(StackPanel::new().keyed_children(entries))
                .into()
        };
        let total = model.errors.total();
        let shown = if total > SHOWN as u64 { format!(" · the newest {SHOWN} shown") } else { String::new() };
        let dropped = model.dropped_line().map_or(String::new(), |line| format!(" · {line}"));
        let title = Grid::new().columns([GridLength::STAR, GridLength::Auto]).column_spacing(p.appearance.item_spacing).children((
            card_title(format!("{} · {total}{shown}{dropped}", self.tr(P::Errors)), p)
                .vertical_alignment(VerticalAlignment::Center)
                .text_trimming(TextTrimming::CharacterEllipsis),
            self.word_bits_button(context),
        ));
        card(row, p, title, body)
    }

    /// The large-page question, the console's as a dialog, open while the session's thread waits for its answer, in the words of the last
    /// question asked (`Model::large_page_dialog`), which hold as it closes: the sign-in's, the grant's with its candidates as a list
    /// (every choice and its note in sight, as on the console; WinUI's dialog scrolls a long list), and the administrator's.
    /// Its secondary button is 4 KiB pages this time; Esc is the close button's, the quit, as an empty answer is on the console (TODO
    /// 113); an empty button text leaves the button out. The grant's primary button waits on a choice.
    fn large_page_dialog(&self, context: &ViewContext<Self>) -> ContentDialog {
        let words = self.model.large_page_dialog();
        let enabled = words.choices.is_empty() || words.chosen.is_some();
        let text = self.style().text().text(words.text.clone()).text_wrapping(TextWrapping::Wrap);
        let content = dialog_content(self.style(), text, &words, context.callback(Message::LargePageTarget));
        ContentDialog::new()
            .title(words.title)
            .primary_button_text(words.primary)
            .is_primary_button_enabled(enabled)
            .secondary_button_text(words.secondary)
            .close_button_text(words.close)
            .is_open(self.model.large_pages_asked())
            .on_closed(context.callback(Message::LargePages))
            .content(self.style().surface(content))
    }

    fn admin_dialog(&self, context: &ViewContext<Self>) -> ContentDialog {
        ContentDialog::new()
            .title(self.tr(P::AdminTitle))
            .primary_button_text(self.tr(P::No))
            .secondary_button_text(self.tr(P::Yes))
            .is_open(self.admin_answer.is_some())
            .on_closed(context.callback(Message::AdminAnswer))
            .content(
                self.style().surface(
                    self.style()
                        .text()
                        .text(if self.admin_answer.is_some() {
                            self.language.admin_question(&tmr::home::dir().to_string_lossy())
                        } else {
                            String::new()
                        })
                        .text_wrapping(TextWrapping::Wrap),
                ),
            )
    }

    fn calibration_dialog(&self, context: &ViewContext<Self>) -> ContentDialog {
        let question = self.calibration_question.as_ref().map_or("", |(text, _)| text.as_str());
        ContentDialog::new()
            .title(question)
            .primary_button_text(self.tr(P::Keep))
            .secondary_button_text(self.tr(P::Replace))
            .is_open(self.calibration_question.is_some())
            .on_closed(context.callback(Message::SaveCalibration))
            .content(self.style().surface(
                self.style().text().text("The Log tab shows the existing and newly measured values.").text_wrapping(TextWrapping::Wrap),
            ))
    }

    /// The second dialog after a broad pick in the first (TODO 113): what the group reaches and risks, its secondary button the grant,
    /// its primary button No, as Esc is, which goes back to the first. The first button is No because WinUI focuses it when the text has
    /// nothing to focus, so Enter or Space pressed on, and a double-click's second click, which lands where the first dialog's grant was,
    /// grant nothing.
    fn broad_dialog(&self, context: &ViewContext<Self>) -> ContentDialog {
        let words = self.model.broad_dialog();
        ContentDialog::new()
            .title(words.title)
            .primary_button_text("Don't grant it: back to the list")
            .secondary_button_text(words.grant)
            .is_open(self.model.broad_asked())
            .on_closed(context.callback(Message::LargePageBroad))
            .content(self.style().surface(self.style().text().text(words.text).text_wrapping(TextWrapping::Wrap)))
    }
}

impl Window {
    fn settings_tabs(&self, context: &ViewContext<Self>) -> View {
        let style = self.style();
        let content = if self.settings_page == P::Appearance {
            self.appearance_settings(context)
        } else if self.settings_page == P::Integrations {
            self.integration_settings(context)
        } else if self.settings_page == P::RunNotifications {
            let controls = if self.demo.is_some() {
                self.style().text().text(self.tr(P::NotifyDemoScope)).text_wrapping(TextWrapping::Wrap).into()
            } else {
                self.notifications.content(
                    self.style(),
                    self.width,
                    self.language,
                    tmr::home::elevated(),
                    context.callback(Message::Notification),
                )
            };
            notifications::notification_page(self.style(), self.notification_switch(context, false), controls)
        } else {
            self.general_preferences(context)
        };
        let on_page = context.callback(|label: Option<std::rc::Rc<str>>| Message::SettingsPage(label.map(|s| s.to_string())));
        notifications::settings_pages(style, self.language, self.settings_page, on_page, content)
    }

    /// A full-window page with a fixed heading and Close button. Each page owns its scrolling region.
    fn panel_view(&self, panel: Panel, context: &mut ViewContext<Self>) -> View {
        let style = self.style();
        let (name, id, body) = match panel {
            Panel::Recording => return self.recording_panel(context),
            Panel::Settings => (P::Settings, "tmr-settings-layout", self.settings_tabs(context)),
            Panel::About => {
                let details = about::content(style, self.language, self.about_copy_feedback, context.callback(Message::CopyBuildInfo));
                let content = ScrollViewer::new().vertical_scroll_bar_visibility(ScrollBarVisibility::Auto).content(details);
                (P::About, "tmr-about-layout", content.into())
            }
            Panel::WordBits => {
                (P::FailedBits, "tmr-word-bits-layout", heatmap::bit_details(style, &self.display_model().failing_bits, self.language))
            }
        };
        let title = style
            .text_at(20.)
            .font_weight(FontWeight::SEMI_BOLD)
            .text(self.tr(name))
            .automation_heading_level(AutomationHeadingLevel::Level1);
        let close = context.callback(move |()| Message::ClosePanel(panel));
        let button = Button::new().element_ref(&self.panel_close_focus);
        let close_button = style
            .button(button, self.tr(P::Close), ButtonStyle::Default)
            .horizontal_alignment(HorizontalAlignment::Right)
            .min_width(96.)
            .automation_id("tmr-panel-close")
            .on_click(close.clone());
        let mut footer = vec![keyed("close", close_button.grid_column(1))];
        if panel == Panel::Settings
            && let Some(detail) = &self.settings_save_error
        {
            let message = format!("{} · {detail}", self.tr(P::SettingsSaveFailed));
            footer.push(keyed(
                "save-error",
                style
                    .text()
                    .text(message)
                    .text_wrapping(TextWrapping::Wrap)
                    .foreground(brush(style.error))
                    .is_text_selection_enabled(true)
                    .automation_id("tmr-settings-save-error"),
            ));
        }
        let footer = Grid::new()
            .grid_row(2)
            .columns([GridLength::STAR, GridLength::Auto])
            .column_spacing(style.appearance.item_spacing)
            .keyed_children(footer);
        let surface = if panel == Panel::WordBits { Border::new().background(brush(style.card_background)) } else { Border::new() };
        surface
            .automation_id(id)
            .automation_name(self.tr(name))
            .border_brush(brush(style.card_stroke))
            .border_thickness(1.)
            .corner_radius(8.)
            .padding(style.appearance.group_spacing)
            .on_key_up(RoutedCallback::new(move |event: KeyEventInfo| {
                if event.key == VirtualKey::ESCAPE {
                    close.call(());
                    return true;
                }
                false
            }))
            .content(
                Grid::new()
                    .rows([GridLength::Auto, GridLength::STAR, GridLength::Auto])
                    .row_spacing(style.appearance.group_spacing)
                    .children((title, Border::new().grid_row(1).content(body), footer)),
            )
            .into()
    }

    fn general_preferences(&self, context: &ViewContext<Self>) -> View {
        let general = settings_content(
            self.style(),
            (&self.settings, self.language),
            context.callback(Message::StartOnOpen),
            context.callback(Message::KeepSerials),
            (
                tmr::home::elevated(),
                context.callback(Message::AllowAdmin),
                context.callback(Message::AllowUnprotected),
                (self.checking_unprotected, context.callback(|()| Message::CheckUnprotected)),
            ),
            context.callback(Message::Meters),
            (self.settings_writable() && self.settings.can_save(), context.callback(Message::Priority)),
        );
        let history = self.recorder_settings(context);
        let restore = self
            .style()
            .button_when(
                Button::new(),
                format!("{}…", self.tr(P::RestoreDefaults)),
                ButtonStyle::Default,
                self.can_edit() && !self.start_after_recovery_check,
            )
            .on_click(context.callback(|()| Message::ResetSettings(reset::Action::Ask)));
        let startup = ToggleSwitch::new()
            .is_on(self.startup_registered)
            .is_enabled(self.demo.is_none() && !cfg!(test))
            .on_toggled(context.callback(Message::OpenAtSignIn));
        preference_panel(
            self.style(),
            (self.language, self.settings.language, self.windows_language.unwrap_or_default()),
            (startup, self.startup_error.as_deref()),
            (self.settings.auto_update, matches!(self.version, update::Status::Checking)),
            (general, history, restore.into()),
            context.callback(Message::Language),
            (context.callback(Message::AutoUpdate), context.callback(|()| Message::CheckVersion)),
        )
    }

    fn recorder_settings(&self, context: &ViewContext<Self>) -> View {
        history_controls(
            self.style(),
            self.language,
            &self.settings,
            self.settings_writable(),
            context.callback(Message::LiveHistory),
            context.callback(Message::KeepEachRun),
        )
    }

    /// The ••• menu's Sanitize, once it has run: the copies it wrote beside the pair (or the file alone) and what it replaced, or why it
    /// wrote nothing, the text selectable for the copies' paths. Wait until any open page or higher-priority confirmation is closed.
    fn sanitized_dialog(&self, context: &ViewContext<Self>) -> ContentDialog {
        let open = self.sanitized.is_some()
            && !self.model.large_pages_pending()
            && self.admin_answer.is_none()
            && self.calibration_question.is_none()
            && self.panel.is_none();
        let (title, text) = match &self.sanitized {
            Some(Ok(text)) => ("Sanitized", text.clone()),
            Some(Err(e)) => ("Not sanitized", format!("Nothing was written: {e}")),
            None => ("Sanitized", String::new()),
        };
        ContentDialog::new()
            .title(title)
            .close_button_text(self.tr(P::Close))
            .is_open(open)
            .on_closed(context.callback(|_: ContentDialogResult| Message::SanitizedClosed))
            .content(self.style().surface(selectable_dialog_text(self.style(), &text)))
    }

    fn compare_card(&self, row: i32, context: &mut ViewContext<Self>) -> View {
        let p = self.style();
        let tab = &self.model.compare;
        let note = |text: &str, colour: Color| View::from(p.text().text(text).foreground(brush(colour)).text_wrapping(TextWrapping::Wrap));
        let mode = self.report_mode(context);
        let result = tab.result();
        let choose = title_button(p.button(Button::new(), self.tr(P::ChooseFiles), ButtonStyle::Default))
            .automation_id("tmr-compare-select-files")
            .grid_column(1)
            .on_click(context.callback(|()| Message::ChooseFiles))
            .tooltip(self.tr(P::CompareFilesTitle));
        let count = Slot::ALL.iter().filter(|&&slot| tab.path(slot).is_some()).count();
        let arrow = if self.compare_files_open { "▾" } else { "▸" };
        let capacity = format!("({count}/{})", Slot::ALL.len());
        let files = format!("{arrow} {} {capacity}", self.tr(P::Files));
        let selected = format!("{} {capacity}", self.tr(P::SelectedFiles));
        let toggle = title_button(p.button(Button::new(), files, ButtonStyle::Default))
            .automation_id("tmr-compare-files-toggle")
            .automation_name(&selected)
            .grid_column(2)
            .on_click(context.callback(|()| Message::ToggleCompareFiles))
            .tooltip(selected);
        let title = Grid::new()
            .horizontal_alignment(HorizontalAlignment::Left)
            .columns([GridLength::STAR, GridLength::Auto, GridLength::Auto])
            .column_spacing(p.appearance.item_spacing)
            .children((mode.title(self.tr(P::TabCompare)).automation_id("tmr-compare-title"), choose, toggle));
        let chart = self.report_view().chart && self.has_performance();
        let title: View = if chart {
            self.with_metric_picker(mode.heading(title), context).into()
        } else if matches!(result, Some(Ok(_))) {
            mode.heading(title).into()
        } else {
            title.into()
        };
        let body: View = match result {
            _ if self.history_load.error.is_some() => note(self.history_load.error.as_deref().unwrap_or_default(), p.error),
            _ if self.history_load.loading => note(self.tr(P::ReadingResults), p.text_secondary),
            Some(Ok(_)) if chart => self.performance_body(context),
            Some(Ok(FileReport::One { report, .. })) => mode.body(|| formatted_report(report, p, p.text_primary)).into(),
            Some(Ok(FileReport::Many { slots, comparisons, .. })) => mode
                .body(|| {
                    let mut sections: Vec<View> = Vec::new();
                    for (slot, comparison) in slots.iter().skip(1).zip(comparisons) {
                        if comparisons.len() > 1 {
                            sections.push(card_title(format!("{} → {}", slots[0].letter(), slot.letter()), p).into());
                        }
                        sections.push(
                            p.text()
                                .text(comparison.text.trim_end())
                                .is_text_selection_enabled(true)
                                .foreground(brush(p.text_primary))
                                .into(),
                        );
                        sections.push(report_table(&comparison.per_test, p));
                    }
                    StackPanel::new().spacing(p.appearance.item_spacing).children(sections).into()
                })
                .into(),
            Some(Err(e)) => note(e, p.error),
            None if tab.is_comparing() => note(self.tr(P::ReadingResults), p.text_secondary),
            None => note(self.tr(P::CompareChartHint), p.text_secondary),
        };
        let mut content = Vec::new();
        let below = Thickness::new(0., 0., 0., p.appearance.group_spacing);
        if tab.skipped > 0 {
            let count = Slot::ALL.len();
            let message = self.language.compare_capped(count, count + tab.skipped);
            content.push(keyed(
                0u64,
                p.text_at(12.)
                    .text(message)
                    .text_wrapping(TextWrapping::Wrap)
                    .foreground(brush(p.text_secondary))
                    .automation_id("tmr-compare-limit-note")
                    .margin(below),
            ));
        }
        if self.compare_files_open {
            content.push(keyed(1u64, Border::new().grid_row(1).margin(below).content(self.compare_files_panel(context))));
        }
        content.push(keyed(2u64, Border::new().grid_row(2).content(body)));
        card(row, p, title, Grid::new().rows([GridLength::Auto, GridLength::Auto, GridLength::STAR]).keyed_children(content))
    }
}

/// The largest PNG frame of an .ico, for About's logo (tmr.ico's is 256 px): an .ico's 6-byte header gives its frames' count, then its
/// directory, 16 bytes a frame, each one's width (0 for 256), its bytes' length and their offset. Only a PNG frame: WinUI decodes it.
fn largest_png(ico: &[u8]) -> Option<&[u8]> {
    const PNG: &[u8] = b"\x89PNG\r\n\x1a\n";
    let le32 = |bytes: &[u8]| u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as usize;
    let count = usize::from(u16::from_le_bytes([*ico.get(4)?, *ico.get(5)?]));
    (0..count)
        .filter_map(|i| {
            let entry = ico.get(6 + 16 * i..22 + 16 * i)?;
            let width = if entry[0] == 0 { 256 } else { usize::from(entry[0]) };
            let at = le32(&entry[12..16]);
            let frame = ico.get(at..at.checked_add(le32(&entry[8..12]))?)?;
            frame.starts_with(PNG).then_some((width, frame))
        })
        .max_by_key(|&(width, _)| width)
        .map(|(_, frame)| frame)
}

/// Both the About dialog and the report toolbar show the clipboard result in the current language.
fn copy_to_clipboard(text: &str) -> P {
    if let Err(error) = about::copy(text) {
        log::warn!("Copy to clipboard: {error}");
        P::ClipboardCopyFailed
    } else {
        P::ClipboardCopied
    }
}

struct ReportSnapshot {
    text: String,
    block: TextBlock,
}

impl ReportSnapshot {
    fn new(raw: String) -> Self {
        let text = Self::text(&raw);
        let block = selectable_report(&text);
        Self { text, block }
    }

    fn text(raw: &str) -> String {
        raw.trim_end().lines().collect::<Vec<_>>().join("\r\n")
    }
}

fn selectable_report(text: impl AsRef<str>) -> TextBlock {
    TextBlock::new().automation_id("tmr-report-text").text(text).text_wrapping(TextWrapping::NoWrap).is_text_selection_enabled(true)
}

struct ReportMode<'a> {
    style: Style<'a>,
    text: Option<&'a TextBlock>,
    language: Language,
    feedback: Option<P>,
    copy: Callback<()>,
    toggle: Callback<()>,
    chart: Option<(bool, Callback<()>)>,
}

fn output_title(title: TextBlock, feedback: Option<&str>) -> TextBlock {
    let title = if let Some(message) = feedback { title.text(message) } else { title };
    title.text_trimming(TextTrimming::CharacterEllipsis).vertical_alignment(VerticalAlignment::Center)
}

/// Keep both actions in fixed grid columns so a rapid second click hits the same button when clipboard feedback appears.
fn output_heading(p: Style<'_>, title: impl Into<View>, copy: Button, mode: Button) -> Grid {
    let title: View = title.into();
    Grid::new().columns([GridLength::STAR, GridLength::Auto, GridLength::Auto]).column_spacing(p.appearance.item_spacing / 2.).children((
        title,
        copy.padding(Thickness::xy(6., 2.)).grid_column(1),
        mode.padding(Thickness::xy(6., 2.)).grid_column(2),
    ))
}

impl ReportMode<'_> {
    fn title(&self, title: &str) -> TextBlock {
        output_title(card_title(title.to_owned(), self.style), self.feedback.map(|phrase| self.language.text(phrase)))
    }

    fn heading(&self, title: impl Into<View>) -> Grid {
        let p = self.style;
        let copy = p
            .button(Button::new(), self.language.text(P::Copy), ButtonStyle::Subtle)
            .automation_id("tmr-report-copy")
            .on_click(self.copy.clone());
        let mode = p
            .button(Button::new(), self.language.text(if self.text.is_some() { P::AsTable } else { P::AsText }), ButtonStyle::Subtle)
            .automation_id("tmr-report-mode")
            .on_click(self.toggle.clone());
        let head = output_heading(self.style, title, copy, mode);
        if let Some((shown, toggle)) = &self.chart {
            let chart = p
                .button(Button::new(), self.language.text(if *shown { P::AsTable } else { P::AsChart }), ButtonStyle::Subtle)
                .automation_id("tmr-report-chart")
                .padding(Thickness::xy(6., 2.))
                .grid_column(1)
                .on_click(toggle.clone());
            Grid::new().columns([GridLength::STAR, GridLength::Auto]).children((head, chart))
        } else {
            head
        }
    }

    fn content(&self, formatted: impl FnOnce() -> View) -> View {
        let p = self.style;
        match self.text {
            Some(text) => p.mono(text.clone(), p.appearance.mono_size).foreground(brush(p.text_primary)).into(),
            None => formatted(),
        }
    }

    fn body(&self, formatted: impl FnOnce() -> View) -> ScrollViewer {
        let gap = self.style.appearance.item_spacing;
        ScrollViewer::new()
            .vertical_scroll_bar_visibility(ScrollBarVisibility::Auto)
            .horizontal_scroll_bar_visibility(ScrollBarVisibility::Auto)
            .content(Border::new().padding(Thickness::new(0.0, 0.0, gap, gap)).content(self.content(formatted)))
    }
}

/// A report beside the results (TODO 109): its title, display mode and close button, then its verdict, lines and tables.
fn report_panel(report: &Report, p: Style<'_>, mode: ReportMode<'_>, close: Callback<()>) -> View {
    let colour = match report.outcome {
        crate::report::Verdict::Passed => p.success,
        crate::report::Verdict::Failed => p.error,
        crate::report::Verdict::Neutral => p.text_secondary,
    };
    detail_panel(mode.heading(mode.title(&report.title)), mode.body(|| formatted_report(report, p, colour)), p, mode.language, close)
}

fn detail_panel(heading: Grid, body: impl Into<View>, p: Style<'_>, language: Language, close: Callback<()>) -> View {
    let close = p
        .button(Button::new(), "✕", ButtonStyle::Subtle)
        .grid_column(1)
        .automation_id("tmr-result-close")
        .automation_name(language.text(P::Close))
        .on_click(close);
    let head = Grid::new().columns([GridLength::STAR, GridLength::Auto]).children((heading, close));
    Grid::new()
        .rows([GridLength::Auto, GridLength::STAR])
        .row_spacing(p.appearance.item_spacing)
        .children((head, Border::new().grid_row(1).content(body)))
        .into()
}

fn formatted_report(report: &Report, p: Style<'_>, verdict_colour: Color) -> View {
    let verdict = p
        .text()
        .text(report.verdict.clone())
        .font_weight(FontWeight::SEMI_BOLD)
        .foreground(brush(verdict_colour))
        .is_text_selection_enabled(true);
    let line = |text: &str| p.text().text(text).foreground(brush(p.text_secondary)).is_text_selection_enabled(true);
    let mut parts = vec![keyed(0u64, verdict)];
    parts.extend(report.lines.iter().enumerate().map(|(i, text)| keyed(1 + i as u64, line(text))));
    parts.extend(block_views(&report.blocks, 1 + report.lines.len() as u64, p));
    StackPanel::new().spacing(p.appearance.item_spacing).keyed_children(parts).into()
}

/// A startup section's tab (TODO 109): its blocks as the report panel draws them, scrolling both ways, or until setup sends them, when
/// they come
fn section_card(row: i32, title: &str, blocks: &[Block], p: Style<'_>, mode: ReportMode<'_>) -> View {
    if blocks.is_empty() {
        return card(
            row,
            p,
            card_title(title.to_owned(), p),
            p.text().text("At Start, once setup has detected them").foreground(brush(p.text_secondary)),
        );
    }
    let content = mode.content(|| StackPanel::new().spacing(p.appearance.item_spacing).keyed_children(block_views(blocks, 0, p)).into());
    let body = output_scroll::view("tmr-report-scroll", None, false, p.text_secondary, content);
    card(row, p, mode.heading(mode.title(title)), body)
}

/// A report's blocks (`report::Block`), keyed from `first`: a heading, a line, a warning in the error colour, a rule, an engine's table
fn block_views(blocks: &[Block], first: u64, p: Style<'_>) -> Vec<KeyedView> {
    let line = |text: &str| p.text().text(text).foreground(brush(p.text_secondary)).is_text_selection_enabled(true);
    blocks
        .iter()
        .enumerate()
        .map(|(i, block)| {
            let view: View = match block {
                Block::Heading(text) => card_title(text.clone(), p).margin(Thickness::new(0.0, 6.0, 0.0, 0.0)).into(),
                Block::Text(text) => line(text).into(),
                Block::Warning(text) => p.text().text(text.clone()).foreground(brush(p.error)).is_text_selection_enabled(true).into(),
                Block::Separator => Border::new().height(1.0).margin(Thickness::xy(0.0, 4.0)).background(brush(p.chart_grid)).into(),
                Block::Table(table) => report_table(table, p),
            };
            keyed(first + i as u64, view)
        })
        .collect()
}

/// One of the engine's tables (`TableData`), as the console draws it in text: its title, its headings, its rows, each column aligned as its
/// heading says, then its footer. A headline table (`emphasis`, TODO 119's grid) is larger, its first column strong, its rows striped.
fn report_table(table: &TableData, p: Style<'_>) -> View {
    let columns = table.headers.len().max(table.rows.iter().map(Vec::len).max().unwrap_or(0));
    let size = if table.emphasis { 14. } else { 12. };
    let align = |column: usize| match table.headers.get(column).map(|heading| heading.alignment) {
        Some(ColumnAlignment::Right) => HorizontalAlignment::Right,
        Some(ColumnAlignment::Center) => HorizontalAlignment::Center,
        _ => HorizontalAlignment::Left,
    };
    let cell = |text: &str, row: usize, column: usize, heading: bool| -> KeyedView {
        let colour = if heading { p.text_secondary } else { p.text_primary };
        let strong = heading || (table.emphasis && column == 0);
        let mut block = p.text_at(size);
        if !heading && matches!(table.headers.get(column).map(|h| h.alignment), Some(ColumnAlignment::FixedWidth)) {
            block = block.font_family(p.appearance.mono_family());
        }
        let block = block
            .text(text)
            .font_weight(if strong { FontWeight::SEMI_BOLD } else { FontWeight::NORMAL })
            .foreground(brush(colour))
            .is_text_selection_enabled(true)
            .horizontal_alignment(align(column))
            .grid_row(row as i32)
            .grid_column(column as i32);
        keyed(((row as u64) << 16) | column as u64, block)
    };
    // A headline table's every other row on the stripe, behind its cells (drawn first), across every column
    let mut cells: Vec<KeyedView> = if table.emphasis {
        (0..table.rows.len())
            .filter(|row| row % 2 == 1)
            .map(|row| {
                let stripe = Border::new()
                    .background(brush(p.stripe))
                    .corner_radius(3.0)
                    .grid_row(row as i32 + 1)
                    .grid_column(0)
                    .grid_column_span(columns.max(1) as i32);
                keyed((1 << 48) | row as u64, stripe)
            })
            .collect()
    } else {
        Vec::new()
    };
    cells.extend(table.headers.iter().enumerate().map(|(column, heading)| cell(&heading.text, 0, column, true)));
    for (row, values) in table.rows.iter().enumerate() {
        cells.extend(values.iter().enumerate().map(|(column, text)| cell(text, row + 1, column, false)));
    }
    let grid = Grid::new()
        .column_spacing(p.appearance.group_spacing)
        .row_spacing(p.appearance.item_spacing / 6.)
        .columns(vec![GridLength::Auto; columns])
        .rows(vec![GridLength::Auto; table.rows.len() + 1])
        .keyed_children(cells);
    let mut parts: Vec<KeyedView> = Vec::new();
    if let Some(title) = &table.title {
        parts.push(keyed(0u64, card_title(title.clone(), p).margin(Thickness::new(0.0, 6.0, 0.0, 0.0))));
    }
    parts.push(keyed(1u64, grid));
    if let Some(footer) = &table.footer {
        parts.push(keyed(2u64, p.text_at(12.).text(footer.clone()).foreground(brush(p.text_secondary)).is_text_selection_enabled(true)));
    }
    StackPanel::new().spacing(p.appearance.item_spacing / 2.).keyed_children(parts).into()
}

/// The dashboard and Appearance preview share the same track and percentage. Equal side columns keep the percentage centred
/// independently of the chart button; its label can trim within the left half.
fn progress_bar(bar: &Bar, paused: bool, width: f64, p: Style<'_>, toggle: Option<View>) -> View {
    let height = (PROGRESS_HEIGHT * p.appearance.ui_size / 14.).max(PROGRESS_HEIGHT);
    let f = bar.fraction.clamp(0., 1.);
    let fill = if f > 0. { f.max(height / width.max(height)) } else { 0. };
    let segment = Border::new().corner_radius((height - 2.) / 2.).background(brush(p.progress_fill)).opacity(if paused { 0.5 } else { 1. });
    let track = Grid::new().columns([GridLength::Star(fill), GridLength::Star(1. - fill)]).children((segment,));
    let percent = p
        .text_at(12.)
        .automation_id("tmr-progress-percent")
        .grid_column(1)
        .text(format!("{}%", bar.percent))
        .font_weight(FontWeight::SEMI_BOLD)
        .foreground(brush(p.progress_text))
        .vertical_alignment(VerticalAlignment::Center);
    let mut labels: Vec<View> = toggle.into_iter().collect();
    labels.push(percent.into());
    let overlay = Grid::new().columns([GridLength::STAR, GridLength::Auto, GridLength::STAR]).children(labels);
    Border::new()
        .automation_id("tmr-progress-bar")
        .min_height(height)
        .corner_radius(height / 2.)
        .background(brush(p.progress_track))
        .border_brush(brush(p.card_stroke))
        .border_thickness(1.)
        .content(Grid::new().children((track, overlay)))
        .tooltip(bar.about)
}

/// The large-page dialog's content: its text, and for the grant its candidates as a list under a header (TODO 113, the owner: radio
/// buttons spread too far apart), Type, Name and Note in fixed widths so the header lines up with the rows; a long name wraps; then the
/// broad mark's legend, once, as the console has it. The list supports keyboard selection and scrolls past six rows.
fn dialog_content(
    p: Style<'_>, text: TextBlock, words: &crate::model::LargePageDialog, on_select: impl IntoPayloadCallback<Option<usize>>,
) -> View {
    if words.choices.is_empty() {
        return text.into();
    }
    // The note is short ("You, recommended", or the broad mark, whose legend sits under the list), so the name takes the room
    const COLUMNS: [GridLength; 3] = [GridLength::Pixel(48.0), GridLength::Pixel(290.0), GridLength::Pixel(120.0)];
    // The list's height, past which it scrolls (TODO 113, the owner: a dozen candidates ran past the dialog, the last out of reach): six
    // rows and part of the next, so it shows there are more
    const LIST_HEIGHT: f64 = 260.0;
    let line = |kind: &str, name: &str, note: &str, bold: bool| {
        let weight = if bold { FontWeight::SEMI_BOLD } else { FontWeight::NORMAL };
        let label = p.text().text(name).font_weight(weight).text_wrapping(TextWrapping::Wrap).grid_column(1);
        let label: View = if bold { label.into() } else { label.tooltip(name) };
        Grid::new().columns(COLUMNS).column_spacing(p.appearance.item_spacing).children((
            p.text().text(kind).font_weight(weight).grid_column(0),
            label,
            p.text().text(note).font_weight(weight).text_wrapping(TextWrapping::Wrap).grid_column(2),
        ))
    };
    // A list item's content sits 12 px in, so the header does too
    let header = Border::new().margin(Thickness::new(12.0, 0.0, 0.0, 0.0)).content(line("Type", "Name", "Note", true));
    let items =
        words.choices.iter().enumerate().map(|(i, row)| DataItem::new(i, &row.name).content(line(row.kind, &row.name, &row.note, false)));
    let list = ListView::new()
        .selection_mode(ListViewSelectionMode::Single)
        .selected_index(words.chosen)
        .on_selection_changed(on_select)
        .max_height(LIST_HEIGHT)
        .items(items);
    let mut parts: Vec<KeyedView> = vec![keyed(0u64, text), keyed(1u64, header), keyed(2u64, list)];
    if let Some(legend) = &words.legend {
        parts.push(keyed(3u64, p.text().text(legend.clone()).text_wrapping(TextWrapping::Wrap)));
    }
    StackPanel::new().spacing(p.appearance.item_spacing).keyed_children(parts).into()
}

/// General preferences and links to release information.
fn preference_panel(
    p: Style<'_>, languages: (Language, LanguagePreference, Language), (startup, startup_error): (ToggleSwitch, Option<&str>),
    (auto_update, checking): (bool, bool), (general, history, restore): (GeneralControls, View, View),
    on_language: impl IntoPayloadCallback<Option<usize>>, (on_auto, on_check): (impl IntoPayloadCallback<bool>, impl IntoUnitCallback),
) -> View {
    let (language, saved, system) = languages;
    let selector = ComboBox::new()
        .automation_name(language.text(P::LanguageLabel))
        .items_source(std::iter::once(language.follow_windows(system)).chain(LANGUAGES.iter().map(|&(l, ..)| l.native_name().to_owned())))
        .selected_index(match saved {
            LanguagePreference::System => 0,
            LanguagePreference::Fixed(l) => l.index() + 1,
        })
        .on_selection_changed(on_language);
    let auto = switch_row(p, language.text(P::AutoUpdate), ToggleSwitch::new().is_on(auto_update).on_toggled(on_auto));
    let check = p.button_when(Button::new(), language.text(P::CheckUpdates), ButtonStyle::Default, !checking).on_click(on_check);
    let release = p.native_surface(
        HyperlinkButton::new()
            .navigate_uri(update::RELEASES)
            .expect("fixed HTTPS release page")
            .content(p.label().text(language.text(P::OpenRelease))),
    );
    let actions = Grid::new().columns([GridLength::STAR, GridLength::STAR]).column_spacing(p.appearance.item_spacing).children((
        check.horizontal_alignment(HorizontalAlignment::Left),
        release.grid_column(1).horizontal_alignment(HorizontalAlignment::Right),
    ));
    let stack = || StackPanel::new().spacing(p.appearance.item_spacing);
    let sign_in = switch_row(p, language.text(P::OpenAtSignIn), startup.automation_id("tmr-windows-startup"));
    let mut startup_rows = vec![keyed(0u64, sign_in)];
    if let Some(error) = startup_error {
        startup_rows.push(keyed(1u64, selectable_dialog_text(p, error)));
    }
    startup_rows.push(keyed(2u64, general.start_on_open));
    let startup = stack().keyed_children(startup_rows);
    let display = stack().children((
        settings_row(p, p.text().text(language.text(P::LanguageLabel)).text_wrapping(TextWrapping::Wrap), p.native_surface(selector)),
        general.meters,
    ));
    ScrollViewer::new()
        .vertical_scroll_bar_visibility(ScrollBarVisibility::Auto)
        .content(StackPanel::new().spacing(p.appearance.group_spacing).children((
            settings_section(p, language.text(P::Startup), startup),
            settings_section(p, language.text(P::Display), display),
            settings_section(p, language.text(P::RunPreferences), general.run),
            settings_section(p, language.text(P::Recording), history),
            settings_section(p, language.text(P::Updates), stack().children((auto, actions))),
            settings_section(
                p,
                language.text(P::RestoreDefaults),
                settings_row(p, p.text().text(language.text(P::RestoreSummary)).text_wrapping(TextWrapping::Wrap), restore),
            ),
        )))
        .into()
}

fn history_controls(
    p: Style<'_>, language: Language, settings: &crate::settings::Settings, editable: bool, enable: impl IntoPayloadCallback<bool>,
    keep: impl IntoPayloadCallback<bool>,
) -> View {
    StackPanel::new()
        .spacing(p.appearance.item_spacing)
        .children((
            switch_row(
                p,
                language.text(P::LiveHistory),
                ToggleSwitch::new().is_enabled(editable).is_on(settings.live_history).on_toggled(enable),
            ),
            switch_row(
                p,
                language.text(P::KeepEachRun),
                ToggleSwitch::new().is_enabled(editable).is_on(settings.live_keep == tmr::live_history::Retention::Paired).on_toggled(keep),
            ),
            p.text_at(12.).text(language.text(P::RecorderRetentionHint)).text_wrapping(TextWrapping::Wrap),
        ))
        .into()
}

fn switch_row(p: Style<'_>, words: &str, switch: ToggleSwitch) -> View {
    settings_row(p, p.text().text(words).text_wrapping(TextWrapping::Wrap), p.native_surface(switch.automation_name(words))).into()
}

fn settings_row(p: Style<'_>, label: impl Into<View>, control: impl Into<View>) -> Grid {
    Grid::new().columns([GridLength::STAR, GridLength::Auto]).column_spacing(p.appearance.group_spacing).children((
        Border::new().vertical_alignment(VerticalAlignment::Center).content(label),
        Border::new()
            .grid_column(1)
            .vertical_alignment(VerticalAlignment::Center)
            .horizontal_alignment(HorizontalAlignment::Right)
            .content(control),
    ))
}

fn settings_section(p: Style<'_>, title: &str, content: impl Into<View>) -> View {
    card(0, p, card_title(title.into(), p).automation_heading_level(AutomationHeadingLevel::Level2), content)
}

pub(crate) enum PriorityEdit {
    Worker(ThreadPriority),
    Window(Option<ThreadPriority>),
}

impl PriorityEdit {
    fn apply(self, priorities: &mut Priorities) {
        match self {
            Self::Worker(priority) => priorities.worker = priority,
            Self::Window(priority) => priorities.window = priority,
        }
    }
}

fn priority_controls(p: Style<'_>, lang: Language, priorities: Priorities, editable: bool, edit: Callback<PriorityEdit>) -> View {
    const OPTIONS: [(ThreadPriority, P); 4] = [
        (ThreadPriority::Normal, P::PriorityNormal),
        (ThreadPriority::AboveNormal, P::PriorityAboveNormal),
        (ThreadPriority::High, P::PriorityHigh),
        (ThreadPriority::Realtime, P::PriorityTimeCritical),
    ];
    let labels = || OPTIONS.map(|(_, label)| lang.text(label));
    let index = |priority| OPTIONS.iter().position(|(value, _)| *value == priority).expect("listed thread priority");
    let row = |id: &'static str, label, combo: ComboBox| {
        let words = lang.text(label);
        settings_row(
            p,
            p.text().text(words).text_wrapping(TextWrapping::Wrap),
            p.native_surface(combo.is_enabled(editable).automation_name(words).automation_id(id)),
        )
    };
    let worker_edit = edit.clone();
    let worker =
        ComboBox::new().items_source(labels()).selected_index(index(priorities.worker)).on_selection_changed(move |i: Option<usize>| {
            if let Some((value, _)) = i.and_then(|i| OPTIONS.get(i)) {
                worker_edit.call(PriorityEdit::Worker(*value));
            }
        });
    let window = ComboBox::new()
        .items_source(std::iter::once(lang.text(P::FollowWorkerPriority)).chain(labels()))
        .selected_index(priorities.window.map_or(0, |priority| index(priority) + 1))
        .on_selection_changed(move |i: Option<usize>| match i {
            Some(0) => edit.call(PriorityEdit::Window(None)),
            Some(i) if i <= OPTIONS.len() => edit.call(PriorityEdit::Window(Some(OPTIONS[i - 1].0))),
            _ => {}
        });
    StackPanel::new()
        .spacing(p.appearance.item_spacing)
        .children((
            row("tmr-worker-priority", P::WorkerThreadPriority, worker),
            row("tmr-window-priority", P::WindowThreadPriority, window),
        ))
        .into()
}

struct GeneralControls {
    start_on_open: View,
    meters: View,
    run: View,
}

fn settings_content(
    p: Style<'_>, (settings, lang): (&crate::settings::Settings, Language), on_start: impl IntoPayloadCallback<bool>,
    on_serials: impl IntoPayloadCallback<bool>,
    (elevated, on_admin, on_unprotected, (checking, on_check)): (
        bool,
        impl IntoPayloadCallback<bool>,
        impl IntoPayloadCallback<bool>,
        (bool, impl IntoUnitCallback),
    ),
    on_meters: impl IntoPayloadCallback<Option<usize>>, (editable, on_priority): (bool, Callback<PriorityEdit>),
) -> GeneralControls {
    let start = switch_row(p, lang.text(P::StartOnOpen), ToggleSwitch::new().is_on(settings.start_on_open).on_toggled(on_start));
    let serials = switch_row(p, lang.text(P::Serials), ToggleSwitch::new().is_on(settings.keep_serials).on_toggled(on_serials));
    // Give the native radio group the remaining width so it can wrap its three options at larger text sizes.
    let meters = Grid::new().columns([GridLength::Auto, GridLength::STAR]).column_spacing(p.appearance.group_spacing).children((
        p.text().text(lang.text(P::Meters)).vertical_alignment(VerticalAlignment::Center),
        p.native_surface(
            RadioButtons::new()
                .automation_name(lang.text(P::Meters))
                .items_source([P::Both, P::TextOnly, P::Gauges].map(|p| lang.text(p)))
                .max_columns(3)
                .selected_index(settings.meters.index())
                .on_selection_changed(on_meters),
        )
        .grid_column(1)
        .horizontal_alignment(HorizontalAlignment::Right),
    ));
    let priorities = priority_controls(p, lang, settings.priorities, editable, on_priority);
    let panel = StackPanel::new().spacing(p.appearance.item_spacing);
    let tip = lang.text(P::UnprotectedTip);
    let unprotected = ToggleSwitch::new().is_on(settings.allow_unprotected).automation_help_text(tip);
    let run = if elevated {
        let admin = switch_row(p, lang.text(P::AdminSwitch), ToggleSwitch::new().is_on(settings.allow_admin).on_toggled(on_admin));
        // Directly under the administrator switch: both are this account's, in this elevated home
        let unprotected = switch_row(p, lang.text(P::UnprotectedSwitch), unprotected.on_toggled(on_unprotected))
            .tooltip_with(crate::chart::chart_tooltip(tip));
        panel.children((priorities, serials, admin, unprotected))
    } else {
        // The administrator's switch, greyed: its link checks and changes it as administrator, where the question is asked
        let row = switch_row(p, lang.text(P::UnprotectedSwitch), unprotected.is_enabled(false));
        let check = p.native_surface(
            HyperlinkButton::new()
                .is_enabled(!checking)
                .automation_name(lang.text(P::UnprotectedNeedsAdmin))
                .content(p.label().text(lang.text(P::UnprotectedNeedsAdmin)))
                .on_click(on_check),
        );
        let unprotected = StackPanel::new().children((row, check)).tooltip_with(crate::chart::chart_tooltip(tip));
        panel.children((priorities, serials, unprotected))
    };
    let hint = p.text().text(lang.text(P::PreferenceSave)).text_wrapping(TextWrapping::Wrap);
    let run = StackPanel::new().spacing(p.appearance.item_spacing).children((run, hint));
    GeneralControls { start_on_open: start, meters: meters.into(), run: run.into() }
}

/// A single selection can span all lines. WinUI supplies the selection's right-click Copy and Ctrl+C.
fn selectable_dialog_text(p: Style<'_>, text: &str) -> View {
    p.text().text(text).text_wrapping(TextWrapping::Wrap).is_text_selection_enabled(true).into()
}

fn card_title(title: String, p: Style<'_>) -> TextBlock {
    p.text().text(title).font_weight(FontWeight::SEMI_BOLD)
}

/// Match a single title line at the selected font size, including when neighbouring controls make the heading taller.
fn title_button(button: Button) -> Button {
    button
        .min_height(0.)
        .padding(Thickness::xy(6., 0.))
        .resource_overrides(ResourceOverrides::new().set("ButtonBorderThemeThickness", Thickness::xy(1., 0.)))
        .vertical_alignment(VerticalAlignment::Center)
}

fn legend_text(text: &str, p: Style<'_>) -> TextBlock {
    p.text_at(12.).text(text).foreground(brush(p.text_secondary)).vertical_alignment(VerticalAlignment::Center)
}

/// A WinUI-style card: card fill, hairline stroke, 8 px corners, a title line.
fn card(row: i32, p: Style<'_>, title: impl Into<View>, content: impl Into<View>) -> View {
    Border::new()
        .grid_row(row)
        .background(brush(p.card_background))
        .border_brush(brush(p.card_stroke))
        .border_thickness(1.0)
        .corner_radius(8.0)
        .padding(p.appearance.group_spacing)
        .content(
            Grid::new()
                .rows([GridLength::Auto, GridLength::STAR])
                .row_spacing(p.appearance.item_spacing)
                .children((Border::new().grid_row(0).content(title), Border::new().grid_row(1).content(content))),
        )
        .into()
}

/// `StepRow::HEADINGS`'s columns: C# and T# hold 3 digits, a night's cycles, and Time a step's 00:00:15
const TABLE_COLUMNS: [GridLength; StepRow::COLUMNS] = [
    GridLength::Pixel(32.0),
    GridLength::Pixel(32.0),
    GridLength::Star(1.0),
    GridLength::Pixel(64.0),
    GridLength::Pixel(88.0),
    GridLength::Pixel(64.0),
    GridLength::Pixel(80.0),
    GridLength::Pixel(56.0),
];

/// The columns a row shows beside a report: the cycle, the step and its label
const COMPACT: [usize; 3] = [0, 1, 2];

/// One table line; the header uses the same columns and padding so the columns line up. `flagged` marks a non-zero count: palette error
/// red, semi-bold (egui's `.strong()`). `compact`, beside a report: the cycle, the step and the label alone, the label flagged when any
/// count is. `selected`: its report is the one open, an accent outline.
fn table_row(
    cells: &[String; StepRow::COLUMNS], p: Style<'_>, stripe: Option<Brush>, header: bool, flagged: [bool; StepRow::COLUMNS],
    compact: bool, selected: bool,
) -> View {
    let weight = if header { FontWeight::SEMI_BOLD } else { FontWeight::NORMAL };
    let text = if header { p.text_secondary } else { p.text_primary };
    let all: [usize; StepRow::COLUMNS] = std::array::from_fn(|column| column);
    let shown: &[usize] = if compact { &COMPACT } else { &all };
    let any_flagged = flagged.contains(&true);
    let cell = |(at, &column): (usize, &usize)| -> KeyedView {
        let flag = if compact && column == 2 { any_flagged } else { flagged[column] };
        let block = p
            .text()
            .text(cells[column].clone())
            .font_weight(if flag { FontWeight::SEMI_BOLD } else { weight })
            .foreground(brush(if flag { p.error } else { text }))
            .text_trimming(TextTrimming::CharacterEllipsis)
            .horizontal_alignment(if column == 2 { HorizontalAlignment::Left } else { HorizontalAlignment::Right })
            .grid_column(at as i32);
        keyed(column as u64, block)
    };
    let columns: Vec<GridLength> = shown.iter().map(|&column| TABLE_COLUMNS[column]).collect();
    // The row button contributes one DIP on each edge. Include it in the original row height and column inset.
    let inset = if header { 0. } else { 1. };
    let outline = if selected { 1. } else { 0. };
    let used = inset + outline;
    let padding = Thickness::new(8. - used, 4. - used, 12. - used, 4. - used);
    let border = match stripe {
        Some(colour) => Border::new().background(colour),
        None => Border::new(),
    };
    border
        .border_brush(brush(p.accent))
        .border_thickness(outline)
        .corner_radius(4.0)
        .padding(padding)
        .content(Grid::new().columns(columns).column_spacing(p.appearance.group_spacing).keyed_children(shown.iter().enumerate().map(cell)))
        .into()
}

#[cfg(test)]
mod ui_fixture;

#[cfg(test)]
mod tests {
    use super::{Style, largest_png};
    use crate::settings::Appearance;

    #[test]
    fn closing_a_chart_restores_the_live_results_layout_it_was_opened_from() {
        use super::LiveResultsLayout::*;
        let mut layout = Dashboard;
        layout.chart(true);
        assert_eq!(layout, Chart);
        layout.chart(false);
        assert_eq!(layout, Dashboard);
        layout = Expanded;
        layout.chart(true);
        layout.chart(false);
        assert_eq!(layout, Expanded);
    }

    #[test]
    fn a_saved_plan_preview_does_not_turn_an_ordinary_launch_into_a_utility_invocation() {
        let (plan, app_launch) = super::initial_plan(vec!["tmr".into()], Some("--startup-debug --allow-admin"));
        assert!(app_launch);
        assert_eq!(plan, ["tmr", "--startup-debug"]);
        let (plan, app_launch) = super::initial_plan(plan, Some("cycles=2"));
        assert!(!app_launch);
        assert_eq!(plan, ["tmr", "--startup-debug"]);
    }

    #[test]
    fn minimum_window_reserves_both_control_rows_beside_the_gauges() {
        let appearance = Appearance::default();
        let style = Style::new(&appearance, false);
        for width in [720., 760., 850., 1040., 1200.] {
            let inner = width - 2. * appearance.outer_margin;
            let system = super::system_panel_width(width, style);
            assert!(system > 0. && system <= inner * 0.45);
            assert!(inner - 2. * appearance.group_spacing - 1. - system >= super::resources::controls_width(style));
        }
    }

    #[test]
    fn translated_commands_and_tabs_remain_distinguishable() {
        use std::collections::HashSet;
        // Menu item keys and the selector's selected text both use translated labels.
        for &(lang, ..) in super::LANGUAGES {
            let commands: HashSet<_> = super::MENU_ACTIONS.iter().map(|&key| lang.text(key)).collect();
            let tabs: HashSet<_> = super::Tab::ALL.iter().map(|tab| tab.label(lang)).collect();
            assert_eq!(commands.len(), super::MENU_ACTIONS.len(), "{lang:?} menu");
            assert_eq!(tabs.len(), super::Tab::ALL.len(), "{lang:?} tabs");
        }
    }

    /// About's logo is the icon's largest PNG frame (a width of 0 is 256), a larger BMP frame passed over; nothing from a directory that
    /// points past the file's end, or from bytes that aren't an icon
    #[test]
    fn the_logo_is_the_icons_largest_png_frame() {
        let png = |name: &str| [&b"\x89PNG\r\n\x1a\n"[..], name.as_bytes()].concat();
        let (small, large, bmp) = (png("small"), png("large"), b"a BMP frame".to_vec());
        let frames = [(48u8, &small), (0, &large), (255, &bmp)];
        let mut ico = vec![0, 0, 1, 0, frames.len() as u8, 0];
        let mut at = 6 + 16 * frames.len();
        for (width, bytes) in frames {
            ico.extend([width, width, 0, 0, 1, 0, 32, 0]);
            ico.extend((bytes.len() as u32).to_le_bytes());
            ico.extend((at as u32).to_le_bytes());
            at += bytes.len();
        }
        for (_, bytes) in frames {
            ico.extend(bytes);
        }
        assert_eq!(largest_png(&ico), Some(&large[..]));
        assert_eq!(largest_png(&ico[..60]), None, "the frames cut off");
        assert_eq!(largest_png(b"not an icon"), None);
    }
}
