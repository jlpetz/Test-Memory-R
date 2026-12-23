use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};
use std::{fmt, thread};

use crate::frontend::Frontend;
use crate::tests::TestProgress;

// Live suite position for the progress ticker, plus the run's error tallies. Per-cycle and per-test results are not kept here:
// `TestRunResult` (results.rs) owns those, and the final summary and the JSON file are both built from it. A frontend reads it with
// `snapshot` (TODO 29).
pub struct ProgressTracker {
    // What the suite was asked to do, fixed by `begin_suite`.
    suite: OnceLock<SuitePlan>,
    position: Mutex<Position>,
    final_feeds: OnceLock<crate::hardware::HardwareView>,
    pub(crate) hardware: Mutex<crate::hardware::Cache>,
    pub(crate) timeline: Arc<crate::timeline::Timeline>,

    // Hardware errors the OS saw that our verify reads cannot (DDR5 on-die ECC corrections, and any fault landing during a non-verifying
    // test like bandwidth/latency). Counted separately from the thread-reported errors because these are OS-reported. See whea.rs.
    pub(crate) whea: crate::whea::WheaMonitor,
}

/// What the suite was asked to do, fixed when it starts.
struct SuitePlan {
    cycle_limit: Option<u32>,
    time_limit: Option<Duration>,
    tests_per_cycle: u64,
    /// The run is sealed (TODO 74): its error counts have the seal's part
    sealed: bool,
    /// The workers' live-progress slots (thread_pool.rs), which carry the running test's figures.
    workers: Mutex<Arc<[TestProgress]>>,
}

/// Where the suite is now, and the errors of the tests already finished. One lock, so a render never sees a half-made step: in particular a
/// test's errors counted both in `errors` and still in its workers' live figures.
struct Position {
    cycle: u32, // 1-based, 0 = not started
    cycle_start: Instant,
    tests_done: u64, // tests finished in this cycle
    total_tests_done: u64,
    /// Step ordinals in results stay global. A manifest cycle displays its position within its own block.
    local_steps: Option<(usize, usize)>,
    test: Option<RunningTest>,
    errors: u64, // from finished tests, whole run
    /// The seal's part of `errors` (TODO 109): its checks before the steps' chunks, before the steps, and at the cycles' ends
    seal_errors: u64,
}

/// The test the workers are running now, or the one that just finished.
struct RunningTest {
    number: u64, // 1-based position in the cycle
    name: String,
    start: Instant,
    time_limit: Option<Duration>,
    /// Whether this kind of test publishes live figures. Every built-in does since TODO 76, when the latency tests moved onto `TestRunner`.
    publishes: bool,
    /// Results are in and its errors are in `Position::errors`, so its workers' live errors must not be added again.
    finished: bool,
    /// Its workers' figures are the seal's work, not a test's (`set_sealing`)
    sealing: bool,
}

/// How the suite ended. Drives the run verdict.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunOutcome {
    /// The cycle limit was reached.
    Completed,
    /// The suite time limit expired. It is checked between cycles, so the last cycle always finishes.
    TimeLimit,
    /// Ctrl+C.
    Interrupted,
    /// `ErrorMode::Halt` stopped the suite on an error.
    Halted,
}

impl RunOutcome {
    /// Its key in the results file (`OverallStats::outcome`)
    pub fn key(self) -> &'static str {
        match self {
            RunOutcome::Completed => "completed",
            RunOutcome::TimeLimit => "time_limit",
            RunOutcome::Interrupted => "interrupted",
            RunOutcome::Halted => "halted",
        }
    }

    /// The outcome whose key `key` is, as a results file gives it (`--show-results`, TODO 72)
    pub(crate) fn from_key(key: &str) -> Option<Self> {
        [RunOutcome::Completed, RunOutcome::TimeLimit, RunOutcome::Interrupted, RunOutcome::Halted].into_iter().find(|o| o.key() == key)
    }
}

/// A run's or a step's errors (TODO 109), as every frontend and report words them, one consolidated count with where each came from (the
/// owner, 2026-10-31): `3 errors (1 test + 1 seal + 1 WHEA 1C/0UC)`, the test's bad words, the seal's, and the hardware events WHEA
/// reported, its corrected and uncorrected when it has any; `0 errors (0 test + 0 seal + 0 WHEA)`; unsealed, `0 errors (0 test + 0 WHEA)`.
/// WHEA is in the total as it is in the verdict: TMR takes every WHEA hardware event (`whea.rs`), as any of them during a run is evidence
/// the overclock isn't stable. The tables keep each in a column of its own.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ErrorCounts {
    pub test: u64,
    pub seal: u64,
    pub whea: crate::whea::WheaCounts,
    /// The run is sealed, so the seal's part is shown, 0 or not
    pub sealed: bool,
}

impl ErrorCounts {
    /// Every error, the test's, the seal's and WHEA's: what the verdict fails on
    pub fn total(self) -> u64 {
        self.test + self.seal + self.whea.total
    }
}

