//! Append-only flight recording. The writer owns the file. Neither the ticker nor a test worker waits on it.
use std::collections::{BTreeMap, VecDeque};
use std::fs::{File, OpenOptions};
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use windows::Win32::Storage::FileSystem::{FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ};

use crate::hardware::{
    Column, Companion, Frame, HistoryStatus, Integrations, LHM_DISCOVERY_HTTP_BUDGET, LHM_RUN_HTTP_BUDGET, LHM_RUN_READER_BUDGET,
    LhmTransport, Monitor, READER_BUDGET, ZenTransport,
};
use crate::progress::{ProgressSnapshot, ProgressTracker};

const FORMAT: &str = "tmr.live";
const VERSION: u32 = 3;
const READ_BLOCK: usize = 8192;
// A malformed or interrupted line must never make the recovery window allocate the size of the recording.
const MAX_RECORD: usize = 64 * 1024;
// The one-time catalog and the compact startup snapshot (input up to 1 MiB) can be larger than a sample.
const MAX_HEADER: usize = 4 * 1024 * 1024;

pub const LATEST_FILE: &str = "Live.jsonl";
const LATEST_CALIBRATION: &str = "Live-calibration.jsonl";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Retention {
    #[default]
    Latest,
    Paired,
}

impl Retention {
    pub fn parse(value: &str) -> Option<Self> {
        match value.to_ascii_lowercase().as_str() {
            "latest" => Some(Self::Latest),
            "paired" => Some(Self::Paired),
            _ => None,
        }
    }
}

pub fn saved_preferences() -> (bool, Retention) {
    let saved = crate::home::run_window_settings();
    let enabled = saved.as_ref().and_then(|v| v.get("live_history")?.as_bool()).unwrap_or(true);
    let keep = saved.as_ref().and_then(|v| Retention::parse(v.get("live_keep")?.as_str()?)).unwrap_or_default();
    (enabled, keep)
}

#[derive(Serialize, Deserialize)]
struct Header {
    #[serde(skip_deserializing)]
    kind: &'static str,
    format: String,
    version: u32,
    run_id: String,
    sample_period_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    lhm_transport: Option<LhmTransport>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    lhm_pipe_budget_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    lhm_discovery_pipe_budget_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    lhm_http_budget_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    lhm_discovery_http_budget_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    lhm_run_reader_budget_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    reader_budget_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    zen_expected_period_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    zen_transport: Option<ZenTransport>,
    #[serde(default)]
    run_stem: String,
    #[serde(default)]
    source: String,
    #[serde(default)]
    history_only: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    calibration: Option<String>,
    #[serde(skip_deserializing)]
    fields: serde_json::Value,
    #[serde(default, skip_deserializing)]
    records: serde_json::Value,
    #[serde(skip_deserializing)]
    sources: Vec<&'static str>,
    #[serde(skip_deserializing)]
    discovery: BTreeMap<&'static str, &'static str>,
    #[serde(skip_deserializing)]
    sensors: Vec<Column>,
    #[serde(skip_deserializing)]
    startup_timings: Option<serde_json::Value>,
}

