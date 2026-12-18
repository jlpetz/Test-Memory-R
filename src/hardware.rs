//! Read-only companion inputs. The collector publishes the same observations to progress, results and the flight recorder.
mod collector;
mod integrations;
mod libre;
mod temperatures;
#[cfg(test)]
mod tests;
pub(crate) mod zen;

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use chrono::Utc;
pub(crate) use collector::{Column, Frame, Monitor};
pub use integrations::{Companion, FeedStatus, HardwareView, HistoryStatus, Integrations, LiveFeed};
pub(crate) use libre::HTTP_BUDGET as LHM_HTTP_BUDGET;
use serde::{Deserialize, Serialize};

use crate::results::TestRunResult;
use crate::timeline::{Place, Stamp};

const MAX_INPUT: usize = 1024 * 1024;
const ZEN: &str = "ZenTimings";
const LIBRE: &str = "LibreHardwareMonitor";

fn label(text: &str) -> String {
    text.chars().filter(|c| !c.is_control()).take(80).collect()
}

#[derive(Debug, Clone)]
pub(crate) struct Reading {
    pub id: String,
    pub label: String,
    pub unit: &'static str,
    pub value: Option<f64>,
    temperature: Option<temperatures::Temperature>,
}

impl Reading {
    fn new(id: String, label: String, unit: &'static str, value: Option<f64>) -> Self {
        Self { id, label, unit, value: value.filter(|v| v.is_finite()), temperature: None }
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
                unit: r.unit.into(),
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
        let zen = zen::readings(&snapshot);
        let libre = libre::parse(libre).expect("demo CPU readings");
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
    paths: Vec<PathBuf>,
    timings: bool,
    sensors: bool,
    report: bool,
    explicit: bool,
}

impl ZenFile {
    fn new(settings: &Integrations, report: bool) -> Self {
        Self {
            paths: zen::paths(settings.zen_file.as_deref()),
            timings: settings.zen_timings,
            sensors: settings.zen_sensors,
            explicit: settings.zen_file.is_some(),
            report,
        }
    }

    fn poll(&mut self, startup: bool) -> Result<FeedData, PollError> {
        let mut reason = PollError::Borrowed("file unavailable");
        let mut stale = None;
        for (index, path) in self.paths.iter().enumerate() {
            let mut doc = match zen::read(path) {
                Ok(doc) => doc,
                Err(e) => {
                    reason = e;
                    continue;
                }
            };
            let sampled = match zen::sampled_at(&doc, Utc::now()) {
                Ok(time) => time,
                Err(e) => {
                    reason = e.into();
                    if stale.is_none() && doc["schema"] == "zentimings.snapshot" && doc["schema_version"] == "1.0" {
                        stale = Some((index, FeedData {
                            readings: if startup && self.sensors { zen::readings(&doc) } else { Vec::new() },
                            sampled_at_unix_ms: zen::refresh_time(&doc).map(|t| t.timestamp_millis()),
                            fresh: false,
                            timings: None,
                        }));
                    }
                    continue;
                }
            };
            if self.paths.len() > 1 {
                let selected = self.paths.swap_remove(index);
                self.paths = vec![selected];
            }
            let readings = if self.sensors { zen::readings(&doc) } else { Vec::new() };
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
            return Ok(FeedData { readings, sampled_at_unix_ms: Some(sampled), fresh: true, timings });
        }
        if startup && self.report && self.explicit {
            log::warn!(target: crate::logfile::SHOWN_TARGET, "ZenTimings startup snapshot: {reason}");
        }
        stale
            .map(|(index, data)| {
                // Keep the identity of a catalog discovered in a readable but stale export when several default paths exist.
                if self.paths.len() > 1 {
                    let selected = self.paths.swap_remove(index);
                    self.paths = vec![selected];
                }
                data
            })
            .ok_or(reason)
    }
}