impl fmt::Display for ErrorCounts {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let total = self.total();
        write!(f, "{total} error{} ({} test", if total == 1 { "" } else { "s" }, self.test)?;
        if self.sealed {
            write!(f, " + {} seal", self.seal)?;
        }
        write!(f, " + {} WHEA", self.whea.total)?;
        if self.whea.total > 0 {
            write!(f, " {}C/{}UC", self.whea.corrected, self.whea.uncorrected())?;
        }
        write!(f, ")")
    }
}

impl ProgressSnapshot {
    /// The run's memory errors so far, the running test's included
    pub fn errors(&self) -> ErrorCounts {
        self.counts(self.finished_errors + self.live_errors, self.finished_seal_errors + self.live_seal_errors)
    }

    /// The finished tests' memory errors, without the running test's
    pub fn errors_of_finished_tests(&self) -> ErrorCounts {
        self.counts(self.finished_errors, self.finished_seal_errors)
    }

    fn counts(&self, total: u64, seal: u64) -> ErrorCounts {
        ErrorCounts { test: total.saturating_sub(seal), seal, whea: self.whea, sealed: self.sealed }
    }
}

#[derive(Debug, Clone, Default)]
pub struct TestSummary {
    /// The step's 1-based position in the cycle (TODO 74)
    pub step: usize,
    /// Which of the plan's tests it ran: steps of one test share it
    pub test_index: usize,
    /// The test's config id (a TM5 import's test number)
    pub id: Option<String>,
    /// The step's name in reports, e.g. `Mem-SimpleV2-512_A (Test 12)`
    pub label: String,
    /// What the seal checks before its chunks found (TODO 74): not the test's errors
    pub seal_errors: u64,
    pub name: String,
    pub duration_ms: u128,
    /// The test's own time, its slowest thread's, which its speed divides by (TODO 90)
    pub timed_ms: f64,
    pub bytes_processed: u64,
    /// The operations its threads counted
    pub operations: u64,
    /// Passes over its extent the step's threads completed, the fewest and the most (threads on a time limit can differ), and what ended
    /// it: `"cycles"` (its cycle limit), `"time"` (its time limit) or `"stopped"` (errors=halt, Ctrl+C, or a test that ends without
    /// either). `None` for a step that didn't run.
    pub cycles_completed: (u32, u32),
    pub stopped_by: Option<&'static str>,
    /// The work around its test sequence, by operation (TODO 90): the seal's between the steps and around its chunks, its fills
    pub ops: crate::ops::OpTally,
    pub throughput_mib_s: f64,
    pub errors: u64,
    /// The test's failed checks, and of those the ones its rescans didn't reproduce (TODO 27): `errors` counts the bad words the rescans
    /// found, plus one for each not reproduced.
    pub alarms: u64,
    pub not_reproduced: u64,
    /// The bits that failed the step's own checks, and its seal checks' (TODO 97)
    pub failing_bits: crate::failing_bits::FailingBits,
    pub seal_failing_bits: crate::failing_bits::FailingBits,
    // Hardware errors WHEA reported to the OS while this test was running (all severities), and the subset the OS reported as corrected.
    // Tracked apart from `errors` because they are not thread-detected: see whea.rs.
    pub whea_total: u64,
    pub whea_corrected: u64,
    // Latency metrics (Some for latency tests, None for other tests)
    pub latency_samples: Option<u64>,
    pub latency_min_ns: Option<f64>,
    pub latency_p5_ns: Option<f64>,
    pub latency_p10_ns: Option<f64>,
    pub latency_p25_ns: Option<f64>,
    pub latency_p50_ns: Option<f64>,
    pub latency_p75_ns: Option<f64>,
    pub latency_p90_ns: Option<f64>,
    pub latency_p95_ns: Option<f64>,
    pub latency_p99_ns: Option<f64>,
    pub latency_p99_9_ns: Option<f64>,
    pub latency_spread: Option<f64>,
    /// A loaded latency test's latencies (TODO 117): its rows, each load's own, and the raw windows they came from. Its `latency_*` above
    /// are `None`: one P50 merged over every load would mean nothing. `None` for every other step
    pub loaded: Option<Box<crate::loaded::LoadedSummary>>,
    /// Each thread's part of the step, by thread (TODO 72); none for a step that didn't run
    pub threads: Vec<crate::results::ThreadStepRecord>,
}

