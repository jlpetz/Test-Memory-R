use std::collections::VecDeque;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::poll::{Diagnostics, Outcome, ProviderClock, ProviderRefresh, Refresh};
use super::reliability::RunFeed;
use super::{FeedData, FeedReliability, Reading, ZenFile, libre, temperatures, zen_pipe};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SensorScope {
    #[default]
    Light,
    Full,
}

impl SensorScope {
    pub(crate) fn parse(value: &str) -> Option<Self> {
        match value.to_ascii_lowercase().as_str() {
            "light" => Some(Self::Light),
            "full" => Some(Self::Full),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum LhmTransport {
    #[default]
    Http,
    NamedPipe,
}

impl LhmTransport {
    pub(super) fn endpoint(self) -> &'static str {
        match self {
            Self::Http => "http://127.0.0.1:8085/data.json",
            Self::NamedPipe => r"\\.\pipe\LibreHardwareMonitor.Snapshot.<PID>",
        }
    }

    pub(crate) fn parse(value: &str) -> Option<Self> {
        match value.to_ascii_lowercase().as_str() {
            "http" => Some(Self::Http),
            "named-pipe" => Some(Self::NamedPipe),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ZenTransport {
    #[default]
    File,
    NamedPipe,
}

impl ZenTransport {
    pub(crate) fn parse(value: &str) -> Option<Self> {
        match value.to_ascii_lowercase().as_str() {
            "file" => Some(Self::File),
            "named-pipe" => Some(Self::NamedPipe),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CompanionPriority {
    Normal,
    AboveNormal,
    High,
    Realtime,
    #[serde(rename = "tmr-2")]
    TwoBelow,
    #[serde(rename = "tmr-1")]
    OneBelow,
    #[serde(rename = "tmr+0")]
    Same,
    #[default]
    #[serde(rename = "tmr+1", alias = "auto")]
    OneAbove,
    #[serde(rename = "tmr+2")]
    TwoAbove,
}

/// Windows process classes, in scheduling order. The GUI also displays the two lower classes when resolving a negative offset.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CompanionClass {
    Idle,
    BelowNormal,
    Normal,
    AboveNormal,
    High,
    Realtime,
}

impl CompanionClass {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::BelowNormal => "below-normal",
            Self::Normal => "normal",
            Self::AboveNormal => "above-normal",
            Self::High => "high",
            Self::Realtime => "realtime",
        }
    }
}

impl CompanionPriority {
    pub const OPTIONS: [Self; 9] = [
        Self::Normal,
        Self::AboveNormal,
        Self::High,
        Self::Realtime,
        Self::TwoBelow,
        Self::OneBelow,
        Self::Same,
        Self::OneAbove,
        Self::TwoAbove,
    ];

    pub fn parse(value: &str) -> Option<Self> {
        if value.eq_ignore_ascii_case("auto") {
            return Some(Self::default());
        }
        Self::OPTIONS.into_iter().find(|p| p.as_str().eq_ignore_ascii_case(value))
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::TwoBelow => "tmr-2",
            Self::OneBelow => "tmr-1",
            Self::Same => "tmr+0",
            Self::OneAbove => "tmr+1",
            Self::TwoAbove => "tmr+2",
            Self::Normal => "normal",
            Self::AboveNormal => "above-normal",
            Self::High => "high",
            Self::Realtime => "realtime",
        }
    }

    pub fn is_relative(self) -> bool {
        matches!(self, Self::TwoBelow | Self::OneBelow | Self::Same | Self::OneAbove | Self::TwoAbove)
    }

    /// An offset counts named levels. TMR's time-critical worker still runs in the Normal process class.
    /// Only an explicit Realtime choice moves the whole companion into Windows' realtime scheduling range.
    pub fn resolve(self, worker: crate::runner::ThreadPriority) -> CompanionClass {
        use CompanionClass as Class;

        use crate::runner::ThreadPriority;
        let offset = match self {
            Self::Normal => return Class::Normal,
            Self::AboveNormal => return Class::AboveNormal,
            Self::High => return Class::High,
            Self::Realtime => return Class::Realtime,
            Self::TwoBelow => -2,
            Self::OneBelow => -1,
            Self::Same => 0,
            Self::OneAbove => 1,
            Self::TwoAbove => 2,
        };
        let level = match worker {
            ThreadPriority::Normal => 2,
            ThreadPriority::AboveNormal => 3,
            ThreadPriority::High => 4,
            ThreadPriority::Realtime => 5,
        };
        const RELATIVE_CLASSES: [Class; 5] = [Class::Idle, Class::BelowNormal, Class::Normal, Class::AboveNormal, Class::High];
        RELATIVE_CLASSES[(level + offset).clamp(0_i32, 4) as usize]
    }
}

/// The `integrations` section of the same window settings file that supplies CLI live-history preferences.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Integrations {
    pub auto_detect: bool,
    pub zen_timings: bool,
    pub zen_sensors: bool,
    pub libre_sensors: bool,
    pub sensor_scope: SensorScope,
    pub zen_transport: ZenTransport,
    pub lhm_transport: LhmTransport,
    pub zen_file: Option<PathBuf>,
    pub sample_seconds: u64,
    pub zen_expected_seconds: Option<u64>,
    pub wait_for_feeds: bool,
    pub wait_seconds: u32,
    pub fail_on_timeout: bool,
    pub zen_start: bool,
    pub lhm_start: bool,
    pub zen_close_on_exit: bool,
    pub lhm_close_on_exit: bool,
    pub zen_priority: CompanionPriority,
    pub lhm_priority: CompanionPriority,
    pub zen_interval_ms: Option<u32>,
    pub lhm_interval_ms: Option<u32>,
}

impl Default for Integrations {
    fn default() -> Self {
        Self {
            auto_detect: true,
            zen_timings: true,
            zen_sensors: true,
            libre_sensors: true,
            sensor_scope: SensorScope::Light,
            zen_transport: ZenTransport::File,
            lhm_transport: LhmTransport::Http,
            zen_file: None,
            sample_seconds: 2,
            zen_expected_seconds: None,
            wait_for_feeds: false,
            wait_seconds: 30,
            fail_on_timeout: false,
            zen_start: false,
            lhm_start: false,
            zen_close_on_exit: true,
            lhm_close_on_exit: true,
            zen_priority: CompanionPriority::default(),
            lhm_priority: CompanionPriority::default(),
            zen_interval_ms: None,
            lhm_interval_ms: None,
        }
    }
}

impl Integrations {
    pub const INTERVALS: [u64; 4] = [1, 2, 5, 10];
    pub const ZEN_EXPECTED_INTERVALS: [u64; 8] = [1, 2, 3, 4, 5, 10, 15, 30];
    pub const LHM_INTERVALS_MS: [u32; 6] = [250, 500, 1_000, 2_000, 5_000, 10_000];

    pub fn parse(value: &Value, problems: &mut Vec<String>) -> Self {
        let mut settings = Self::default();
        let Some(fields) = value.as_object() else {
            problems.push("integrations must be an object".into());
            return settings;
        };
        for (key, setting) in [
            ("auto_detect", &mut settings.auto_detect),
            ("zen_timings", &mut settings.zen_timings),
            ("zen_sensors", &mut settings.zen_sensors),
            ("libre_sensors", &mut settings.libre_sensors),
            ("wait_for_feeds", &mut settings.wait_for_feeds),
            ("fail_on_timeout", &mut settings.fail_on_timeout),
            ("zen_start", &mut settings.zen_start),
            ("lhm_start", &mut settings.lhm_start),
            ("zen_close_on_exit", &mut settings.zen_close_on_exit),
            ("lhm_close_on_exit", &mut settings.lhm_close_on_exit),
        ] {
            if let Some(value) = fields.get(key) {
                if let Some(on) = value.as_bool() {
                    *setting = on;
                } else {
                    problems.push(format!("integrations.{key} must be true or false"));
                }
            }
        }
        if let Some(value) = fields.get("sensor_scope") {
            if let Some(scope) = value.as_str().and_then(SensorScope::parse) {
                settings.sensor_scope = scope;
            } else {
                problems.push("integrations.sensor_scope must be light or full".into());
            }
        }
        if let Some(value) = fields.get("zen_transport") {
            if let Some(transport) = value.as_str().and_then(ZenTransport::parse) {
                settings.zen_transport = transport;
            } else {
                problems.push("integrations.zen_transport must be file or named-pipe".into());
            }
        }
        if let Some(value) = fields.get("lhm_transport") {
            if let Some(transport) = value.as_str().and_then(LhmTransport::parse) {
                settings.lhm_transport = transport;
            } else {
                problems.push("integrations.lhm_transport must be http or named-pipe".into());
            }
        }
        if let Some(value) = fields.get("wait_seconds") {
            match value.as_u64().and_then(|n| u32::try_from(n).ok()).filter(|&n| n > 0) {
                Some(seconds) => settings.wait_seconds = seconds,
                None => problems.push("integrations.wait_seconds must be a positive 32-bit whole number of seconds".into()),
            }
        }
        if let Some(value) = fields.get("sample_seconds") {
            if let Some(seconds) = value.as_u64().filter(|n| Self::INTERVALS.contains(n)) {
                settings.sample_seconds = seconds;
            } else {
                problems.push("integrations.sample_seconds must be 1, 2, 5 or 10".into());
            }
        }
        if let Some(value) = fields.get("zen_expected_seconds").filter(|v| !v.is_null()) {
            if let Some(seconds) = value.as_u64().filter(|n| Self::ZEN_EXPECTED_INTERVALS.contains(n)) {
                settings.zen_expected_seconds = Some(seconds);
            } else {
                problems.push("integrations.zen_expected_seconds must be null or 1, 2, 3, 4, 5, 10, 15 or 30".into());
            }
        }
        if let Some(value) = fields.get("zen_file").filter(|v| !v.is_null()) {
            if let Some(path) = value.as_str().filter(|s| !s.is_empty()) {
                settings.zen_file = Some(path.into());
            } else {
                problems.push("integrations.zen_file must be a snapshot path or null".into());
            }
        }
        for (key, priority) in [("zen_priority", &mut settings.zen_priority), ("lhm_priority", &mut settings.lhm_priority)] {
            if let Some(value) = fields.get(key) {
                if let Some(selected) = value.as_str().and_then(CompanionPriority::parse) {
                    *priority = selected;
                } else {
                    problems.push(format!("integrations.{key} must be normal, above-normal, high, realtime or tmr-2 through tmr+2"));
                }
            }
        }
        // Earlier releases used the expected export interval when opening a named-pipe subscription, including CLI transport overrides.
        if !fields.contains_key("zen_interval_ms") {
            settings.zen_interval_ms = settings.zen_expected_seconds.map(|seconds| (seconds * 1000) as u32);
        }
        for (key, provider, interval) in [
            ("zen_interval_ms", Companion::Zen, &mut settings.zen_interval_ms),
            ("lhm_interval_ms", Companion::Libre, &mut settings.lhm_interval_ms),
        ] {
            if let Some(value) = fields.get(key).filter(|v| !v.is_null()) {
                if let Some(ms) = value.as_u64().and_then(|n| u32::try_from(n).ok()).filter(|&n| provider.valid_interval_ms(n)) {
                    *interval = Some(ms);
                } else {
                    problems.push(format!("integrations.{key} must be null or {}", provider.interval_choices()));
                }
            }
        }
        settings
    }

    pub fn saved() -> Self {
        let mut problems = Vec::new();
        let settings = crate::home::run_window_settings()
            .and_then(|file| file.get("integrations").map(|v| Self::parse(v, &mut problems)))
            .unwrap_or_default();
        for problem in problems {
            log::warn!("{problem}");
        }
        settings
    }

    pub fn period(&self) -> Duration {
        Duration::from_secs(self.sample_seconds)
    }

    /// A requested recording and enabled feeds share the selected startup failure policy.
    pub fn fail_startup(&self) -> bool {
        self.wait_for_feeds && self.fail_on_timeout
    }

    pub(crate) fn zen_expected_period(&self) -> Duration {
        match self.zen_transport {
            ZenTransport::File => Duration::from_secs(self.zen_expected_seconds.unwrap_or(self.sample_seconds)),
            ZenTransport::NamedPipe => {
                Duration::from_millis(u64::from(self.zen_interval_ms.unwrap_or((self.sample_seconds * 1000) as u32)))
            }
        }
    }

    pub fn lhm_interval(&self) -> u32 {
        self.lhm_interval_ms.unwrap_or((self.sample_seconds * 1000) as u32)
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum FeedStatus {
    #[default]
    Off,
    Waiting,
    Unavailable,
    Ready,
    Captured,
    Receiving,
    SlowCadence,
    Delayed,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum HistoryStatus {
    #[default]
    Off,
    Opening,
    Writing,
    Finished,
    Failed,
}

/// Six advances smooth over ZenTimings' whole-second timestamps and isolated missed writes.
const CADENCE_WINDOW: usize = 6;

#[derive(Clone, Copy, Debug)]
struct Spacing {
    duration: Duration,
    /// A repeat between these advances helps distinguish a slow export from TMR skipping snapshots.
    saw_repeat_on_time: bool,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct ZenCadence {
    pub(crate) target: Duration,
    pub(crate) new: u64,
    pub(crate) repeated: u64,
    pub(crate) last_age: Duration,
    pub(crate) poll_spacing: Option<Duration>,
    previous_poll: Option<i64>,
    recent: VecDeque<Spacing>,
    tracking: bool,
    saw_repeat: bool,
    missed_poll: bool,
}

impl ZenCadence {
    fn reset_window(&mut self) {
        self.previous_poll = None;
        self.poll_spacing = None;
        self.recent.clear();
        self.tracking = false;
        self.saw_repeat = false;
        self.missed_poll = false;
    }

    fn observe(&mut self, clock: i64, previous_clock: Option<i64>, observed_ms: i64, poll_period: Duration) {
        self.last_age = Duration::from_millis(observed_ms.saturating_sub(clock).max(0) as u64);
        self.poll_spacing = self
            .previous_poll
            .replace(observed_ms)
            .and_then(|previous| u64::try_from(observed_ms.saturating_sub(previous)).ok().map(Duration::from_millis));
        if self.poll_spacing.is_some_and(|delta| delta > poll_period + poll_period / 4) {
            self.missed_poll = true;
        }
        if previous_clock == Some(clock) {
            self.repeated += 1;
            self.saw_repeat = true;
            return;
        }
        self.new += 1;
        if self.tracking
            && let Some(previous) = previous_clock
        {
            if self.recent.len() == CADENCE_WINDOW {
                self.recent.pop_front();
            }
            self.recent.push_back(Spacing {
                duration: Duration::from_millis(clock.saturating_sub(previous) as u64),
                saw_repeat_on_time: self.saw_repeat && !self.missed_poll,
            });
        }
        self.tracking = true;
        self.saw_repeat = false;
        self.missed_poll = false;
    }

    pub(crate) fn observed_spacing(&self) -> Option<Duration> {
        let count = self.recent.len();
        if count == 0 {
            return None;
        }
        let mut sorted = [Duration::ZERO; CADENCE_WINDOW];
        for (slot, spacing) in sorted.iter_mut().zip(&self.recent) {
            *slot = spacing.duration;
        }
        sorted[..count].sort_unstable();
        Some((sorted[(count - 1) / 2] + sorted[count / 2]) / 2)
    }

    fn slow(&self) -> bool {
        let limit = self.target + self.target / 4;
        let slow = self.recent.iter().filter(|s| s.duration > limit);
        self.recent.len() == CADENCE_WINDOW && slow.clone().count() >= 4 && slow.filter(|s| s.saw_repeat_on_time).count() >= 2
    }
}

/// A live feed holds its last usable observation through an ordinary gap between provider refreshes.
#[derive(Debug, Clone, Default)]
pub struct LiveFeed {
    state: FeedStatus,
    preview_outcome: Option<(Outcome, Option<i32>)>,
    recheck_process_at: Option<Instant>,
    grace: Duration,
    poll_period: Duration,
    last_refresh: Option<i64>,
    last_batch: Option<ProviderRefresh>,
    cadence: Option<ZenCadence>,
    run: Option<RunFeed>,
    expires: Option<Instant>,
    temperatures: Vec<String>,
}

impl LiveFeed {
    fn lhm_preview_message(
        &mut self, transport: LhmTransport, diagnostics: &Diagnostics, reply: &Result<FeedData, super::PollError>, now: Instant,
        processes: impl FnOnce() -> Result<Option<String>, String>,
    ) -> Option<String> {
        let outcome = (diagnostics.outcome, diagnostics.os_error);
        let changed = self.preview_outcome.replace(outcome) != Some(outcome);
        if !changed && self.recheck_process_at.is_none_or(|at| now < at) {
            return None;
        }
        self.recheck_process_at = None;
        let endpoint = transport.endpoint();
        Some(match reply {
            Ok(data) => format!("LibreHardwareMonitor preview received {} readings from {endpoint}.", data.readings.len()),
            Err(error) => {
                let processes = match processes() {
                    Ok(Some(found)) => {
                        // A previous owner can still be closing this PID. Check once after its graceful close window even if the
                        // transport keeps returning the same error. An idle offline GUI then needs no further process scans.
                        if changed {
                            self.recheck_process_at = Some(now + super::companions::CLOSE_TIMEOUT);
                        }
                        found
                    }
                    Ok(None) => "no matching process".into(),
                    Err(e) => e,
                };
                format!("LibreHardwareMonitor preview of {endpoint} failed: {error}. Process check: {processes}.")
            }
        })
    }

    pub(super) fn demo(source: Companion, readings: &[Reading]) -> Self {
        Self { state: FeedStatus::Receiving, temperatures: temperatures::summary(source, readings), ..Self::default() }
    }

    pub fn status(&self, now: Instant) -> FeedStatus {
        if self.expires.is_some_and(|expiry| now >= expiry) { FeedStatus::Delayed } else { self.state }
    }

    pub fn temperatures(&self, now: Instant) -> &[String] {
        if matches!(self.status(now), FeedStatus::Receiving | FeedStatus::SlowCadence) { &self.temperatures } else { &[] }
    }

    pub fn reliability(&self) -> Option<&FeedReliability> {
        self.run.as_ref().map(|run| &run.totals)
    }

    pub(super) fn begin_sampling(&mut self, opening: Option<Instant>, clock: Option<ProviderClock>, now: Instant) {
        if self.state == FeedStatus::Off {
            return;
        }
        let mut run = RunFeed::default();
        if let Some(observed) = opening {
            run.record(true, clock, observed);
            run.check_time(now, self.status(now));
        }
        self.run = Some(run);
    }

    pub(super) fn check_time(&mut self, now: Instant) {
        let status = self.status(now);
        if let Some(run) = &mut self.run {
            run.check_time(now, status);
        }
    }

    pub(super) fn record_poll(&mut self, usable: bool, clock: Option<ProviderClock>, stale: bool, now: Instant) {
        let status = if stale { FeedStatus::Delayed } else { self.status(now) };
        if let Some(run) = &mut self.run {
            run.record(usable, clock, now);
            run.check_time(now, status);
        }
    }

    pub(crate) fn cadence(&self) -> Option<&ZenCadence> {
        self.cadence.as_ref().filter(|cadence| cadence.new > 0)
    }

    pub(super) fn missing(&mut self, state: FeedStatus) {
        if self.state != FeedStatus::Off {
            self.state = state;
            self.temperatures.clear();
            self.expires = None;
            if let Some(cadence) = &mut self.cadence {
                cadence.reset_window();
            }
        }
    }

    #[cfg(test)]
    pub(super) fn receive(&mut self, source: Companion, readings: &[Reading], refresh: Option<i64>, observed_ms: i64) {
        self.receive_batch(source, readings, refresh, observed_ms, Instant::now(), None)
    }

    pub(super) fn receive_batch(
        &mut self, source: Companion, readings: &[Reading], refresh: Option<i64>, observed_ms: i64, observed: Instant,
        diagnostics: Option<&Diagnostics>,
    ) {
        if self.state == FeedStatus::Off {
            return;
        }
        if let Some(batch) = diagnostics.and_then(|diag| diag.provider_refresh.as_ref()) {
            match batch.change_since(self.last_batch.as_ref()) {
                Refresh::Backwards => return,
                Refresh::Repeated => {}
                change => {
                    if change == Refresh::Restarted || self.last_refresh.zip(refresh).is_some_and(|(old, new)| new <= old) {
                        self.last_refresh = None;
                        if let Some(cadence) = &mut self.cadence {
                            cadence.reset_window();
                        }
                    }
                    self.last_batch = Some(batch.clone());
                }
            }
        } else if self.last_batch.take().is_some() {
            self.last_refresh = None;
            if let Some(cadence) = &mut self.cadence {
                cadence.reset_window();
            }
        }
        let mut age_ms = 0;
        let numeric = readings.iter().any(|r| r.value.is_some());
        if let Some(clock) = refresh {
            // Zen publishes its observation clock, but omits its file interval. Learn it from successive new snapshots.
            if self.last_refresh.is_some_and(|last| clock < last) {
                if let Some(cadence) = &mut self.cadence {
                    cadence.reset_window();
                }
                return;
            }
            let repeated = self.last_refresh == Some(clock);
            if let Some(cadence) = &mut self.cadence
                && ((!repeated && numeric) || (repeated && cadence.tracking))
            {
                cadence.observe(clock, self.last_refresh, observed_ms, self.poll_period);
            }
            if repeated {
                return;
            }
            let max_age = diagnostics.map_or(super::MAX_REFRESH_AGE, Diagnostics::zen_max_age);
            if let Some(last) = self.last_refresh {
                let interval = Duration::from_millis(clock.saturating_sub(last) as u64).max(self.poll_period);
                self.grace = (interval * 3).min(max_age);
            } else {
                self.grace = max_age;
            }
            self.last_refresh = Some(clock);
            age_ms = observed_ms.saturating_sub(clock).max(0) as u64;
        }
        if !numeric {
            self.missing(FeedStatus::Unavailable);
            return;
        }
        self.expires = Some(observed + self.grace.saturating_sub(Duration::from_millis(age_ms)));
        self.state = if self.cadence.as_ref().is_some_and(ZenCadence::slow) { FeedStatus::SlowCadence } else { FeedStatus::Receiving };
        self.temperatures = temperatures::summary(source, readings);
    }
}

#[derive(Debug, Clone, Default)]
pub struct HardwareView {
    pub timings: FeedStatus,
    pub timing_line: String,
    pub zen: LiveFeed,
    pub libre: LiveFeed,
    pub history: HistoryStatus,
}

impl HardwareView {
    /// The preflight proved these readers ready. No periodic samples are due during the suite's startup calibration.
    pub(crate) fn before_calibration(mut self) -> Self {
        for feed in [&mut self.zen, &mut self.libre] {
            if matches!(feed.state, FeedStatus::Receiving | FeedStatus::SlowCadence) {
                feed.missing(FeedStatus::Ready);
            }
        }
        self
    }

    /// Save the last published readings at suite end, including a feed that had already expired.
    pub(crate) fn at_end(&self, now: Instant) -> Self {
        let mut view = self.clone();
        for feed in [&mut view.zen, &mut view.libre] {
            feed.check_time(now);
            if let Some(run) = &mut feed.run {
                run.freeze();
            }
            feed.state = feed.status(now);
            feed.expires = None;
        }
        view
    }

    pub(crate) fn save_reliability(&self, result: &mut crate::results::TestRunResult) {
        result.feed_reliability = [(super::ZEN, &self.zen), (super::LIBRE, &self.libre)]
            .into_iter()
            .filter_map(|(source, feed)| Some((source.to_owned(), feed.reliability()?.clone())))
            .collect();
    }

    pub(crate) fn check_time(&mut self, now: Instant) {
        self.zen.check_time(now);
        self.libre.check_time(now);
    }

    pub fn waiting(settings: &Integrations) -> Self {
        let state = |on| if settings.auto_detect && on { FeedStatus::Waiting } else { FeedStatus::Off };
        Self {
            timings: state(settings.zen_timings),
            timing_line: String::new(),
            // The snapshot has a provider clock but does not declare how often ZenTimings replaces the file.
            zen: LiveFeed {
                state: state(settings.zen_sensors),
                grace: super::MAX_REFRESH_AGE,
                poll_period: settings.period(),
                cadence: Some(ZenCadence { target: settings.zen_expected_period(), ..Default::default() }),
                ..Default::default()
            },
            libre: LiveFeed { state: state(settings.libre_sensors), grace: settings.period() * 3, ..Default::default() },
            history: HistoryStatus::Off,
        }
    }

    /// Keep known feed faults visible while the next suite discovers its own sensors and timings.
    pub fn awaiting_discovery(&self, settings: &Integrations, at: Instant, finished: bool) -> Self {
        use FeedStatus::{Delayed, Unavailable, Waiting};
        let initial = |pending, previous| match (pending, previous) {
            (Waiting, Unavailable | Delayed) => previous,
            // A suite that ended before discovery already displays its pending feeds as unavailable.
            (Waiting, Waiting) if finished => Unavailable,
            _ => pending,
        };
        let mut next = Self::waiting(settings);
        next.timings = initial(next.timings, self.timings);
        next.zen.state = initial(next.zen.state, self.zen.status(at));
        next.libre.state = initial(next.libre.state, self.libre.status(at));
        next
    }

    pub(super) fn live_mut(&mut self, source: Companion) -> &mut LiveFeed {
        match source {
            Companion::Zen => &mut self.zen,
            Companion::Libre => &mut self.libre,
        }
    }

    pub fn unavailable(&mut self, source: Companion) {
        if source == Companion::Zen && self.timings != FeedStatus::Off && self.timings != FeedStatus::Captured {
            self.timings = FeedStatus::Unavailable;
        }
        self.live_mut(source).missing(FeedStatus::Unavailable);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Companion {
    Zen,
    Libre,
}

impl Companion {
    pub fn valid_interval_ms(self, ms: u32) -> bool {
        match self {
            Self::Zen => (1000..=60_000).contains(&ms),
            Self::Libre => Integrations::LHM_INTERVALS_MS.contains(&ms),
        }
    }

    pub(crate) fn interval_choices(self) -> &'static str {
        match self {
            Self::Zen => "1000–60000 milliseconds",
            Self::Libre => "250, 500, 1000, 2000, 5000 or 10000 milliseconds",
        }
    }

    pub fn enabled(self, settings: &Integrations) -> bool {
        settings.auto_detect
            && match self {
                Self::Zen => settings.zen_timings || settings.zen_sensors,
                Self::Libre => settings.libre_sensors,
            }
    }

    /// Refresh this companion in an idle window's preview, on a background thread. Reset the view to `waiting` when settings change.
    pub fn preview(self, settings: &Integrations, mut view: HardwareView) -> HardwareView {
        if !self.enabled(settings) {
            return HardwareView::waiting(settings);
        }
        let start = Instant::now();
        let mut diagnostics = Diagnostics::default();
        let data = match self {
            Self::Zen if settings.zen_transport == ZenTransport::NamedPipe => {
                zen_pipe::Reader::new(settings).poll(true, true, true, start + super::collector::READER_BUDGET, &mut diagnostics).ok()
            }
            Self::Zen => ZenFile::new(settings, false).poll_measured(true, &mut diagnostics).ok(),
            Self::Libre => {
                let reply = libre::Reader::new(settings.lhm_transport, settings.sensor_scope).poll(
                    start + libre::DISCOVERY_HTTP_BUDGET,
                    true,
                    &mut diagnostics,
                );
                if settings.lhm_start
                    && let Some(message) =
                        view.libre
                            .lhm_preview_message(settings.lhm_transport, &diagnostics, &reply, Instant::now(), || self.running_processes())
                {
                    log::info!(target: crate::logfile::SHOWN_TARGET, "{message}");
                }
                reply.ok()
            }
        };
        if start.elapsed() > super::collector::READER_BUDGET {
            view.unavailable(self);
            return view;
        }
        if self == Self::Zen && settings.zen_timings {
            view.timings = if let Some((line, _)) = data.as_ref().and_then(|d| d.timings.as_ref()) {
                view.timing_line.clone_from(line);
                FeedStatus::Ready
            } else {
                FeedStatus::Unavailable
            };
        }
        let live = view.live_mut(self);
        // The idle window checks on its three-second resource refresh. Its preview can legitimately be older than a one-second run tick.
        live.poll_period = live.poll_period.max(Duration::from_secs(3));
        live.grace = live.grace.max(Duration::from_secs(9));
        match data {
            Some(FeedData { mut readings, sampled_at_unix_ms, fresh: true, .. }) => {
                super::remove_ambiguous(&mut readings);
                live.receive_batch(self, &readings, sampled_at_unix_ms, Utc::now().timestamp_millis(), Instant::now(), Some(&diagnostics));
            }
            Some(_) => live.missing(FeedStatus::Delayed),
            None => live.missing(FeedStatus::Unavailable),
        }
        view
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failed_lhm_preview_reports_if_the_reused_process_exits_during_graceful_close() {
        let mut live = LiveFeed::default();
        let failed = Diagnostics { outcome: Outcome::Connect, os_error: Some(10061), ..Default::default() };
        let reply = Err("connection refused".into());
        let start = Instant::now();
        let transport = LhmTransport::Http;
        let no_scan = || panic!("unexpected process enumeration");
        let first = live.lhm_preview_message(transport, &failed, &reply, start, || Ok(Some("PID 42".into()))).unwrap();
        assert!(first.contains("PID 42") && first.contains("connection refused") && first.contains(transport.endpoint()));
        assert_eq!(live.lhm_preview_message(transport, &failed, &reply, start + Duration::from_secs(1), no_scan), None);
        let after_close = start + crate::hardware::companions::CLOSE_TIMEOUT;
        let follow_up = live.lhm_preview_message(transport, &failed, &reply, after_close, || Ok(None)).unwrap();
        assert!(follow_up.contains("no matching process"));
        assert_eq!(live.lhm_preview_message(transport, &failed, &reply, after_close + Duration::from_secs(30), no_scan), None);
        let reply = Ok(FeedData { readings: Vec::new(), sampled_at_unix_ms: None, fresh: true, timings: None });
        assert!(live.lhm_preview_message(transport, &Diagnostics::default(), &reply, after_close, no_scan).unwrap().contains("received"));
    }
}
