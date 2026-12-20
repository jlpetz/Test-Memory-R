use serde_json::Value;

use super::{ErrorClass, MAX_MARKERS, Marker, MarkerKind, MarkerOrigin, Recording, count, short, string};

impl ErrorClass {
    /// WHEA increments once per event. Test and seal counters can increment by many bad words from one failed check.
    pub(crate) fn unlocated(self, growth: u64, timed_checks: u64) -> u64 {
        match self {
            Self::Test | Self::Seal if timed_checks > 0 => 0,
            _ => growth.saturating_sub(timed_checks),
        }
    }

    fn recorded(class: &str) -> Self {
        match class {
            "test" => Self::Test,
            "seal" => Self::Seal,
            "whea_corrected" => Self::WheaCorrected,
            "whea_uncorrected" => Self::WheaUncorrected,
            "whea" => Self::Whea,
            _ => Self::Other,
        }
    }

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Test => "Test error",
            Self::Seal => "Seal error",
            Self::WheaCorrected => "Corrected WHEA",
            Self::WheaUncorrected => "Uncorrected WHEA",
            Self::Whea => "WHEA",
            Self::Other => "Error",
        }
    }

    pub(crate) fn counter(self) -> usize {
        match self {
            Self::Test => 0,
            Self::Seal => 1,
            Self::Whea | Self::WheaCorrected | Self::WheaUncorrected => 2,
            Self::Other => 3,
        }
    }
}

#[derive(Default)]
pub(super) struct Errors {
    details: Vec<Marker>,
    // A summary can arrive at the end of a damaged run with no corresponding individual records left.
    summary_marks: Vec<Marker>,
    intervals: Vec<(u64, u64, ErrorClass, u64)>,
    counters: [u64; 4],
    summaries: [u64; 4],
    detailed_counts: [u64; 4],
    omitted: u64,
}

impl Errors {
    pub(super) fn check(&mut self, row: &Value, summary: bool) {
        let class = ErrorClass::recorded(string(row, "class"));
        let slot = class.counter();
        let stamps = if summary {
            self.summaries[slot] = self.summaries[slot].saturating_add(row["count"].as_u64().unwrap_or(1));
            ["first_run_ms", "last_run_ms"].as_slice()
        } else {
            self.detailed_counts[slot] = self.detailed_counts[slot].saturating_add(1);
            ["run_ms"].as_slice()
        };
        let mut previous = None;
        for stamp in stamps {
            if *stamp == "last_run_ms" && row.get("last_run_ms").is_none() {
                continue;
            }
            let position = row[*stamp].as_u64();
            let ms = position.unwrap_or(0);
            if previous == Some(ms) {
                continue;
            }
            previous = Some(ms);
            let mut label = class.label().to_owned();
            if position.is_none() {
                label.push_str(" during setup");
            }
            if let Some(step) = row["step"].as_u64() {
                label.push_str(&format!(" · Cycle {} · Step {step} {}", count(row, "cycle"), short(string(row, "name"))));
            }
            if let Some(worker) = row["thread"].as_u64() {
                label.push_str(&format!(" · Worker {worker}"));
            }
            if summary {
                label.push_str(" (recorded summary)");
            }
            let origin = if position.is_none() {
                MarkerOrigin::Setup
            } else {
                MarkerOrigin::Checked { cycle: row["cycle"].as_u64(), step: row["step"].as_u64(), worker: row["thread"].as_u64() }
            };
            let marker = Marker { ms, kind: MarkerKind::Error, label, origin, class: Some(class) };
            let markers = if summary { &mut self.summary_marks } else { &mut self.details };
            if markers.len() < MAX_MARKERS {
                markers.push(marker);
            } else {
                self.omitted += 1;
                // Late setup records and old summary intervals can precede all the retained events.
                if marker.ms < markers[0].ms {
                    markers[0] = marker;
                }
            }
        }
    }

    pub(super) fn sample(&mut self, row: &Value, since: u64, ms: u64) {
        for (slot, key, class) in
            [(0, "test_errors", ErrorClass::Test), (1, "seal_errors", ErrorClass::Seal), (2, "whea_errors", ErrorClass::Whea)]
        {
            let next = count(row, key);
            let growth = next.saturating_sub(self.counters[slot]);
            if growth > 0 {
                if self.intervals.len() < MAX_MARKERS {
                    self.intervals.push((since, ms, class, growth));
                } else {
                    self.omitted += 1;
                }
                self.counters[slot] = next;
            }
        }
    }

    pub(super) fn finish(mut self, recording: &mut Recording) {
        recording.error_counts = std::array::from_fn(|i| self.counters[i].max(self.summaries[i]).max(self.detailed_counts[i]));
        recording.total_errors = recording.error_counts.iter().copied().fold(0u64, u64::saturating_add);
        let key = |m: &Marker| (m.ms, m.class, m.origin == MarkerOrigin::Setup);
        self.details.sort_by_key(key);
        self.summary_marks.sort_by_key(key);
        self.summary_marks.dedup_by_key(|m| key(m));
        // A summary repeats the first/last check. Keep the richer detailed record where both exist.
        self.summary_marks.retain(|summary| self.details.binary_search_by_key(&key(summary), key).is_err());
        self.details.extend(self.summary_marks);
        self.details.sort_by_key(|m| m.ms);
        let mut markers = self.details;
        let mut times: [Vec<u64>; 4] = Default::default();
        for marker in &markers {
            if let Some(class) = marker.class {
                times[class.counter()].push(marker.ms);
            }
        }
        for (since, ms, class, growth) in self.intervals {
            let exact = &times[class.counter()];
            let start = if since == 0 { 0 } else { exact.partition_point(|t| *t <= since) };
            let end = exact.partition_point(|t| *t <= ms);
            let unlocated = class.unlocated(growth, end.saturating_sub(start) as u64);
            if unlocated > 0 {
                markers.push(Marker::counter(since, ms, class, unlocated));
            }
        }
        markers.sort_by_key(|m| m.ms);
        // Always retain the first error on runs with more transitions or individual failures than a chart can display.
        let keep = markers.len().min(MAX_MARKERS - 1);
        let step_limit = MAX_MARKERS - keep;
        recording.omitted_markers += self.omitted + (markers.len() - keep + recording.markers.len().saturating_sub(step_limit)) as u64;
        recording.markers.truncate(step_limit);
        markers.truncate(keep);
        recording.markers.extend(markers);
        recording.markers.sort_by_key(|m| m.ms);
        if let Some(last) = recording.markers.last() {
            recording.duration_ms = recording.duration_ms.max(last.ms);
        }
    }
}
