//! Timestamps for observed readings and failed checks. Workers bind their step before doing memory work. Only a failed check visits here.
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::atomic::{AtomicBool, AtomicU64};
use std::sync::{Arc, Mutex, OnceLock, PoisonError, mpsc};
use std::time::Instant;

use serde::{Deserialize, Serialize};

use crate::live_history::Event;

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct Stamp {
    pub run_ms: Option<u64>,
    pub at_unix_ms: i64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Place {
    pub cycle: u32,
    pub step: Option<u64>,
    pub name: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FailureClass {
    Test,
    Seal,
    WheaCorrected,
    WheaUncorrected,
}

const CLASSES: [FailureClass; 4] = [FailureClass::Test, FailureClass::Seal, FailureClass::WheaCorrected, FailureClass::WheaUncorrected];

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FailureSummary {
    #[serde(flatten)]
    pub place: Place,
    pub class: FailureClass,
    pub count: u64,
    pub first_run_ms: Option<u64>,
    pub last_run_ms: Option<u64>,
    pub first_at_unix_ms: i64,
    pub last_at_unix_ms: i64,
    pub dropped_detail: u64,
}

#[derive(Serialize)]
pub(crate) struct Failure {
    #[serde(flatten)]
    time: Stamp,
    #[serde(flatten)]
    place: Place,
    class: FailureClass,
    thread: Option<usize>,
    event_at_unix_ms: Option<i64>,
}

pub(crate) type SummaryKey = (Place, FailureClass, bool);

impl Failure {
    /// Associate detail that could not be retained during a recording outage with the corresponding final summary.
    pub(crate) fn summary_key(&self) -> SummaryKey {
        (self.place.clone(), self.class, self.time.run_ms.is_some())
    }
}

impl FailureSummary {
    pub(crate) fn summary_key(&self) -> SummaryKey {
        (self.place.clone(), self.class, self.first_run_ms.is_some())
    }
}

#[derive(Clone, Copy)]
struct Moment {
    instant: Instant,
    stamp: Stamp,
}

#[derive(Clone, Copy)]
struct Span {
    count: u64,
    first: Moment,
    last: Moment,
}

impl Span {
    fn merge(&mut self, other: Self) {
        self.count += other.count;
        if other.first.instant < self.first.instant {
            self.first = other.first;
        }
        if other.last.instant > self.last.instant {
            self.last = other.last;
        }
    }
}

#[derive(Default)]
struct Counts {
    span: Mutex<Option<Span>>,
    dropped: AtomicU64,
}

#[derive(Default)]
struct Window {
    place: Place,
    counts: [Counts; 4],
    archived: AtomicBool,
}

#[derive(Default)]
pub(crate) struct Timeline {
    start: OnceLock<Instant>,
    current: Mutex<Arc<Window>>,
    failed: Mutex<Vec<Arc<Window>>>,
    events: OnceLock<Option<mpsc::SyncSender<Event>>>,
    early: Mutex<Vec<Failure>>,
}

impl Timeline {
    pub(crate) fn elapsed(&self) -> std::time::Duration {
        self.start.get().map(Instant::elapsed).unwrap_or_default()
    }

    pub(crate) fn begin(&self, start: Instant) {
        let mut current = self.current.lock().unwrap_or_else(PoisonError::into_inner);
        if self.start.set(start).is_ok() {
            *current = Arc::new(Window::default());
        }
    }

    pub(crate) fn enter(&self, place: Place) {
        *self.current.lock().unwrap_or_else(PoisonError::into_inner) = Arc::new(Window { place, ..Default::default() });
    }

    fn window(&self) -> Arc<Window> {
        Arc::clone(&self.current.lock().unwrap_or_else(PoisonError::into_inner))
    }

    fn moment(&self) -> Moment {
        let instant = Instant::now();
        let stamp = Stamp {
            run_ms: self.start.get().map(|start| instant.saturating_duration_since(*start).as_millis() as u64),
            at_unix_ms: chrono::Utc::now().timestamp_millis(),
        };
        Moment { instant, stamp }
    }

    pub(crate) fn observation(&self) -> (Stamp, Place) {
        // Timestamp inside the same short lock that publishes the next step.
        let window = self.current.lock().unwrap_or_else(PoisonError::into_inner);
        (self.moment().stamp, window.place.clone())
    }

    // The WHEA subscription starts before allocation and calibration. Keep its first observations for the writer's startup.
    pub(crate) fn connect(&self, sender: Option<mpsc::SyncSender<Event>>) -> Vec<Failure> {
        let mut early = self.early.lock().unwrap_or_else(PoisonError::into_inner);
        let _ = self.events.set(sender);
        std::mem::take(&mut *early)
    }

    fn mark(&self, window: &Arc<Window>, class: FailureClass, thread: Option<usize>, event_at_unix_ms: Option<i64>, time: Moment) {
        let counts = &window.counts[class as usize];
        let one = Span { count: 1, first: time, last: time };
        {
            // Preserve the wall-clock reading that belonged to each detection even if Windows adjusts the clock during the run.
            let mut span = counts.span.lock().unwrap_or_else(PoisonError::into_inner);
            match span.as_mut() {
                Some(span) => span.merge(one),
                None => *span = Some(one),
            }
        }
        if !window.archived.swap(true, Relaxed) {
            self.failed.lock().unwrap_or_else(PoisonError::into_inner).push(Arc::clone(window));
        }
        let detail = || Failure { time: time.stamp, place: window.place.clone(), class, thread, event_at_unix_ms };
        if self.events.get().is_none() {
            let mut early = self.early.lock().unwrap_or_else(PoisonError::into_inner);
            if self.events.get().is_none() {
                if early.len() < 256 {
                    early.push(detail());
                } else {
                    counts.dropped.fetch_add(1, Relaxed);
                }
                return;
            }
        }
        if let Some(Some(tx)) = self.events.get() {
            let mark = detail();
            if tx.try_send(Event::Failure(mark)).is_err() {
                counts.dropped.fetch_add(1, Relaxed);
            }
        }
    }

    pub(crate) fn whea(&self, corrected: bool, event_at_unix_ms: Option<i64>) {
        let class = if corrected { FailureClass::WheaCorrected } else { FailureClass::WheaUncorrected };
        let (window, time) = {
            let window = self.current.lock().unwrap_or_else(PoisonError::into_inner);
            (Arc::clone(&window), self.moment())
        };
        self.mark(&window, class, None, event_at_unix_ms, time);
    }

    pub(crate) fn summaries(&self) -> Vec<FailureSummary> {
        let windows = self.failed.lock().unwrap_or_else(PoisonError::into_inner).clone();
        let mut summaries: BTreeMap<_, (Span, u64)> = BTreeMap::new();
        for window in windows {
            for class in CLASSES {
                let counts = &window.counts[class as usize];
                if let Some(span) = *counts.span.lock().unwrap_or_else(PoisonError::into_inner) {
                    let dropped = counts.dropped.load(Relaxed);
                    // A cycle can return to the between-step window many times. Keep one result per place and error class.
                    let key = (window.place.clone(), class, span.first.stamp.run_ms.is_some());
                    summaries
                        .entry(key)
                        .and_modify(|(total, lost)| {
                            total.merge(span);
                            *lost += dropped;
                        })
                        .or_insert((span, dropped));
                }
            }
        }
        summaries
            .into_iter()
            .map(|((place, class, _), (span, dropped_detail))| FailureSummary {
                place,
                class,
                count: span.count,
                first_run_ms: span.first.stamp.run_ms,
                last_run_ms: span.last.stamp.run_ms,
                first_at_unix_ms: span.first.stamp.at_unix_ms,
                last_at_unix_ms: span.last.stamp.at_unix_ms,
                dropped_detail,
            })
            .collect()
    }
}

struct Worker {
    timeline: Arc<Timeline>,
    window: Arc<Window>,
    thread: usize,
}

thread_local! { static WORKER: RefCell<Option<Worker>> = const { RefCell::new(None) }; }

pub(crate) fn bind(timeline: Arc<Timeline>, thread: usize) {
    let window = timeline.window();
    WORKER.with_borrow_mut(|slot| *slot = Some(Worker { timeline, window, thread }));
}

pub(crate) fn enter_work() {
    WORKER.with_borrow_mut(|slot| {
        if let Some(worker) = slot {
            worker.window = worker.timeline.window();
        }
    });
}

pub(crate) fn failed_check(test: bool) {
    WORKER.with_borrow(|slot| {
        if let Some(worker) = slot {
            worker.timeline.mark(
                &worker.window,
                if test { FailureClass::Test } else { FailureClass::Seal },
                Some(worker.thread),
                None,
                worker.timeline.moment(),
            );
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clock_adjustment_and_out_of_order_workers_keep_the_utc_for_each_detection() {
        let timeline = Timeline::default();
        let start = Instant::now();
        timeline.begin(start);
        let mark = |ms, utc| {
            let time = Moment { instant: start + std::time::Duration::from_millis(ms), stamp: Stamp { run_ms: Some(ms), at_unix_ms: utc } };
            timeline.mark(&timeline.window(), FailureClass::Test, Some(0), None, time);
        };
        mark(20, 900);
        mark(10, 1000);
        timeline.enter(Place::default());
        mark(30, 800);
        let rows = timeline.summaries();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].count, 3);
        assert_eq!((rows[0].first_run_ms, rows[0].first_at_unix_ms), (Some(10), 1000));
        assert_eq!((rows[0].last_run_ms, rows[0].last_at_unix_ms), (Some(30), 800));
    }

    #[test]
    fn setup_whea_and_queue_overflow_preserve_exact_counts_and_first_last_times() {
        let timeline = Arc::new(Timeline::default());
        timeline.whea(true, Some(100));
        timeline.begin(Instant::now());
        let (tx, rx) = mpsc::sync_channel(1);
        let early = timeline.connect(Some(tx));
        assert_eq!(early.len(), 1);
        assert!(early[0].time.run_ms.is_none());
        assert_eq!(early[0].event_at_unix_ms, Some(100));
        let place = Place { cycle: 1, step: Some(3), name: "Copy".into() };
        timeline.enter(place.clone());
        let worker = Arc::clone(&timeline);
        std::thread::spawn(move || {
            bind(worker, 7);
            enter_work();
            failed_check(true);
            failed_check(true);
            failed_check(false);
        })
        .join()
        .unwrap();
        let Event::Failure(first) = rx.try_recv().unwrap() else { panic!("expected check") };
        assert_eq!(first.place, place);
        assert_eq!(first.thread, Some(7));
        timeline.enter(Place { cycle: 1, ..Default::default() });
        timeline.whea(false, Some(200));
        timeline.enter(Place { cycle: 1, ..Default::default() });
        timeline.whea(false, Some(201));
        let rows = timeline.summaries();
        assert_eq!(rows.len(), 4);
        assert!(rows[0].first_run_ms.is_none());
        assert!(rows[0].first_at_unix_ms > 0);
        let row = |class| rows.iter().find(|r| r.class == class).unwrap();
        let check = row(FailureClass::Test);
        assert_eq!((check.count, check.dropped_detail), (2, 1));
        assert!(check.first_run_ms <= check.last_run_ms);
        let seal = row(FailureClass::Seal);
        assert_eq!((seal.count, seal.dropped_detail), (1, 1));
        let whea = row(FailureClass::WheaUncorrected);
        assert_eq!((whea.count, whea.dropped_detail), (2, 1));
        assert!(whea.place.step.is_none());
    }
}
