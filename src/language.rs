//! Shared, offline GUI and CLI presentation. Test identifiers, machine-readable output and diagnostic transcripts are stable.
use std::collections::HashMap;
use std::sync::OnceLock;

use fluent_bundle::concurrent::FluentBundle;
use fluent_bundle::{FluentArgs, FluentResource};
use unic_langid::LanguageIdentifier;

use crate::formatting::ByteSize;
use crate::frontend::preflight::{MemoryEstimate, MemoryHeadroom};

mod preference;
pub use preference::{LanguagePreference, system_language};

// One row per catalogue. Order is the public, one-based CLI ID and is append-only.
macro_rules! languages {
    ($($(#[$attr:meta])* $name:ident, $code:literal, $english:literal, $native:literal, $locale:literal;)+) => {
        #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
        pub enum Language { $($(#[$attr])* $name,)+ }
        pub const LANGUAGES: &[(Language, &str, &str, &str)] = &[$((Language::$name, $code, $english, $native),)+];
        impl Language {
            fn locale(self) -> &'static str { match self { $(Self::$name => $locale,)+ } }
            fn source(self) -> &'static str { match self { $(Self::$name => include_str!(concat!("language/", $code, ".ftl")),)+ } }
        }
    }
}
languages! {
    #[default] English, "en", "English", "English", "en";
    Italian, "it", "Italian", "Italiano", "it";
    Russian, "ru", "Russian", "Русский", "ru";
    Chinese, "zh", "Chinese", "简体中文", "zh-Hans";
    Japanese, "ja", "Japanese", "日本語", "ja";
    Spanish, "es", "Spanish", "Español", "es";
}

pub(crate) fn supported_list() -> String {
    LANGUAGES.iter().enumerate().map(|(i, (_, code, _, native))| format!("{} {code} {native}", i + 1)).collect::<Vec<_>>().join(", ")
}

macro_rules! phrases {
    ($($key:ident,)+) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        pub enum Phrase { $($key,)+ }
        impl Phrase { const ALL: &[(Self, &str)] = &[$((Self::$key, stringify!($key)),)+]; }
    }
}
phrases! {
    Start,
    Stop,
    Stopping,
    Finishing,
    RunAgain,
    LoadConfig,
    LoadConfigTitle,
    ConfigFileTypes,
    AllSupportedFiles,
    TmrPlansFilter,
    TmrConfigsFilter,
    Tm5ConfigsFilter,
    OpenTmrPlanTitle,
    SaveTmrPlanTitle,
    MenuButton,
    Choose,
    ThisRun,
    ChooseFiles,
    Files,
    SelectedFiles,
    MakeBaseline,
    MakeA,
    ShareRun,
    BundleResult,
    CalibrationCurve,
    BundleSanitize,
    BundleSanitizedHint,
    BundleOriginalHint,
    BundleFindingFiles,
    BundleSaveZip,
    BundleSaved,
    BundleFileType,
    ResultsAndBundlesFilter,
    CopyFileName,
    CopyFolderPath,
    CopyFullPath,
    ChartOrder,
    SortLegend,
    SortAscending,
    SortDescending,
    CompareBaseline,
    CompareOther,
    CompareFilesTitle,
    Baseline,
    Compared,
    Plan,
    Memory,
    Cycles,
    Errors,
    OpenLog,
    OpenLogs,
    Copy,
    AsText,
    AsTable,
    AsChart,
    ChartMetric,
    AllChartMetrics,
    BandwidthBySize,
    BandwidthByTier,
    LatencyBySize,
    LatencyByTier,
    SweepOperation,
    SweepAllOperations,
    SweepRead,
    SweepWrite,
    SweepCopy,
    SavedRunTitle,
    ViewSavedRun,
    BackToLive,
    ExpandResults,
    ShowSteps,
    HideSteps,
    Dashboard,
    StopLiveRun,
    NewerSteps,
    OlderSteps,
    PerformanceCharts,
    BandwidthMetric,
    LatencyMetric,
    TurnaroundMetric,
    CompareChartHint,
    ReadingResults,
    ClearFile,
    ResumeLive,
    OpenResults,
    OpenResultsFolder,
    Sanitize,
    SanitizeSingle,
    Calibrate,
    Settings,
    SettingsSaveFailed,
    GeneralSettings,
    Startup,
    Display,
    RunPreferences,
    Recording,
    Updates,
    RestoreSummary,
    BuildInformation,
    SensorFeeds,
    RunStartup,
    SkinAndDisplay,
    Appearance,
    Skin,
    SkinHint,
    CustomSkin1,
    CustomSkin2,
    CustomSkin3,
    TmrDefaultSkin,
    TmrDefaultNarrowSkin,
    LoadTheme,
    SaveTheme,
    ThemeFiles,
    ThemeLoaded,
    ThemeLoadFailed,
    ThemeSaved,
    ThemeSaveFailed,
    AppearanceFonts,
    InterfaceFont,
    MonoFont,
    DefaultFont,
    FontUnavailable,
    InterfaceSize,
    ReportSize,
    TimerSize,
    AppearanceSpacing,
    OuterMargin,
    SectionSpacing,
    ItemSpacing,
    AppearanceColours,
    Vibrance,
    VibranceHint,
    ColourRole,
    RestoreColour,
    RestoreAppearance,
    ColourMainText,
    ColourMutedText,
    ColourError,
    ColourCritical,
    ColourWarning,
    ColourSuccess,
    ColourNeutral,
    ColourOnStatus,
    ColourAccent,
    ColourSeal,
    ColourGrid,
    ColourTransition,
    ChartPreview,
    BarLabelsOutside,
    BarEdgeHighlight,
    FollowSkin,
    ColourChartCurrent,
    ColourChartBaseline,
    ChartReference1,
    ChartReference2,
    ChartReference3,
    ChartReference4,
    ChartReference5,
    ChartReference6,
    ColourCard,
    ColourBorder,
    ColourStripe,
    ColourTrack,
    ColourFill,
    ColourPercentage,
    ColourWindow,
    ColourControl,
    RestoreDefaults,
    RestoreScope,
    RestoreAdmin,
    RestoreUnprotected,
    Cancel,
    PreferencesRestored,
    RecoveryCopies,
    RunNotifications,
    Integrations,
    AutoDetect,
    WaitForFeeds,
    FeedWaitSeconds,
    FailStartup,
    ZenTimingsStart,
    ZenSensors,
    LibreSensors,
    ZenTransport,
    LibreTransport,
    LocalNamedPipe,
    SnapshotFile,
    AutomaticPath,
    SensorCollection,
    SensorCollectionLight,
    SensorCollectionFull,
    SensorCollectionHelp,
    IntegrationInterval,
    ZenExpectedInterval,
    MatchTmrInterval,
    StartWithTmr,
    CloseOnTmrExit,
    CompanionPriority,
    IdleProcess,
    BelowNormalProcess,
    RelativePriorityHelp,
    RealtimeProcess,
    RealtimeProcessHelp,
    ProviderRefresh,
    CustomRefresh,
    RefreshMilliseconds,
    LhmLaunchIntervalHelp,
    IntegrationHelp,
    FeedPreview,
    FeedWaiting,
    FeedAfterCalibration,
    FeedReadyAfterCalibration,
    FeedReady,
    FeedNumericReady,
    FeedCaptured,
    FeedReceiving,
    FeedSlowCadence,
    FeedUnavailable,
    FeedDelayed,
    FeedLastReady,
    FeedLastReceiving,
    FeedLastSlowCadence,
    FeedLastUnavailable,
    FeedLastDelayed,
    FeedNotPolled,
    FeedRefreshUnknown,
    HistoryOpening,
    RecorderAfterCalibration,
    HistoryWriting,
    HistoryFinished,
    HistoryFailed,
    NotificationMaster,
    NotifyShort,
    ToggleOn,
    NotifyDemoScope,
    NotifyRunning,
    NotifyAudioFiles,
    NotifyAccountProfile,
    NotifyAdminProfile,
    NotifyFirstError,
    OpenAtSignIn,
    NotifyAppStart,
    NotifyTestStart,
    NotifyPower,
    PowerShutdown,
    PowerRestart,
    PowerSleep,
    PowerHibernate,
    PowerFirmware,
    NotifyNextBoot,
    UefiAppScoped,
    UefiTestScoped,
    UefiKeep,
    PowerCountdown,
    NotifyEnd,
    NotifySound,
    NotifyCommonEndSound,
    NotifyUseEndSound,
    NotifyCommand,
    NotifyOff,
    NotifyBuiltIn,
    NotifyChooseSound,
    NotifyChooseCommand,
    NotifyCommandOff,
    NotifyPlay,
    NotifyPlayStop,
    NotifyPlaying,
    NotifyReset,
    About,
    Close,
    Replace,
    Keep,
    OpenTheResults,
    NoErrors,
    NoSteps,
    LogHint,
    Parameters,
    DisplayMode,
    LanguageLabel,
    LiveHistory,
    OpenRecording,
    LocateRecording,
    LatestRecording,
    ReadingRecording,
    NoMatchingLog,
    KeepEachRun,
    RecorderRetentionHint,
    StartOnOpen,
    Serials,
    CheckUpdates,
    OpenRelease,
    AsWindows,
    Light,
    Dark,
    Ready,
    Running,
    StoppingBadge,
    Passed,
    Failed,
    Interrupted,
    NotRun,
    SavedMidRun,
    NoFinalVerdict,
    Calibrating,
    StartupCacheMeasure,
    StartupCacheRecheck,
    TabRun,
    TabLog,
    TabPlan,
    TabSystem,
    TabThreads,
    TabMemory,
    TabCompare,
    RuntimeTip,
    AutoUpdate,
    Checking,
    Current,
    Outdated,
    Offline,
    Meters,
    Both,
    TextOnly,
    Gauges,
    AdminSwitch,
    UnprotectedSwitch,
    UnprotectedTip,
    UnprotectedNeedsAdmin,
    PreferenceSave,
    RunSetup,
    Demo,
    ExitDemo,
    Project,
    Description,
    CopyBuildInfo,
    ClipboardCopied,
    ClipboardCopyFailed,
    Runtime,
    Cycle,
    Test,
    Remaining,
    FinishingCycle,
    Pending,
    NoData,
    Usage,
    GuiHelp,
    DemoHelp,
    QuickHelp,
    ConfigHelp,
    MemoryHelp,
    ResultsHelp,
    Reference,
    Previous,
    NoEnd,
    Dismiss,
    Yes,
    No,
    MemoryFree,
    Workers,
    SkipCores,
    SkipId,
    WordBits,
    FailedBits,
    FailedChecks,
    Words,
    Throughput,
    RecentAverage,
    StepAverage,
    SealAverage,
    ShowThroughput,
    HideThroughput,
    Seal,
    SealedPass,
    RecentThroughputTip,
    Results,
    Steps,
    DemoSpeed,
    DemoNotifications,
    DemoFirstErrorNotification,
    DemoEndNotification,
    DemoSoundFailed,
    Simulated,
    AdminTitle,
    CliArgs,
    UseRunDefault,
    WorkerThreadPriority,
    WindowThreadPriority,
    FollowWorkerPriority,
    PriorityNormal,
    PriorityAboveNormal,
    PriorityHigh,
    PriorityTimeCritical,
    IntegrationWorkerPriorityHint,
    ReservePercentAvailable,
    ReserveGiBAvailable,
    ReservePercentTotal,
    ReserveGiBTotal,
    TargetPercentTotal,
    TargetGiB,
    Rounding,
    RoundingDirection,
    RoundingStep,
    RoundUp,
    RoundDown,
    RoundNearest,
    InstalledCapacityUnavailable,
    AvailableMemoryUnknown,
    AllocationLowHeadroom,
    AllocationZero,
    TargetAboveInstalled,
    NextRun,
    LastRun,
    NoSelection,
    StopHint,
}

struct Catalogue {
    bundle: FluentBundle<FluentResource>,
    labels: HashMap<Phrase, String>,
}
static CATALOGUES: [OnceLock<Catalogue>; LANGUAGES.len()] = [const { OnceLock::new() }; LANGUAGES.len()];

fn compact_size(bytes: u64) -> String {
    use crate::reporting::formatters::{DefaultFormatter, ReportFormatter};

    let formatted = DefaultFormatter::new().format_bytes_precise(bytes, 2);
    let (number, unit) = formatted.split_once(' ').expect("formatter includes binary unit");
    format!("{} {unit}", number.trim_end_matches('0').trim_end_matches('.'))
}

impl Language {
    pub fn index(self) -> usize {
        self as usize
    }
    pub fn code(self) -> &'static str {
        LANGUAGES[self.index()].1
    }
    pub fn native_name(self) -> &'static str {
        LANGUAGES[self.index()].3
    }
    pub fn parse(input: &str) -> Option<Self> {
        LANGUAGES
            .iter()
            .enumerate()
            .find(|(i, (_, code, name, native))| {
                input.parse::<usize>().ok() == Some(i + 1)
                    || code.eq_ignore_ascii_case(input)
                    || name.eq_ignore_ascii_case(input)
                    || native.to_lowercase() == input.to_lowercase()
                    || (*code == "zh" && input == "中文")
            })
            .map(|(_, entry)| entry.0)
            .or_else(|| Self::from_tag(input))
    }
    fn catalogue(self) -> &'static Catalogue {
        CATALOGUES[self.index()].get_or_init(|| {
            let mut bundle = FluentBundle::new_concurrent(vec![self.locale().parse().expect("registered language tag")]);
            bundle
                .add_resource(FluentResource::try_new(self.source().to_owned()).expect("embedded Fluent catalogue"))
                .expect("unique messages");
            let mut labels = HashMap::new();
            for &(key, id) in Phrase::ALL {
                if let Some(pattern) = bundle.get_message(id).and_then(|m| m.value()) {
                    let mut errors = Vec::new();
                    let value = bundle.format_pattern(pattern, None, &mut errors);
                    if errors.is_empty() {
                        labels.insert(key, value.into_owned());
                    }
                }
            }
            Catalogue { bundle, labels }
        })
    }
    pub fn text(self, key: Phrase) -> &'static str {
        self.catalogue().labels.get(&key).or_else(|| Self::English.catalogue().labels.get(&key)).expect("English translation")
    }
    fn message(self, id: &str, args: FluentArgs<'_>) -> String {
        for lang in [self, Self::English] {
            let bundle = &lang.catalogue().bundle;
            if let Some(pattern) = bundle.get_message(id).and_then(|m| m.value()) {
                let mut errors = Vec::new();
                let value = bundle.format_pattern(pattern, Some(&args), &mut errors);
                if errors.is_empty() {
                    return value.into_owned();
                }
            }
        }
        unreachable!("tested English message {id}")
    }
    fn language_label(self, id: &str, named: Self) -> String {
        let mut args = FluentArgs::new();
        args.set("name", named.native_name());
        self.message(id, args)
    }
    pub fn follow_windows(self, detected: Self) -> String {
        self.language_label("FollowWindows", detected)
    }
    pub fn windows_changed(self, detected: Self) -> String {
        self.language_label("WindowsChanged", detected)
    }
    pub fn keep_language(self, fixed: Self) -> String {
        self.language_label("KeepLanguage", fixed)
    }
    pub fn admin_question(self, folder: &str) -> String {
        let mut args = FluentArgs::new();
        args.set("folder", folder);
        self.message("AdminQuestion", args)
    }
    pub fn zen_cadence(self, feed: &crate::hardware::LiveFeed) -> Option<String> {
        let mut details = self.zen_refresh_spacing(feed)?;
        let cadence = feed.cadence()?;
        let mut args = FluentArgs::new();
        args.set("new", cadence.new.to_string());
        args.set("repeated", cadence.repeated.to_string());
        details.push('\n');
        details.push_str(&self.message("ZenTimestampCounts", args));
        Some(details)
    }
    /// Final tooltips get their run-wide refresh counts from the same summary as the transcript.
    pub fn zen_refresh_spacing(self, feed: &crate::hardware::LiveFeed) -> Option<String> {
        let cadence = feed.cadence()?;
        let seconds = |duration: Option<std::time::Duration>| {
            duration.map_or_else(|| "—".to_owned(), |value| format!("{:.1} s", value.as_secs_f64()))
        };
        let mut args = FluentArgs::new();
        args.set("target", seconds(Some(cadence.target)));
        args.set("observed", seconds(cadence.observed_spacing()));
        args.set("poll", seconds(cadence.poll_spacing));
        args.set("age", seconds(Some(cadence.last_age)));
        Some(self.message("ZenCadence", args))
    }
    pub fn feed_reliability(self, totals: &crate::hardware::FeedReliability) -> String {
        if totals.attempted == 0 {
            return self.text(Phrase::FeedNotPolled).to_owned();
        }
        let mut args = FluentArgs::new();
        args.set("ratio", format!("{}/{}", totals.successful(), totals.attempted));
        args.set("failed", totals.failed.to_string());
        args.set("dropouts", totals.failure_episodes.to_string());
        args.set("delays", totals.delayed_episodes.to_string());
        let mut details = self.message("FeedPollTotals", args);
        details.push('\n');
        if let (Some(distinct), Some(repeated)) = (totals.distinct_refreshes, totals.repeated_refreshes) {
            let mut args = FluentArgs::new();
            args.set("distinct", distinct.to_string());
            args.set("repeated", repeated.to_string());
            details.push_str(&self.message("FeedRefreshTotals", args));
        } else {
            details.push_str(self.text(Phrase::FeedRefreshUnknown));
        }
        if let Some(gap) = totals.longest_refresh_gap_ms {
            let mut args = FluentArgs::new();
            args.set("ms", gap.to_string());
            details.push('\n');
            details.push_str(&self.message("FeedLongestGap", args));
        }
        details
    }
    pub fn memory_estimate(self, estimate: &MemoryEstimate) -> String {
        let gib = |bytes| {
            let value = crate::constants::bytes_to_gib_f64(bytes);
            if bytes > 0 && value < 0.05 { "<0.1".to_owned() } else { format!("{value:.1}") }
        };
        let mut args = FluentArgs::new();
        args.set("test", gib(estimate.test_bytes));
        args.set("used", gib(estimate.used_bytes));
        args.set("left", gib(estimate.headroom_bytes));
        let mut line = self.message("AllocationEstimate", args);
        let raw_bytes = estimate.allocation.raw_allocation_bytes;
        if estimate.test_bytes != raw_bytes {
            let sign = if estimate.test_bytes > raw_bytes { '+' } else { '−' };
            let mut args = FluentArgs::new();
            args.set("delta", format!("{sign}{}", compact_size(estimate.test_bytes.abs_diff(raw_bytes))));
            line.push_str(" · ");
            line.push_str(&self.message("AllocationRoundingDelta", args));
        }
        if estimate.test_bytes == 0 {
            line.push_str(" · ");
            line.push_str(self.text(Phrase::AllocationZero));
        } else if let MemoryHeadroom::Exceeds { shortfall_bytes } = estimate.headroom {
            let mut args = FluentArgs::new();
            args.set("short", gib(shortfall_bytes));
            line.push_str(" · ");
            line.push_str(&self.message("AllocationShortfall", args));
        } else if matches!(estimate.headroom, MemoryHeadroom::Low { .. }) {
            line.push_str(" · ");
            line.push_str(self.text(Phrase::AllocationLowHeadroom));
        }
        line
    }
    pub fn memory_rounding_details(self, estimate: &MemoryEstimate) -> String {
        let plan = &estimate.allocation;
        // Keep the multiplication exact even when the share is a fractional GiB, e.g. 6 × 1376 MiB.
        let share = ByteSize(plan.per_thread_bytes).to_string();
        let mut args = FluentArgs::new();
        args.set("raw", compact_size(plan.raw_allocation_bytes));
        args.set("workers", plan.thread_count);
        args.set("share", share.as_str());
        args.set("total", ByteSize(plan.allocation_bytes).to_string());
        let totals = self.message("AllocationRoundingDetails", args);

        let mut args = FluentArgs::new();
        args.set("before", compact_size(plan.per_thread_raw_bytes));
        args.set("share", share);
        args.set("direction", plan.rounding_direction.to_string());
        args.set("step", ByteSize(plan.rounding_step_bytes).to_string());
        let rule = self.message("AllocationRoundingRule", args);
        let mut details = format!("{totals}\n{rule}");
        if let Some(configured) = plan.rounding_asked {
            let mut args = FluentArgs::new();
            args.set("direction", configured.direction.to_string());
            args.set("step", ByteSize(configured.step_bytes).to_string());
            details.push('\n');
            details.push_str(&self.message("AllocationRoundingAdjusted", args));
        }
        details
    }
    pub fn verdict(self, status: Phrase, seconds: &str) -> String {
        let mut args = FluentArgs::new();
        args.set("status", self.text(status));
        args.set("seconds", seconds);
        self.message("RunVerdict", args)
    }
    pub fn reported_bits(self, count: usize) -> String {
        let mut args = FluentArgs::new();
        args.set("count", count);
        self.message("ReportedBits", args)
    }
    pub fn compare_capped(self, kept: usize, selected: usize) -> String {
        let mut args = FluentArgs::new();
        args.set("kept", kept);
        args.set("selected", selected);
        self.message("CompareCapped", args)
    }
}

#[cfg(test)]
mod tests;
