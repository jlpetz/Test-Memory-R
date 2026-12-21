use std::collections::{BTreeMap, BTreeSet};

use serde_json::Value;

use super::{ErrorClass, MAX_MARKERS, Marker, MarkerKind, MarkerOrigin, Recording, count, short, string};

impl ErrorClass {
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

type Step = (u64, u64);

#[derive(Debug)]
pub(super) struct CounterUpdate {
    since: u64,
    ms: u64,
    steps: [Option<Step>; 2],
    class: ErrorClass,
    growth: u64,
}

impl CounterUpdate {
    // A short step can start and finish between samples. Compare numbered steps in cycle order;
    // step zero also represents seal/setup phases and has no unique position within a cycle.
    fn spans_step(&self, step: Step) -> bool {
        matches!(self.steps, [Some(from), Some(to)]
            if from.1 != 0 && to.1 != 0 && step.1 != 0 && from < step && step < to)
    }
}

#[derive(Default)]
pub(super) struct Errors {
    details: Vec<Marker>,
    // A summary can arrive at the end of a damaged run with no corresponding individual records left.
    summary_marks: Vec<Marker>,
    intervals: Vec<CounterUpdate>,
    previous_step: Option<Step>,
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
            let marker = Marker { ms, kind: MarkerKind::Error, label, origin, class: Some(class), counter_units: 1 };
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
        let step = row["cycle"].as_u64().zip(row["step"].as_u64());
        for (slot, key, class) in
            [(0, "test_errors", ErrorClass::Test), (1, "seal_errors", ErrorClass::Seal), (2, "whea_errors", ErrorClass::Whea)]
        {
            let next = count(row, key);
            let growth = next.saturating_sub(self.counters[slot]);
            if growth > 0 {
                if self.intervals.len() < MAX_MARKERS {
                    self.intervals.push(CounterUpdate { since, ms, steps: [self.previous_step, step], class, growth });
                } else {
                    self.omitted += 1;
                }
                self.counters[slot] = next;
            }
        }
        self.previous_step = step;
    }

    pub(super) fn finish(mut self, recording: &mut Recording) {
        recording.error_counts = std::array::from_fn(|i| self.counters[i].max(self.summaries[i]).max(self.detailed_counts[i]));
        recording.total_errors = recording.error_counts.iter().copied().fold(0u64, u64::saturating_add);
        let stamp = |m: &Marker| (m.ms, m.class, m.origin == MarkerOrigin::Setup);
        let key = |m: &Marker| (stamp(m), m.step());
        self.details.sort_by_key(key);
        self.summary_marks.sort_by_key(key);
        self.summary_marks.dedup_by_key(|m| key(m));
        // Summary endpoints repeat checks. Older records may omit the step on either side.
        self.summary_marks.retain(|summary| {
            let at = stamp(summary);
            if let Some(step) = summary.step() {
                self.details.binary_search_by_key(&(at, Some(step)), key).is_err()
                    && self.details.binary_search_by_key(&(at, None), key).is_err()
            } else {
                self.details.binary_search_by_key(&at, stamp).is_err()
            }
        });
        self.details.extend(self.summary_marks);
        self.details.sort_by_key(|m| m.ms);
        recording.counter_updates = self.intervals;
        let mut markers = self.details;
        markers.extend(recording.unmatched_counters(&markers));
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

impl Marker {
    /// Log-only records use the same cycle/step context the worker emitted before rescanning.
    fn step(&self) -> Option<Step> {
        match self.origin {
            MarkerOrigin::Checked { cycle, step, .. } => cycle.zip(step),
            MarkerOrigin::Transcript => log_number(&self.label, "cycle ").zip(log_number(&self.label, "step ")),
            _ => None,
        }
    }
}

pub(crate) fn log_number(label: &str, prefix: &str) -> Option<u64> {
    label.rsplit_once(prefix)?.1.split(|c: char| !c.is_ascii_digit()).next()?.parse().ok()
}

impl Recording {
    /// Match each observed increment once. Workers can publish test/seal errors at step completion, long after the failed check.
    fn unmatched_counters(&self, markers: &[Marker]) -> Vec<Marker> {
        let mut exact: Vec<_> = markers.iter().filter(|m| m.kind == MarkerKind::Error && m.counter_units > 0).collect();
        exact.sort_by_key(|m| m.ms);
        let mut next = 0;
        let mut available: BTreeMap<(usize, Option<Step>), BTreeSet<usize>> = BTreeMap::new();
        let mut result = Vec::new();
        for update in &self.counter_updates {
            while next < exact.len() && exact[next].ms <= update.ms {
                let m = exact[next];
                if let Some(class) = m.class {
                    available.entry((class.counter(), m.step())).or_default().insert(next);
                }
                next += 1;
            }
            let slot = update.class.counter();
            let mut left = update.growth;
            // Checks for either step bordering these samples can reach the count on this tick. WHEA is polled independently.
            if matches!(update.class, ErrorClass::Test | ErrorClass::Seal) {
                for step in update.steps.into_iter().flatten() {
                    if let Some(bucket) = available.get_mut(&(slot, Some(step))) {
                        while left > 0
                            && let Some(i) = bucket.pop_first()
                        {
                            left = left.saturating_sub(exact[i].counter_units);
                        }
                    }
                }
            }
            // A step missed by both samples or a check with missing context needs a timestamp inside the publication interval.
            let first = exact.partition_point(|m| update.since != 0 && m.ms <= update.since);
            for (offset, m) in exact[first.min(next)..next].iter().enumerate() {
                if left == 0 {
                    break;
                }
                let step = m.step();
                if let Some(class) = m.class
                    && class.counter() == slot
                    && (slot == ErrorClass::Whea.counter()
                        || step.is_none_or(|step| update.spans_step(step))
                        || update.steps == [None, None])
                    && available.get_mut(&(slot, step)).is_some_and(|set| set.remove(&(first + offset)))
                {
                    left = left.saturating_sub(m.counter_units);
                }
            }
            if left > 0 {
                result.push(Marker::counter(update.since, update.ms, update.class, left));
            }
        }
        result
    }

    pub(crate) fn reconcile_counters(&mut self) {
        self.markers.retain(|m| !matches!(m.origin, MarkerOrigin::Counter { .. }));
        self.markers.extend(self.unmatched_counters(&self.markers));
    }
}
