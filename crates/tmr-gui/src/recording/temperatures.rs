use std::collections::{BTreeMap, BTreeSet};

use serde_json::Value;
use tmr::frontend::CpuTemperature;

use super::{Recording, TemperaturePoint, TemperatureSeries, count, short, string};

const MAX_COLUMNS: usize = 2048;
const MAX_POINTS: usize = 4096;

#[derive(Debug)]
struct Identity {
    device: String,
    label: String,
    priority: u8,
}

// Keep a physical sensor identity throughout a run, even when a preferred channel drops out.
// A fallback is selected at the end only when the preferred channel never returned a number.
fn identity(id: &str, label: &str, unit: &str) -> Option<Identity> {
    if unit != "°C" {
        return None;
    }
    if id == "cpu/tdie" {
        return Some(Identity { device: "CPU #0".into(), label: "CPU Tctl/Tdie".into(), priority: 0 });
    }
    if let Some((dimm, metric)) = id.rsplit_once('/')
        && dimm.starts_with("dimm/")
    {
        let priority = match metric {
            "dimm_temp_c" => 0,
            "spd_hub_temp_c" => 1,
            _ => return None,
        };
        return Some(Identity { device: dimm.into(), label: short(label), priority });
    }
    let mut path = id.strip_prefix('/')?.split('/');
    let kind = path.next()?;
    if kind == "memory" && path.next()? == "dimm" {
        let device = path.next()?.parse::<u32>().ok()?;
        if path.next()? == "temperature" && path.next()? == "0" && path.next().is_none() {
            return Some(Identity { device: format!("DIMM #{device}"), label: short(label), priority: 0 });
        }
        return None;
    }
    if !matches!(kind, "amdcpu" | "intelcpu") {
        return None;
    }
    let number = path.next()?.parse::<u32>().ok()?;
    if path.next()? != "temperature" {
        return None;
    }
    let device = format!("CPU #{number}");
    let metric = label.strip_prefix(&format!("{device} ")).unwrap_or(label);
    let (priority, measurement) = match CpuTemperature::named(&metric.to_ascii_lowercase())? {
        CpuTemperature::Die("Tdie") => (0, "Tdie"),
        CpuTemperature::Die("Tctl/Tdie") => (1, "Tctl/Tdie"),
        CpuTemperature::Die("package") => (2, "package"),
        CpuTemperature::Average => (3, "core average"),
        CpuTemperature::Core => (4, "core average"),
        CpuTemperature::CcdAverage => (5, "CCD average"),
        CpuTemperature::Ccd(_) => (6, "CCD average"),
        CpuTemperature::Die(_) => (7, "Tctl"),
        CpuTemperature::Hottest => (8, "core max"),
        CpuTemperature::CcdMax => (9, "CCD max"),
    };
    let label = format!("{device} {measurement}");
    Some(Identity { device, label, priority })
}

#[derive(Default)]
struct Bracket {
    previous: Option<TemperaturePoint>,
    next: Option<TemperaturePoint>,
    previous_value: Option<TemperaturePoint>,
    next_value: Option<TemperaturePoint>,
}

impl Bracket {
    fn add(&mut self, point: TemperaturePoint, at: u64) {
        if point.ms < at {
            self.previous = Some(point);
            if point.value.is_some() {
                self.previous_value = Some(point);
            }
        }
        if point.ms >= at {
            self.next.get_or_insert(point);
            if point.value.is_some() {
                self.next_value.get_or_insert(point);
            }
        }
    }
}

struct Trace {
    identity: Identity,
    source: usize,
    points: Vec<TemperaturePoint>,
    bracket: Bracket,
    has_value: bool,
    compacted: bool,
    sum: f64,
    count: u32,
}

impl Trace {
    fn add(&mut self, point: TemperaturePoint, focus: Option<u64>, limit: usize) {
        if let Some(at) = focus {
            self.bracket.add(point, at);
        }
        self.has_value |= point.value.is_some();
        let points = &mut self.points;
        points.push(point);
        if points.len() > limit {
            self.compacted = true;
            let width = (point.ms.saturating_sub(points[0].ms) / (limit as u64 / 16)).max(1);
            let mut compact = Vec::with_capacity(limit / 2);
            let mut start = 0;
            while start < points.len() {
                let bucket = points[start].ms / width;
                let count = points[start..].partition_point(|p| p.ms / width <= bucket);
                compress_bucket(&points[start..start + count], &mut compact);
                start += count;
            }
            *points = compact;
        }
    }

    fn finish(mut self, source: String) -> TemperatureSeries {
        let bracket = self.bracket;
        self.points.extend([bracket.previous, bracket.next, bracket.previous_value, bracket.next_value].into_iter().flatten());
        self.points.sort_by_key(|p| p.ms);
        self.points.dedup();
        TemperatureSeries { label: self.identity.label, source, points: self.points }
    }
}