/// The running test's figures, summed over the workers that have published.
#[derive(Debug, Clone, Default)]
pub struct LiveFigures {
    pub published: bool,
    pub bytes: u64,
    /// The running test's errors so far, the seal's checks before its chunks included, also `ProgressSnapshot::live_errors` until it
    /// finishes
    pub errors: u64,
    /// The seal's part of `errors` (TODO 109)
    pub seal_errors: u64,
    /// Since the test began: what its report divides, the ticker's and the window's figures
    pub bytes_per_sec: f64,
    /// Over the last seconds of the workers' own time (TODO 109): the window's chart's line, where a pass that ran apart shows only while
    /// it runs. A worker that publishes none (a seal stage) counts at its speed since the start.
    pub recent_bytes_per_sec: f64,
    /// A worker is in the pass that wraps each chunk in the seal, in a step planned for more than one (TODO 109)
    pub sealed_pass: bool,
    /// What the first worker not just testing is doing (TODO 74), e.g. "Checking seal": work a step does apart from its test, the seal's
    /// before and after it or across memory, a fill, a chain build. A sealed pass's per-chunk check and reseal name none (TODO 109).
    pub stage: Option<crate::tests::Stage>,
    /// Mem-Refresh's wait while it waits (`Stage::Waiting`, TODO 112): the most any worker has left, of its length
    pub wait: Option<WaitLeft>,
}

/// What's left of Mem-Refresh's wait between a pass's write and its check (`wait_ms`), of its length: the ticker's and the window's
/// countdown, not the run's
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WaitLeft {
    pub left: Duration,
    pub of: Duration,
}

impl WaitLeft {
    /// `0.4 s of 0.5 s left (wait_ms)`, `42 s of 50 s left (wait_ms)`, `00:29:12 of 00:30:00 left (wait_ms)`: the wait's length sets the
    /// unit for both, a tenth of a second under 10 s (the default is 500 ms), whole seconds under a minute, hours to seconds past it
    pub fn text(&self) -> String {
        let shown = |d: Duration| {
            if self.of < Duration::from_secs(10) {
                format!("{:.1} s", d.as_secs_f64())
            } else if self.of < Duration::from_secs(60) {
                format!("{} s", d.as_secs())
            } else {
                let secs = d.as_secs();
                format!("{:02}:{:02}:{:02}", secs / 3600, (secs % 3600) / 60, secs % 60)
            }
        };
        format!("{} of {} left (wait_ms)", shown(self.left), shown(self.of))
    }
}

/// Where the suite is, read at once (TODO 29): what the ticker shows, and what a test's report ends with. `ProgressTracker::snapshot` takes
/// it.
#[derive(Debug, Clone)]
pub struct ProgressSnapshot {
    /// Since the suite began (`begin_suite`), and its time limit
    pub runtime: Duration,
    pub time_limit: Option<Duration>,
    /// The cycle, 1-based (0 before the first), its limit and how long it has run
    pub cycle: u32,
    pub cycle_limit: Option<u32>,
    pub cycle_elapsed: Duration,
    /// Tests finished in this cycle, of the cycle's
    pub tests_done: u64,
    pub tests_per_cycle: u64,
    /// The errors of the tests finished, the whole run's, and what the running test has found so far, not yet in them (0 once it has
    /// finished): each the tests' and the seal's
    pub finished_errors: u64,
    pub live_errors: u64,
    /// The seal's part of each (TODO 109)
    pub finished_seal_errors: u64,
    pub live_seal_errors: u64,
    /// The run is sealed: its error counts have the seal's part
    pub sealed: bool,
    pub whea: crate::whea::WheaCounts,
    /// The test running, or the one that just finished
    pub test: Option<TestSnapshot>,
}

/// The running test, or the one that just finished, in a `ProgressSnapshot`.
#[derive(Debug, Clone)]
pub struct TestSnapshot {
    /// Its 1-based position in the cycle, and its name as the reports give it
    pub number: u64,
    pub name: String,
    pub elapsed: Duration,
    /// Its own time limit, when it has one
    pub time_limit: Option<Duration>,
    /// Its results are in (`finish_step`): its errors are then in `finished_errors`
    pub finished: bool,
    /// Whether it publishes live figures (`RunningTest::publishes`)
    pub publishes: bool,
    /// Its figures are the seal's work (TODO 109): a run-wide seal stage, or the seal's work before a step's test, resealing or checking
    /// that step's memory. Then the test's own figures start again from zero.
    pub sealing: bool,
    /// Its workers' last published figures
    pub live: LiveFigures,
}

impl Default for ProgressTracker {
    fn default() -> Self {
        Self::new()
    }
}

impl ProgressTracker {
    pub fn new() -> Self {
        let timeline = Arc::new(crate::timeline::Timeline::default());
        let whea = crate::whea::WheaMonitor::new();
        let _ = whea.timeline.set(Arc::clone(&timeline));
        Self {
            hardware: Mutex::default(),
            timeline,
            suite: OnceLock::new(),
            position: Mutex::new(Position {
                cycle: 0,
                cycle_start: Instant::now(),
                tests_done: 0,
                total_tests_done: 0,
                local_steps: None,
                test: None,
                errors: 0,
                seal_errors: 0,
            }),
            final_feeds: OnceLock::new(),
            // Inert until `whea.start()` is called by the runner — constructing a tracker must not have the side effect of opening an
            // event-log subscription.
            whea,
        }
    }

