//! Read-only companion inputs. The collector publishes the same observations to progress, results and the flight recorder.
mod collector;
pub(crate) mod companions;
mod integrations;
mod libre;
mod pipe;
mod poll;
mod process;
mod reliability;
mod temperatures;
pub use reliability::FeedReliability;
pub use temperatures::CpuTemperature;
#[cfg(test)]
mod tests;
pub(crate) mod zen;
mod zen_discovery;
mod zen_pipe;

use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};

use chrono::Utc;
pub(crate) use collector::{Frame, LHM_RUN_READER_BUDGET, Monitor, READER_BUDGET};
pub use integrations::{
    Companion, CompanionClass, CompanionPriority, FeedStatus, HardwareView, HistoryStatus, Integrations, LhmTransport, LiveFeed,
    SensorScope, ZenTransport,
};
pub(crate) use libre::{DISCOVERY_HTTP_BUDGET as LHM_DISCOVERY_HTTP_BUDGET, RUN_HTTP_BUDGET as LHM_RUN_HTTP_BUDGET};
use serde::{Deserialize, Serialize};

use crate::results::TestRunResult;
use crate::timeline::{Place, Stamp};

const MAX_INPUT: usize = 1024 * 1024;
const MAX_REFRESH_AGE: std::time::Duration = std::time::Duration::from_secs(30);
const ZEN: &str = "ZenTimings";
const LIBRE: &str = "LibreHardwareMonitor";

fn label(text: &str) -> String {
    text.chars().filter(|c| !c.is_control()).take(80).collect()
}

#[derive(Debug, Clone)]
pub(crate) struct Reading {
    pub id: String,
    pub label: String,
    pub unit: String,
    pub value: Option<f64>,
    temperature: Option<temperatures::Temperature>,
    ticker: bool,
}

impl Reading {
    fn new(id: String, label: String, unit: impl Into<String>, value: Option<f64>) -> Self {
        Self { id, label, unit: unit.into(), value: value.filter(|v| v.is_finite()), temperature: None, ticker: true }
    }

    fn record_only(mut self) -> Self {
        self.ticker = false;
        self
    }
}

// A repeated ID in one response cannot be attributed to either device. A registered column will remain null.
fn remove_ambiguous(readings: &mut Vec<Reading>) {
    readings.sort_by(|a, b| a.id.cmp(&b.id));
    let duplicates: BTreeSet<_> = readings.windows(2).filter(|pair| pair[0].id == pair[1].id).map(|pair| pair[0].id.clone()).collect();
    readings.retain(|r| !duplicates.contains(&r.id));
}

struct FeedData {
    readings: Vec<Reading>,
    sampled_at_unix_ms: Option<i64>,
    fresh: bool,
    timings: Option<(String, serde_json::Value)>,
}

type PollError = std::borrow::Cow<'static, str>;

