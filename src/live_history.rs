//! Append-only flight recording. The writer owns the file. Neither the ticker nor a test worker waits on it.
use std::collections::BTreeMap;
use std::fs::{File, OpenOptions};
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use windows::Win32::Storage::FileSystem::{FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ};

use crate::progress::{ProgressSnapshot, ProgressTracker};

const PERIOD: Duration = Duration::from_secs(2);
const FORMAT: &str = "tmr.live";
const VERSION: u32 = 2;
const READ_BLOCK: usize = 8192;
// A malformed or interrupted line must never make the recovery window allocate the size of the recording.
const MAX_RECORD: usize = 64 * 1024;

pub const LATEST_FILE: &str = "Live.jsonl";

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
    let saved = crate::home::existing_window_settings();
    let enabled = saved.as_ref().and_then(|v| v.get("live_history")?.as_bool()).unwrap_or(true);
    let keep = saved.as_ref().and_then(|v| Retention::parse(v.get("live_keep")?.as_str()?)).unwrap_or_default();
    (enabled, keep)
}

#[derive(Serialize, Deserialize)]
struct Header {
    format: String,
    version: u32,
    run_id: String,
    sample_period_ms: u64,
    #[serde(default)]
    run_stem: String,
    #[serde(default)]
    source: String,
    #[serde(default)]
    history_only: bool,
    #[serde(skip_deserializing)]
    fields: serde_json::Value,
    #[serde(default, skip_deserializing)]
    records: serde_json::Value,
    // Acquisition starts independently after the recorder. The writer introduces sensors as they are discovered.
    #[serde(default)]
    sensors: Vec<serde_json::Value>,
}

