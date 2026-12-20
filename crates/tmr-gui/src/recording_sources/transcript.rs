//! Timestamped worker, WHEA and application errors. Diagnostic errors have separate markers and never contribute to the run's verdict.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::{self, BufRead, BufReader, Read};
use std::path::Path;

use chrono::{DateTime, FixedOffset, NaiveDateTime, TimeZone};

use crate::recording::{ErrorClass, MAX_MARKERS, Marker, MarkerKind, MarkerOrigin, Recording};

const MAX_LOG_LINE: u64 = 64 * 1024;

/// Verify the header and read the finite transcript through the same handle, so replacing a file cannot change which run supplies events.
pub(super) fn merge(path: &Path, recording: &mut Recording, cancelled: &dyn Fn() -> bool) -> bool {
    let read = || -> io::Result<Option<Events>> {
        let file = File::open(path)?;
        let length = file.metadata()?.len();
        let mut reader = BufReader::new(file.take(length));
        let mut bytes = Vec::new();
        let mut zone = None;
        let mut found_id = false;
        let mut events = Events::default();
        let mut in_header = true;
        loop {
            if cancelled() {
                return Ok(None);
            }
            bytes.clear();
            if reader.by_ref().take(MAX_LOG_LINE).read_until(b'\n', &mut bytes)? == 0 {
                break;
            }
            if !bytes.ends_with(b"\n") {
                if bytes.len() == MAX_LOG_LINE as usize {
                    while !cancelled() {
                        bytes.clear();
                        if reader.by_ref().take(MAX_LOG_LINE).read_until(b'\n', &mut bytes)? == 0 || bytes.ends_with(b"\n") {
                            break;
                        }
                    }
                }
                continue;
            }
            let Ok(line) = std::str::from_utf8(&bytes) else { continue };
            let line = line.trim_end();
            if in_header && line.starts_with('#') {
                if let Some(id) = line.strip_prefix("# run id: ") {
                    if id != recording.run_id {
                        return Ok(None);
                    }
                    found_id = true;
                }
                if let Some(started) = line.split_once(" — run started ").and_then(|(_, s)| s.split_once(" (UTC ")).map(|(s, _)| s)
                    && let Ok(dt) = DateTime::parse_from_str(started, "%Y-%m-%d %H:%M:%S %:z")
                {
                    zone = Some(*dt.offset());
                }
                continue;
            }
            in_header = false;
            if !found_id {
                return Ok(None);
            }
            let (Some(zone), Some(start)) = (zone, recording.start_unix_ms) else { break };
            events.line(line, zone, start);
        }
        Ok(found_id.then_some(events))
    };
    let Ok(Some(events)) = read() else { return false };
    events.apply(recording);
    true
}

#[derive(Default)]
struct Events {
    errors: Vec<Marker>,
    diagnostics: Vec<Marker>,
    steps: Vec<Marker>,
    pending_step: Option<(u64, String)>,
    counts: [u64; 4],
    omitted: u64,
    whea_stamp: String,
}

impl Events {
    fn line(&mut self, line: &str, zone: FixedOffset, start: i64) {
        if let Some(report) = line.strip_prefix("📊 Test report - Cycle ") {
            if let Some((ms, name)) = self.pending_step.take()
                && let Some((cycle, step, label)) = reported_step(report)
                && label.strip_prefix(&name).is_some_and(|rest| rest.starts_with(": "))
            {
                let marker = Marker {
                    ms,
                    kind: MarkerKind::Step,
                    label: format!("Cycle {cycle} · Step {step} · {name}"),
                    origin: MarkerOrigin::Transcript,
                    class: None,
                };
                if self.steps.len() < MAX_MARKERS {
                    self.steps.push(marker);
                } else {
                    self.omitted += 1;
                }
            }
            return;
        }
        let Some((prefix, message)) = line.strip_prefix('[').and_then(|s| s.split_once("] ")) else { return };
        let mut parts = prefix.rsplitn(3, ' ');
        let (Some(module), Some(level), Some(stamp)) = (parts.next(), parts.next(), parts.next()) else { return };
        if module == "tmr::runner"
            && level == "INFO"
            && let Some(running) = message.strip_prefix("Running ")
        {
            let name = worker_step(running);
            self.pending_step =
                name.zip(elapsed(stamp, zone, start)).map(|(name, ms)| (ms.max(0) as u64, name.chars().take(120).collect()));
            return;
        }
        let class = failure(module, level, message);
        if class.is_none() && (level != "ERROR" || repeats_fault(module, message) || (module == "tmr::whea" && stamp == self.whea_stamp)) {
            return;
        }
        let Some(ms) = elapsed(stamp, zone, start) else { return };
        let (kind, list) = if let Some(class) = class {
            if module == "tmr::whea" {
                self.whea_stamp = stamp.to_owned();
            }
            self.counts[class.counter()] += 1;
            (MarkerKind::Error, &mut self.errors)
        } else {
            (MarkerKind::LogError, &mut self.diagnostics)
        };
        if list.len() < MAX_MARKERS {
            let description: String = message.chars().filter(|c| !c.is_control()).take(200).collect();
            let origin = if ms < 0 { MarkerOrigin::TranscriptSetup } else { MarkerOrigin::Transcript };
            list.push(Marker { ms: ms.max(0) as u64, kind, label: format!("Log · {description}"), origin, class });
        } else {
            self.omitted += 1;
        }
    }