impl Header {
    fn new(id: &str, stem: String, gui: bool, history_only: bool, settings: &Integrations) -> Self {
        let zen_fields = serde_json::json!({"outcome":"ok, stale or the failure stage for this poll",
            "dispatch_at_unix_ms":"UTC milliseconds at dispatch","dispatch_late_us":"scheduled tick to dispatch (omitted for discovery)",
            "reader_wait_us":"dispatch to reader start","file_us":"snapshot path checks, open and read across candidates",
            "parse_us":"JSON decoding, validation and extraction across candidates","os_error":"Windows error code for the failed operation",
            "pipe_us":"total named-pipe exchange time including connect, configuration and snapshot requests",
            "timed_out":"true on a named-pipe I/O timeout",
            "provider_refresh":{"instance_id":"ZenTimings process instance GUID","sequence":"completed hardware update number in that instance",
                        "completed_at_unix_ms":"UTC milliseconds when that hardware update finished"},
            "provider_interval_ms":"provider's effective live hardware timer interval","provider_error":"error returned by ZenTimings",
            "refresh_skipped":"number of intervening completed updates since the last accepted batch of this instance, when positive",
            "refresh_at_unix_ms":"provider timestamp for the snapshot","refresh_source":"sampled_at, generated_at or completed_at",
            "generated_at_unix_ms":"provider's top-level export timestamp when present",
            "refresh":"first, advanced, repeated, backwards or restarted; native sequences are scoped to the process instance",
            "numeric":"fresh export contains at least one numeric value for a registered sensor"});
        let lhm = Companion::Libre.enabled(settings);
        let transport = lhm.then_some(settings.lhm_transport);
        let http = transport == Some(LhmTransport::Http);
        let pipe = transport == Some(LhmTransport::NamedPipe);
        Self {
            kind: "header",
            format: FORMAT.into(),
            version: VERSION,
            run_id: id.into(),
            sample_period_ms: settings.period().as_millis() as u64,
            lhm_transport: transport,
            zen_transport: Companion::Zen.enabled(settings).then_some(settings.zen_transport),
            lhm_http_budget_ms: http.then_some(LHM_RUN_HTTP_BUDGET.as_millis() as u64),
            lhm_discovery_http_budget_ms: http.then_some(LHM_DISCOVERY_HTTP_BUDGET.as_millis() as u64),
            lhm_pipe_budget_ms: pipe.then_some(LHM_RUN_HTTP_BUDGET.as_millis() as u64),
            lhm_discovery_pipe_budget_ms: pipe.then_some(LHM_DISCOVERY_HTTP_BUDGET.as_millis() as u64),
            lhm_run_reader_budget_ms: lhm.then_some(LHM_RUN_READER_BUDGET.as_millis() as u64),
            reader_budget_ms: (lhm || Companion::Zen.enabled(settings)).then_some(READER_BUDGET.as_millis() as u64),
            zen_expected_period_ms: (settings.auto_detect && settings.zen_sensors)
                .then(|| settings.zen_expected_period().as_millis() as u64),
            run_stem: stem,
            source: if gui { "gui" } else { "cli" }.into(),
            history_only,
            calibration: None,
            sources: Vec::new(),
            discovery: BTreeMap::new(),
            sensors: Vec::new(),
            startup_timings: None,
            fields: serde_json::json!({
                "kind":"sample","run_id":"identifier","seq":"sample number","ended":"boolean","window_closed":"boolean","at_unix_ms":"Unix ms UTC","run_ms":"ms",
                "cycle":"cycle number","cycle_limit":"cycles","step":"step number","steps_per_cycle":"steps","name":"test name",
                "step_ms":"ms","stage":"stage name","bytes":"bytes","recent_bytes_per_sec":"bytes/s",
                "test_errors":"count","seal_errors":"count","whea_errors":"count","whea_corrected":"count",
                "resources":{"at_unix_ms":"Unix ms UTC","cpu_percent":"%","available_bytes":"bytes","total_bytes":"bytes"},
                "feeds":{"order":"sources","items":["observed_run_ms","observed_at_unix_ms","last_refresh_at_unix_ms"],
                    "type":"nullable integer milliseconds","observed":"TMR time for this tick","last_refresh":"latest known provider refresh"},
                "lhm_poll":{"outcome":"ok or the failure stage for this poll",
                    "dispatch_at_unix_ms":"UTC milliseconds at the collector's dispatch attempt",
                    "dispatch_late_us":"scheduled tick to collector dispatch (omitted for discovery)",
                    "reader_wait_us":"dispatch to reader start","http_us":"HTTP connect, request and response transfer",
                    "pipe_us":"named-pipe exchange including any connect or reconnect",
                    "os_error":"Windows pipe error code when available",
                    "timed_out":"true when the transport operation times out or its deadline expires",
                    "parse_us":"JSON decoding and sensor extraction",
                    "provider_refresh":{"instance_id":"LHM process instance GUID","sequence":"completed hardware update number within that instance",
                        "completed_at_unix_ms":"UTC milliseconds when that hardware update finished"}},
                "zen_poll":zen_fields,
                "feed_steps":"feed (zero-based index in sources), cycle, step and name when the source observation differs from this row's progress",
                "values":{"order":"sensors","item_type":"float64","nullable":true,"unit":"sensors[i].unit",
                    "null":"no new numeric reading for this sensor this tick"}
            }),
            records: serde_json::json!({
                "header":"sources and sensors set the run's column order. discovery records each source's startup status. startup_timings holds the optional ZenTimings snapshot",
                "sample":"one collector tick. Gaps in seq indicate dropped ticks",
                "failed_check":{"class":"test, seal, whea_corrected or whea_uncorrected","run_ms":"ms from suite start, null during setup",
                    "at_unix_ms":"Unix ms UTC observed","event_at_unix_ms":"Windows event Unix ms UTC when available","thread":"worker index or null",
                    "cycle":"cycle number","step":"step number (0 for seal stage)","name":"step name"},
                "failed_check_summary":"per affected step and class: count, first_run_ms and last_run_ms (null during setup), first_at_unix_ms and last_at_unix_ms (Unix ms UTC), dropped_detail"
            }),
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
struct Resources {
    at_unix_ms: i64,
    cpu_percent: Option<u8>,
    available_bytes: Option<u64>,
    total_bytes: Option<u64>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Sample {
    run_id: String,
    seq: u64,
    #[serde(default)]
    pub ended: bool,
    #[serde(default)]
    pub window_closed: bool,
    at_unix_ms: i64,
    run_ms: u64,
    cycle: u32,
    cycle_limit: Option<u32>,
    step: Option<u64>,
    steps_per_cycle: u64,
    name: String,
    step_ms: Option<u64>,
    stage: Option<String>,
    bytes: Option<u64>,
    recent_bytes_per_sec: Option<f64>,
    test_errors: u64,
    seal_errors: u64,
    whea_errors: u64,
    whea_corrected: u64,
    resources: Option<Resources>,
}

// GUI crash recovery needs only the progress fields. The writer adds the two catalog-indexed arrays on disk.
#[derive(Serialize)]
struct SampleRow<'a> {
    kind: &'static str,
    #[serde(flatten)]
    progress: &'a Sample,
    #[serde(flatten)]
    hardware: &'a Frame,
}

impl Sample {
    fn row<'a>(&'a self, hardware: &'a Frame) -> SampleRow<'a> {
        SampleRow { kind: "sample", progress: self, hardware }
    }

    fn capture(id: &str, seq: u64, s: &ProgressSnapshot, reading: Option<(i64, crate::system_load::SystemLoad)>) -> Self {
        let errors = s.errors();
        let test = s.test.as_ref();
        let resources = reading.map(|(at_unix_ms, load)| Resources {
            at_unix_ms,
            cpu_percent: load.cpu_percent,
            available_bytes: load.memory.map(|(avail, _)| avail),
            total_bytes: load.memory.map(|(_, total)| total),
        });
        Self {
            run_id: id.into(),
            seq,
            ended: false,
            window_closed: false,
            at_unix_ms: chrono::Utc::now().timestamp_millis(),
            run_ms: s.runtime.as_millis() as u64,
            cycle: s.cycle,
            cycle_limit: s.cycle_limit,
            step: test.map(|t| t.number),
            steps_per_cycle: s.tests_per_cycle,
            // A config supplies this label. Bound it even if every character expands to a six-byte JSON escape.
            name: test.map_or_else(String::new, |t| t.name.chars().take(96).collect()),
            step_ms: test.map(|t| t.elapsed.min(s.runtime).as_millis() as u64),
            stage: test.and_then(|t| t.live.stage).map(|stage| stage.label().into()),
            bytes: test.filter(|t| t.live.published).map(|t| t.live.bytes),
            recent_bytes_per_sec: test.filter(|t| t.live.published).map(|t| t.live.recent_bytes_per_sec),
            test_errors: errors.test,
            seal_errors: errors.seal,
            whea_errors: errors.whea.total,
            whea_corrected: errors.whea.corrected,
            resources,
        }
    }

    pub fn summary(&self) -> String {
        let seconds = self.run_ms / 1000;
        let step = match self.step {
            None => String::new(),
            Some(0) => format!(" · {}", self.name),
            Some(n) => format!(" · Step {n}/{} {}", self.steps_per_cycle, self.name),
        };
        format!(
            "{:02}:{:02}:{:02} · Cycle {}{step} · {} test + {} seal + {} WHEA",
            seconds / 3600,
            seconds / 60 % 60,
            seconds % 60,
            self.cycle,
            self.test_errors,
            self.seal_errors,
            self.whea_errors
        )
    }
}

/// Each write hands a complete line to Windows. A concurrent run can keep a separate file if the shared name is in use.
struct Recording {
    file: File,
    path: PathBuf,
    line: Vec<u8>,
    complete: u64,
    partial: bool,
}

impl Recording {
    #[cfg(test)]
    fn create(log: &Path, header: &Header, keep: Retention) -> io::Result<Self> {
        let mut recording = Self::open(log, header, keep, &AtomicBool::new(false))?;
        recording.write_bounded(header, MAX_HEADER)?;
        Ok(recording)
    }

    fn open(log: &Path, header: &Header, keep: Retention, abort: &AtomicBool) -> io::Result<Self> {
        if abort.load(Ordering::Acquire) {
            return Err(io::Error::new(io::ErrorKind::Interrupted, "recording startup cancelled"));
        }
        let paired = || {
            let path = log.with_extension("live.jsonl");
            let file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .share_mode(FILE_SHARE_READ.0)
                .open(&path)
                .map_err(|e| io::Error::new(e.kind(), format!("{}: {e}", path.display())))?;
            Ok::<_, io::Error>((file, path))
        };
        let latest = if header.calibration.is_some() { LATEST_CALIBRATION } else { LATEST_FILE };
        let (file, path) = match keep {
            Retention::Latest => {
                let path = log.with_file_name(latest);
                match Self::reuse(&path, abort) {
                    Ok(file) => (file, path),
                    Err(e) if abort.load(Ordering::Acquire) => return Err(e),
                    Err(e) => {
                        let (file, fallback) =
                            paired().map_err(|other| io::Error::new(other.kind(), format!("{}: {e}; {other}", path.display())))?;
                        log::info!("Could not reuse {} ({e}). Recording to {}", path.display(), fallback.display());
                        (file, fallback)
                    }
                }
            }
            Retention::Paired => paired()?,
        };
        Ok(Self { file, path, line: Vec::with_capacity(1024), complete: 0, partial: false })
    }

    fn reuse(path: &Path, abort: &AtomicBool) -> io::Result<File> {
        let mut file = crate::atomic_file::open_live_file(path)?;
        if file.metadata()?.len() > 0 {
            if read_header(&file).is_none() {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "unrecognized live history header"));
            }
            file.rewind()?;
            if abort.load(Ordering::Acquire) {
                return Err(io::Error::new(io::ErrorKind::Interrupted, "recording startup cancelled"));
            }
            file.set_len(0)?;
        }
        Ok(file)
    }

    fn write(&mut self, record: &impl Serialize) -> io::Result<()> {
        self.write_bounded(record, MAX_RECORD)
    }

    fn write_bounded(&mut self, record: &impl Serialize, limit: usize) -> io::Result<()> {
        self.line.clear();
        serde_json::to_writer(&mut self.line, record)?;
        self.line.push(b'\n');
        if self.line.len() > limit {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "live record exceeds its size bound"));
        }
        // A failed write_all may have accepted a prefix. Repair through this exclusively held handle before appending again.
        if self.partial {
            self.file.seek(SeekFrom::Start(self.complete))?;
            self.file.set_len(self.complete)?;
        }
        self.partial = true;
        self.file.write_all(&self.line)?;
        self.complete += self.line.len() as u64;
        self.partial = false;
        Ok(())
    }
}

pub(crate) struct Recorder {
    stop: mpsc::Sender<()>,
    collector: thread::JoinHandle<()>,
    writer: Option<thread::JoinHandle<()>>,
}

struct StartingWriter {
    path: PathBuf,
    ready: Arc<Startup>,
    thread: thread::JoinHandle<()>,
}

// A timeout/cancellation and a completed first write may occur together. Publish their REC status under the same gate.
#[derive(Default)]
struct Startup {
    result: std::sync::Mutex<Option<Result<(), String>>>,
    changed: std::sync::Condvar,
}

impl Startup {
    fn wait(
        &self, tracker: &ProgressTracker, path: &Path, budget: Duration, strict: bool, abort: &AtomicBool, closed: Option<&AtomicBool>,
    ) -> Result<(), String> {
        let deadline = Instant::now() + budget;
        let mut result = self.result.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        loop {
            if crate::runner::startup_cancelled(closed) {
                abort.store(true, Ordering::Release);
                return Err("Recording startup cancelled".into());
            }
            if let Some(done) = result.take() {
                if strict && done.is_err() {
                    abort.store(true, Ordering::Release);
                }
                return if strict { done } else { Ok(()) };
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                let error = format!(
                    "Timed out after {} s waiting for the recording header and first sample at {}",
                    budget.as_secs(),
                    path.display()
                );
                if strict {
                    abort.store(true, Ordering::Release);
                }
                recording_failed(tracker, &error, !strict);
                return if strict { Err(error) } else { Ok(()) };
            }
            (result, _) = self
                .changed
                .wait_timeout(result, remaining.min(Duration::from_millis(50)))
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
    }
}

fn recording_failed(progress: &ProgressTracker, error: &str, warn: bool) {
    if progress.replace_history_status(HistoryStatus::Failed) != HistoryStatus::Failed && warn {
        log::warn!("{error}");
    }
}

struct Stream {
    log: PathBuf,
    keep: Retention,
    header: Header,
    recording: Option<Recording>,
    pending: VecDeque<crate::timeline::Failure>,
    lost_detail: BTreeMap<crate::timeline::SummaryKey, u64>,
    synced_close: bool,
}

impl Stream {
    fn new(log: PathBuf, keep: Retention, header: Header, early: Vec<crate::timeline::Failure>) -> Self {
        Self { log, keep, header, recording: None, pending: early.into(), lost_detail: BTreeMap::new(), synced_close: false }
    }