impl Header {
    fn new(id: &str, stem: String, gui: bool, history_only: bool) -> Self {
        Self {
            format: FORMAT.into(),
            version: VERSION,
            run_id: id.into(),
            sample_period_ms: PERIOD.as_millis() as u64,
            run_stem: stem,
            source: if gui { "gui" } else { "cli" }.into(),
            history_only,
            sensors: Vec::new(),
            fields: serde_json::json!({
                "run_id":"identifier","seq":"sample number","ended":"boolean","window_closed":"boolean","at_unix_ms":"Unix ms UTC","run_ms":"ms",
                "cycle":"cycle number","cycle_limit":"cycles","step":"step number","steps_per_cycle":"steps","name":"test name",
                "step_ms":"ms","stage":"stage name","bytes":"bytes","recent_bytes_per_sec":"bytes/s",
                "test_errors":"count","seal_errors":"count","whea_errors":"count","whea_corrected":"count",
                "resources":{"at_unix_ms":"Unix ms UTC","cpu_percent":"%","available_bytes":"bytes","total_bytes":"bytes"}
            }),
            records: serde_json::json!({
                "startup_timings":{"source":"ZenTimings","part":"one-based part","parts":"total parts",
                    "json":"concatenate in part order and parse the original snapshot JSON"},
                "sensor_definition": {"source":"provider","id":"provider sensor ID","label":"display name","unit":"°C or V"},
                "sensor_poll": {"source":"provider","seq":"observation number within source","at_unix_ms":"Unix ms UTC observed",
                    "run_ms":"ms from suite start","cycle":"cycle number","step":"step number (0 for seal stage)","name":"step name",
                    "sampled_at_unix_ms":"Unix ms UTC from provider, null when unknown","available":"boolean",
                    "part":"one-based part","parts":"parts in observation","readings":"[sensor ID, value in its defined unit]; absent IDs have no reading"},
                "failed_check":{"class":"test, seal, whea_corrected or whea_uncorrected","run_ms":"ms from suite start, null during setup",
                    "at_unix_ms":"Unix ms UTC observed","event_at_unix_ms":"Windows event Unix ms UTC when available","thread":"worker index or null",
                    "cycle":"cycle number","step":"step number (0 for seal stage)","name":"step name"},
                "lost_polls":"count of complete sensor observations dropped by the bounded queue",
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

impl Sample {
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
            step_ms: test.map(|t| t.elapsed.as_millis() as u64),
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
    line: Vec<u8>,
}

impl Recording {
    fn create(log: &Path, header: &Header, keep: Retention) -> io::Result<Self> {
        let paired =
            || OpenOptions::new().write(true).create_new(true).share_mode(FILE_SHARE_READ.0).open(log.with_extension("live.jsonl"));
        let file = match keep {
            Retention::Latest => Self::reuse(&log.with_file_name(LATEST_FILE)).or_else(|e| {
                log::warn!("Could not reuse Live.jsonl ({e}). Trying {}", log.with_extension("live.jsonl").display());
                paired()
            })?,
            Retention::Paired => paired()?,
        };
        let mut out = Self { file, line: Vec::with_capacity(1024) };
        out.write(header)?;
        Ok(out)
    }

    fn reuse(path: &Path) -> io::Result<File> {
        let mut file = crate::atomic_file::open_live_file(path)?;
        if file.metadata()?.len() > 0 {
            if read_header(&file).is_none() {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "unrecognized live history header"));
            }
            file.rewind()?;
            file.set_len(0)?;
        }
        Ok(file)
    }

    fn write(&mut self, record: &impl Serialize) -> io::Result<()> {
        self.line.clear();
        serde_json::to_writer(&mut self.line, record)?;
        self.line.push(b'\n');
        if self.line.len() > MAX_RECORD {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "live record exceeds its size bound"));
        }
        self.file.write_all(&self.line)
    }
}

pub(crate) struct Recorder {
    stop: mpsc::Sender<()>,
    writer: thread::JoinHandle<()>,
}

pub(crate) enum Event {
    Progress(Box<Sample>),
    Sensors(Arc<crate::hardware::Poll>),
    Failure(crate::timeline::Failure),
    TimingsReady,
    SamplerStopped,
}

// The timeline keeps a sender for the life of the tracker. Wake the writer even if the sampler unwinds or its owner disappears.
struct SamplerExit(mpsc::SyncSender<Event>);

impl Drop for SamplerExit {
    fn drop(&mut self) {
        let _ = self.0.send(Event::SamplerStopped);
    }
}

#[derive(Serialize)]
struct Detail<'a, T> {
    run_id: &'a str,
    kind: &'static str,
    #[serde(flatten)]
    body: T,
}

type Catalog = BTreeMap<(&'static str, String), (String, &'static str)>;

impl Recording {
    fn detail(&mut self, run_id: &str, kind: &'static str, body: impl Serialize) -> io::Result<()> {
        self.write(&Detail { run_id, kind, body })
    }

    fn timings(&mut self, run: &str, doc: &serde_json::Value) -> io::Result<()> {
        let serialized = serde_json::to_string(doc)?;
        let mut rest = serialized.as_str();
        let mut chunks = Vec::new();
        // Even six-byte JSON escapes leave space for the envelope. Keep valid UTF-8 on each line.
        while !rest.is_empty() {
            let (chunk, tail) = rest.split_at(rest.floor_char_boundary(rest.len().min(8192)));
            chunks.push(chunk);
            rest = tail;
        }
        for (i, text) in chunks.iter().enumerate() {
            self.detail(run, "startup_timings", serde_json::json!({"source":"ZenTimings","part":i+1,"parts":chunks.len(),"json":text}))?;
        }
        Ok(())
    }