    fn apply(mut self, recording: &mut Recording) {
        for (total, logged) in recording.error_counts.iter_mut().zip(self.counts) {
            *total = (*total).max(logged);
        }
        recording.total_errors = recording.error_counts.iter().fold(0u64, |a, b| a.saturating_add(*b));
        let mut exact = BTreeSet::new();
        let mut known_steps = BTreeSet::new();
        for (i, marker) in recording.markers.iter().enumerate() {
            if marker.kind == MarkerKind::Step {
                known_steps.insert(marker.label.clone());
            }
            if matches!(marker.origin, MarkerOrigin::Checked { .. } | MarkerOrigin::Setup)
                && let Some(class) = marker.class
            {
                exact.insert((class, marker.ms, i));
            }
        }
        // A rescan is logged after the failed check and a WHEA description after the event was observed. Prefer the recorder's timestamp.
        self.errors.sort_by_key(|logged| logged.ms);
        self.errors.retain(|logged| {
            let Some(class) = logged.class else { return true };
            let lo = logged.ms.saturating_sub(recording.period_ms.clamp(100, 2000));
            let hi = logged.ms.saturating_add(5);
            let mut matches =
                exact.range((class, lo, 0)..=(class, hi, usize::MAX)).filter(|key| compatible(logged, &recording.markers[key.2]));
            let Some(key) = matches.next().copied() else { return true };
            if matches.next().is_some() {
                return true;
            }
            exact.remove(&key);
            recording.markers[key.2].label.push_str(" · ");
            recording.markers[key.2].label.push_str(&logged.label);
            false
        });
        let mut observed: BTreeMap<ErrorClass, Vec<u64>> = BTreeMap::new();
        for marker in &self.errors {
            if marker.origin == MarkerOrigin::Transcript
                && let Some(class) = marker.class
            {
                observed.entry(class).or_default().push(marker.ms);
            }
        }
        for times in observed.values_mut() {
            times.sort_unstable();
        }
        recording.markers.retain_mut(|marker| {
            if let MarkerOrigin::Counter { since_ms, count } = marker.origin
                && let Some(class) = marker.class
            {
                let first = if since_ms == 0 { 0 } else { since_ms.saturating_add(1) };
                let located = count_class(&observed, class, first, marker.ms);
                let left = class.unlocated(count, located);
                if left == 0 {
                    return false;
                }
                if located > 0 {
                    *marker = Marker::counter(since_ms, marker.ms, class, left);
                }
            }
            true
        });
        // Recorded markers already include most steps. A very short step can start and finish between recorder samples.
        self.steps.retain(|step| known_steps.insert(step.label.clone()));
        recording.markers.extend(self.errors);
        recording.markers.extend(self.diagnostics);
        recording.markers.extend(self.steps);
        if recording.markers.len() > MAX_MARKERS {
            recording.markers.sort_by_key(|m| {
                (
                    match m.kind {
                        MarkerKind::Start => 0,
                        MarkerKind::Error => 1,
                        MarkerKind::Step => 2,
                        MarkerKind::LogError => 3,
                    },
                    m.ms,
                )
            });
            self.omitted += (recording.markers.len() - MAX_MARKERS) as u64;
            recording.markers.truncate(MAX_MARKERS);
        }
        recording.markers.sort_by_key(|m| m.ms);
        if let Some(last) = recording.markers.last() {
            recording.duration_ms = recording.duration_ms.max(last.ms);
        }
        recording.omitted_markers += self.omitted;
    }
}