    fn position(&self) -> MutexGuard<'_, Position> {
        self.position.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// The console's detailed readings. Each line names its source.
    pub fn hardware_lines(&self) -> Vec<String> {
        self.hardware.lock().unwrap_or_else(std::sync::PoisonError::into_inner).lines()
    }

    /// True once the recorder can publish the suite's or calibration's setup state.
    pub fn has_started(&self) -> bool {
        self.suite.get().is_some()
    }

    /// The window's feed indicators and current CPU and DIMM temperatures, published by the same collector.
    pub fn hardware_view(&self) -> crate::frontend::HardwareView {
        let cache = self.hardware.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut view = self.final_feeds.get().unwrap_or(&cache.view).clone();
        view.check_time(Instant::now());
        // The writer may still finish syncing or report a failure after sensor sampling has ended.
        view.history = cache.view.history;
        view
    }

    pub(crate) fn set_history_status(&self, status: crate::hardware::HistoryStatus) {
        self.replace_history_status(status);
    }

    pub(crate) fn replace_history_status(&self, status: crate::hardware::HistoryStatus) -> crate::hardware::HistoryStatus {
        let mut hardware = self.hardware.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        std::mem::replace(&mut hardware.view.history, status)
    }

    pub(crate) fn save_observations(&self, result: &mut crate::results::TestRunResult) {
        let cache = self.hardware.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        cache.save(result);
        if let Some(finished) = self.final_feeds.get() {
            finished.save_reliability(result);
        } else {
            cache.view.at_end(Instant::now()).save_reliability(result);
        }
        drop(cache);
        result.failed_checks = self.timeline.summaries();
    }

    /// Make the initial recorder sample available at elapsed zero while the workload clock is stopped.
    pub(crate) fn prepare_suite(
        &self, cycle_limit: Option<u32>, time_limit: Option<Duration>, tests_per_cycle: u64, sealed: bool, workers: Arc<[TestProgress]>,
    ) {
        let _ = self.suite.set(SuitePlan { cycle_limit, time_limit, tests_per_cycle, sealed, workers: Mutex::new(workers) });
    }

    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn begin_suite(
        &self, start: Instant, cycle_limit: Option<u32>, time_limit: Option<Duration>, tests_per_cycle: u64, sealed: bool,
        workers: Arc<[TestProgress]>,
    ) {
        self.prepare_suite(cycle_limit, time_limit, tests_per_cycle, sealed, workers);
        self.timeline.begin(start);
    }

    pub(crate) fn between_allocations(&self) {
        let mut p = self.position();
        p.test = None;
        self.timeline.enter(crate::timeline::Place { cycle: p.cycle, ..Default::default() });
    }

    pub(crate) fn replace_workers(&self, new: Arc<[TestProgress]>) {
        if let Some(plan) = self.suite.get() {
            *plan.workers.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = new;
        }
    }

    pub(crate) fn start_new_cycle(&self, cycle_number: u32) {
        self.start_cycle_at(cycle_number, None);
    }

    pub(crate) fn start_cycle_at(&self, cycle_number: u32, local_steps: Option<(usize, usize)>) {
        let mut position = self.position();
        position.cycle = cycle_number;
        position.cycle_start = Instant::now();
        position.tests_done = 0;
        position.test = None;
        position.local_steps = local_steps;
        self.timeline.enter(crate::timeline::Place { cycle: cycle_number, ..Default::default() });
    }

    /// `number` is the test's 1-based position in the cycle; `time_limit` is the test's own duration limit, if it has one; `publishes` is
    /// whether the test reports live figures. Must be called before the test is dispatched: it zeroes the workers' live slots, which is
    /// only safe while they are idle.
    pub(crate) fn start_test(&self, number: usize, name: &str, start: Instant, time_limit: Option<Duration>, publishes: bool) {
        let mut position = self.position();
        self.timeline.enter(crate::timeline::Place {
            cycle: position.cycle,
            step: Some(number as u64),
            name: name.chars().take(96).collect(),
        });
        if let Some(plan) = self.suite.get() {
            for slot in plan.workers.lock().unwrap_or_else(std::sync::PoisonError::into_inner).iter() {
                slot.reset();
            }
        }
        position.test = Some(RunningTest {
            number: number.saturating_sub(position.local_steps.map_or(0, |(offset, _)| offset)) as u64,
            name: name.to_string(),
            start,
            time_limit,
            publishes,
            finished: false,
            sealing: false,
        });
    }