    fn poll(&mut self, run: &str, poll: &crate::hardware::Poll, catalog: &mut Catalog) -> io::Result<()> {
        use serde_json::json;
        for r in &poll.readings {
            let key = (poll.source, r.id.clone());
            if catalog.get(&key).is_none_or(|(label, unit)| *label != r.label || *unit != r.unit) {
                self.detail(run, "sensor_definition", json!({"source":poll.source,"id":r.id,"label":r.label,"unit":r.unit}))?;
                catalog.insert(key, (r.label.clone(), r.unit));
            }
        }
        const CHUNK: usize = 64;
        let parts = poll.readings.len().div_ceil(CHUNK).max(1);
        for part in 0..parts {
            let values: Vec<_> = poll.readings.iter().skip(part * CHUNK).take(CHUNK).map(|r| (&r.id, r.value)).collect();
            self.detail(run, "sensor_poll", json!({"source":poll.source,"seq":poll.seq,"at_unix_ms":poll.time.at_unix_ms,
                "run_ms":poll.time.run_ms,"cycle":poll.place.cycle,"step":poll.place.step,"name":poll.place.name,
                "sampled_at_unix_ms":poll.sampled_at_unix_ms,"available":!poll.readings.is_empty(),"part":part+1,"parts":parts,"readings":values}))?;
        }
        Ok(())
    }
}

/// Ordinary samples never wait for disk. A full queue leaves a gap in `seq`. The final sample may wait while the writer drains the queue.
fn collect(
    id: &str, progress: &ProgressTracker, closed: Option<&AtomicBool>, stopped: mpsc::Receiver<()>, samples: mpsc::SyncSender<Event>,
) {
    let system = crate::system_load::SystemMonitor::subscribe();
    let mut seq = 0;
    let mut stopping = false;
    let mut reported_close = false;
    loop {
        let next = Instant::now() + PERIOD;
        if let Some(snapshot) = progress.snapshot() {
            seq += 1;
            let mut sample = Sample::capture(id, seq, &snapshot, system.latest());
            sample.window_closed = closed.is_some_and(|flag| flag.load(Ordering::Relaxed));
            sample.ended = stopping;
            if stopping {
                let _ = samples.send(Event::Progress(Box::new(sample)));
                return;
            }
            if sample.window_closed && !reported_close {
                reported_close = true;
                if samples.send(Event::Progress(Box::new(sample))).is_err() {
                    return;
                }
            } else if matches!(samples.try_send(Event::Progress(Box::new(sample))), Err(mpsc::TrySendError::Disconnected(_))) {
                return;
            }
        }
        if stopping {
            return;
        }
        stopping = match stopped.recv_timeout(next.saturating_duration_since(Instant::now())) {
            Ok(()) => true,
            Err(mpsc::RecvTimeoutError::Timeout) => false,
            Err(mpsc::RecvTimeoutError::Disconnected) => return,
        };
    }
}