/// Use the context emitted by the worker's cold path when several checks arrive during the same poll.
fn compatible(logged: &Marker, recorded: &Marker) -> bool {
    let MarkerOrigin::Checked { cycle, step, worker } = recorded.origin else {
        return logged.origin == MarkerOrigin::TranscriptSetup && recorded.origin == MarkerOrigin::Setup;
    };
    if logged.origin == MarkerOrigin::TranscriptSetup {
        return false;
    }
    let number = |prefix: &str| {
        logged.label.rsplit_once(prefix).and_then(|(_, s)| s.split(|c: char| !c.is_ascii_digit()).next()?.parse::<u64>().ok())
    };
    [(worker, number(", thread ")), (cycle, number("cycle ")), (step, number("step "))]
        .into_iter()
        .all(|(recorded, logged)| recorded.zip(logged).is_none_or(|(a, b)| a == b))
}

/// These lines repeat a single worker rescan, an entire worker/step total, or a WHEA event already logged by the monitor.
fn repeats_fault(module: &str, message: &str) -> bool {
    match module {
        "tmr::tests" | "tmr::xform" => message.starts_with("Error found by "),
        "tmr::runner" => {
            message.starts_with("The final seal check of cycle ")
                || (message.starts_with("Thread ") && (message.contains(": the seal check") || message.contains(" memory errors in test ")))
                || (message.starts_with("Test '") && message.contains(" saw ") && message.contains(" WHEA"))
                || (message.starts_with("Halting before step ") && message.contains("the seal check"))
                || message == "Halting test suite due to memory errors"
        }
        _ => false,
    }
}

fn reported_step(report: &str) -> Option<(u64, u64, &str)> {
    let (cycle, report) = report.split_once(" - Step ")?;
    let (step, label) = report.split_once(' ')?;
    Some((cycle.parse().ok()?, step.parse().ok()?, label))
}

/// The layouts of a heterogeneous step each have their own "on". The delimiter after the name introduces a numeric worker count.
fn worker_step(running: &str) -> Option<&str> {
    for (at, _) in running.match_indices(" on ") {
        let words = &running[at + " on ".len()..];
        let Some((count, rest)) = words.split_once(' ') else { continue };
        if count.parse::<usize>().is_ok() && (rest.starts_with("thread") || rest.starts_with("of ")) {
            return Some(&running[..at]);
        }
    }
    let (name, rest) = running.rsplit_once(" with ")?;
    let (count, workers) = rest.split_once(' ')?;
    (count.parse::<usize>().is_ok() && workers.starts_with("sleeping worker")).then_some(name)
}

fn elapsed(stamp: &str, zone: FixedOffset, start: i64) -> Option<i64> {
    let local = NaiveDateTime::parse_from_str(stamp, "%Y-%m-%d %H:%M:%S%.f").ok()?;
    let epoch = zone.from_local_datetime(&local).single()?.timestamp_millis();
    Some(epoch.saturating_sub(start))
}

fn failure(module: &str, level: &str, message: &str) -> Option<ErrorClass> {
    if module == "tmr::whea" {
        return match level {
            "WARN" if message.starts_with("WHEA [corrected] id=") => Some(ErrorClass::WheaCorrected),
            "ERROR" if message.starts_with("WHEA [uncorrected] id=") => Some(ErrorClass::WheaUncorrected),
            _ => None,
        };
    }
    if level != "ERROR" || !message.starts_with("Error found by ") {
        return None;
    }
    match module {
        "tmr::tests" if message.contains("the check's differences, ORed:") => {
            Some(if message.starts_with("Error found by the seal check ") || message.starts_with("Error found by the final seal check ") {
                ErrorClass::Seal
            } else {
                ErrorClass::Test
            })
        }
        "tmr::storm" if message.contains("a write lost or changed between") => Some(ErrorClass::Test),
        "tmr::xform" if message.contains("the matrix unit computed the built-in pattern set's checksum wrongly") => Some(ErrorClass::Test),
        _ => None,
    }
}

fn count_class(index: &BTreeMap<ErrorClass, Vec<u64>>, class: ErrorClass, lo: u64, hi: u64) -> u64 {
    index
        .iter()
        .filter(|(candidate, _)| {
            **candidate == class
                || (class == ErrorClass::Whea && matches!(candidate, ErrorClass::WheaCorrected | ErrorClass::WheaUncorrected))
        })
        .map(|(_, times)| times.partition_point(|&t| t <= hi).saturating_sub(times.partition_point(|&t| t < lo)) as u64)
        .sum()
}