    /// Whether the running test's figures are the seal's work from now (TODO 109): `true` for a run-wide seal stage, and for the seal's
    /// work before a step's test; `false` once that test starts, when its workers' figures start again from zero, so the seal's bytes and
    /// time aren't the test's. Only while the workers are idle between work items, as `start_test`.
    pub(crate) fn set_sealing(&self, sealing: bool) {
        let mut position = self.position();
        if !sealing && let Some(plan) = self.suite.get() {
            for slot in plan.workers.lock().unwrap_or_else(std::sync::PoisonError::into_inner).iter() {
                slot.reset();
            }
        }
        if let Some(test) = position.test.as_mut() {
            test.sealing = sealing;
        }
    }

    /// Record a finished step's errors, its test's and the seal's (the checks before its chunks and before it), reported by its workers'
    /// results.
    pub(crate) fn finish_step(&self, errors: u64, seal_errors: u64, measured: bool) {
        let mut position = self.position();
        self.timeline.enter(crate::timeline::Place { cycle: position.cycle, ..Default::default() });
        if measured {
            position.tests_done += 1;
            position.total_tests_done += 1;
        }
        position.errors += errors + seal_errors;
        position.seal_errors += seal_errors;
        if let Some(test) = position.test.as_mut() {
            test.finished = true;
        }
    }

    /// Errors the seal found outside a finished step (TODO 74): a final seal check's, or the check before a step that halted the run.
    /// Counted for the run, no test finished; where they were is the final summary's to say (its Errors by Step table).
    pub(crate) fn add_seal_errors(&self, errors: u64) {
        let mut position = self.position();
        position.errors += errors;
        position.seal_errors += errors;
    }

    /// Finished tests in the complete run, excluding skipped sweep points.
    pub(crate) fn total_tests_done(&self) -> u64 {
        self.position().total_tests_done
    }

    /// The errors of every finished step, the tests' and the seal's, and the run's WHEA events (TODO 109)
    pub(crate) fn errors(&self) -> ErrorCounts {
        let whea = self.whea.counts();
        let position = self.position();
        let sealed = self.suite.get().is_some_and(|plan| plan.sealed);
        ErrorCounts { test: position.errors.saturating_sub(position.seal_errors), seal: position.seal_errors, whea, sealed }
    }

    /// The suite is over: the monitor thread makes its frontend's last call (`ticks_done`) and exits. There is no final ticker line,
    /// because the final summary reports the same figures.
    pub(crate) fn finish(&self) {
        let cache = self.hardware.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        self.final_feeds.get_or_init(|| cache.view.at_end(Instant::now()));
    }

    pub(crate) fn is_finished(&self) -> bool {
        self.final_feeds.get().is_some()
    }

    /// Where the suite is now, or `None` before it has begun: one read of the position, under its lock, and of the workers' live figures.
    /// The running test's live errors are 0 once its results are in, as they are then in `finished_errors`.
    pub fn snapshot(&self) -> Option<ProgressSnapshot> {
        let plan = self.suite.get()?;
        let position = self.position();

        // The running test's figures, while there is one. After it finishes they stay readable until the next test starts, but its errors
        // are then in `position.errors` instead.
        let test = position.test.as_ref().map(|test| TestSnapshot {
            number: test.number,
            name: test.name.clone(),
            elapsed: test.start.elapsed(),
            time_limit: test.time_limit,
            finished: test.finished,
            publishes: test.publishes,
            sealing: test.sealing,
            live: live_figures(&plan.workers.lock().unwrap_or_else(std::sync::PoisonError::into_inner)),
        });
        let live = test.as_ref().filter(|test| !test.finished);
        let (live_errors, live_seal_errors) = live.map_or((0, 0), |test| (test.live.errors, test.live.seal_errors));
        Some(ProgressSnapshot {
            runtime: self.timeline.elapsed(),
            time_limit: plan.time_limit,
            cycle: position.cycle,
            cycle_limit: plan.cycle_limit,
            cycle_elapsed: position.cycle_start.elapsed(),
            tests_done: position.tests_done,
            tests_per_cycle: position.local_steps.map_or(plan.tests_per_cycle, |(_, n)| n as u64),
            finished_errors: position.errors,
            live_errors,
            finished_seal_errors: position.seal_errors,
            live_seal_errors,
            sealed: plan.sealed,
            whea: self.whea.counts(),
            test,
        })
    }

    /// What WHEA reported since the last call, one line each: they name the failing component, which is what tells a marginal DIMM from a
    /// marginal NIC. The monitor thread's poll queues them (`whea.rs`).
    pub fn take_whea_descriptions(&self) -> Vec<String> {
        self.whea.take_pending()
    }
}