    // Keep the opened handle even on a partial header write. Reopening could overwrite another run or collide with our own paired file.
    fn sample(&mut self, sample: &Sample, frame: &Frame, tracker: &ProgressTracker, abort: &AtomicBool) -> io::Result<()> {
        if self.recording.is_none() {
            if self.header.history_only || self.header.calibration.is_some() {
                crate::logfile::create_dir()?;
            }
            self.recording = Some(Recording::open(&self.log, &self.header, self.keep, abort)?);
        }
        let recording = self.recording.as_mut().expect("opened recording");
        if abort.load(Ordering::Acquire) {
            return Err(io::Error::new(io::ErrorKind::Interrupted, "startup cancelled"));
        }
        if recording.complete == 0 {
            recording.write_bounded(&self.header, MAX_HEADER)?;
        }
        // Preserve an unwritten failed check for the next sample. Final summaries precede the recoverable end marker.
        while let Some(detail) = self.pending.front() {
            recording.detail(&self.header.run_id, "failed_check", detail)?;
            self.pending.pop_front();
        }
        if sample.ended {
            for mut summary in tracker.timeline.summaries() {
                summary.dropped_detail += self.lost_detail.remove(&summary.summary_key()).unwrap_or_default();
                recording.detail(&self.header.run_id, "failed_check_summary", summary)?;
            }
        }
        recording.write(&sample.row(frame))?;
        if sample.ended || (sample.window_closed && !self.synced_close) {
            recording.file.sync_all()?;
            self.synced_close = true;
        }
        Ok(())
    }

    fn run(mut self, tracker: &ProgressTracker, events: mpsc::Receiver<Event>, startup: Arc<Startup>, strict: bool, abort: &AtomicBool) {
        let mut opening = true;
        let mut writing = false;
        for event in events {
            if abort.load(Ordering::Acquire) {
                return;
            }
            let (result, sample, ended) = match event {
                Event::Progress(row) => (self.sample(&row.0, &row.1, tracker, abort), true, row.0.ended),
                Event::Failure(mark) => {
                    // The timeline keeps per-step counts/first/last. Bound detail retained until the disk is writable.
                    if self.pending.len() >= 256 {
                        *self.lost_detail.entry(mark.summary_key()).or_default() += 1;
                    } else {
                        self.pending.push_back(mark);
                    }
                    if !writing {
                        continue;
                    }
                    let recording = self.recording.as_mut().expect("writing a started recording");
                    let result = recording.detail(&self.header.run_id, "failed_check", self.pending.front().expect("queued failure"));
                    if result.is_ok() {
                        self.pending.pop_front();
                    }
                    (result, false, false)
                }
                Event::SamplerStopped => break,
            };
            let mut acknowledgement = opening.then(|| startup.result.lock().unwrap_or_else(std::sync::PoisonError::into_inner));
            if abort.load(Ordering::Acquire) {
                return;
            }
            match result {
                Ok(()) if sample => {
                    let path = &self.recording.as_ref().expect("wrote the sample").path;
                    if !writing {
                        if tracker.replace_history_status(HistoryStatus::Writing) == HistoryStatus::Failed {
                            log::info!("Live history resumed at {}", path.display());
                        }
                        writing = true;
                    }
                    if let Some(mut ready) = acknowledgement.take() {
                        *ready = Some(Ok(()));
                        startup.changed.notify_one();
                        opening = false;
                    }
                    if ended {
                        tracker.set_history_status(HistoryStatus::Finished);
                        return;
                    }
                }
                Ok(()) => {}
                Err(e) => {
                    writing = false;
                    // A later run can acquire and finish the latest slot during our outage. Recover only into this run's paired path.
                    if self.recording.is_none() {
                        self.keep = Retention::Paired;
                    }
                    let error = match &self.recording {
                        Some(recording) => format!("Cannot write live history {}: {e}", recording.path.display()),
                        None => format!("Cannot start live history for {}: {e}", self.log.display()),
                    };
                    let stop = opening && strict;
                    recording_failed(tracker, &error, !stop);
                    if let Some(mut ready) = acknowledgement.take() {
                        *ready = Some(Err(error));
                        startup.changed.notify_one();
                        opening = false;
                    }
                    if stop || ended {
                        return;
                    }
                }
            }
        }
        let mut acknowledgement = opening.then(|| startup.result.lock().unwrap_or_else(std::sync::PoisonError::into_inner));
        if !abort.load(Ordering::Acquire) {
            let error = format!("Live history for {} stopped before its final sample", self.log.display());
            recording_failed(tracker, &error, !(strict && opening));
            if let Some(mut ready) = acknowledgement.take() {
                *ready = Some(Err(error));
                startup.changed.notify_one();
            }
        }
    }
}

struct Options {
    record: crate::results::Record,
    enabled: Option<bool>,
    keep: Option<Retention>,
    calibration: Option<String>,
}

pub(crate) enum Event {
    Progress(Box<(Sample, Frame)>),
    Failure(crate::timeline::Failure),
    SamplerStopped,
}

// The timeline keeps a sender for the life of the tracker. Wake the writer even if the sampler unwinds or its owner disappears.
struct SamplerExit(mpsc::SyncSender<Event>, Arc<AtomicBool>);

impl Drop for SamplerExit {
    fn drop(&mut self) {
        if self.1.load(Ordering::Acquire) {
            // On aborted startup the writer checks this same flag after I/O and before each queued event.
            let _ = self.0.try_send(Event::SamplerStopped);
        } else {
            let _ = self.0.send(Event::SamplerStopped);
        }
    }
}

#[derive(Serialize)]
struct Detail<'a, T> {
    run_id: &'a str,
    kind: &'static str,
    #[serde(flatten)]
    body: T,
}

impl Recording {
    fn detail(&mut self, run_id: &str, kind: &'static str, body: impl Serialize) -> io::Result<()> {
        self.write(&Detail { run_id, kind, body })
    }
}

// Own the sequence and resource subscription across the handoff from startup to the background collector.
struct Sampler {
    id: String,
    system: Option<crate::system_load::SystemMonitor>,
    samples: Option<mpsc::SyncSender<Event>>,
    seq: u64,
}

impl Sampler {
    fn new(id: String, samples: Option<mpsc::SyncSender<Event>>) -> Self {
        let system = samples.as_ref().map(|_| crate::system_load::SystemMonitor::subscribe());
        Self { id, samples, system, seq: 0 }
    }

    fn row(&mut self, mut frame: Frame, progress: &ProgressTracker, closed: Option<&AtomicBool>, stopping: bool) -> Option<Event> {
        let snapshot = progress.snapshot()?;
        self.seq += 1;
        let mut sample = Sample::capture(&self.id, self.seq, &snapshot, self.system.as_ref().and_then(|s| s.latest()));
        frame.retain_step_changes(sample.cycle, sample.step, &sample.name);
        sample.window_closed = closed.is_some_and(|flag| flag.load(Ordering::Relaxed));
        sample.ended = stopping;
        Some(Event::Progress(Box::new((sample, frame))))
    }

    fn publish(&mut self, frame: Frame, progress: &ProgressTracker, closed: Option<&AtomicBool>, stopping: bool) {
        if self.samples.is_none() {
            return;
        }
        let Some(event) = self.row(frame, progress, closed, stopping) else { return };
        let tx = self.samples.as_ref().expect("writer connected");
        if stopping {
            let _ = tx.send(event);
        } else if matches!(tx.try_send(event), Err(mpsc::TrySendError::Disconnected(_))) {
            self.samples = None;
        }
    }

    /// Ordinary samples never wait for disk. A full queue leaves a gap in seq. The final sample waits for the writer to drain.
    fn collect(
        mut self, progress: &ProgressTracker, closed: Option<&AtomicBool>, stopped: mpsc::Receiver<()>, mut hardware: Monitor,
        mut due: Instant,
    ) {
        if let Err(e) = hardware.priority.apply() {
            log::debug!("Live collector priority: {e}");
        }
        let mut stopping = false;
        if self.seq == 0 {
            let now = Instant::now();
            self.publish(hardware.sample_due(progress, due), progress, closed, false);
            due = now + hardware.settings.period();
        }
        while !stopping {
            stopping = match stopped.recv_timeout(due.saturating_duration_since(Instant::now())) {
                Ok(()) => true,
                Err(mpsc::RecvTimeoutError::Timeout) => false,
                Err(mpsc::RecvTimeoutError::Disconnected) => return,
            };
            let now = Instant::now();
            let frame = hardware.sample_due(progress, if stopping { now } else { due });
            self.publish(frame, progress, closed, stopping);
            due = now + hardware.settings.period();
        }
    }
}

