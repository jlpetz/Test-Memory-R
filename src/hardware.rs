//! Read-only companion inputs. One thread owns their I/O. The two frontends read the most recent observations from the same cache.
mod libre;
#[cfg(test)]
mod tests;
pub(crate) mod zen;

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::{Arc, OnceLock, PoisonError, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use chrono::Utc;
use serde::{Deserialize, Serialize};

use crate::progress::ProgressTracker;
use crate::results::TestRunResult;
use crate::timeline::{Place, Stamp};

const MAX_INPUT: usize = 1024 * 1024;
const PERIOD: Duration = Duration::from_secs(2);
const RETRY: Duration = Duration::from_secs(15);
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
    pub value: f64,
}

impl Reading {
    fn new(id: String, label: String, unit: &'static str, value: f64) -> Self {
        Self { id, label, unit, value }
    }
}

pub(crate) struct Poll {
    pub source: &'static str,
    pub seq: u64,
    pub time: Stamp,
    pub place: Place,
    pub sampled_at_unix_ms: Option<i64>,
    pub readings: Vec<Reading>,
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
    counts: BTreeMap<(&'static str, String), u64>,
}

impl Coverage {
    fn observe(&mut self, sensors: &mut Sensors, poll: &Poll) {
        if self.place != poll.place {
            self.place = poll.place.clone();
            self.counts.clear();
        }
        let source = sensors.entry(poll.source.into()).or_default();
        for r in &poll.readings {
            let count = self.counts.entry((poll.source, r.id.clone())).or_default();
            *count += 1;
            let extreme = || Extreme {
                value: r.value,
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
            if r.value < s.min.value {
                s.min = extreme();
            }
            if r.value > s.max.value {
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
    closed: bool,
    pub(crate) document: Arc<OnceLock<serde_json::Value>>,
    sensors: Sensors,
    timings: String,
    sources: BTreeMap<&'static str, String>,
}

impl Cache {
    pub(crate) fn save(&self, result: &mut TestRunResult) {
        if result.zen_timings.is_none() {
            result.zen_timings = self.document.get().cloned();
        }
        result.sensors.clone_from(&self.sensors);
    }

    pub(crate) fn lines(&self) -> Vec<String> {
        std::iter::once(&self.timings).chain(self.sources.values()).filter(|s| !s.is_empty()).cloned().collect()
    }

    fn update(&mut self, poll: &Poll) {
        // Keep unavailable sources silent until a user has actually seen readings from them.
        if poll.readings.is_empty() && !self.sources.contains_key(poll.source) {
            return;
        }
        let value = |r: &Reading| if r.unit == "V" { format!("{:.3} V", r.value) } else { format!("{:.1} °C", r.value) };
        let parts: Vec<_> = poll.readings.iter().map(|r| format!("{} {}", r.label, value(r))).collect();
        let text = if parts.is_empty() { "unavailable".into() } else { parts.join(" · ") };
        self.sources.insert(poll.source, format!("{} · {text}", poll.source));
    }
}

struct Source {
    name: &'static str,
    seq: u64,
    next: Instant,
    available: bool,
}

impl Source {
    fn new(name: &'static str) -> Self {
        Self { name, seq: 0, next: Instant::now(), available: false }
    }

    fn publish(&mut self, mut readings: Vec<Reading>, sampled: Option<i64>, ctx: &mut Acquisition) {
        // Duplicate provider IDs are ambiguous, even when their display labels differ.
        let mut seen = BTreeSet::new();
        let mut ambiguous = BTreeSet::new();
        for r in &readings {
            if !seen.insert(&r.id) {
                ambiguous.insert(r.id.clone());
            }
        }
        readings.retain(|r| !ambiguous.contains(&r.id));
        let available = !readings.is_empty();
        self.next = Instant::now() + if available { PERIOD } else { RETRY };
        if !available && !self.available {
            return;
        }
        self.available = available;
        self.seq += 1;
        let (time, place) = ctx.progress.timeline.observation();
        let poll = Arc::new(Poll { source: self.name, seq: self.seq, time, place, sampled_at_unix_ms: sampled, readings });
        let mut cache = ctx.progress.hardware.lock().unwrap_or_else(PoisonError::into_inner);
        if cache.closed {
            return;
        }
        if available {
            ctx.coverage.observe(&mut cache.sensors, &poll);
        }
        cache.update(&poll);
        ctx.progress.timeline.publish(crate::live_history::Event::Sensors(poll));
    }
}

struct Acquisition {
    progress: Arc<ProgressTracker>,
    coverage: Coverage,
}

struct ZenFile {
    paths: Vec<PathBuf>,
    explicit: bool,
    sampled: Option<i64>,
}

impl ZenFile {
    fn new() -> Self {
        let (paths, explicit) = zen::paths();
        Self { paths, explicit, sampled: None }
    }

    fn read(&mut self) -> Result<(i64, serde_json::Value), &'static str> {
        let mut reason = "file unavailable";
        for (index, path) in self.paths.iter().enumerate() {
            match zen::read(path).and_then(|doc| Ok((zen::sampled_at(&doc, Utc::now())?, doc))) {
                Ok(pair) => {
                    if self.paths.len() > 1 {
                        let selected = self.paths.swap_remove(index);
                        self.paths = vec![selected];
                    }
                    return Ok(pair);
                }
                Err(e) => reason = e,
            }
        }
        Err(reason)
    }

    fn poll(&mut self, ctx: &mut Acquisition, source: &mut Source, startup: bool) {
        let (sampled, doc) = match self.read() {
            Ok(pair) => pair,
            Err(e) => {
                if startup && self.explicit {
                    log::warn!(target: crate::logfile::SHOWN_TARGET, "ZenTimings startup snapshot: {e}");
                }
                source.publish(Vec::new(), None, ctx);
                return;
            }
        };
        if self.sampled.is_some_and(|last| sampled <= last) {
            source.next = Instant::now() + PERIOD;
            return;
        }
        self.sampled = Some(sampled);
        let readings = zen::readings(&doc);
        if startup {
            match zen::timing_line(&doc) {
                Ok(text) if zen::shareable(&doc) => {
                    let mut cache = ctx.progress.hardware.lock().unwrap_or_else(PoisonError::into_inner);
                    if cache.closed {
                        return;
                    }
                    cache.timings = text;
                    let _ = cache.document.set(doc);
                    ctx.progress.timeline.timings_ready();
                }
                Ok(_) => {
                    log::warn!(target: crate::logfile::SHOWN_TARGET, "ZenTimings: use Live Snapshot with serial numbers and raw dumps omitted")
                }
                Err(e) => log::warn!(target: crate::logfile::SHOWN_TARGET, "ZenTimings: {e}"),
            }
        }
        source.publish(readings, Some(sampled), ctx);
    }
}

pub(crate) struct Monitor {
    stop: mpsc::Sender<()>,
    done: mpsc::Receiver<()>,
    thread: thread::JoinHandle<()>,
}

impl Monitor {
    pub(crate) fn start(progress: &Arc<ProgressTracker>, priority: crate::runner::ThreadPriority) -> Option<Self> {
        if std::env::var("TMR_SENSORS").is_ok_and(|v| v.eq_ignore_ascii_case("off")) {
            return None;
        }
        let (stop, stopped) = mpsc::channel();
        let (finished, done) = mpsc::channel();
        let mut ctx = Acquisition { progress: Arc::clone(progress), coverage: Coverage::default() };
        let run = move || {
            if let Err(e) = priority.apply() {
                log::debug!("Hardware sampling thread priority: {e}");
            }
            let (mut zen, mut libre) = (Source::new(ZEN), Source::new(LIBRE));
            let mut file = ZenFile::new();
            let mut startup = true;
            loop {
                if Instant::now() >= zen.next {
                    file.poll(&mut ctx, &mut zen, startup);
                    startup = false;
                }
                if Instant::now() >= libre.next {
                    libre.publish(libre::poll().unwrap_or_default(), None, &mut ctx);
                }
                let next = libre.next.min(zen.next);
                if stopped.recv_timeout(next.saturating_duration_since(Instant::now())) != Err(mpsc::RecvTimeoutError::Timeout) {
                    break;
                }
            }
            let _ = finished.send(());
        };
        match thread::Builder::new().name("tmr-hardware-readings".into()).spawn(run) {
            Ok(thread) => Some(Self { stop, done, thread }),
            Err(e) => {
                log::warn!("Could not start hardware readings: {e}");
                None
            }
        }
    }

    pub(crate) fn finish(self, progress: &ProgressTracker) {
        let _ = self.stop.send(());
        // A stalled filesystem filter can hold a file open or read in the OS even on a local drive. The run still saves on time.
        if self.done.recv_timeout(Duration::from_millis(500)) == Err(mpsc::RecvTimeoutError::Timeout) {
            progress.hardware.lock().unwrap_or_else(PoisonError::into_inner).closed = true;
            log::warn!("Hardware readings timed out at shutdown");
        } else if self.thread.join().is_err() {
            log::warn!("Hardware readings stopped unexpectedly");
        }
    }
}
