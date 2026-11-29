//! Append-only flight recording. The writer owns the file. Neither the ticker nor a test worker waits on it.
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
const VERSION: u32 = 1;
const READ_BLOCK: usize = 8192;
// A malformed or interrupted line must never make the recovery window allocate the size of the recording.
const MAX_RECORD: usize = 64 * 1024;

pub fn saved_enabled() -> bool {
    crate::home::existing_window_settings().and_then(|v| v.get("live_history")?.as_bool()).unwrap_or(true)
}

#[derive(Serialize, Deserialize)]
struct Header {
    format: String,
    version: u32,
    run_id: String,
    sample_period_ms: u64,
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

/// Always create a fresh file, including when two runs ask for the same name. Each write hands a complete line to Windows.
struct Recording {
    file: File,
    line: Vec<u8>,
}

impl Recording {
    fn create(log: &Path, id: &str) -> io::Result<Self> {
        let file = OpenOptions::new().write(true).create_new(true).share_mode(FILE_SHARE_READ.0).open(log.with_extension("live.jsonl"))?;
        let mut out = Self { file, line: Vec::with_capacity(1024) };
        out.write(&Header { format: FORMAT.into(), version: VERSION, run_id: id.into(), sample_period_ms: PERIOD.as_millis() as u64 })?;
        Ok(out)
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

/// Ordinary samples never wait for disk. A full queue leaves a gap in `seq`. The final sample may wait while the writer drains the queue.
fn collect(
    id: &str, progress: &ProgressTracker, closed: Option<&AtomicBool>, stopped: mpsc::Receiver<()>, samples: mpsc::SyncSender<Sample>,
) {
    let system = crate::system_load::SystemMonitor::subscribe();
    let mut seq = 0;
    let mut stopping = false;
    loop {
        let next = Instant::now() + PERIOD;
        if let Some(snapshot) = progress.snapshot() {
            seq += 1;
            let mut sample = Sample::capture(id, seq, &snapshot, system.latest());
            if stopping || closed.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
                sample.ended = true;
                let _ = samples.send(sample);
                return;
            }
            if matches!(samples.try_send(sample), Err(mpsc::TrySendError::Disconnected(_))) {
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
        record: crate::results::Record, enabled: Option<bool>, progress: &Arc<ProgressTracker>, window_closed: Option<&'static AtomicBool>,
    ) -> Option<Self> {
        let standalone = record == crate::results::Record::Off;
        if (standalone && enabled != Some(true)) || (!standalone && !crate::logfile::is_open()) || !enabled.unwrap_or_else(saved_enabled) {
            return None;
        }
        let progress = Arc::clone(progress);
        let id = crate::run_context::run_id();
        let log = if standalone {
            let source = if window_closed.is_some() { "gui" } else { "cli" };
            crate::home::logs().join(format!("{}.{id}.{source}.log", crate::run_context::run_file_stem()))
        } else {
            crate::logfile::path()
        };
        let (stop, stopped) = mpsc::channel();
        let write = move || -> io::Result<()> {
            if standalone {
                crate::logfile::create_dir()?;
            }
            let mut recording = Recording::create(&log, &id)?;
            thread::scope(|scope| -> io::Result<()> {
                let (samples, received) = mpsc::sync_channel(8);
                thread::Builder::new().name("tmr-history-sampler".into()).spawn_scoped(scope, move || {
                    collect(&id, &progress, window_closed, stopped, samples);
                })?;
                for sample in received {
                    recording.write(&sample)?;
                    if sample.ended {
                        recording.file.sync_all()?;
                        break;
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

fn read_recording(path: &Path, id: &str, has_header: bool) -> Option<Sample> {
    let mut file = OpenOptions::new().read(true).custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0).open(path).ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file() || meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0 {
        return None;
    }
    if has_header {
        let mut bytes = Vec::new();
        BufReader::new((&file).take(MAX_RECORD as u64)).read_until(b'\n', &mut bytes).ok()?;
        let header: Header = serde_json::from_slice(&bytes).ok()?;
        if !bytes.ends_with(b"\n") || header.format != FORMAT || header.version != VERSION || header.run_id != id {
            return None;
        }
    }
    tail_sample(&mut file, id).ok().flatten()
}

/// The latest complete sample of this run, also readable from the two legacy rotating segments.
pub fn latest(log: &Path, id: &str) -> Option<Sample> {
    read_recording(&log.with_extension("live.jsonl"), id, true).or_else(|| {
        ["live-a.jsonl", "live-b.jsonl"]
            .into_iter()
            .filter_map(|ext| read_recording(&log.with_extension(ext), id, false))
            .max_by_key(|s| s.seq)
    })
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
        let last = received.recv_timeout(Duration::from_secs(10)).unwrap();
        assert!(last.ended && last.seq >= 2);
        worker.join().unwrap();
    }

    #[test]
    fn full_history_retains_the_first_sample_and_recovers_beyond_a_mebibyte() {
        let dir = TempDir::new("history-append");
        let log = std::path::PathBuf::from(dir.file("test.log"));
        let path = log.with_extension("live.jsonl");
        let mut out = Recording::create(&log, "run").unwrap();
        assert!(Recording::create(&log, "run").is_err());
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
        assert!(Recorder::start(Record::Full, None, &tracker, None).is_none());
        crate::logfile::open(&log).unwrap();
        assert!(Recorder::start(Record::Off, None, &tracker, None).is_none());
        for record in [Record::Full, Record::Compact] {
            assert!(Recorder::start(record, Some(false), &tracker, None).is_none());
        }
        assert!(!log.with_extension("live.jsonl").exists());
        let history = Recorder::start(Record::Compact, None, &tracker, None).unwrap();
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
        assert!(Recorder::start(Record::Off, None, &tracker, None).is_none());
        let args = crate::params::parse_and_validate_args(&["record=off".into(), "live=ON".into()]).unwrap();
        assert!(crate::params::parse_and_validate_args(&["live=typo".into()]).is_err());
        Recorder::start(Record::Off, Some(crate::params::get_bool(&args, "live", false)), &tracker, None).unwrap().finish();
        let mut files: Vec<_> = std::fs::read_dir(crate::home::logs()).unwrap().map(|e| e.unwrap().path()).collect();
        files.sort();
        assert_eq!(files.len(), 1);
        let id = crate::run_context::run_id();
        let base = crate::home::logs().join(format!("{}.{id}.cli.log", crate::run_context::run_file_stem()));
        assert_eq!(files, [base.with_extension("live.jsonl")]);
        assert!(latest(&base, &id).unwrap().ended);
        assert!(!crate::logfile::path().exists());
        assert!(!crate::home::results().join(format!("{}.json", crate::run_context::run_file_stem())).exists());
    }
}