impl Recorder {
    pub(crate) fn start(
        record: crate::results::Record, enabled: Option<bool>, keep: Option<Retention>, progress: &Arc<ProgressTracker>,
        window_closed: Option<&'static AtomicBool>, hardware: Monitor, boundary: (Instant, impl FnMut(&str)),
    ) -> Result<Option<Self>, String> {
        Self::with_options(Options { record, enabled, keep, calibration: None }, progress, window_closed, hardware, boundary)
    }

    pub(crate) fn calibration(
        args: &[String], command: &str, progress: &Arc<ProgressTracker>, window_closed: Option<&'static AtomicBool>,
        mut report: impl FnMut(&str),
    ) -> Result<Option<Self>, String> {
        // Calibrations also take flags and output paths outside the session's key=value grammar.
        let mut options = Vec::new();
        let mut args = args.iter().skip(2);
        while let Some(arg) = args.next() {
            if arg == "--output" {
                args.next();
            } else if arg.split_once('=').is_some_and(|(key, _)| {
                matches!(
                    key,
                    "live"
                        | "live-keep"
                        | "record"
                        | "wait-for-feeds"
                        | "feed-wait-seconds"
                        | "fail-on-timeout"
                        | "lhm-transport"
                        | "zen-transport"
                )
            }) {
                options.push(arg.clone());
            }
        }
        let args = crate::params::parse_and_validate_args(&options)?;
        let record = crate::results::Record::parse(&crate::params::get_string(&args, "record", "full"))?;
        let enabled = args.contains_key("live").then(|| crate::params::get_bool(&args, "live", false));
        let keep = Retention::parse(&crate::params::get_string(&args, "live-keep", ""));
        let settings = crate::params::integration_settings(&args);
        let priority = crate::runner::ThreadPriority::Normal;
        let boundary;
        let hardware = if settings.wait_for_feeds {
            let mut monitor =
                Monitor::wait_for_feeds(progress, priority, settings, || crate::runner::startup_cancelled(window_closed), &mut report)?;
            // One provider may have been ready long before the others completed their wait.
            boundary = Instant::now();
            monitor.revalidate_live(progress, &mut report)?;
            monitor
        } else {
            boundary = Instant::now();
            Monitor::discover_with(progress, priority, settings)
        };
        let kind = command.trim_start_matches("--calibrate-");
        progress.prepare_suite(Some(1), None, if kind == "all" { 2 } else { 1 }, false, Arc::from([]));
        progress.start_new_cycle(1);
        let phase = match kind {
            "seal" => "Seal calibration",
            "curve" => "Curve calibration",
            _ => "Cache calibration",
        };
        // Label the startup row with its coming phase. Start both clocks only after the recorder has tried its first write.
        progress.start_test(1, phase, Instant::now(), None, false);
        let options = Options { record, enabled, keep, calibration: Some(kind.to_owned()) };
        let recorder = Self::with_options(options, progress, window_closed, hardware, (boundary, report))?;
        let start = Instant::now();
        progress.timeline.begin(start);
        progress.start_new_cycle(1);
        progress.start_test(1, phase, start, None, false);
        Ok(recorder)
    }

    fn with_options(
        options: Options, progress: &Arc<ProgressTracker>, window_closed: Option<&'static AtomicBool>, mut hardware: Monitor,
        (boundary, report): (Instant, impl FnMut(&str)),
    ) -> Result<Option<Self>, String> {
        let strict = hardware.settings.fail_startup();
        let budget = Duration::from_secs(u64::from(hardware.settings.wait_seconds));
        let abort = Arc::new(AtomicBool::new(false));
        let writer = match Self::writer(options, progress, window_closed.is_some(), &hardware, Arc::clone(&abort)) {
            Ok(writer) => writer,
            Err(error) => {
                recording_failed(progress, &error, !strict);
                if strict {
                    return Err(error);
                }
                None
            }
        };
        if writer.is_none() {
            progress.timeline.connect(None);
            if !hardware.has_live_readers() {
                return Ok(None);
            }
        }
        let (samples, writer) = writer.unzip();
        // Keep the monitor on this thread until the startup write finishes. An I/O stall must not launch a workload with old live values.
        let exit = samples.clone().map(|tx| SamplerExit(tx, Arc::clone(&abort)));
        let mut sampler = Sampler::new(crate::run_context::run_id(), samples);
        let mut due = boundary;
        if let Some(writer) = &writer {
            let frame = hardware.sample_due(progress, boundary);
            sampler.publish(frame, progress, window_closed, false);
            writer.ready.wait(progress, &writer.path, budget, strict, &abort, window_closed)?;
            due = boundary + hardware.settings.period();
            if hardware.has_live_readers() && Instant::now() >= due {
                let checked = Instant::now();
                if let Err(reason) = hardware.revalidate_live(progress, report) {
                    // End the zero-workload receipt through the writer that acknowledged its first row. Do not wait past the cleanup budget.
                    let frame = hardware.sample_due(progress, checked);
                    let stop_by = Instant::now() + budget.min(Duration::from_secs(1));
                    let mut terminal = sampler.row(frame, progress, window_closed, true);
                    let tx = sampler.samples.as_ref().expect("writer connected");
                    while let Some(event) = terminal.take() {
                        match tx.try_send(event) {
                            Ok(()) | Err(mpsc::TrySendError::Disconnected(_)) => break,
                            Err(mpsc::TrySendError::Full(event)) if Instant::now() < stop_by => {
                                thread::sleep(Duration::from_millis(10));
                                terminal = Some(event);
                            }
                            Err(_) => break,
                        }
                    }
                    while !writer.thread.is_finished() && Instant::now() < stop_by {
                        thread::sleep(Duration::from_millis(10));
                    }
                    if !writer.thread.is_finished() {
                        abort.store(true, Ordering::Release);
                        recording_failed(progress, "Could not finish the pre-workload recording before the cleanup timeout", true);
                    }
                    drop(exit);
                    return Err(reason);
                }
                let frame = hardware.sample_due(progress, checked);
                sampler.publish(frame, progress, window_closed, false);
                due = checked + hardware.settings.period();
            }
            if crate::runner::startup_cancelled(window_closed) {
                abort.store(true, Ordering::Release);
                return Err("Recording startup cancelled".into());
            }
        }
        let (stop, stopped) = mpsc::channel();
        let tracker = Arc::clone(progress);
        let collector = thread::Builder::new().name("tmr-history-sampler".into()).spawn(move || {
            let _exit = exit;
            sampler.collect(&tracker, window_closed, stopped, hardware, due);
        });
        let collector = match collector {
            Ok(handle) => handle,
            Err(e) => {
                abort.store(true, Ordering::Release);
                let error = format!("Could not start the live collector: {e}");
                if writer.is_some() {
                    recording_failed(progress, &error, !strict);
                } else {
                    log::warn!("{error}");
                }
                return if strict { Err(error) } else { Ok(None) };
            }
        };
        Ok(Some(Self { stop, collector, writer: writer.map(|w| w.thread) }))
    }

    fn writer(
        options: Options, progress: &Arc<ProgressTracker>, gui: bool, hardware: &Monitor, abort: Arc<AtomicBool>,
    ) -> Result<Option<(mpsc::SyncSender<Event>, StartingWriter)>, String> {
        let Options { record, enabled, keep, calibration } = options;
        let standalone = record == crate::results::Record::Off;
        if (standalone && enabled != Some(true)) || enabled == Some(false) {
            return Ok(None);
        }
        let (saved_on, saved_keep) = saved_preferences();
        if !enabled.unwrap_or(saved_on) {
            return Ok(None);
        }
        if calibration.is_none() && !standalone && !crate::logfile::is_open() {
            return Err(format!("Could not start live history because the run log {} is unavailable", crate::logfile::path().display()));
        }
        let keep = keep.unwrap_or(saved_keep);
        let id = crate::run_context::run_id();
        let mut header = Header::new(&id, crate::run_context::run_file_stem(), gui, standalone, &hardware.settings);
        header.calibration = calibration;
        header.sources = hardware.sources();
        header.discovery = hardware.discovery();
        header.sensors.clone_from(&hardware.columns);
        header.startup_timings.clone_from(&progress.hardware.lock().unwrap_or_else(std::sync::PoisonError::into_inner).document);
        let log = if header.calibration.is_some() {
            let path = crate::logfile::calibration_path();
            header.run_stem = path.file_stem().and_then(|s| s.to_str()).ok_or("Invalid calibration recording path")?.to_owned();
            path
        } else if standalone {
            crate::home::logs().join(format!("{}.{id}.{}.log", header.run_stem, header.source))
        } else {
            crate::logfile::path()
        };
        let path = match keep {
            Retention::Paired => log.with_extension("live.jsonl"),
            Retention::Latest => log.with_file_name(if header.calibration.is_some() { LATEST_CALIBRATION } else { LATEST_FILE }),
        };
        let (samples, received) = mpsc::sync_channel(256);
        let early = progress.timeline.connect(Some(samples.clone()));
        let ready = Arc::new(Startup::default());
        let started = Arc::clone(&ready);
        let strict = hardware.settings.fail_startup();
        let tracker = Arc::clone(progress);
        let stream = Stream::new(log, keep, header, early);
        progress.set_history_status(HistoryStatus::Opening);
        let thread = thread::Builder::new()
            .name("tmr-live-history".into())
            .spawn(move || stream.run(&tracker, received, started, strict, &abort))
            .map_err(|e| format!("Could not start live history {}: {e}", path.display()))?;
        Ok(Some((samples, StartingWriter { path, ready, thread })))
    }