/// Sum the workers' last published figures. Workers publish at most every 250 ms, at a cycle boundary of their own loop, so this lags the
/// work by up to one publish.
fn live_figures(workers: &[TestProgress]) -> LiveFigures {
    let mut live = LiveFigures {
        stage: workers
            .iter()
            .map(|slot| crate::tests::Stage::from_u8(slot.stage.load(Ordering::Relaxed)))
            .find(|&stage| stage != crate::tests::Stage::Testing),
        ..Default::default()
    };
    for slot in workers {
        let ms = slot.last_update_ms.load(Ordering::Relaxed);
        if ms == 0 {
            continue; // this worker has not published yet
        }
        let bytes = slot.bytes_processed.load(Ordering::Relaxed);
        live.published = true;
        live.bytes += bytes;
        live.errors += slot.errors_found.load(Ordering::Relaxed);
        live.seal_errors += slot.seal_errors_found.load(Ordering::Relaxed);
        // Each worker's own average since the test began, as of its publish. Summing these rather than dividing the summed bytes by the
        // wall clock keeps the rate from sagging between publishes.
        let since_start = bytes as f64 * 1000.0 / ms as f64;
        live.bytes_per_sec += since_start;
        let recent = f64::from_bits(slot.recent_bytes_per_sec.load(Ordering::Relaxed));
        live.recent_bytes_per_sec += if recent > 0.0 { recent } else { since_start };
        live.sealed_pass |= slot.sealed_pass.load(Ordering::Relaxed);
    }
    if live.stage == Some(crate::tests::Stage::Waiting) {
        let most = |of: fn(&TestProgress) -> &std::sync::atomic::AtomicU64| {
            Duration::from_millis(workers.iter().map(|slot| of(slot).load(Ordering::Relaxed)).max().unwrap_or(0))
        };
        live.wait = Some(WaitLeft { left: most(|slot| &slot.wait_left_ms), of: most(|slot| &slot.wait_ms) });
    }
    live
}

/// The engine's monitor thread while a suite runs (TODO 29): every 500 ms it drains what WHEA queued, then hands `fe` its tick, which the
/// CLI draws its ticker on; when the suite is over, `fe`'s last call. The WHEA drain is the engine's, whatever the frontend draws.
pub(crate) fn monitor(
    progress: Arc<ProgressTracker>, fe: Arc<dyn Frontend>, halt_after: Option<u64>,
    first_error: Option<Arc<crate::run_notifications::FirstError>>,
) {
    let mut halting = false;
    loop {
        thread::sleep(Duration::from_millis(500));

        // Drain any WHEA events the OS queued for us. Costs a single zero-timeout wait on a local event handle when nothing has happened,
        // so it is safe to do on every 500ms tick — the descriptions are cached and only printed when the frontend draws (TODO 63).
        progress.whea.poll();

        let first = first_error.as_deref().filter(|first| first.pending());
        let snapshot = if first.is_some() || (halt_after.is_some() && !halting) { progress.snapshot() } else { None };
        if let (Some(first), Some(snapshot)) = (first, snapshot.as_ref()) {
            first.observe(snapshot.errors(), snapshot.runtime);
        }

        // errors=halt:N (TODO 106): here, one place on one thread, never in the tests. The count is the verdict's, the WHEA events just
        // polled included, as the ticker shows it; the run stops at the step's next check, so at about N
        if let Some(limit) = halt_after
            && !halting
            && let Some(errors) = halt_due(snapshot.as_ref(), limit)
        {
            halting = true;
            log::error!(target: crate::logfile::SHOWN_TARGET, "🛑 {errors} errors, errors=halt:{limit}'s count: halting the run");
            crate::runner::request_halt();
        }

        if progress.is_finished() {
            break;
        }
        fe.tick(&progress);
    }
    // The poll above ran on this tick, so the frontend gets everything the OS queued until now
    fe.ticks_done(&progress);
}