impl Recorder {
    pub(crate) fn start(
        record: crate::results::Record, enabled: Option<bool>, keep: Option<Retention>, progress: &Arc<ProgressTracker>,
        window_closed: Option<&'static AtomicBool>,
    ) -> Option<Self> {
        let standalone = record == crate::results::Record::Off;
        if (standalone && enabled != Some(true)) || (!standalone && !crate::logfile::is_open()) || enabled == Some(false) {
            return None;
        }
        let (saved_on, saved_keep) = saved_preferences();
        if !enabled.unwrap_or(saved_on) {
            return None;
        }
        let keep = keep.unwrap_or(saved_keep);
        let progress = Arc::clone(progress);
        let id = crate::run_context::run_id();
        let header = Header::new(&id, crate::run_context::run_file_stem(), window_closed.is_some(), standalone);
        let log = if standalone {
            crate::home::logs().join(format!("{}.{id}.{}.log", header.run_stem, header.source))
        } else {
            crate::logfile::path()
        };
        let (stop, stopped) = mpsc::channel();
        let (samples, received) = mpsc::sync_channel(256);
        let early = progress.timeline.connect(Some(samples.clone()));
        let timeline = Arc::clone(&progress.timeline);
        let document = Arc::clone(&progress.hardware.lock().unwrap_or_else(std::sync::PoisonError::into_inner).document);
        let write = move || -> io::Result<()> {
            if standalone {
                crate::logfile::create_dir()?;
            }
            let mut recording = Recording::create(&log, &header, keep)?;
            for failure in early {
                recording.detail(&id, "failed_check", failure)?;
            }
            thread::scope(|scope| -> io::Result<()> {
                let sampler_id = id.clone();
                thread::Builder::new().name("tmr-history-sampler".into()).spawn_scoped(scope, move || {
                    let _exit = SamplerExit(samples.clone());
                    collect(&sampler_id, &progress, window_closed, stopped, samples);
                })?;
                let mut catalog = Catalog::new();
                let mut synced_close = false;
                let mut saved_timings = false;
                for event in received {
                    if !saved_timings && let Some(doc) = document.get() {
                        recording.timings(&id, doc)?;
                        saved_timings = true;
                    }
                    match event {
                        Event::Progress(sample) => {
                            if sample.ended {
                                let lost = timeline.dropped_polls.load(Ordering::Relaxed);
                                if lost > 0 {
                                    recording.detail(&id, "lost_polls", serde_json::json!({"count":lost}))?;
                                }
                                for summary in timeline.summaries() {
                                    recording.detail(&id, "failed_check_summary", summary)?;
                                }
                            }
                            recording.write(&sample)?;
                            if sample.ended || (sample.window_closed && !synced_close) {
                                recording.file.sync_all()?;
                                synced_close = true;
                            }
                        }
                        Event::Sensors(poll) => recording.poll(&id, &poll, &mut catalog)?,
                        Event::Failure(mark) => recording.detail(&id, "failed_check", mark)?,
                        Event::TimingsReady => {}
                        Event::SamplerStopped => break,
                    }
                }
                Ok(())
            })
        };
        match thread::Builder::new().name("tmr-live-history".into()).spawn(move || {
            if let Err(e) = write() {
                log::warn!("Live history stopped: {e}");
            }
        }) {
            Ok(writer) => Some(Self { stop, writer }),
            Err(e) => {
                log::warn!("Could not start live history: {e}");
                None
            }
        }
    }