struct Poll {
    source: &'static str,
    time: Stamp,
    place: Place,
    sampled_at_unix_ms: Option<i64>,
    readings: Vec<Reading>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Extreme {
    pub value: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sampled_at_unix_ms: Option<i64>,
    #[serde(flatten)]
    pub time: Stamp,
    #[serde(flatten)]
    pub place: Place,
    pub readings_in_step: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SensorSummary {
    pub label: String,
    pub unit: String,
    pub observations: u64,
    pub min: Extreme,
    pub max: Extreme,
}

pub type Sensors = BTreeMap<String, BTreeMap<String, SensorSummary>>;

/// Only the sampler updates these counters. Restart them when TMR moves to a different cycle or step.
#[derive(Default)]
struct Coverage {
    place: Place,
    counts: BTreeMap<String, u64>,
}

impl Coverage {
    fn observe(&mut self, sensors: &mut Sensors, poll: &Poll) {
        if self.place != poll.place {
            self.place = poll.place.clone();
            self.counts.clear();
        }
        let source = sensors.entry(poll.source.into()).or_default();
        for r in &poll.readings {
            let Some(value) = r.value else { continue };
            let count = self.counts.entry(r.id.clone()).or_default();
            *count += 1;
            let extreme = || Extreme {
                value,
                sampled_at_unix_ms: poll.sampled_at_unix_ms,
                time: poll.time,
                place: poll.place.clone(),
                readings_in_step: *count,
            };
            let s = source.entry(r.id.clone()).or_insert_with(|| SensorSummary {
                label: r.label.clone(),
                unit: r.unit.clone(),
                observations: 0,
                min: extreme(),
                max: extreme(),
            });
            s.label.clone_from(&r.label);
            s.observations += 1;
            if value < s.min.value {
                s.min = extreme();
            }
            if value > s.max.value {
                s.max = extreme();
            }
            for e in [&mut s.min, &mut s.max] {
                if e.place == poll.place {
                    e.readings_in_step = *count;
                }
            }
        }
    }
}

#[derive(Default)]
pub(crate) struct Cache {
    pub(crate) document: Option<serde_json::Value>,
    pub(crate) view: HardwareView,
    sensors: Sensors,
    sources: BTreeMap<&'static str, String>,
}

impl Cache {
    /// A fixed example for the window's in-memory replay, decoded and formatted like a live observation.
    pub(crate) fn demo() -> Self {
        let snapshot = serde_json::json!({
            "config": {"timings": {"per_dct": [{"dct": 0, "timings": {"Frequency": 6000, "CL": 30, "RCDRD": 38, "RP": 38, "RAS": 96}}]}},
            "readings": {"dimm": [{"module_index": 0, "slot": "A2", "spd_hub_temp_c": 43.5, "vdd_mv": 1350}]}
        });
        let libre =
            br#"{"Children":[{"SensorId":"/amdcpu/0/temperature/2","Text":"Core (Tctl/Tdie)","Type":"Temperature","RawValue":62}]}"#;
        let mut cache = Self::default();
        cache.view.timing_line = zen::timing_line(&snapshot).expect("demo channel timings");
        cache.view.timings = FeedStatus::Captured;
        let zen = zen::readings(&snapshot, integrations::SensorScope::Light);
        let libre = libre::parse(libre, integrations::SensorScope::Light).expect("demo CPU readings");
        cache.view.zen = LiveFeed::demo(Companion::Zen, &zen);
        cache.view.libre = LiveFeed::demo(Companion::Libre, &libre);
        cache.update(ZEN, &zen);
        cache.update(LIBRE, &libre);
        cache
    }

    pub(crate) fn save(&self, result: &mut TestRunResult) {
        if result.zen_timings.is_none() {
            result.zen_timings.clone_from(&self.document);
        }
        result.sensors.clone_from(&self.sensors);
    }

    pub(crate) fn lines(&self) -> Vec<String> {
        std::iter::once(&self.view.timing_line).chain(self.sources.values()).filter(|s| !s.is_empty()).cloned().collect()
    }

    fn update(&mut self, source: &'static str, readings: &[Reading]) {
        // Keep unavailable sources silent until a user has actually seen readings from them.
        let parts: Vec<_> = readings
            .iter()
            .filter(|r| r.ticker)
            .filter_map(|r| {
                let v = r.value?;
                Some(if r.unit == "V" { format!("{} {v:.3} V", r.label) } else { format!("{} {v:.1} °C", r.label) })
            })
            .collect();
        if parts.is_empty() && !self.sources.contains_key(source) {
            return;
        }
        let text = if parts.is_empty() { "unavailable".into() } else { parts.join(" · ") };
        self.sources.insert(source, format!("{source} · {text}"));
    }
}

struct ZenFile {
    candidates: zen_discovery::Candidates,
    rediscover_at: Option<Instant>,
    timings: bool,
    sensors: bool,
    scope: integrations::SensorScope,
    report: bool,
    explicit: bool,
}

enum ZenCandidate {
    Fresh(FeedData),
    Stale(FeedData, PollError),
}

impl ZenFile {
    const RETRY_DISCOVERY: Duration = Duration::from_secs(2);

    fn new(settings: &Integrations, report: bool) -> Self {
        let mut candidates = zen_discovery::Candidates::default();
        candidates.paths.extend(settings.zen_file.clone());
        Self {
            candidates,
            rediscover_at: None,
            timings: settings.zen_timings,
            sensors: settings.zen_sensors,
            scope: settings.sensor_scope,
            explicit: settings.zen_file.is_some(),
            report,
        }
    }

    #[cfg(test)]
    fn poll(&mut self, startup: bool) -> Result<FeedData, PollError> {
        self.poll_measured(startup, &mut poll::Diagnostics::default())
    }

    fn poll_measured(&mut self, startup: bool, diagnostics: &mut poll::Diagnostics) -> Result<FeedData, PollError> {
        self.poll_with_discovery(startup, diagnostics, zen_discovery::paths)
    }

    fn poll_with_discovery(
        &mut self, startup: bool, diagnostics: &mut poll::Diagnostics,
        discover: impl FnOnce() -> Result<zen_discovery::Candidates, PollError>,
    ) -> Result<FeedData, PollError> {
        let now = Instant::now();
        if !self.explicit
            && (self.rediscover_at.map_or(self.candidates.paths.is_empty(), |at| now >= at) || self.candidates.marker_closed())
        {
            // Discovery may read local files or ask the OS for process paths; only this bounded reader does that work.
            let start = Instant::now();
            diagnostics.outcome = poll::Outcome::OpenFile;
            let paths = discover();
            diagnostics.file_us = Some(poll::micros(start.elapsed()));
            self.candidates = paths?;
            self.rediscover_at = Some(start + Self::RETRY_DISCOVERY);
        }
        let mut reason = PollError::Borrowed("file unavailable");
        let mut missing_with_export_off = self.candidates.export_disabled;
        let mut stale = None;
        for (index, path) in self.candidates.paths.iter().enumerate() {
            // Discovery may probe several locations. Keep phase totals for the entire poll, and provenance for the selected file.
            diagnostics.outcome = poll::Outcome::OpenFile;
            diagnostics.os_error = None;
            diagnostics.generated_at_unix_ms = None;
            diagnostics.refresh_at_unix_ms = None;
            diagnostics.refresh_source = None;
            diagnostics.provider_refresh = None;
            let start = Instant::now();
            let bytes = zen::read(path, diagnostics);
            *diagnostics.file_us.get_or_insert(0) += poll::micros(start.elapsed());
            let bytes = match bytes {
                Ok(bytes) => bytes,
                Err(e) => {
                    let missing = matches!(diagnostics.os_error, Some(2 | 3));
                    missing_with_export_off &= missing;
                    reason =
                        if self.explicit && missing { format!("Selected snapshot file not found: {}", path.display()).into() } else { e };
                    continue;
                }
            };
            missing_with_export_off = false;
            let start = Instant::now();
            let candidate = self.parse_candidate(&bytes, startup, stale.is_none(), diagnostics);
            *diagnostics.parse_us.get_or_insert(0) += poll::micros(start.elapsed());
            match candidate {
                Ok(ZenCandidate::Fresh(data)) => {
                    self.candidates.select(index);
                    self.rediscover_at = None;
                    return Ok(data);
                }
                Ok(ZenCandidate::Stale(data, e)) => {
                    reason = e;
                    stale = Some((
                        index,
                        data,
                        diagnostics.outcome,
                        diagnostics.refresh_source,
                        diagnostics.generated_at_unix_ms,
                        diagnostics.provider_refresh.take(),
                    ));
                }
                Err(e) => reason = e,
            }
        }
        if missing_with_export_off {
            reason = zen_discovery::EXPORT_DISABLED.into();
        }
        if startup && self.report && (self.explicit || missing_with_export_off) {
            log::warn!(target: crate::logfile::SHOWN_TARGET, "ZenTimings startup snapshot: {reason}");
        }
        // Automatic candidates can change while an app is starting or after the user moves its export. Keep trying the same
        // files between discoveries, without repeatedly enumerating processes during the 500-ms startup wait.
        if !self.explicit {
            self.rediscover_at.get_or_insert(now + Self::RETRY_DISCOVERY);
        }
        let (index, data, outcome, source, generated_at, refresh) = stale.ok_or(reason)?;
        self.candidates.select(index);
        diagnostics.outcome = outcome;
        diagnostics.os_error = None;
        diagnostics.generated_at_unix_ms = generated_at;
        diagnostics.refresh_at_unix_ms = data.sampled_at_unix_ms;
        diagnostics.refresh_source = source;
        diagnostics.provider_refresh = refresh;
        Ok(data)
    }

    fn parse_candidate(
        &self, bytes: &[u8], startup: bool, keep_stale: bool, diagnostics: &mut poll::Diagnostics,
    ) -> Result<ZenCandidate, PollError> {
        diagnostics.outcome = poll::Outcome::Parse;
        let mut doc = serde_json::from_slice(bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes))
            .map_err(|e| format!("invalid JSON at line {}, column {}", e.line(), e.column()))?;
        let sampled = match zen::sampled_at(&doc, Utc::now(), diagnostics) {
            Ok(sampled) => sampled,
            Err(reason) if keep_stale && zen::supported(&doc) => {
                return Ok(ZenCandidate::Stale(
                    FeedData {
                        readings: if startup && self.sensors { zen::readings(&doc, self.scope) } else { Vec::new() },
                        sampled_at_unix_ms: diagnostics.refresh_at_unix_ms,
                        fresh: false,
                        timings: None,
                    },
                    reason.into(),
                ));
            }
            Err(reason) => return Err(reason.into()),
        };
        let readings = if self.sensors { zen::readings(&doc, self.scope) } else { Vec::new() };
        let timings = if startup && self.timings {
            match zen::timing_line(&doc) {
                Ok(text) if zen::shareable(&doc) => {
                    if !self.sensors
                        && let Some(fields) = doc.get_mut("readings").and_then(serde_json::Value::as_object_mut)
                    {
                        fields.retain(|key, _| matches!(key.as_str(), "sampled_at" | "stale"));
                    }
                    Some((text, doc))
                }
                Ok(_) => {
                    if self.report {
                        log::warn!(target: crate::logfile::SHOWN_TARGET, "ZenTimings: use Live Snapshot with serial numbers and raw dumps omitted");
                    }
                    None
                }
                Err(e) => {
                    if self.report {
                        log::warn!(target: crate::logfile::SHOWN_TARGET, "ZenTimings: {e}");
                    }
                    None
                }
            }
        } else {
            None
        };
        Ok(ZenCandidate::Fresh(FeedData { readings, sampled_at_unix_ms: Some(sampled), fresh: true, timings }))
    }
}