    pub(crate) fn finish(self) {
        let _ = self.stop.send(());
        if self.collector.join().is_err() {
            log::warn!("Live collector panicked");
        }
        if self.writer.is_some_and(|writer| writer.join().is_err()) {
            log::warn!("Live history writer panicked");
        }
    }
}

/// Read backwards with bounded memory. Bytes after the last newline may have been torn. Legacy A/B files can start with a sample.
fn tail_sample(file: &mut File, id: &str) -> io::Result<Option<Sample>> {
    let mut position = file.metadata()?.len();
    let mut block = [0; READ_BLOCK];
    let mut reversed = Vec::with_capacity(1024);
    let mut complete = false;
    while position > 0 {
        let count = position.min(READ_BLOCK as u64) as usize;
        position -= count as u64;
        file.seek(SeekFrom::Start(position))?;
        file.read_exact(&mut block[..count])?;
        // The start of the file is also a record boundary.
        for byte in block[..count].iter().rev().copied().chain((position == 0).then_some(b'\n')) {
            if byte == b'\n' {
                if complete {
                    reversed.reverse();
                    if let Ok(sample) = serde_json::from_slice::<Sample>(&reversed)
                        && sample.run_id == id
                    {
                        return Ok(Some(sample));
                    }
                }
                reversed.clear();
                complete = true;
            } else if complete {
                if reversed.len() >= MAX_RECORD {
                    complete = false;
                } else {
                    reversed.push(byte);
                }
            }
        }
    }
    Ok(None)
}

fn open_recording(path: &Path, options: &mut OpenOptions) -> Option<File> {
    let file = options.read(true).custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0).open(path).ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file() || meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0 {
        return None;
    }
    Some(file)
}

/// A closed transcript or recording. Hold this handle throughout recovery so its identity and contents stay stable.
pub fn open_inactive(path: &Path) -> Option<File> {
    open_recording(path, OpenOptions::new().share_mode(FILE_SHARE_READ.0))
}

fn read_header(file: &File) -> Option<Header> {
    let mut bytes = Vec::new();
    BufReader::new(file.take(MAX_HEADER as u64)).read_until(b'\n', &mut bytes).ok()?;
    let header: Header = serde_json::from_slice(&bytes).ok()?;
    (bytes.ends_with(b"\n") && header.format == FORMAT && (1..=VERSION).contains(&header.version)).then_some(header)
}

/// The fixed file's equivalent dated name lets the window order a history-only GUI run among its other runs.
pub fn standalone_gui_name(file: &File) -> Option<String> {
    let header = read_header(file)?;
    (header.history_only && header.calibration.is_none() && header.source == "gui")
        .then(|| format!("{}.{}.gui.live.jsonl", header.run_stem, header.run_id))
}

fn read_recording(path: &Path, id: &str, has_header: bool) -> Option<Sample> {
    let mut file = open_recording(path, &mut OpenOptions::new())?;
    if has_header && read_header(&file)?.run_id != id {
        return None;
    }
    tail_sample(&mut file, id).ok().flatten()
}

