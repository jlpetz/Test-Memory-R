//! Read a finite, read-only snapshot on the viewer's background thread. All elapsed positions use suite milliseconds.
mod errors;
mod sensors;

use std::fs::File;
use std::io::{BufRead, BufReader, Read, Seek};
use std::path::Path;

pub(crate) use errors::log_number;
use errors::{CounterUpdate, Errors};
use sensors::Sensors;
use serde_json::Value;
use tmr_recorder::{FORMAT, MAX_HEADER, MAX_RECORD, VERSION, read_line};
pub(crate) const MAX_MARKERS: usize = 8192;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MarkerKind {
    Start,
    Step,
    Error,
    LogError,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MarkerOrigin {
    Recorder,
    Checked { cycle: Option<u64>, step: Option<u64>, worker: Option<u64> },
    Setup,
    Counter { since_ms: u64, count: u64 },
    Transcript,
    TranscriptSetup,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum ErrorClass {
    Test,
    Seal,
    WheaCorrected,
    WheaUncorrected,
    Whea,
    Other,
}

#[derive(Debug, Clone)]
pub(crate) struct Marker {
    pub ms: u64,
    pub kind: MarkerKind,
    pub label: String,
    pub origin: MarkerOrigin,
    pub class: Option<ErrorClass>,
    /// One failed check can contribute several bad words to the sampled total when the rescan records their number.
    pub counter_units: u64,
}

impl Marker {
    pub(crate) fn new(ms: u64, kind: MarkerKind, label: impl Into<String>) -> Self {
        Self { ms, kind, label: label.into(), origin: MarkerOrigin::Recorder, class: None, counter_units: 0 }
    }

    pub(crate) fn counter(since_ms: u64, ms: u64, class: ErrorClass, count: u64) -> Self {
        let label = format!("{} counter +{count} without a matching timed check · failure time unknown", class.label());
        Self { ms, kind: MarkerKind::Error, label, origin: MarkerOrigin::Counter { since_ms, count }, class: Some(class), counter_units: 0 }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct SensorPoint {
    pub ms: u64,
    pub value: Option<f64>,
    pub age_ms: Option<u64>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum SensorUnit {
    #[default]
    Temperature,
    Voltage,
    Fan,
    Other(usize),
}

impl SensorUnit {
    pub fn index(self) -> usize {
        match self {
            Self::Temperature => 0,
            Self::Voltage => 1,
            Self::Fan => 2,
            Self::Other(i) => 3 + i,
        }
    }

    pub fn key(self) -> String {
        match self {
            Self::Temperature => "temperature".into(),
            Self::Voltage => "voltage".into(),
            Self::Fan => "fan".into(),
            Self::Other(i) => format!("unit-{i}"),
        }
    }

    pub fn selection_id(self) -> String {
        if self == Self::Temperature { "tmr-recording-selection".into() } else { format!("tmr-recording-{}-selection", self.key()) }
    }

    pub fn title(self, r: &Recording) -> &str {
        match self {
            Self::Temperature => "Temperature",
            Self::Voltage => "Voltage",
            Self::Fan => "Fan speed",
            Self::Other(i) => match r.other_units[i].as_str() {
                "W" => "Power",
                "A" => "Current",
                "MHz" => "Clock",
                "%" => "Percentage",
                "B/s" => "Data rate",
                "" => "Unitless",
                symbol => symbol,
            },
        }
    }

    pub fn symbol(self, r: &Recording) -> &str {
        match self {
            Self::Temperature => "°C",
            Self::Voltage => "V",
            Self::Fan => "RPM",
            Self::Other(i) => &r.other_units[i],
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct ObservationBucket {
    pub from: u64,
    pub to: u64,
    pub min: f64,
    pub max: f64,
    pub mean: f64,
    pub count: u64,
    pub has_gap: bool,
}

#[derive(Debug, Default, Clone)]
pub(crate) struct SensorSeries {
    pub id: String,
    pub label: String,
    pub source: String,
    pub unit: SensorUnit,
    pub preferred: bool,
    pub bounds: Option<(f64, f64)>,
    pub buckets: Vec<ObservationBucket>,
    pub points: Vec<SensorPoint>,
}

#[derive(Debug, Default)]
pub(crate) struct Recording {
    pub run_id: String,
    pub run_stem: Option<String>,
    pub start_unix_ms: Option<i64>,
    pub duration_ms: u64,
    pub sample_count: u64,
    pub period_ms: u64,
    pub ended: bool,
    pub incomplete: bool,
    pub total_errors: u64,
    pub error_counts: [u64; 4],
    pub series: Vec<SensorSeries>,
    pub other_units: Vec<String>,
    pub markers: Vec<Marker>,
    pub last_step: String,
    pub omitted_markers: u64,
    pub downsampled: bool,
    counter_updates: Vec<CounterUpdate>,
    snapshot_bytes: u64,
    refined_ms: Option<u64>,
}

impl Recording {
    pub fn units(&self) -> impl Iterator<Item = SensorUnit> {
        [SensorUnit::Temperature, SensorUnit::Voltage, SensorUnit::Fan]
            .into_iter()
            .chain((0..self.other_units.len()).map(SensorUnit::Other))
    }
}

fn string<'a>(row: &'a Value, key: &str) -> &'a str {
    row[key].as_str().unwrap_or("")
}

fn count(row: &Value, key: &str) -> u64 {
    row[key].as_u64().unwrap_or(0)
}

fn short(label: &str) -> String {
    label.chars().filter(|c| !c.is_control()).take(120).collect()
}

fn header(reader: &mut impl BufRead, expected_id: Option<&str>) -> Result<Value, String> {
    let mut bytes = Vec::new();
    if !read_line(reader, MAX_HEADER, &mut bytes).map_err(|e| e.to_string())? {
        return Err("The recording header is incomplete.".into());
    }
    let header: Value = serde_json::from_slice(&bytes).map_err(|e| format!("Invalid recording header: {e}"))?;
    if header["format"] != FORMAT || !header["version"].as_u64().is_some_and(|v| (1..=u64::from(VERSION)).contains(&v)) {
        return Err("Open a version 1, 2 or 3 TMR flight recording.".into());
    }
    let id = string(&header, "run_id");
    if id.is_empty() || expected_id.is_some_and(|expected| expected != id) {
        return Err("The recording run ID is missing or belongs to another run.".into());
    }
    Ok(header)
}

#[cfg(test)]
pub(crate) fn read(path: &Path) -> Result<Recording, String> {
    read_matching(path, None, &|| false)
}

pub(crate) fn has_run_id(path: &Path, run_id: &str) -> bool {
    std::fs::File::open(path).is_ok_and(|file| header(&mut std::io::BufReader::new(file), Some(run_id)).is_ok())
}

pub(crate) fn read_matching(path: &Path, expected_id: Option<&str>, cancelled: &dyn Fn() -> bool) -> Result<Recording, String> {
    let mut recording = snapshot(path, expected_id, None, None, cancelled)?;
    refine_first_error(path, &mut recording, cancelled)?;
    Ok(recording)
}

/// Restore the actual observations immediately around the first error, including one first identified in the paired transcript.
pub(crate) fn refine_first_error(path: &Path, recording: &mut Recording, cancelled: &dyn Fn() -> bool) -> Result<(), String> {
    let Some(ms) = recording.markers.iter().filter(|m| m.kind == MarkerKind::Error).map(|m| m.ms).min() else { return Ok(()) };
    if recording.downsampled && recording.refined_ms != Some(ms) {
        let detailed = snapshot(path, Some(&recording.run_id), Some(ms), Some(recording.snapshot_bytes), cancelled)?;
        for (original, source) in recording.series.iter_mut().zip(detailed.series) {
            if original.source == source.source && original.id == source.id {
                original.points = source.points;
            }
        }
        recording.refined_ms = Some(ms);
    }
    Ok(())
}

fn snapshot(
    path: &Path, expected_id: Option<&str>, focus: Option<u64>, original_len: Option<u64>, cancelled: &dyn Fn() -> bool,
) -> Result<Recording, String> {
    let mut file = File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let current = file.metadata().map_err(|e| e.to_string())?.len();
    let len = original_len.unwrap_or(current);
    if current < len {
        return Err("The recording changed while opening it. Open it again.".into());
    }
    let mut recording = parse(BufReader::new((&mut file).take(len)), expected_id, focus, cancelled)?;
    // Live.jsonl can be truncated and reused in place between runs. Reject a different generation even on the same handle.
    recording.snapshot_bytes = len;
    file.rewind().map_err(|e| e.to_string())?;
    header(&mut BufReader::new(file), Some(&recording.run_id))?;
    Ok(recording)
}

fn parse(
    mut reader: impl BufRead, expected_id: Option<&str>, focus: Option<u64>, cancelled: &dyn Fn() -> bool,
) -> Result<Recording, String> {
    let head = header(&mut reader, expected_id)?;
    let version = count(&head, "version");
    let mut recording = Recording {
        run_id: string(&head, "run_id").into(),
        run_stem: head["run_stem"].as_str().map(str::to_owned),
        period_ms: head["sample_period_ms"].as_u64().unwrap_or(2000).max(1),
        markers: vec![Marker::new(0, MarkerKind::Start, "Run start")],
        ..Default::default()
    };
    let mut sensors = Sensors::new(&head, focus)?;
    let mut errors = Errors::default();
    let mut prior_step = None;
    let mut prior_seq = None;
    let mut bytes = Vec::new();
    let mut line_number = 1u64;
    while read_line(&mut reader, MAX_RECORD, &mut bytes).map_err(|e| e.to_string())? {
        if cancelled() {
            return Err("Recording closed.".into());
        }
        line_number += 1;
        let row: Value = serde_json::from_slice(&bytes).map_err(|e| format!("Invalid recording row {line_number}: {e}"))?;
        if row["run_id"].as_str() != Some(&recording.run_id) {
            continue;
        }
        match row["kind"].as_str() {
            Some("failed_check") => errors.check(&row, false),
            Some("failed_check_summary") => errors.check(&row, true),
            Some("sensor_definition") if version == 2 => sensors.definition(&row)?,
            Some("sensor_poll") if version == 2 => sensors.v2(&row, recording.start_unix_ms, recording.period_ms)?,
            Some("lost_polls") if version == 2 => sensors.lost(),
            Some("sample") | None => {
                let ms = count(&row, "run_ms");
                if recording.start_unix_ms.is_none() {
                    recording.start_unix_ms = row["at_unix_ms"]
                        .as_i64()
                        .zip(row["run_ms"].as_u64())
                        .and_then(|(utc, offset)| utc.checked_sub(i64::try_from(offset).ok()?));
                }
                let seq = row["seq"].as_u64();
                let missed = seq.zip(prior_seq).is_some_and(|(new, old): (u64, u64)| new > old.saturating_add(1));
                prior_seq = seq;
                if version == 3 {
                    sensors.v3(&row, ms, missed, recording.start_unix_ms, recording.period_ms)?;
                }
                errors.sample(&row, recording.duration_ms, ms);
                recording.duration_ms = recording.duration_ms.max(ms);
                recording.sample_count += 1;
                recording.ended = row["ended"].as_bool().unwrap_or(false);
                if let Some(step) = row["step"].as_u64() {
                    let key = (count(&row, "cycle"), step, short(string(&row, "name")));
                    if prior_step.as_ref() != Some(&key) {
                        let start = ms.saturating_sub(count(&row, "step_ms"));
                        recording.last_step = format!("Cycle {} · Step {step} · {}", key.0, key.2);
                        if recording.markers.len() < MAX_MARKERS {
                            recording.markers.push(Marker::new(start, MarkerKind::Step, &recording.last_step));
                        } else {
                            recording.omitted_markers += 1;
                        }
                        prior_step = Some(key);
                    }
                }
            }
            _ => {}
        }
    }
    recording.incomplete = !bytes.is_empty() || !recording.ended;
    sensors.finish(&mut recording);
    errors.finish(&mut recording);
    Ok(recording)
}

#[cfg(test)]
mod tests;
