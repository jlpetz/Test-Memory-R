//! Two bounded JSONL segments per recorded suite. The sampler owns both cursors. A separate worker only requests disk syncs.
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use windows::Win32::Storage::FileSystem::{FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ};

use crate::progress::{ProgressSnapshot, ProgressTracker};

const PERIOD: Duration = Duration::from_secs(2);
const MAX_LINE: usize = 2048;
const MAX_KIB: u16 = 1024;

/// Per file, including each line's newline. A filled segment holds at least 50 maximum-sized samples.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Size(u16);

impl Default for Size {
    fn default() -> Self {
        Self(128)
    }
}

impl Size {
    pub const MIN: u16 = (50 * MAX_LINE / 1024) as u16;
    pub const MAX: u16 = MAX_KIB;

    pub fn new(kib: u64) -> Option<Self> {
        (u64::from(Self::MIN)..=u64::from(Self::MAX)).contains(&kib).then_some(Self(kib as u16))
    }

    pub fn kib(self) -> u16 {
        self.0
    }

    /// Like --language, this is a per-run override. Leave the executable and all other arguments intact.
    pub fn take(args: &mut Vec<String>) -> Result<Option<Self>, String> {
        let mut selected = None;
        let mut i = 1;
        while i < args.len() {
            let (value, count) = if args[i] == "--live-size" {
                (args.get(i + 1).map(String::as_str).unwrap_or_default(), 2)
            } else if let Some(value) = args[i].strip_prefix("--live-size=") {
                (value, 1)
            } else {
                i += 1;
                continue;
            };
            selected = Some(value.parse().ok().and_then(Self::new).ok_or_else(|| {
                format!("--live-size needs a whole number from {} to {} KiB per file (for example --live-size=128).", Self::MIN, Self::MAX)
            })?);
            args.drain(i..i + count);
        }
        Ok(selected)
    }
}

/// Shared application defaults for the CLI and GUI, including settings written before live history existed.
pub fn saved_preferences() -> (bool, Size) {
    let saved = crate::home::existing_window_settings();
    let enabled = saved.as_ref().and_then(|v| v.get("live_history")?.as_bool()).unwrap_or(true);
    let size = saved.as_ref().and_then(|v| Size::new(v.get("live_size_kib")?.as_u64()?)).unwrap_or_default();
    (enabled, size)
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

fn paths(log: &Path) -> [PathBuf; 2] {
    ["live-a.jsonl", "live-b.jsonl"].map(|ext| log.with_extension(ext))
}

struct Segments {
    files: [Arc<File>; 2],
    active: usize,
    used: usize,
    cap: usize,
}

impl Segments {
    fn open(log: &Path, cap: usize) -> io::Result<Self> {
        let [a, b] = paths(log);
        // Same ownership rule as the run log: never truncate a pre-existing path. Reuse only our own open handles.
        let open = |path| OpenOptions::new().write(true).create_new(true).share_mode(FILE_SHARE_READ.0).open(path).map(Arc::new);
        Ok(Self { files: [open(a)?, open(b)?], active: 0, used: 0, cap })
    }

    fn append(&mut self, sample: &Sample, sync: &mpsc::SyncSender<Arc<File>>) -> io::Result<()> {
        let mut line = serde_json::to_vec(sample)?;
        line.push(b'\n');
        if line.len() > MAX_LINE {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "live sample exceeds its size bound"));
        }
        if self.used + line.len() > self.cap {
            // A slow or failed sync must never hold up rotation. The sync worker never changes file length or the shared cursor.
            let _ = sync.try_send(Arc::clone(&self.files[self.active]));
            self.active ^= 1;
            let mut next = self.files[self.active].as_ref();
            next.set_len(0)?;
            next.seek(SeekFrom::Start(0))?;
            self.used = 0;
        }
        self.files[self.active].as_ref().write_all(&line)?;
        self.used += line.len();
        Ok(())
    }
}

pub(crate) struct Recorder {
    stop: mpsc::Sender<()>,
    writer: thread::JoinHandle<()>,
}