// Retain first/last and the two true extrema in time order. Between any retained pair keep a break if one existed,
// including when an earlier compaction left many disconnected islands in the same bucket.
fn compress_bucket(points: &[TemperaturePoint], output: &mut Vec<TemperaturePoint>) {
    let mut min = None;
    let mut max = None;
    for (index, p) in points.iter().enumerate() {
        if let Some(value) = p.value {
            if min.is_none_or(|(_, x)| value < x) {
                min = Some((index, value));
            }
            if max.is_none_or(|(_, x)| value > x) {
                max = Some((index, value));
            }
        }
    }
    let mut indices = [0, min.map_or(0, |x| x.0), max.map_or(0, |x| x.0), points.len() - 1];
    indices.sort_unstable();
    let mut previous: Option<usize> = None;
    for index in indices {
        if previous == Some(index) {
            continue;
        }
        if let Some(before) = previous
            && points[before].value.is_some()
            && points[index].value.is_some()
            && let Some(gap) = points[before + 1..index].iter().find(|p| p.value.is_none())
        {
            output.push(*gap);
        }
        output.push(points[index]);
        previous = Some(index);
    }
}

struct Source {
    name: String,
    traces: Vec<usize>,
    last_ms: Option<u64>,
    last_seq: Option<u64>,
    lost: bool,
}

struct LegacyPoll {
    source: usize,
    seq: u64,
    ms: u64,
    age_ms: Option<u64>,
    parts: u64,
    seen: BTreeSet<u64>,
    valid: bool,
}

pub(super) struct Sensors {
    sources: Vec<Source>,
    // Catalog indices in v3, named readings in v2. Both address exactly the same traces.
    columns: Vec<Option<usize>>,
    legacy_columns: BTreeMap<(usize, String), Option<usize>>,
    traces: Vec<Trace>,
    legacy: Option<LegacyPoll>,
    focus: Option<u64>,
    point_limit: usize,
}

impl Sensors {
    pub(super) fn new(header: &Value, focus: Option<u64>) -> Result<Self, String> {
        let mut sensors = Self {
            sources: Vec::new(),
            columns: Vec::new(),
            legacy_columns: BTreeMap::new(),
            traces: Vec::new(),
            legacy: None,
            focus,
            point_limit: MAX_POINTS,
        };
        for source in header["sources"].as_array().into_iter().flatten() {
            let name = source.as_str().ok_or("Invalid source name in recording header.")?;
            let expected_index = sensors.sources.len();
            if sensors.source(name)? != expected_index {
                return Err("Duplicate recording source.".into());
            }
        }
        for column in header["sensors"].as_array().into_iter().flatten() {
            if sensors.columns.len() >= MAX_COLUMNS {
                return Err("Too many sensor columns in recording header.".into());
            }
            let source =
                sensors.sources.iter().position(|s| s.name == string(column, "source")).ok_or("Sensor belongs to an unknown source.")?;
            let trace = sensors.register(source, column);
            sensors.columns.push(trace);
        }
        Ok(sensors)
    }

    fn source(&mut self, name: &str) -> Result<usize, String> {
        if let Some(index) = self.sources.iter().position(|s| s.name == name) {
            return Ok(index);
        }
        if self.sources.len() >= MAX_COLUMNS || name.len() > 256 || name.is_empty() {
            return Err("Invalid source list in the recording.".into());
        }
        let index = self.sources.len();
        self.sources.push(Source { name: name.into(), traces: Vec::new(), last_ms: None, last_seq: None, lost: false });
        Ok(index)
    }

    fn register(&mut self, source: usize, row: &Value) -> Option<usize> {
        let identity = identity(string(row, "id"), string(row, "label"), string(row, "unit"))?;
        if let Some(i) = self.sources[source].traces.iter().find(|i| {
            let trace = &self.traces[**i];
            trace.identity.device == identity.device && trace.identity.priority == identity.priority
        }) {
            return Some(*i);
        }
        let index = self.traces.len();
        self.traces.push(Trace {
            identity,
            source,
            points: Vec::new(),
            bracket: Bracket::default(),
            has_value: false,
            compacted: false,
            sum: 0.,
            count: 0,
        });
        self.sources[source].traces.push(index);
        self.point_limit = (131072 / self.traces.len()).clamp(128, MAX_POINTS);
        Some(index)
    }

    pub(super) fn definition(&mut self, row: &Value) -> Result<(), String> {
        let source = self.source(string(row, "source"))?;
        let id = string(row, "id");
        if self.legacy_columns.len() >= MAX_COLUMNS || id.len() > 256 {
            return Err("Too many or invalid v2 sensor definitions.".into());
        }
        let trace = self.register(source, row);
        self.legacy_columns.insert((source, id.to_string()), trace);
        Ok(())
    }

    fn accumulate(&mut self, trace: usize, value: &Value) {
        if let Some(v) = value.as_f64().filter(|v| v.is_finite()) {
            self.traces[trace].sum += v;
            self.traces[trace].count += 1;
        }
    }