    pub(crate) fn finish(self) {
        let _ = self.stop.send(());
        if self.writer.join().is_err() {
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
    BufReader::new(file.take(MAX_RECORD as u64)).read_until(b'\n', &mut bytes).ok()?;
    let header: Header = serde_json::from_slice(&bytes).ok()?;
    (bytes.ends_with(b"\n") && header.format == FORMAT && matches!(header.version, 1 | VERSION)).then_some(header)
}

/// The fixed file's equivalent dated name lets the window order a history-only GUI run among its other runs.
pub fn standalone_gui_name(file: &File) -> Option<String> {
    let header = read_header(file)?;
    (header.history_only && header.source == "gui").then(|| format!("{}.{}.gui.live.jsonl", header.run_stem, header.run_id))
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
    [
        (log.with_extension("live.jsonl"), true),
        (log.with_file_name(LATEST_FILE), true),
        (log.with_extension("live-a.jsonl"), false),
        (log.with_extension("live-b.jsonl"), false),
    ]
    .into_iter()
    .filter_map(|(path, header)| read_recording(&path, id, header))
    .max_by_key(|s| (s.seq, s.ended))
}

#[cfg(test)]
mod tests {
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
        let worker = thread::spawn(move || collect("run", &tracker, None, stopped, samples));
        let deadline = Instant::now() + Duration::from_secs(10);
        while let Err(mpsc::TrySendError::Full(())) = stop.try_send(()) {
            assert!(Instant::now() < deadline, "sampling blocked on the writer");
            thread::sleep(Duration::from_millis(1));
        }
        let Event::Progress(last) = received.recv_timeout(Duration::from_secs(10)).unwrap() else { panic!("expected progress") };
        assert!(last.ended && last.seq >= 2);
        worker.join().unwrap();
    }

    #[test]
    fn header_describes_each_sample_field_and_resource_unit() {
        use std::collections::BTreeSet;
        let header = Header::new("run", "test".into(), false, false);
        let load = crate::system_load::SystemLoad { cpu_percent: Some(20), memory: Some((123, 456)) };
        let sample = Sample::capture("run", 1, &tracker("Read").snapshot().unwrap(), Some((42, load)));
        let sample = serde_json::to_value(sample).unwrap();
        let keys = |v: &serde_json::Value| v.as_object().unwrap().keys().cloned().collect::<BTreeSet<_>>();
        assert_eq!(keys(&header.fields), keys(&sample));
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
        let worker = thread::spawn(move || collect("run", &tracker, Some(&AtomicBool::new(true)), stopped, samples));
        let next = || match received.recv_timeout(Duration::from_secs(10)).unwrap() {
            Event::Progress(s) => s,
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
    fn large_startup_documents_and_sensor_polls_stay_in_bounded_lines_with_definitions_first() {
        use serde_json::{Value, json};

        use crate::hardware::{Poll, Reading};
        use crate::timeline::{Place, Stamp};
        let dir = TempDir::new("history-sensors");
        let log = std::path::PathBuf::from(dir.file("test.log"));
        let mut out = Recording::create(&log, &Header::new("r", "test".into(), false, false), Retention::Paired).unwrap();
        let doc = json!({"test":"⚙\n\"".repeat(24000)});
        out.timings("r", &doc).unwrap();
        let poll = Poll {
            source: "test",
            seq: 3,
            time: Stamp { run_ms: Some(10), at_unix_ms: 20 },
            place: Place::default(),
            sampled_at_unix_ms: None,
            readings: (0..130).map(|i| Reading { id: i.to_string(), label: "Memory".into(), unit: "°C", value: 40.5 }).collect(),
        };
        let mut catalog = Catalog::new();
        out.poll("r", &poll, &mut catalog).unwrap();
        out.poll("r", &Poll { seq: 4, readings: vec![], ..poll }, &mut catalog).unwrap();
        drop(out);
        let mut joined = String::new();
        let mut definitions = 0;
        let mut counts = Vec::new();
        for line in BufReader::new(File::open(log.with_extension("live.jsonl")).unwrap()).lines().skip(1) {
            let line = line.unwrap();
            assert!(line.len() < MAX_RECORD);
            let row: Value = serde_json::from_str(&line).unwrap();
            assert_eq!(row["run_id"], "r");
            match row["kind"].as_str().unwrap() {
                "startup_timings" => joined.push_str(row["json"].as_str().unwrap()),
                "sensor_definition" => {
                    assert!(counts.is_empty());
                    definitions += 1;
                }
                "sensor_poll" => {
                    assert_eq!(definitions, 130);
                    counts.push(row["readings"].as_array().unwrap().len());
                    assert_eq!(row["available"], row["seq"] == 3);
                }
                other => panic!("{other}"),
            }
        }
        assert_eq!(serde_json::from_str::<Value>(&joined).unwrap(), doc);
        assert_eq!(counts, [64, 64, 2, 0]);
    }

    #[test]
    fn version_one_histories_recover_and_can_be_reused() {
        let dir = TempDir::new("history-v1");
        let log = std::path::PathBuf::from(dir.file("test.log"));
        let path = log.with_file_name(LATEST_FILE);
        let mut sample = serde_json::to_value(Sample::capture("old", 9, &tracker("read").snapshot().unwrap(), None)).unwrap();
        sample.as_object_mut().unwrap().remove("window_closed");
        std::fs::write(&path, format!("{}\n{sample}\n", r#"{"format":"tmr.live","version":1,"run_id":"old","sample_period_ms":2000}"#))
            .unwrap();
        let old = latest(&log, "old").unwrap();
        assert_eq!(old.seq, 9);
        assert!(!old.window_closed);
        drop(Recording::create(&log, &Header::new("new", "test".into(), true, false), Retention::Latest).unwrap());
        assert_eq!(read_header(&File::open(path).unwrap()).unwrap().version, 2);
    }

    #[test]
    fn concurrent_recorders_keep_both_runs_and_only_a_later_latest_run_reuses_the_slot() {
        let dir = TempDir::new("history-keep");
        let log = std::path::PathBuf::from(dir.file("first.log"));
        let second = log.with_file_name("second.log");
        let shared = log.with_file_name(LATEST_FILE);
        let snapshot = tracker("Read").snapshot().unwrap();
        let start = |base: &Path, id, keep| {
            let header = Header::new(id, base.file_stem().unwrap().to_str().unwrap().into(), false, false);
            let mut out = Recording::create(base, &header, keep).unwrap();
            out.write(&Sample::capture(id, 1, &snapshot, None)).unwrap();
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
        let header = Header::new("run", "test".into(), true, false);
        let mut sample = Sample::capture("run", 1, &tracker("Read").snapshot().unwrap(), None);
        std::fs::write(&slot, "another application's data\n").unwrap();
        let mut out = Recording::create(&log, &header, Retention::Latest).unwrap();
        out.write(&sample).unwrap();
        drop(out);
        assert_eq!(std::fs::read_to_string(&slot).unwrap(), "another application's data\n");
        std::fs::copy(&dated, &slot).unwrap();
        sample.seq = 2;
        sample.ended = true;
        let mut out = Recording::create(&log, &header, Retention::Latest).unwrap();
        out.write(&sample).unwrap();
        drop(out);
        assert!(latest(&log, "run").unwrap().ended);
    }

    #[test]
    fn full_history_retains_the_first_sample_and_recovers_beyond_a_mebibyte() {
        let dir = TempDir::new("history-append");
        let log = std::path::PathBuf::from(dir.file("test.log"));
        let path = log.with_extension("live.jsonl");
        let header = Header::new("run", "test".into(), false, false);
        let mut out = Recording::create(&log, &header, Retention::Paired).unwrap();
        assert!(Recording::create(&log, &header, Retention::Paired).is_err());
        let mut sample = Sample::capture("run", 1, &tracker("read test").snapshot().unwrap(), None);
        for seq in 1..=5000 {
            sample.seq = seq;
            out.write(&sample).unwrap();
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
        assert!(Recorder::start(Record::Full, None, None, &tracker, None).is_none());
        crate::logfile::open(&log).unwrap();
        let shared = log.with_file_name(LATEST_FILE);
        std::fs::write(&shared, "previous run").unwrap();
        assert!(Recorder::start(Record::Off, None, None, &tracker, None).is_none());
        for record in [Record::Full, Record::Compact] {
            assert!(Recorder::start(record, Some(false), None, &tracker, None).is_none());
        }
        assert!(!log.with_extension("live.jsonl").exists());
        assert_eq!(std::fs::read_to_string(&shared).unwrap(), "previous run");
        let history = Recorder::start(Record::Compact, None, None, &tracker, None).unwrap();
        history.finish();
        crate::logfile::close();
        let id = crate::logfile::run_id_in(&log).unwrap().unwrap();
        let last = latest(&log, &id).unwrap();
        assert_eq!((last.name.as_str(), last.step), ("retention", Some(2)));
        assert!(last.ended);
    }

    #[test]
    fn explicitly_enabled_history_only_creates_one_file_without_a_log_or_results() {
        crate::test_support::test_home();
        let tracker = tracker("read test");
        assert!(Recorder::start(Record::Off, None, None, &tracker, None).is_none());
        let args = crate::params::parse_and_validate_args(&["record=off".into(), "live=ON".into()]).unwrap();
        assert!(crate::params::parse_and_validate_args(&["live=typo".into()]).is_err());
        assert!(crate::params::parse_and_validate_args(&["live-keep=Paired".into()]).is_ok());
        assert!(crate::params::parse_and_validate_args(&["live-keep=typo".into()]).is_err());
        Recorder::start(Record::Off, Some(crate::params::get_bool(&args, "live", false)), None, &tracker, None).unwrap().finish();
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
}