impl Recorder {
    pub(crate) fn start(
        record: crate::results::Record, enabled: Option<bool>, size: Option<Size>, progress: &Arc<ProgressTracker>,
        window_closed: Option<&'static AtomicBool>,
    ) -> Option<Self> {
        let standalone = record == crate::results::Record::Off;
        if enabled == Some(false) || (standalone && enabled != Some(true)) || (!standalone && !crate::logfile::is_open()) {
            return None;
        }
        let (saved_on, saved_size) = saved_preferences();
        if !enabled.unwrap_or(saved_on) {
            return None;
        }
        let size = size.unwrap_or(saved_size);
        let progress = Arc::clone(progress);
        let id = crate::run_context::run_id();
        // History-only suites have no transcript. Include the run ID so two starts in the same second have separate files.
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
            let mut segments = Segments::open(&log, usize::from(size.kib()) * 1024)?;
            let (sync, requests) = mpsc::sync_channel::<Arc<File>>(2);
            thread::Builder::new().name("tmr-history-sync".into()).spawn(move || {
                for file in requests {
                    if let Err(e) = file.sync_data() {
                        log::debug!("Live history rotation sync: {e}");
                    }
                }
            })?;
            let mut seq = 0;
            let mut stopping = false;
            let mut fallback_sampler = crate::system_load::SystemSampler::default();
            loop {
                let next = Instant::now() + PERIOD;
                if let Some(s) = progress.snapshot() {
                    seq += 1;
                    let mut sample = Sample::capture(&id, seq, &s, Some(fallback_sampler.history_reading()));
                    sample.ended = stopping || window_closed.is_some_and(|closed| closed.load(Ordering::Relaxed));
                    segments.append(&sample, &sync)?;
                    if sample.ended {
                        return Ok(());
                    }
                }
                if stopping {
                    return Ok(());
                }
                stopping = match stopped.recv_timeout(next.saturating_duration_since(Instant::now())) {
                    Ok(()) => true,
                    Err(mpsc::RecvTimeoutError::Timeout) => false,
                    Err(mpsc::RecvTimeoutError::Disconnected) => return Ok(()),
                };
            }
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
        let _ = self.writer.join();
    }
}