    fn observe(&mut self, source: usize, ms: u64, age_ms: Option<u64>, missed: bool, period: u64, complete: bool) {
        let source = &mut self.sources[source];
        // Some v2 setup polls precede the suite clock. Clamp them and out-of-order producer stamps to the last plotted observation.
        let ms = ms.max(source.last_ms.unwrap_or(0));
        let discontinuity = missed || source.lost || source.last_ms.is_some_and(|last| ms.saturating_sub(last) > period.saturating_mul(3));
        for &index in &source.traces {
            let trace = &mut self.traces[index];
            if discontinuity
                && let Some(last) = source.last_ms
                && ms > last
            {
                trace.add(TemperaturePoint { ms: last + (ms - last).div_ceil(2), value: None, age_ms: None }, self.focus, self.point_limit);
            }
            let value = (complete && trace.count > 0).then(|| trace.sum / f64::from(trace.count));
            trace.add(TemperaturePoint { ms, value, age_ms }, self.focus, self.point_limit);
            trace.sum = 0.;
            trace.count = 0;
        }
        source.last_ms = Some(ms);
        source.lost = false;
    }

    pub(super) fn v3(&mut self, row: &Value, tick_ms: u64, missed: bool, start: Option<i64>, period: u64) -> Result<(), String> {
        let values = row["values"].as_array().map(Vec::as_slice).unwrap_or_default();
        let clocks = row["feeds"].as_array().map(Vec::as_slice).unwrap_or_default();
        if values.len() != self.columns.len() || clocks.len() != self.sources.len() {
            return Err(format!("Sample {} does not match the header's sensor or source count.", count(row, "seq")));
        }
        for (index, value) in values.iter().enumerate() {
            if let Some(trace) = self.columns[index] {
                self.accumulate(trace, value);
            }
        }
        for (source, clock) in clocks.iter().enumerate() {
            let clock = clock.as_array().filter(|c| c.len() == 3).ok_or("Invalid source clock in recording.")?;
            let utc = clock[1].as_i64();
            let ms = clock[0].as_u64().or_else(|| elapsed(utc, start)).unwrap_or(tick_ms);
            self.observe(source, ms, age(utc, clock[2].as_i64()), missed, period, true);
        }
        Ok(())
    }

    pub(super) fn lost(&mut self) {
        for source in &mut self.sources {
            source.lost = true;
        }
    }

    pub(super) fn v2(&mut self, row: &Value, start: Option<i64>, period: u64) -> Result<(), String> {
        let source = self.source(string(row, "source"))?;
        let seq = count(row, "seq");
        if self.legacy.as_ref().is_some_and(|poll| (poll.source, poll.seq) != (source, seq)) {
            self.flush_v2(period);
        }
        let utc = row["at_unix_ms"].as_i64();
        let parts = count(row, "parts");
        let poll = self.legacy.get_or_insert_with(|| LegacyPoll {
            source,
            seq,
            ms: row["run_ms"].as_u64().or_else(|| elapsed(utc, start)).unwrap_or(0),
            age_ms: age(utc, row["sampled_at_unix_ms"].as_i64()),
            parts,
            seen: BTreeSet::new(),
            valid: true,
        });
        let part = count(row, "part");
        poll.valid &= parts == poll.parts && (1..=MAX_COLUMNS as u64).contains(&parts) && (1..=parts).contains(&part);
        if !poll.valid || !poll.seen.insert(part) {
            return Ok(());
        }
        for pair in row["readings"].as_array().into_iter().flatten() {
            if let Some(id) = pair[0].as_str()
                && let Some(Some(trace)) = self.legacy_columns.get(&(source, id.to_owned()))
            {
                self.accumulate(*trace, &pair[1]);
            }
        }
        Ok(())
    }

    fn flush_v2(&mut self, period: u64) {
        if let Some(poll) = self.legacy.take() {
            let source = &mut self.sources[poll.source];
            let missed = source.last_seq.is_some_and(|s| poll.seq > s.saturating_add(1));
            source.last_seq = Some(poll.seq);
            self.observe(
                poll.source,
                poll.ms,
                poll.age_ms,
                missed,
                period,
                poll.valid && poll.parts > 0 && poll.seen.len() as u64 == poll.parts,
            );
        }
    }

    pub(super) fn finish(mut self, recording: &mut Recording) {
        self.flush_v2(recording.period_ms);
        let mut selected: BTreeMap<_, Trace> = BTreeMap::new();
        for trace in self.traces {
            let key = (trace.source, trace.identity.device.clone());
            if selected
                .get(&key)
                .is_none_or(|other| (!trace.has_value, trace.identity.priority) < (!other.has_value, other.identity.priority))
            {
                selected.insert(key, trace);
            }
        }
        for ((index, _), trace) in selected {
            recording.downsampled |= trace.compacted;
            if let Some(last) = trace.points.last() {
                recording.duration_ms = recording.duration_ms.max(last.ms);
            }
            recording.series.push(trace.finish(self.sources[index].name.clone()));
        }
    }
}

fn elapsed(utc: Option<i64>, start: Option<i64>) -> Option<u64> {
    Some(utc?.saturating_sub(start?).max(0) as u64)
}

fn age(observed: Option<i64>, refreshed: Option<i64>) -> Option<u64> {
    u64::try_from(observed?.checked_sub(refreshed?)?).ok()
}
