use std::collections::{BTreeMap, BTreeSet};

use serde_json::Value;
use tmr::frontend::{CpuTemperature, recorded_zen_dimm_label};
use tmr_recorder::MAX_COLUMNS;

use super::{ObservationBucket, Recording, SensorPoint, SensorSeries, SensorUnit, count, short, string};
const MAX_POINTS: usize = 4096;

#[derive(Debug)]
struct Identity {
    device: String,
    label: String,
    priority: u8,
}

impl ObservationBucket {
    pub(crate) fn from_point(p: SensorPoint) -> Self {
        let value = p.value.unwrap_or(0.);
        Self { from: p.ms, to: p.ms, min: value, max: value, mean: value, count: u64::from(p.value.is_some()), has_gap: p.value.is_none() }
    }

    pub(crate) fn merge(&mut self, other: Self) {
        self.to = other.to;
        self.has_gap |= other.has_gap;
        if other.count == 0 {
            return;
        }
        let total = self.count + other.count;
        if self.count == 0 {
            self.min = other.min;
            self.max = other.max;
            self.mean = other.mean;
        } else {
            self.min = self.min.min(other.min);
            self.max = self.max.max(other.max);
            self.mean = self.mean * (self.count as f64 / total as f64) + other.mean * (other.count as f64 / total as f64);
        }
        self.count = total;
    }
}

/// Build aggregates only after a trace needs compaction. Widen power-of-two time buckets so each raw observation
/// contributes once, even after several compactions. Gaps remain explicit inside their bucket.
#[derive(Default)]
struct Buckets {
    width: u64,
    items: Vec<ObservationBucket>,
}

impl Buckets {
    fn append(&mut self, point: ObservationBucket, limit: usize) {
        self.width = self.width.max(1);
        if let Some(last) = self.items.last_mut()
            && last.from / self.width == point.from / self.width
        {
            last.merge(point);
            return;
        }
        self.items.push(point);
        while self.items.len() > limit {
            self.width = self.width.saturating_mul(2);
            let mut compact = Vec::<ObservationBucket>::with_capacity(self.items.len());
            for bucket in self.items.drain(..) {
                if let Some(last) = compact.last_mut()
                    && last.from / self.width == bucket.from / self.width
                {
                    last.merge(bucket);
                } else {
                    compact.push(bucket);
                }
            }
            self.items = compact;
        }
    }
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
            "pmic_temp_c" => 2,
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
    previous: Option<SensorPoint>,
    next: Option<SensorPoint>,
    previous_value: Option<SensorPoint>,
    next_value: Option<SensorPoint>,
}