/// An interrupted window shows the newest complete matching sample across both files. A torn final line or an older-format log is fine.
pub fn latest(log: &Path, id: &str) -> Option<Sample> {
    let mut latest: Option<Sample> = None;
    for path in paths(log) {
        let Ok(file) = OpenOptions::new().read(true).custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0).open(path) else { continue };
        let Ok(meta) = file.metadata() else { continue };
        if !meta.is_file() || meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0 || meta.len() > u64::from(MAX_KIB) * 1024 {
            continue;
        }
        let mut bytes = Vec::new();
        if file.take(u64::from(MAX_KIB) * 1024).read_to_end(&mut bytes).is_err() {
            continue;
        }
        for line in bytes.split_inclusive(|&c| c == b'\n').rev() {
            if line.ends_with(b"\n")
                && line.len() <= MAX_LINE
                && let Ok(s) = serde_json::from_slice::<Sample>(line)
                && s.run_id == id
            {
                if latest.as_ref().is_none_or(|previous| s.seq > previous.seq) {
                    latest = Some(s);
                }
                break;
            }
        }
    }
    latest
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
    fn size_flags_share_units_and_bounds() {
        let args = |s: &str| s.split_whitespace().map(str::to_owned).collect::<Vec<_>>();
        let mut line = args("tmr --live-size 100 plan=quick --live-size=1024");
        assert_eq!(Size::take(&mut line).unwrap().unwrap().kib(), 1024);
        assert_eq!(line, args("tmr plan=quick"));
        for bad in ["--live-size", "--live-size=", "--live-size=99", "--live-size 1025", "--live-size 1.5", "--live-size=hi"] {
            assert!(Size::take(&mut args(&format!("tmr {bad}"))).is_err(), "{bad}");
        }
        assert_eq!(Size::default().kib(), 128);
    }

    #[test]
    fn rotation_preserves_at_least_fifty_samples_while_sync_is_busy() {
        let dir = TempDir::new("history-rotation");
        let log = PathBuf::from(dir.file("test.log"));
        let id = "f".repeat(32);
        let cap = usize::from(Size::MIN) * 1024;
        let mut files = Segments::open(&log, cap).unwrap();
        // Never drain the pending flush. The writer must be able to wrap repeatedly while the sync worker is busy.
        let (sync, pending) = mpsc::sync_channel(1);
        let snapshot = tracker(&"\0".repeat(3000)).snapshot().unwrap();
        let mut sample = Sample::capture(&id, 0, &snapshot, None);
        let mut flips = 0;
        let mut seqs = Vec::new();
        for seq in 1..1000 {
            sample.seq = seq;
            let active = files.active;
            files.append(&sample, &sync).unwrap();
            if active != files.active {
                flips += 1;
                let old = std::fs::read_to_string(&paths(&log)[active]).unwrap();
                seqs = old.lines().map(|l| serde_json::from_str::<Sample>(l).unwrap().seq).collect();
                assert!(seqs.len() >= 50 && old.len() <= cap);
                assert_eq!(seqs.last(), Some(&(seq - 1)));
                if flips == 4 {
                    break;
                }
            }
        }
        assert_eq!(flips, 4);
        assert!(pending.try_recv().is_ok());
        drop(files);
        let [a, b] = paths(&log);
        let mut both = [a, b]
            .into_iter()
            .flat_map(|p| {
                let s = std::fs::read_to_string(p).unwrap();
                assert!(s.len() <= cap);
                s.lines().map(|l| serde_json::from_str::<Sample>(l).unwrap().seq).collect::<Vec<_>>()
            })
            .collect::<Vec<_>>();
        both.sort_unstable();
        seqs.push(sample.seq);
        assert_eq!(both, seqs, "no duplicates, gaps or old tail after truncating and rewinding");
        assert_eq!(latest(&log, &id).unwrap().seq, sample.seq);
    }

    #[test]
    fn recovery_ignores_wrong_runs_malformed_lines_and_an_unterminated_record() {
        let dir = TempDir::new("history-tail");
        let log = PathBuf::from(dir.file("test.log"));
        let [a, b] = paths(&log);
        let s = tracker("memory test").snapshot().unwrap();
        let line = |id, seq| serde_json::to_string(&Sample::capture(id, seq, &s, None)).unwrap();
        std::fs::write(&a, format!("{}\n{}\n", line("this", 88), line("other", 100))).unwrap();
        std::fs::write(&b, format!("{}\nbroken\n{}", line("this", 89), line("this", 90))).unwrap();
        let found = latest(&log, "this").unwrap();
        assert_eq!(found.seq, 89);
        assert!(found.summary().contains("Step 2/4 memory test"));
        assert!(latest(&log, "unknown").is_none());
        assert!(Segments::open(&log, 100 * 1024).is_err(), "an existing segment cannot be overwritten by another run");
        assert_eq!(latest(&log, "this").unwrap().seq, 89);
    }

    #[test]
    fn recorded_suite_writes_matching_samples_and_off_creates_neither_file() {
        crate::test_support::test_home();
        crate::logfile::create_dir().unwrap();
        let log = crate::logfile::path();
        let tracker = tracker("retention");
        assert!(Recorder::start(Record::Full, None, None, &tracker, None).is_none());
        crate::logfile::open(&log).unwrap();
        assert!(Recorder::start(Record::Off, None, None, &tracker, None).is_none());
        for record in [Record::Full, Record::Compact] {
            assert!(Recorder::start(record, Some(false), None, &tracker, None).is_none());
        }
        assert!(paths(&log).iter().all(|p| !p.exists()));
        let history = Recorder::start(Record::Compact, None, Some(Size::default()), &tracker, None).unwrap();
        history.finish();
        crate::logfile::close();
        let id = crate::logfile::run_id_in(&log).unwrap().unwrap();
        let last = latest(&log, &id).unwrap();
        assert_eq!((last.name.as_str(), last.step), ("retention", Some(2)));
        assert!(paths(&log).iter().all(|p| p.exists()));
    }

    #[test]
    fn explicitly_enabled_history_only_creates_two_files_without_a_log_or_results() {
        crate::test_support::test_home();
        let tracker = tracker("read test");
        assert!(Recorder::start(Record::Off, None, None, &tracker, None).is_none());
        let args = crate::params::parse_and_validate_args(&["record=off".into(), "live=ON".into()]).unwrap();
        assert!(crate::params::parse_and_validate_args(&["live=typo".into()]).is_err());
        Recorder::start(Record::Off, Some(crate::params::get_bool(&args, "live", false)), None, &tracker, None).unwrap().finish();
        let mut files: Vec<_> = std::fs::read_dir(crate::home::logs()).unwrap().map(|e| e.unwrap().path()).collect();
        files.sort();
        assert_eq!(files.len(), 2);
        let id = crate::run_context::run_id();
        let base = crate::home::logs().join(format!("{}.{id}.cli.log", crate::run_context::run_file_stem()));
        assert_eq!(files, paths(&base));
        assert!(latest(&base, &id).unwrap().ended);
        assert!(!crate::logfile::path().exists());
        assert!(!crate::home::results().join(format!("{}.json", crate::run_context::run_file_stem())).exists());
    }
}