/// The latest complete sample of this run, also readable from the two legacy rotating segments.
pub fn latest(log: &Path, id: &str) -> Option<Sample> {
    let calibration = crate::logfile::is_calibration(log);
    [
        (log.with_extension("live.jsonl"), true),
        (log.with_file_name(if calibration { LATEST_CALIBRATION } else { LATEST_FILE }), true),
        (log.with_extension("live-a.jsonl"), false),
        (log.with_extension("live-b.jsonl"), false),
    ]
    .into_iter()
    .filter_map(|(path, header)| read_recording(&path, id, header))
    .max_by_key(|s| (s.seq, s.ended))
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::results::{Record, TempDir};

    fn tracker(name: &str) -> Arc<ProgressTracker> {
        let progress = Arc::new(ProgressTracker::new());
        progress.begin_suite(Instant::now(), Some(3), None, 4, true, Arc::from([]));
        progress.start_new_cycle(1);
        progress.start_test(2, name, Instant::now(), None, true);
        progress
    }

    #[test]
    fn a_stalled_writer_skips_ticks_and_gets_the_end_sample_when_it_resumes() {
        let tracker = tracker("read test");
        // Neither channel buffers. The stop rendezvous can succeed only after the sampler has tried publishing a tick.
        let (stop, stopped) = mpsc::sync_channel(0);
        let (samples, received) = mpsc::sync_channel(0);
        let worker = thread::spawn(move || {
            Sampler::new("run".into(), Some(samples)).collect(&tracker, None, stopped, Monitor::default(), Instant::now())
        });
        let deadline = Instant::now() + Duration::from_secs(10);
        while let Err(mpsc::TrySendError::Full(())) = stop.try_send(()) {
            assert!(Instant::now() < deadline, "sampling blocked on the writer");
            thread::sleep(Duration::from_millis(1));
        }
        let Event::Progress(row) = received.recv_timeout(Duration::from_secs(10)).unwrap() else { panic!("expected progress") };
        let (last, _) = *row;
        assert!(last.ended && last.seq >= 2);
        worker.join().unwrap();
    }

    #[test]
    fn header_describes_each_sample_field_and_resource_unit() {
        use std::collections::BTreeSet;
        let header = Header::new("run", "test".into(), false, false, &Integrations::default());
        assert_eq!((header.lhm_http_budget_ms, header.lhm_discovery_http_budget_ms), (Some(800), Some(400)));
        assert_eq!((header.lhm_run_reader_budget_ms, header.reader_budget_ms), (Some(900), Some(500)));
        let older: Header = serde_json::from_value(serde_json::json!({
            "format": "tmr.live", "version": 3, "run_id": "old", "sample_period_ms": 2000, "lhm_http_budget_ms": 200
        }))
        .unwrap();
        assert_eq!(older.lhm_http_budget_ms, Some(200));
        assert_eq!(older.lhm_transport, None);
        assert_eq!(older.zen_transport, None);
        assert_eq!(header.zen_transport, Some(ZenTransport::File));
        assert_eq!((older.lhm_discovery_http_budget_ms, older.lhm_run_reader_budget_ms, older.reader_budget_ms), (None, None, None));
        assert_eq!(header.zen_expected_period_ms, Some(header.sample_period_ms));
        let mut settings = Integrations { zen_expected_seconds: Some(4), ..Integrations::default() };
        settings.lhm_transport = LhmTransport::NamedPipe;
        settings.zen_transport = ZenTransport::NamedPipe;
        let custom = Header::new("run", "test".into(), false, false, &settings);
        assert_eq!(
            (custom.lhm_transport, custom.lhm_http_budget_ms, custom.lhm_pipe_budget_ms),
            (Some(LhmTransport::NamedPipe), None, Some(800))
        );
        assert_eq!((custom.zen_expected_period_ms, custom.sample_period_ms), (Some(4000), 2000));
        assert_eq!(custom.zen_transport, Some(ZenTransport::NamedPipe));
        settings.auto_detect = false;
        let disabled = serde_json::to_value(Header::new("run", "test".into(), false, false, &settings)).unwrap();
        assert!(disabled.get("lhm_http_budget_ms").is_none());
        assert!(disabled.get("lhm_discovery_http_budget_ms").is_none());
        assert!(disabled.get("lhm_run_reader_budget_ms").is_none());
        assert!(disabled.get("reader_budget_ms").is_none());
        assert!(disabled.get("zen_expected_period_ms").is_none());
        assert!(disabled.get("zen_transport").is_none());
        let load = crate::system_load::SystemLoad { cpu_percent: Some(20), memory: Some((123, 456)) };
        let sample = Sample::capture("run", 1, &tracker("Read").snapshot().unwrap(), Some((42, load)));
        let without_poll = serde_json::to_value(sample.row(&Frame::default())).unwrap();
        assert!(without_poll.get("lhm_poll").is_none());
        assert!(without_poll.get("zen_poll").is_none());
        let poll = serde_json::json!({"outcome":"ok", "dispatch_at_unix_ms":1750000000000_i64,
            "dispatch_late_us":135, "reader_wait_us":94, "http_us":2351, "parse_us":399,
            "provider_refresh":{"instance_id":"d563f583-cbba-4cf4-8b41-80d8327ae77f", "sequence":42, "completed_at_unix_ms":1749999999500_i64}});
        let zen = serde_json::json!({"outcome":"ok", "dispatch_at_unix_ms":1750000000000_i64,
            "dispatch_late_us":42, "reader_wait_us":150, "file_us":200, "parse_us":315,
            "refresh_at_unix_ms":1749999998500_i64, "refresh_source":"sampled_at", "generated_at_unix_ms":1749999999050_i64,
            "refresh":"repeated", "numeric":true});
        let frame: Frame = serde_json::from_value(serde_json::json!({"lhm_poll":poll,"zen_poll":zen})).unwrap();
        let sample = serde_json::to_value(sample.row(&frame)).unwrap();
        let keys = |v: &serde_json::Value| v.as_object().unwrap().keys().cloned().collect::<BTreeSet<_>>();
        assert_eq!(keys(&header.fields), keys(&sample));
        assert_eq!(sample["lhm_poll"], poll);
        let mut lhm_fields = keys(&poll);
        lhm_fields.insert("timed_out".into());
        lhm_fields.extend(["pipe_us".into(), "os_error".into()]);
        assert_eq!(keys(&header.fields["lhm_poll"]), lhm_fields);
        assert_eq!(keys(&header.fields["lhm_poll"]["provider_refresh"]), keys(&poll["provider_refresh"]));
        assert_eq!(sample["zen_poll"], zen);
        let mut zen_fields = keys(&zen);
        zen_fields.extend(
            ["os_error", "pipe_us", "timed_out", "provider_refresh", "provider_interval_ms", "provider_error", "refresh_skipped"]
                .map(String::from),
        );
        assert_eq!(keys(&header.fields["zen_poll"]), zen_fields);
        assert_eq!(keys(&header.fields["resources"]), keys(&sample["resources"]));
        assert_eq!(header.fields["resources"]["available_bytes"], "bytes");
        assert_eq!(header.fields["recent_bytes_per_sec"], "bytes/s");
        assert_eq!(header.fields["resources"]["at_unix_ms"], "Unix ms UTC");
    }

    #[test]
    fn window_close_is_recoverable_and_does_not_end_collection_before_the_final_drain() {
        let tracker = tracker("read");
        let (stop, stopped) = mpsc::channel();
        let (samples, received) = mpsc::sync_channel(8);
        let worker = thread::spawn(move || {
            Sampler::new("run".into(), Some(samples)).collect(
                &tracker,
                Some(&AtomicBool::new(true)),
                stopped,
                Monitor::default(),
                Instant::now(),
            )
        });
        let next = || match received.recv_timeout(Duration::from_secs(10)).unwrap() {
            Event::Progress(row) => row.0,
            _ => panic!("expected progress"),
        };
        let close = next();
        assert!(close.window_closed && !close.ended);
        stop.send(()).unwrap();
        let last = next();
        assert!(last.window_closed && last.ended);
        worker.join().unwrap();
    }

    #[test]
    fn large_startup_snapshot_and_144_sensors_have_one_header_and_one_row_per_tick() {
        use serde_json::{Value, json};

        let dir = TempDir::new("history-sensors");
        let log = std::path::PathBuf::from(dir.file("test.log"));
        let doc = json!({"test":"⚙\n\"".repeat(24000)});
        let mut header = Header::new("r", "test".into(), false, false, &Integrations::default());
        header.sources = vec!["ZenTimings", "LibreHardwareMonitor"];
        header.sensors = (0..144)
            .map(|i| Column {
                source: header.sources[usize::from(i >= 16)], id: format!("sensor/{i}"), label: "Memory".into(), unit: "°C"
            })
            .collect();
        header.startup_timings = Some(doc.clone());
        let mut out = Recording::create(&log, &header, Retention::Paired).unwrap();
        let mut sample = Sample::capture("r", 1, &tracker("read").snapshot().unwrap(), None);
        let mut frame: Frame =
            serde_json::from_value(json!({"values":vec![Some(40.5);144],"feeds":[[10,1000,990],[11,1001,null]]})).unwrap();
        out.write(&sample.row(&frame)).unwrap();
        sample.seq += 1;
        frame.values[1] = None;
        out.write(&sample.row(&frame)).unwrap();
        drop(out);
        let rows: Vec<Value> = BufReader::new(File::open(log.with_extension("live.jsonl")).unwrap())
            .lines()
            .map(|line| serde_json::from_str(&line.unwrap()).unwrap())
            .collect();
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0]["kind"], "header");
        assert_eq!(rows[0]["startup_timings"], doc);
        assert_eq!(rows[0]["sensors"][16]["source"], "LibreHardwareMonitor");
        assert_eq!(rows[1]["kind"], "sample");
        assert_eq!(rows[1]["values"].as_array().unwrap().len(), 144);
        assert_eq!(rows[2]["values"][1], Value::Null);
        assert_eq!(rows[2]["feeds"][1], json!([11, 1001, null]));
        assert!(serde_json::to_vec(&rows[1]).unwrap().len() < 1400);
        assert_eq!(latest(&log, "r").unwrap().seq, 2);
    }

    #[test]
    fn version_one_and_two_histories_recover_and_can_be_reused() {
        let dir = TempDir::new("history-v1");
        let log = std::path::PathBuf::from(dir.file("test.log"));
        let path = log.with_file_name(LATEST_FILE);
        let mut sample = serde_json::to_value(Sample::capture("old", 9, &tracker("read").snapshot().unwrap(), None)).unwrap();
        for key in ["window_closed", "kind", "feeds", "values"] {
            sample.as_object_mut().unwrap().remove(key);
        }
        for version in [1, 2] {
            let header = serde_json::json!({"format":"tmr.live","version":version,"run_id":"old","sample_period_ms":2000});
            std::fs::write(&path, format!("{header}\n{sample}\n")).unwrap();
            let old = latest(&log, "old").unwrap();
            assert_eq!(old.seq, 9);
            assert!(!old.window_closed);
            drop(
                Recording::create(&log, &Header::new("new", "test".into(), true, false, &Integrations::default()), Retention::Latest)
                    .unwrap(),
            );
            assert_eq!(read_header(&File::open(&path).unwrap()).unwrap().version, VERSION);
        }
    }

    #[test]
    fn concurrent_recorders_keep_both_runs_and_only_a_later_latest_run_reuses_the_slot() {
        let dir = TempDir::new("history-keep");
        let log = std::path::PathBuf::from(dir.file("first.log"));
        let second = log.with_file_name("second.log");
        let shared = log.with_file_name(LATEST_FILE);
        let snapshot = tracker("Read").snapshot().unwrap();
        let start = |base: &Path, id, keep| {
            let header = Header::new(id, base.file_stem().unwrap().to_str().unwrap().into(), false, false, &Integrations::default());
            let mut out = Recording::create(base, &header, keep).unwrap();
            out.write(&Sample::capture(id, 1, &snapshot, None).row(&Frame::default())).unwrap();
            out
        };
        let first = start(&log, "a", Retention::Latest);
        let second_writer = start(&second, "b", Retention::Latest);
        assert_eq!(read_recording(&shared, "a", true).unwrap().seq, 1);
        assert_eq!(read_recording(&second.with_extension("live.jsonl"), "b", true).unwrap().seq, 1);
        drop((first, second_writer));
        let before = std::fs::read(&shared).unwrap();
        drop(start(&log, "archived", Retention::Paired));
        assert_eq!(std::fs::read(&shared).unwrap(), before);
        drop(start(&log, "next", Retention::Latest));
        assert!(latest(&log, "a").is_none());
        for (path, id) in [(&log, "archived"), (&log, "next"), (&second, "b")] {
            assert_eq!(latest(path, id).unwrap().seq, 1);
        }
    }

    #[test]
    fn preserve_an_unrecognized_live_file_and_prefer_the_latest_matching_sample_across_copies() {
        let dir = TempDir::new("history-existing");
        let log = std::path::PathBuf::from(dir.file("test.log"));
        let slot = log.with_file_name(LATEST_FILE);
        let dated = log.with_extension("live.jsonl");
        let header = Header::new("run", "test".into(), true, false, &Integrations::default());
        let mut sample = Sample::capture("run", 1, &tracker("Read").snapshot().unwrap(), None);
        std::fs::write(&slot, "another application's data\n").unwrap();
        let mut out = Recording::create(&log, &header, Retention::Latest).unwrap();
        out.write(&sample.row(&Frame::default())).unwrap();
        drop(out);
        assert_eq!(std::fs::read_to_string(&slot).unwrap(), "another application's data\n");
        std::fs::copy(&dated, &slot).unwrap();
        sample.seq = 2;
        sample.ended = true;
        let mut out = Recording::create(&log, &header, Retention::Latest).unwrap();
        out.write(&sample.row(&Frame::default())).unwrap();
        drop(out);
        assert!(latest(&log, "run").unwrap().ended);
    }

    #[test]
    fn full_history_retains_the_first_sample_and_recovers_beyond_a_mebibyte() {
        let dir = TempDir::new("history-append");
        let log = std::path::PathBuf::from(dir.file("test.log"));
        let path = log.with_extension("live.jsonl");
        let header = Header::new("run", "test".into(), false, false, &Integrations::default());
        let mut out = Recording::create(&log, &header, Retention::Paired).unwrap();
        assert!(Recording::create(&log, &header, Retention::Paired).is_err());
        let mut sample = Sample::capture("run", 1, &tracker("read test").snapshot().unwrap(), None);
        for seq in 1..=5000 {
            sample.seq = seq;
            out.write(&sample.row(&Frame::default())).unwrap();
        }
        // A corrupt over-sized line, then an incomplete JSON object, including several recovery block boundaries.
        out.file.write_all(&vec![b'x'; MAX_RECORD + READ_BLOCK]).unwrap();
        out.file.write_all(b"\n{\"seq\":5001").unwrap();
        drop(out);
        assert!(path.metadata().unwrap().len() > 1024 * 1024);
        let mut lines = BufReader::new(File::open(&path).unwrap()).lines().map(Result::unwrap);
        let header: Header = serde_json::from_str(&lines.next().unwrap()).unwrap();
        assert_eq!((header.version, header.run_id.as_str()), (VERSION, "run"));
        assert_eq!(serde_json::from_str::<Sample>(&lines.next().unwrap()).unwrap().seq, 1);
        drop(lines);
        assert_eq!(latest(&log, "run").unwrap().seq, 5000);
        assert!(latest(&log, "other").is_none());
        let text = format!(
            "{}\n{}\n",
            r#"{"format":"tmr.live","version":9,"run_id":"run","sample_period_ms":2000}"#,
            serde_json::to_string(&sample).unwrap()
        );
        std::fs::write(&path, text).unwrap();
        assert!(latest(&log, "run").is_none());
    }

    #[test]
    fn recovery_ignores_wrong_runs_malformed_lines_and_an_unterminated_record() {
        let dir = TempDir::new("history-tail");
        let log = std::path::PathBuf::from(dir.file("test.log"));
        let [a, b] = ["live-a.jsonl", "live-b.jsonl"].map(|ext| log.with_extension(ext));
        let s = tracker("memory test").snapshot().unwrap();
        let line = |id, seq| serde_json::to_string(&Sample::capture(id, seq, &s, None)).unwrap();
        std::fs::write(&a, format!("{}\n{}\n", line("this", 88), line("other", 100))).unwrap();
        std::fs::write(&b, format!("{}\nbroken\n{}", line("this", 89), line("this", 90))).unwrap();
        let found = latest(&log, "this").unwrap();
        assert_eq!(found.seq, 89);
        assert!(found.summary().contains("Step 2/4 memory test"));
        assert!(latest(&log, "unknown").is_none());
    }

    #[test]
    fn recorded_suite_writes_matching_samples_and_off_creates_no_history() {
        crate::test_support::test_home();
        crate::logfile::create_dir().unwrap();
        let log = crate::logfile::path();
        let tracker = tracker("retention");
        assert!(
            Recorder::start(Record::Full, None, None, &tracker, None, Monitor::default(), (Instant::now(), |_: &str| {}))
                .unwrap()
                .is_none()
        );
        crate::logfile::open(&log).unwrap();
        let shared = log.with_file_name(LATEST_FILE);
        std::fs::write(&shared, "previous run").unwrap();
        assert!(
            Recorder::start(Record::Off, None, None, &tracker, None, Monitor::default(), (Instant::now(), |_: &str| {})).unwrap().is_none()
        );
        for record in [Record::Full, Record::Compact] {
            assert!(
                Recorder::start(record, Some(false), None, &tracker, None, Monitor::default(), (Instant::now(), |_: &str| {}))
                    .unwrap()
                    .is_none()
            );
        }
        assert!(!log.with_extension("live.jsonl").exists());
        assert_eq!(std::fs::read_to_string(&shared).unwrap(), "previous run");
        let history = Recorder::start(Record::Compact, None, None, &tracker, None, Monitor::default(), (Instant::now(), |_: &str| {}))
            .unwrap()
            .unwrap();
        let first = latest(&log, &crate::run_context::run_id()).unwrap();
        assert_eq!(first.seq, 1);
        assert!(!first.ended);
        assert_eq!(tracker.hardware_view().history, HistoryStatus::Writing);
        history.finish();
        crate::logfile::close();
        let id = crate::logfile::run_id_in(&log).unwrap().unwrap();
        let last = latest(&log, &id).unwrap();
        assert_eq!((last.name.as_str(), last.step), ("retention", Some(2)));
        assert!(last.ended);
    }

    #[test]
    fn strict_recording_rejects_a_startup_write_failure_without_replacing_the_paired_file() {
        crate::test_support::test_home();
        crate::logfile::create_dir().unwrap();
        let id = crate::run_context::run_id();
        let path = crate::home::logs().join(format!("{}.{id}.cli.live.jsonl", crate::run_context::run_file_stem()));
        std::fs::write(&path, b"another run").unwrap();
        let tracker = tracker("startup");
        let mut hardware = Monitor::default();
        hardware.settings.wait_for_feeds = true;
        hardware.settings.fail_on_timeout = true;
        let Err(error) =
            Recorder::start(Record::Off, Some(true), Some(Retention::Paired), &tracker, None, hardware, (Instant::now(), |_: &str| {}))
        else {
            panic!("a required recording started despite the collision");
        };
        assert!(error.contains(&path.display().to_string()), "{error}");
        assert_eq!(std::fs::read(path).unwrap(), b"another run");
        assert_eq!(tracker.hardware_view().history, HistoryStatus::Failed);
    }

    #[test]
    fn a_writable_destination_recovers_during_the_same_run_with_one_header_and_a_sequence_gap() {
        let dir = TempDir::new("writer-recovery");
        let log = PathBuf::from(dir.file("test.log"));
        let path = log.with_extension("live.jsonl");
        std::fs::write(&path, b"reserved").unwrap();
        let p = tracker("read");
        let stream = Stream::new(log, Retention::Paired, Header::new("r", "test".into(), false, false, &Integrations::default()), vec![]);
        let (send, events) = mpsc::sync_channel(0);
        let ready = Arc::new(Startup::default());
        let (shared, tracker) = (Arc::clone(&ready), Arc::clone(&p));
        let writer = thread::spawn(move || stream.run(&tracker, events, shared, false, &AtomicBool::new(false)));
        let push = |seq, name, ended| {
            let mut sample = Sample::capture("r", seq, &p.snapshot().unwrap(), None);
            sample.name = name;
            sample.ended = ended;
            send.send(Event::Progress(Box::new((sample, Frame::default())))).unwrap();
        };
        let status = |expected| {
            let deadline = Instant::now() + Duration::from_secs(5);
            while p.hardware_view().history != expected {
                assert!(Instant::now() < deadline, "never reached {expected:?}");
                thread::sleep(Duration::from_millis(2));
            }
        };
        push(1, "start".into(), false);
        ready.wait(&p, &path, Duration::from_secs(5), false, &AtomicBool::new(false), None).unwrap();
        status(HistoryStatus::Failed);
        assert_eq!(std::fs::read(&path).unwrap(), b"reserved");
        std::fs::remove_file(&path).unwrap();
        push(2, "running".into(), false);
        status(HistoryStatus::Writing);
        push(3, "X".repeat(MAX_RECORD), false);
        status(HistoryStatus::Failed);
        push(4, "X".repeat(MAX_RECORD), false);
        push(5, "recovered".into(), false);
        status(HistoryStatus::Writing);
        push(6, "done".into(), true);
        writer.join().unwrap();
        status(HistoryStatus::Finished);
        let rows: Vec<serde_json::Value> =
            std::fs::read_to_string(path).unwrap().lines().map(|s| serde_json::from_str(s).unwrap()).collect();
        assert_eq!(rows[0]["kind"], "header");
        assert_eq!(rows.iter().skip(1).map(|s| s["seq"].as_u64().unwrap()).collect::<Vec<_>>(), [2, 5, 6]);
        assert_eq!(rows[3]["ended"], true);
    }

    #[test]
    fn an_older_recorder_recovers_into_its_paired_file_if_another_run_took_the_latest_slot() {
        let dir = TempDir::new("writer-overlap");
        let old = PathBuf::from(dir.file("older.log"));
        let new = PathBuf::from(dir.file("newer.log"));
        let latest = old.with_file_name(LATEST_FILE);
        let paired = old.with_extension("live.jsonl");
        std::fs::write(&latest, b"reserved latest").unwrap();
        std::fs::write(&paired, b"reserved paired").unwrap();
        let p = tracker("older");
        let header = Header::new("older", "older".into(), false, false, &Integrations::default());
        let stream = Stream::new(old, Retention::Latest, header, vec![]);
        let (send, events) = mpsc::sync_channel(0);
        let ready = Arc::new(Startup::default());
        let (shared, tracker) = (Arc::clone(&ready), Arc::clone(&p));
        let writer = thread::spawn(move || stream.run(&tracker, events, shared, false, &AtomicBool::new(false)));
        let sample = |seq, ended| {
            let mut s = Sample::capture("older", seq, &p.snapshot().unwrap(), None);
            s.ended = ended;
            Event::Progress(Box::new((s, Frame::default())))
        };
        send.send(sample(1, false)).unwrap();
        ready.wait(&p, &latest, Duration::from_secs(5), false, &AtomicBool::new(false), None).unwrap();
        assert_eq!(p.hardware_view().history, HistoryStatus::Failed);
        std::fs::remove_file(&latest).unwrap();
        let header = Header::new("newer", "newer".into(), false, false, &Integrations::default());
        drop(Recording::create(&new, &header, Retention::Latest).unwrap());
        std::fs::remove_file(&paired).unwrap();
        send.send(sample(2, true)).unwrap();
        writer.join().unwrap();
        assert_eq!(read_header(&File::open(latest).unwrap()).unwrap().run_id, "newer");
        assert_eq!(read_header(&File::open(paired).unwrap()).unwrap().run_id, "older");
    }

    #[test]
    fn detail_lost_during_a_recording_outage_counts_setup_and_suite_failures_separately() {
        let dir = TempDir::new("writer-dropped");
        let log = PathBuf::from(dir.file("r.log"));
        let header = Header::new("r", "r".into(), false, false, &Integrations::default());
        let tracker = ProgressTracker::new();
        let (send, events) = mpsc::sync_channel(600);
        let early = tracker.timeline.connect(Some(send.clone()));
        let stream = Stream::new(log.clone(), Retention::Paired, header, early);
        for _ in 0..258 {
            tracker.timeline.whea(true, None);
        }
        tracker.begin_suite(Instant::now(), Some(1), None, 1, false, Arc::from([]));
        for _ in 0..3 {
            tracker.timeline.whea(true, None);
        }
        let mut sample = Sample::capture("r", 1, &tracker.snapshot().unwrap(), None);
        sample.ended = true;
        send.send(Event::Progress(Box::new((sample, Frame::default())))).unwrap();
        stream.run(&tracker, events, Arc::new(Startup::default()), false, &AtomicBool::new(false));
        let file = std::fs::read_to_string(log.with_extension("live.jsonl")).unwrap();
        let sums: Vec<_> = file
            .lines()
            .map(|s| serde_json::from_str::<serde_json::Value>(s).unwrap())
            .filter(|row| row["kind"] == "failed_check_summary")
            .collect();
        assert_eq!(sums.len(), 2);
        assert!(sums.iter().any(|row| row["first_run_ms"].is_null() && row["count"] == 258 && row["dropped_detail"] == 2));
        assert!(sums.iter().any(|row| row["first_run_ms"].is_number() && row["count"] == 3 && row["dropped_detail"] == 3));
    }

    #[test]
    fn a_partial_write_is_removed_before_retrying_on_the_owned_file_handle() {
        let dir = TempDir::new("writer-partial");
        let log = PathBuf::from(dir.file("test.log"));
        let header = Header::new("r", "test".into(), false, false, &Integrations::default());
        let mut out = Recording::create(&log, &header, Retention::Paired).unwrap();
        out.file.write_all(b"partial JSON left by an interrupted write_all").unwrap();
        out.partial = true;
        out.write(&serde_json::json!({"seq":2})).unwrap();
        drop(out);
        let text = std::fs::read_to_string(log.with_extension("live.jsonl")).unwrap();
        let rows: Vec<serde_json::Value> = text.lines().map(|s| serde_json::from_str(s).unwrap()).collect();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[1]["seq"], 2);
    }

    #[test]
    fn explicitly_enabled_history_only_creates_one_file_without_a_log_or_results() {
        crate::test_support::test_home();
        let tracker = tracker("read test");
        assert!(
            Recorder::start(Record::Off, None, None, &tracker, None, Monitor::default(), (Instant::now(), |_: &str| {})).unwrap().is_none()
        );
        let args = crate::params::parse_and_validate_args(&["record=off".into(), "live=ON".into()]).unwrap();
        assert!(crate::params::parse_and_validate_args(&["live=typo".into()]).is_err());
        assert!(crate::params::parse_and_validate_args(&["live-keep=Paired".into()]).is_ok());
        assert!(crate::params::parse_and_validate_args(&["live-keep=typo".into()]).is_err());
        Recorder::start(
            Record::Off,
            Some(crate::params::get_bool(&args, "live", false)),
            None,
            &tracker,
            None,
            Monitor::default(),
            (Instant::now(), |_: &str| {}),
        )
        .unwrap()
        .unwrap()
        .finish();
        let mut files: Vec<_> = std::fs::read_dir(crate::home::logs()).unwrap().map(|e| e.unwrap().path()).collect();
        files.sort();
        assert_eq!(files.len(), 1);
        let id = crate::run_context::run_id();
        let base = crate::home::logs().join(format!("{}.{id}.cli.log", crate::run_context::run_file_stem()));
        assert_eq!(files, [base.with_file_name(LATEST_FILE)]);
        assert!(latest(&base, &id).unwrap().ended);
        assert!(!crate::logfile::path().exists());
        assert!(!crate::home::results().join(format!("{}.json", crate::run_context::run_file_stem())).exists());
    }

    #[test]
    fn standalone_calibrations_keep_the_stability_recording_and_use_their_own_id_and_phases() {
        crate::test_support::test_home();
        let settings = crate::settings_file::path(&crate::home::window_settings_name());
        std::fs::create_dir_all(settings.parent().unwrap()).unwrap();
        std::fs::write(settings, r#"{"integrations":{"auto_detect":false}}"#).unwrap();
        crate::logfile::create_dir().unwrap();
        let stability = crate::home::logs().join(LATEST_FILE);
        std::fs::write(&stability, "the stability run").unwrap();
        let latest_path = crate::home::logs().join(LATEST_CALIBRATION);
        let capture = |command: &str, options: &[&str], gui: bool| {
            crate::run_context::reset_run_stamp();
            let progress = Arc::new(ProgressTracker::new());
            let args: Vec<_> = ["tmr", command].into_iter().chain(options.iter().copied()).map(str::to_owned).collect();
            static CLOSED: AtomicBool = AtomicBool::new(false);
            let closed = gui.then_some(&CLOSED);
            let recorder = Recorder::calibration(&args, command, &progress, closed, |_| {}).unwrap();
            if let Some(recorder) = recorder {
                if command == "--calibrate-all" {
                    progress.start_test(2, "Seal calibration", Instant::now(), None, false);
                }
                recorder.finish();
            }
            crate::run_context::run_id()
        };
        let first_id = capture("--calibrate-all", &[], true);
        let rows = |path: &Path| -> Vec<serde_json::Value> {
            std::fs::read_to_string(path).unwrap().lines().map(|line| serde_json::from_str(line).unwrap()).collect()
        };
        let first = rows(&latest_path);
        assert_eq!(first[0]["calibration"], "all");
        assert_eq!(first[0]["run_stem"], crate::logfile::calibration_path().file_stem().unwrap().to_str().unwrap());
        assert_eq!(first[0]["source"], "gui");
        assert_eq!(first[0]["sensors"], serde_json::json!([]));
        assert_eq!(first[1]["name"], "Cache calibration");
        assert_eq!(first[1]["run_ms"], 0);
        assert_eq!(first[1]["step_ms"], 0);
        assert!(first.len() >= 2 && first.iter().all(|r| r["run_id"] == first_id));
        let last = first.last().unwrap();
        assert_eq!(last["name"], "Seal calibration");
        assert_eq!(last["step"], 2);
        assert_eq!(last["steps_per_cycle"], 2);
        assert_eq!(last["ended"], true);
        assert!(latest(&crate::logfile::calibration_path(), &first_id).unwrap().ended);
        let shared = open_inactive(&latest_path).unwrap();
        assert!(standalone_gui_name(&shared).is_none());
        // Another process still has the calibration slot open. Its fallback belongs to this calibration only.
        let second_id = capture("--calibrate-curve", &[], false);
        assert_ne!(first_id, second_id);
        let second = rows(&crate::logfile::calibration_path().with_extension("live.jsonl"));
        assert_eq!(second[0]["calibration"], "curve");
        assert_eq!(second[0]["source"], "cli");
        assert_eq!(second.last().unwrap()["name"], "Curve calibration");
        drop(shared);
        let paired_id = capture("--calibrate-cache", &["live-keep=paired"], false);
        let paired = rows(&crate::logfile::calibration_path().with_extension("live.jsonl"));
        assert_eq!(paired[0]["run_id"], paired_id);
        assert_eq!(paired.last().unwrap()["name"], "Cache calibration");
        capture("--calibrate-seal", &["live=off"], false);
        assert!(!crate::logfile::calibration_path().with_extension("live.jsonl").exists());
        capture("--calibrate-seal", &["record=off"], false);
        assert_eq!(rows(&latest_path), first);
        let live_only_id = capture("--calibrate-seal", &["record=off", "live=on"], true);
        let live_only = rows(&latest_path);
        assert_eq!(live_only[0]["run_id"], live_only_id);
        assert_eq!(live_only[0]["history_only"], true);
        assert_eq!(live_only.last().unwrap()["name"], "Seal calibration");
        assert!(!crate::logfile::calibration_path().exists());
        assert_eq!(std::fs::read_to_string(stability).unwrap(), "the stability run");
    }
}