impl Bracket {
    fn add(&mut self, point: SensorPoint, at: u64) {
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
    id: String,
    unit: SensorUnit,
    source: usize,
    points: Vec<SensorPoint>,
    buckets: Buckets,
    bounds: Option<(f64, f64)>,
    bracket: Bracket,
    has_value: bool,
    compacted: bool,
    sum: f64,
    count: u32,
}

impl Trace {
    fn add(&mut self, point: SensorPoint, focus: Option<u64>, limit: usize) {
        if let Some(at) = focus {
            self.bracket.add(point, at);
        }
        self.has_value |= point.value.is_some();
        if let Some(v) = point.value {
            self.bounds = Some(self.bounds.map_or((v, v), |(lo, hi)| (lo.min(v), hi.max(v))));
        }
        let bucket_limit = (limit / 4).max(16);
        if self.compacted {
            self.buckets.append(ObservationBucket::from_point(point), bucket_limit);
        }
        let points = &mut self.points;
        points.push(point);
        if points.len() > limit {
            if !self.compacted {
                for &p in points.iter() {
                    self.buckets.append(ObservationBucket::from_point(p), bucket_limit);
                }
            }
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

    fn finish(mut self, source: String, preferred: bool) -> SensorSeries {
        let bracket = self.bracket;
        self.points.extend([bracket.previous, bracket.next, bracket.previous_value, bracket.next_value].into_iter().flatten());
        self.points.sort_by_key(|p| p.ms);
        self.points.dedup();
        SensorSeries {
            id: self.id,
            label: self.identity.label,
            unit: self.unit,
            preferred,
            bounds: self.bounds,
            source,
            points: self.points,
            buckets: self.buckets.items,
        }
    }
}

// Retain first/last and the two true extrema in time order. Between any retained pair keep a break if one existed,
// including when an earlier compaction left many disconnected islands in the same bucket.
fn compress_bucket(points: &[SensorPoint], output: &mut Vec<SensorPoint>) {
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
    last_refresh: Option<i64>,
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
    other_units: Vec<String>,
    // Catalog indices in v3, named readings in v2. Both address exactly the same traces.
    columns: Vec<[Option<usize>; 2]>,
    legacy_columns: BTreeMap<(usize, String), [Option<usize>; 2]>,
    legacy_definitions: BTreeMap<(usize, String, String), [Option<usize>; 2]>,
    traces: Vec<Trace>,
    legacy: Option<LegacyPoll>,
    focus: Option<u64>,
    point_limit: usize,
    zen_repeat_grace_ms: u64,
}

impl Sensors {
    pub(super) fn new(header: &Value, focus: Option<u64>) -> Result<Self, String> {
        let mut sensors = Self {
            sources: Vec::new(),
            other_units: Vec::new(),
            columns: Vec::new(),
            legacy_columns: BTreeMap::new(),
            legacy_definitions: BTreeMap::new(),
            traces: Vec::new(),
            legacy: None,
            focus,
            point_limit: MAX_POINTS,
            zen_repeat_grace_ms: header["zen_expected_period_ms"]
                .as_u64()
                .unwrap_or_else(|| header["sample_period_ms"].as_u64().unwrap_or(2000))
                .saturating_mul(3)
                .min(30_000),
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
        self.sources.push(Source { name: name.into(), traces: Vec::new(), last_ms: None, last_refresh: None, last_seq: None, lost: false });
        Ok(index)
    }

    fn register(&mut self, source: usize, row: &Value) -> [Option<usize>; 2] {
        let id = string(row, "id");
        if id.is_empty() || id.len() > 512 {
            return [None; 2];
        }
        let Some(symbol) = row["unit"].as_str().map(str::trim) else { return [None; 2] };
        let unit = match symbol {
            "°C" => SensorUnit::Temperature,
            "V" => SensorUnit::Voltage,
            name if name.eq_ignore_ascii_case("rpm") => SensorUnit::Fan,
            _ if symbol.len() > 256 || symbol.chars().any(char::is_control) => return [None; 2],
            _ => {
                let index = self.other_units.iter().position(|u| u == symbol).unwrap_or_else(|| {
                    self.other_units.push(symbol.to_owned());
                    self.other_units.len() - 1
                });
                SensorUnit::Other(index)
            }
        };
        let recorded_label = string(row, "label");
        let source_name = &self.sources[source].name;
        let dimm_label = if source_name.eq_ignore_ascii_case("ZenTimings") || source_name.eq_ignore_ascii_case("ZT") {
            recorded_zen_dimm_label(id, recorded_label)
        } else {
            None
        };
        let label = dimm_label.as_deref().unwrap_or(recorded_label);
        let label = if label.is_empty() { id } else { label };
        let mut preferred = identity(id, label, string(row, "unit"));
        let aggregate = preferred.as_ref().is_some_and(|i| matches!(i.priority, 4 | 6 | 9));
        let mean = if aggregate {
            let identity = preferred.take().expect("CPU average");
            Some(self.add_trace(source, format!("mean/{}/{}", identity.device, identity.priority), unit, identity))
        } else {
            None
        };
        let identity = preferred.unwrap_or_else(|| Identity { device: id.into(), label: short(label), priority: u8::MAX });
        [Some(self.add_trace(source, id.to_owned(), unit, identity)), mean]
    }

    fn add_trace(&mut self, source: usize, id: String, unit: SensorUnit, identity: Identity) -> usize {
        if let Some(i) = self.sources[source].traces.iter().find(|i| {
            let trace = &self.traces[**i];
            trace.id == id && trace.unit == unit
        }) {
            return *i;
        }
        let index = self.traces.len();
        self.traces.push(Trace {
            identity,
            id,
            unit,
            source,
            points: Vec::new(),
            buckets: Buckets::default(),
            bounds: None,
            bracket: Bracket::default(),
            has_value: false,
            compacted: false,
            sum: 0.,
            count: 0,
        });
        self.sources[source].traces.push(index);
        self.point_limit = (131072 / self.traces.len()).clamp(128, MAX_POINTS);
        index
    }

    pub(super) fn definition(&mut self, row: &Value) -> Result<(), String> {
        let source = self.source(string(row, "source"))?;
        let id = string(row, "id");
        let unit = string(row, "unit").trim();
        if id.is_empty() || id.len() > 256 || unit.len() > 256 {
            return Err("Invalid v2 sensor definition.".into());
        }
        // A v2 writer could redefine a sensor's label or unit. Reactivate its old trace when a unit returns.
        let key = (source, id.to_owned(), unit.to_owned());
        let trace = if let Some(&trace) = self.legacy_definitions.get(&key) {
            trace
        } else {
            if self.legacy_definitions.len() >= MAX_COLUMNS {
                return Err("Too many distinct v2 sensor definitions.".into());
            }
            let trace = self.register(source, row);
            self.legacy_definitions.insert(key, trace);
            trace
        };
        self.legacy_columns.insert((source, id.to_owned()), trace);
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
                trace.add(SensorPoint { ms: last + (ms - last).div_ceil(2), value: None, age_ms: None }, self.focus, self.point_limit);
            }
            let value = (complete && trace.count > 0).then(|| trace.sum / f64::from(trace.count));
            trace.add(SensorPoint { ms, value, age_ms }, self.focus, self.point_limit);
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
            for trace in self.columns[index].into_iter().flatten() {
                self.accumulate(trace, value);
            }
        }
        for (source, clock) in clocks.iter().enumerate() {
            let clock = clock.as_array().filter(|c| c.len() == 3).ok_or("Invalid source clock in recording.")?;
            let utc = clock[1].as_i64();
            let ms = clock[0].as_u64().or_else(|| elapsed(utc, start)).unwrap_or(tick_ms);
            let refresh = clock[2].as_i64();
            let provider = &mut self.sources[source];
            // A successful poll of the same snapshot has no new values. Keep the last actual point and allow a line to the next refresh.
            // An absent observation, a dropped tick, or a fresh snapshot missing a channel still breaks the affected trace.
            let diagnostics = match provider.name.as_str() {
                "ZenTimings" => &row["zen_poll"],
                "LibreHardwareMonitor" => &row["lhm_poll"],
                _ => &Value::Null,
            };
            let successful = diagnostics["outcome"].as_str().is_none_or(|outcome| outcome == "ok");
            let grace_ms = if provider.name == "ZenTimings" { self.zen_repeat_grace_ms } else { period.saturating_mul(3).min(30_000) };
            let repeated = utc.is_some()
                && refresh.is_some()
                && refresh == provider.last_refresh
                && successful
                && age(utc, refresh).is_some_and(|age| age <= grace_ms)
                && diagnostics["refresh"].as_str().is_none_or(|change| change == "repeated")
                && diagnostics["numeric"].as_bool() != Some(false);
            provider.last_refresh = utc.and(refresh);
            if repeated
                && !missed
                && !provider.lost
                && provider.last_ms.is_some_and(|last| ms.saturating_sub(last) <= period.saturating_mul(3))
                && provider.traces.iter().all(|&i| self.traces[i].count == 0)
            {
                provider.last_ms = Some(ms.max(provider.last_ms.unwrap_or(0)));
                continue;
            }
            self.observe(source, ms, age(utc, refresh), missed, period, true);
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
                && let Some(traces) = self.legacy_columns.get(&(source, id.to_owned())).copied()
            {
                for trace in traces.into_iter().flatten() {
                    self.accumulate(trace, &pair[1]);
                }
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
        recording.other_units = self.other_units;
        let mut preferred = BTreeMap::new();
        for (i, trace) in self.traces.iter().enumerate().filter(|(_, t)| t.has_value && t.identity.priority != u8::MAX) {
            let best = preferred.entry((trace.source, &trace.identity.device)).or_insert((trace.identity.priority, i));
            *best = (*best).min((trace.identity.priority, i));
        }
        let preferred: BTreeSet<_> = preferred.into_values().map(|(_, i)| i).collect();
        for (i, trace) in self.traces.into_iter().enumerate() {
            recording.downsampled |= trace.compacted;
            if let Some(last) = trace.points.last() {
                recording.duration_ms = recording.duration_ms.max(last.ms);
            }
            let source = self.sources[trace.source].name.clone();
            recording.series.push(trace.finish(source, preferred.contains(&i)));
        }
        recording.series.sort_by_key(|s| (!s.preferred, s.unit));
    }
}

fn elapsed(utc: Option<i64>, start: Option<i64>) -> Option<u64> {
    Some(utc?.saturating_sub(start?).max(0) as u64)
}

fn age(observed: Option<i64>, refreshed: Option<i64>) -> Option<u64> {
    u64::try_from(observed?.checked_sub(refreshed?)?).ok()
}