/// The run's errors when they have reached `limit`, `errors=halt:N`'s count: every error the verdict fails on (`ErrorCounts::total`), the
/// running test's included
fn halt_due(snapshot: Option<&ProgressSnapshot>, limit: u64) -> Option<u64> {
    snapshot.map(|s| s.errors().total()).filter(|&errors| errors >= limit)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::Stage;

    /// TODO 106: errors=halt:N's count is every error the verdict fails on, the tests' (the running one's live errors too), the seal's
    /// and WHEA's; the halt is due at N and past it, not before, and not without a suite
    #[test]
    fn a_halt_is_due_at_the_count_the_verdict_fails_on() {
        let snapshot = |finished: u64, live: u64, whea: u64| ProgressSnapshot {
            runtime: Duration::ZERO,
            time_limit: None,
            cycle: 1,
            cycle_limit: None,
            cycle_elapsed: Duration::ZERO,
            tests_done: 0,
            tests_per_cycle: 1,
            finished_errors: finished,
            live_errors: live,
            finished_seal_errors: 1,
            live_seal_errors: 0,
            sealed: true,
            whea: crate::whea::WheaCounts { total: whea, ..Default::default() },
            test: None,
        };
        assert_eq!(halt_due(Some(&snapshot(3, 2, 0)), 5), Some(5), "the running test's live errors count");
        assert_eq!(halt_due(Some(&snapshot(3, 1, 0)), 5), None, "one short");
        assert_eq!(halt_due(Some(&snapshot(3, 1, 1)), 5), Some(5), "a WHEA error counts");
        assert_eq!(halt_due(Some(&snapshot(30, 0, 0)), 5), Some(30), "past the count, the count the line says");
        assert_eq!(halt_due(None, 1), None, "no suite yet");
    }

    /// TODO 109: the chart's speed sums the workers' speeds over their last seconds, a worker that publishes none (a seal stage)
    /// counting at its speed since the start, and one worker in its sealed pass marks the test's; the speed since the start is apart
    #[test]
    fn the_recent_speed_sums_the_workers_and_stands_in_for_none() {
        let workers = [TestProgress::new(), TestProgress::new()];
        for worker in &workers {
            worker.bytes_processed.store(1000, Ordering::Relaxed);
            worker.last_update_ms.store(1000, Ordering::Relaxed);
        }
        workers[0].recent_bytes_per_sec.store(500.0f64.to_bits(), Ordering::Relaxed);
        workers[1].sealed_pass.store(true, Ordering::Relaxed);
        let live = live_figures(&workers);
        assert_eq!((live.bytes_per_sec, live.recent_bytes_per_sec, live.sealed_pass), (2000.0, 1500.0, true));
        workers[1].reset();
        let live = live_figures(&workers);
        assert_eq!((live.recent_bytes_per_sec, live.sealed_pass), (500.0, false), "a reset slot hasn't published");
    }

    /// A snapshot as a frontend reads it (TODO 29): nothing before the suite begins; while a test runs, the figures and errors of its
    /// workers that have published, live, apart from the finished tests' errors; once its results are in, its errors with the finished
    /// tests' and none live, its figures still readable until the next test starts.
    #[test]
    fn a_snapshot_has_a_tests_errors_live_until_its_results_are_in() {
        let ago = |secs: u64| Instant::now().checked_sub(Duration::from_secs(secs)).expect("a clock that has run a minute");
        let progress = ProgressTracker::new();
        assert!(progress.snapshot().is_none(), "before the suite begins");
        let workers: Arc<[TestProgress]> = Arc::from([TestProgress::new(), TestProgress::new()]);
        progress.begin_suite(ago(60), Some(2), Some(Duration::from_secs(600)), 4, true, Arc::clone(&workers));
        progress.start_new_cycle(1);
        progress.start_test(3, "Mem-StuckBit256", ago(5), Some(Duration::from_secs(60)), true);
        // The first worker has published 3 errors in 1 MiB half a second in; the second, checking the seal, nothing yet, so its errors
        // aren't read
        workers[0].bytes_processed.store(1 << 20, Ordering::Relaxed);
        workers[0].errors_found.store(3, Ordering::Relaxed);
        workers[0].seal_errors_found.store(1, Ordering::Relaxed);
        workers[0].last_update_ms.store(500, Ordering::Relaxed);
        workers[1].errors_found.store(5, Ordering::Relaxed);
        workers[1].set_stage(Stage::CheckingSeal);

        let running = progress.snapshot().expect("the suite has begun");
        assert_eq!(
            (running.cycle, running.cycle_limit, running.time_limit, running.tests_done, running.tests_per_cycle),
            (1, Some(2), Some(Duration::from_secs(600)), 0, 4)
        );
        assert_eq!((running.finished_errors, running.live_errors, running.whea.total), (0, 3, 0));
        assert_eq!(running.errors(), ErrorCounts { test: 2, seal: 1, whea: Default::default(), sealed: true }, "the seal's part apart");
        assert_eq!(running.errors().to_string(), "3 errors (2 test + 1 seal + 0 WHEA)");
        let test = running.test.as_ref().expect("a test is running");
        assert_eq!(
            (test.number, test.name.as_str(), test.time_limit, test.finished, test.publishes),
            (3, "Mem-StuckBit256", Some(Duration::from_secs(60)), false, true)
        );
        assert!(
            running.runtime >= Duration::from_secs(60) && (Duration::from_secs(5)..running.runtime).contains(&test.elapsed),
            "the suite's time and the test's own: {:?}, {:?}",
            running.runtime,
            test.elapsed
        );
        assert_eq!(
            (test.live.published, test.live.bytes, test.live.errors, test.live.stage),
            (true, 1 << 20, 3, Some(Stage::CheckingSeal))
        );
        assert_eq!(test.live.bytes_per_sec, 2.0 * (1 << 20) as f64, "1 MiB in half a second");

        progress.finish_step(2, 1, true);
        let finished = progress.snapshot().expect("the suite has begun");
        assert_eq!((finished.tests_done, finished.finished_errors, finished.live_errors, finished.finished_seal_errors), (1, 3, 0, 1));
        progress.add_seal_errors(4);
        assert_eq!(
            progress.snapshot().map(|s| s.errors().to_string()).as_deref(),
            Some("7 errors (2 test + 5 seal + 0 WHEA)"),
            "a final check's"
        );
        let test = finished.test.as_ref().expect("the test that finished");
        assert_eq!((test.finished, test.live.errors), (true, 3));
    }

    #[test]
    fn recorder_startup_can_write_at_zero_without_consuming_the_workload_duration() {
        let progress = ProgressTracker::new();
        progress.prepare_suite(Some(1), Some(Duration::from_secs(1)), 1, false, Arc::from([]));
        assert_eq!(progress.snapshot().unwrap().runtime, Duration::ZERO);
        assert_eq!(progress.timeline.observation().0.run_ms, None);
        let start = Instant::now().checked_sub(Duration::from_secs(2)).unwrap();
        progress.timeline.begin(start);
        assert!(progress.snapshot().unwrap().runtime >= Duration::from_secs(2));
        assert!(progress.timeline.observation().0.run_ms.unwrap() >= 2000);
    }

    /// TODO 109: the errors' one form: the total, WHEA's in it, then its parts, the seal's in a sealed run, WHEA's split when it has any;
    /// one error singular
    #[test]
    fn errors_are_the_total_then_its_parts() {
        let whea = |total, corrected| crate::whea::WheaCounts { total, corrected };
        let count = |test, seal, whea, sealed| ErrorCounts { test, seal, whea, sealed }.to_string();
        assert_eq!(
            [
                count(0, 0, whea(0, 0), true),
                count(1, 0, whea(0, 0), true),
                count(1, 1, whea(1, 1), true),
                count(3, 0, whea(2, 0), false),
                count(0, 0, whea(0, 0), false)
            ],
            [
                "0 errors (0 test + 0 seal + 0 WHEA)",
                "1 error (1 test + 0 seal + 0 WHEA)",
                "3 errors (1 test + 1 seal + 1 WHEA 1C/0UC)",
                "5 errors (3 test + 2 WHEA 0C/2UC)",
                "0 errors (0 test + 0 WHEA)"
            ]
        );
    }

    /// TODO 112: while Mem-Refresh waits, the live figures say the most any worker has left of its wait, and nothing once it checks; the
    /// countdown's unit follows the wait's length, the default 500 ms in tenths of a second
    #[test]
    fn a_refresh_wait_shows_the_most_time_left_of_its_length() {
        let workers: Vec<TestProgress> = (0..3).map(|_| TestProgress::new()).collect();
        for (slot, ms) in workers.iter().zip([300, 450, 0]) {
            slot.set_stage(Stage::Waiting);
            slot.wait_left_ms.store(ms, Ordering::Relaxed);
            slot.wait_ms.store(500, Ordering::Relaxed);
        }
        let wait = live_figures(&workers).wait.expect("a wait");
        assert_eq!(
            (wait, wait.text().as_str()),
            (WaitLeft { left: Duration::from_millis(450), of: Duration::from_millis(500) }, "0.5 s of 0.5 s left (wait_ms)")
        );
        let text = |left, of| WaitLeft { left: Duration::from_millis(left), of: Duration::from_millis(of) }.text();
        assert_eq!(text(380, 500), "0.4 s of 0.5 s left (wait_ms)");
        assert_eq!(text(41_700, 50_000), "41 s of 50 s left (wait_ms)");
        assert_eq!(text(1_752_000, 1_800_000), "00:29:12 of 00:30:00 left (wait_ms)");
        for slot in &workers {
            slot.set_stage(Stage::Verifying);
        }
        assert_eq!((live_figures(&workers).stage, live_figures(&workers).wait), (Some(Stage::Verifying), None));
    }

    /// TODO 109: the seal's work before a step's test publishes as the test's figures, marked the seal's; once the test starts, the
    /// figures start again from zero and are the test's
    #[test]
    fn the_seal_before_a_steps_test_has_figures_of_its_own() {
        let progress = ProgressTracker::new();
        let workers: Arc<[TestProgress]> = Arc::from([TestProgress::new()]);
        progress.begin_suite(Instant::now(), None, None, 4, true, Arc::clone(&workers));
        progress.start_new_cycle(1);
        progress.start_test(2, "Mem-MovingInv256", Instant::now(), None, true);
        progress.set_sealing(true);
        workers[0].set_stage(Stage::Resealing);
        workers[0].bytes_processed.store(64 << 20, Ordering::Relaxed);
        workers[0].last_update_ms.store(10, Ordering::Relaxed);
        let test = progress.snapshot().and_then(|s| s.test).expect("a test is running");
        assert_eq!((test.sealing, test.live.published, test.live.bytes, test.live.stage), (true, true, 64 << 20, Some(Stage::Resealing)));

        progress.set_sealing(false);
        let test = progress.snapshot().and_then(|s| s.test).expect("a test is running");
        assert_eq!((test.sealing, test.live.published, test.live.bytes, test.live.stage), (false, false, 0, None), "the test's, from zero");
    }
}
