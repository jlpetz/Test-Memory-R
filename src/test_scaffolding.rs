//! Shared, zero-cost scaffolding for the loop-owning correctness tests.
//!
//! This is **not** an orchestrator (that mistake — a generic `TestPattern` trait + `run_interleaved_test()` — was tried and deleted
//! 2026-04-13 because
//! `#[target_feature]` does not propagate through trait/closure calls and SIMD silently dropped to baseline). Instead `TestRunner` is a bag
//! of bookkeeping utilities the test composes while owning its entire hot inner loop.
//!
//! Every method here runs **between** chunks/blocks, never inside the SIMD loop: they are simple field reads/writes that inline trivially.
//! The hot path stays byte-identical to the hand-written v1 tests — only the surrounding boilerplate (extent sizing, block prep,
//! timer/cycle loop, shutdown checks, throttled progress, error-mode dispatch, `TestStats` construction) moves in here.
//!
//! See TODO #19 Part A for the design and the three-tier execution model.

use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use crate::ErrorMode;
use crate::runner::{AllocationBlock, SHUTDOWN_REQUESTED};
use crate::tests::{Stage, TestAction, TestBlock, TestMemoryConfig, TestProgress, TestStats, TestTiming};

/// The window the chart's speed is taken over, of the test's own time (TODO 109): long enough that a publish's whole chunks average out,
/// short enough that a pass that runs apart, a sealed first pass or a change of speed, shows as it happens rather than lingering in the
/// average from the start
const RECENT_MS: u64 = 3000;
/// Publishes come at least 250 ms apart, so this many reach back past `RECENT_MS`
const RECENT_LEN: usize = 16;

/// A test's last publishes, (its own ms, bytes), for its speed over the last `RECENT_MS` (TODO 109). In the worker's progress slot
/// (`TestProgress::recent`), not the runner: the runner sits in every kernel's frame, and its 280 bytes there cost two kernels' hot loops
/// a reload (Mem-Sequence 512's, SimpleV2 512's strided). Its worker alone pushes, so it needs no lock: relaxed atomics, plain loads and
/// stores on x86, which keep the slot `Sync` without `unsafe`; `reset` comes between tests, when the worker is idle.
#[derive(Debug)]
pub(crate) struct Recent {
    /// A ring, the newest at `next - 1`
    at: [(AtomicU64, AtomicU64); RECENT_LEN],
    next: AtomicUsize,
    len: AtomicUsize,
    /// The bytes done when the clock started, the window's start while the publishes don't reach back `RECENT_MS`
    start_bytes: AtomicU64,
}

impl Recent {
    pub(crate) const fn new(start_bytes: u64) -> Self {
        Recent {
            at: [const { (AtomicU64::new(0), AtomicU64::new(0)) }; RECENT_LEN],
            next: AtomicUsize::new(0),
            len: AtomicUsize::new(0),
            start_bytes: AtomicU64::new(start_bytes),
        }
    }

    /// Empty, the window starting again from `start_bytes`
    pub(crate) fn reset(&self, start_bytes: u64) {
        self.next.store(0, Ordering::Relaxed);
        self.len.store(0, Ordering::Relaxed);
        self.start_bytes.store(start_bytes, Ordering::Relaxed);
    }

    /// A publish at `ms` of the test's own time with `bytes` done: the speed in bytes/s since the newest publish at least `RECENT_MS`
    /// before it, or since the clock started while there is none (the ring's oldest once it is full). 0 when no time has passed. A time
    /// before the last publish's is the clock restarted (`restart_clock`, before any bytes are counted), which starts the window again.
    pub(crate) fn push(&self, ms: u64, bytes: u64) -> f64 {
        let entry = |k: usize| (self.at[k].0.load(Ordering::Relaxed), self.at[k].1.load(Ordering::Relaxed));
        let (mut next, mut len) = (self.next.load(Ordering::Relaxed), self.len.load(Ordering::Relaxed));
        if len > 0 && ms < entry((next + RECENT_LEN - 1) % RECENT_LEN).0 {
            self.reset(0);
            (next, len) = (0, 0);
        }
        let mut from = (0, self.start_bytes.load(Ordering::Relaxed));
        for k in 1..=len {
            let (at_ms, at_bytes) = entry((next + RECENT_LEN - k) % RECENT_LEN);
            if ms.saturating_sub(at_ms) >= RECENT_MS || k == RECENT_LEN {
                from = (at_ms, at_bytes);
                break;
            }
        }
        self.at[next].0.store(ms, Ordering::Relaxed);
        self.at[next].1.store(bytes, Ordering::Relaxed);
        self.next.store((next + 1) % RECENT_LEN, Ordering::Relaxed);
        self.len.store((len + 1).min(RECENT_LEN), Ordering::Relaxed);
        match ms.checked_sub(from.0) {
            Some(span) if span > 0 => bytes.saturating_sub(from.1) as f64 * 1000.0 / span as f64,
            _ => 0.0,
        }
    }
}

/// Per-test bookkeeping shared by the loop-owning v1 tests.
///
/// Construct with [`TestRunner::new`], which also returns the test's extent as a [`TestBlock`] (kept as a local in the test, so the test
/// can hold it while calling `&mut self` methods on the runner).
pub struct TestRunner<'a> {
    test_name: &'static str,
    action: TestAction,
    thread_id: usize,
    error_mode: ErrorMode,
    timing: &'a TestTiming,
    progress: Option<&'a TestProgress>,

    /// The test's chunk, resolved once from its extent (TODO 76). Every chunk is exactly this, spread evenly over the extent (`chunks`).
    chunk: usize,
    start: Instant,
    /// The work around the test sequence, by operation (TODO 90)
    ops: crate::ops::OpTally,
    /// The part of it inside the clock (the first cycle's seal checks and reseals, a sealed step's per-chunk fill): left out of the test's
    /// time when it finishes
    inside: Duration,
    cycle: u32,
    total_error_count: u64,
    total_bytes_processed: usize,
    last_progress_update: Instant,

    /// The seal as this step runs it (TODO 74), and the extent, which its kernels index from
    seal: crate::seal::SealStep,
    seal_base: *mut u64,
    seal_words: usize,
    /// Bad words the seal checks before chunks found: not this test's errors, but they halt it
    seal_errors: u64,
    /// Another thread halted the step on an error in memory this test shares (the page exchange, TODO 28): finishing leaves the extent
    /// as it is, as a halt here does
    kept: bool,
    /// Samples since the last check (`check_due`)
    since_check: u32,
    /// The passes or samples between checks, which keeps them about `CHECK_INTERVAL` apart (`check`)
    every: u32,
    /// When the last check read the clock
    last_check: Instant,
}

/// What a step covers on one thread, for log lines: the bytes, the extent asked for, and the chunks (Mem-Random's are RNG iterations,
/// not these byte ranges; the page exchange's, tiles)
fn layout_text(test_name: &str, covered: usize, asked: usize, chunk: usize) -> String {
    use crate::test_memory::{ChunkSpread, describe_chunks, describe_tiles, size_str};
    let chunks = if crate::exchange::is_exchange(test_name) {
        describe_tiles(covered, chunk)
    } else {
        describe_chunks(ChunkSpread::new(covered, chunk))
    };
    format!("{} (extent {}), {chunks}", size_str(covered), size_str(asked))
}

/// The step's line (TODO 105): what it covers on each thread, sized as `TestRunner::new` sizes it from the thread's span, the threads
/// that share a layout counted together: "Running Mem-SimpleV2-Auto on 6 threads, each 2.00 GiB (extent ...), ..."; a planned latency
/// step's measurers alone, over their own block, and how many sit out (TODO 119): "Running Lat-DRAM-Read-Clean on 1 of 4 threads, ...;
/// 3 sit out"
pub fn step_line(name: &str, test_name: &str, config: &TestMemoryConfig, span_bytes: &[usize]) -> String {
    if test_name == crate::tests::SLEEP_TEST {
        return format!("Running {name} with {} sleeping worker(s), no test memory traffic", span_bytes.len());
    }
    let mut groups: Vec<(String, usize)> = Vec::new();
    let mut sat_out = 0;
    for (thread, &memory) in span_bytes.iter().enumerate() {
        let Some(config) = config.as_planned(thread) else {
            sat_out += 1;
            continue;
        };
        let text = match crate::test_memory::resolve_layout(&config, test_name, memory) {
            Some((covered, spread)) => layout_text(test_name, covered, config.calculate_extent_size(test_name, memory), spread.chunk()),
            None => "no memory".to_string(),
        };
        match groups.iter_mut().find(|(t, _)| *t == text) {
            Some((_, n)) => *n += 1,
            None => groups.push((text, 1)),
        }
    }
    let all = span_bytes.len();
    let threads = all - sat_out;
    let (s, each) = if threads == 1 && sat_out == 0 {
        ("", "")
    } else if threads == 1 {
        ("s", "")
    } else {
        ("s", "each ")
    };
    let on = if sat_out == 0 { threads.to_string() } else { format!("{threads} of {all}") };
    let line = match groups.as_slice() {
        [(text, _)] => format!("Running {name} on {on} thread{s}, {each}{text}"),
        _ => {
            let parts: Vec<String> = groups.iter().map(|(text, n)| format!("{n} on {text}")).collect();
            format!("Running {name} on {on} threads: {}", parts.join("; "))
        }
    };
    match sat_out {
        0 => line,
        1 => format!("{line}; 1 sits out"),
        n => format!("{line}; {n} sit out"),
    }
}

/// About how far apart a bandwidth or latency test's checks come (`TestRunner::check`, TODO 105 (2)): a stop or a time limit waits up to
/// about twice it. The samples don't depend on it, and the progress publishes every 250 ms whatever it is.
pub const CHECK_INTERVAL: Duration = Duration::from_millis(10);

/// The most passes or samples between two checks: far past what `CHECK_INTERVAL` holds of the shortest pass (4 KiB)
const MAX_EVERY: u32 = 1 << 24;

/// The passes or samples between checks after one came `since` the last (TODO 105 (2)): twice as many while they come under half
/// `CHECK_INTERVAL` apart, half as many past twice it, else the same. From one, it settles within a few milliseconds on any machine,
/// one whose clock costs a microsecond a read too (a VM's can): checks counted by size, every 1 MiB, would cost such an L1 test a third.
fn next_every(every: u32, since: Duration) -> u32 {
    if since < CHECK_INTERVAL / 2 {
        every.saturating_mul(2).min(MAX_EVERY)
    } else if since > CHECK_INTERVAL * 2 {
        (every / 2).max(1)
    } else {
        every
    }
}

/// The passes a bandwidth test runs before its next check: `every`, and no more than the cycle limit leaves after `cycle`, so a step
/// stops there exactly. Past the limit (a minimum duration keeps it going), `every`.
fn passes_before(every: u32, cycle: u32, cycles: Option<u32>) -> u32 {
    match cycles {
        Some(max) if cycle < max => every.min(max - cycle),
        _ => every,
    }
}

/// The extent a test of this config covers on these blocks: the first bytes of the thread's span (TODO 76), at least one granule when there
/// is memory. Also the worker's view of what a step that never takes the seal will overwrite (TODO 74).
pub fn test_extent<'a>(blocks: &'a [AllocationBlock], config: &TestMemoryConfig, test_name: &str) -> (TestBlock<'a>, usize) {
    let total_allocated: usize = blocks.iter().map(|b| b.buffer.size()).sum();
    let extent_size = config.calculate_extent_size(test_name, total_allocated);
    let mut extent = crate::test_memory::extent(blocks, extent_size);
    if extent.test_size == 0 && total_allocated > 0 {
        extent = crate::test_memory::extent(blocks, crate::test_memory::GRANULE);
    }
    (extent, extent_size)
}

impl<'a> TestRunner<'a> {
    /// Size the extent and the chunk, and start the timers.
    ///
    /// Returns `(runner, extent)`: the first bytes of the thread's span (TODO 76).
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        blocks: &'a [AllocationBlock], thread_id: usize, error_mode: ErrorMode, timing: &'a TestTiming, config: &'a TestMemoryConfig,
        progress: Option<&'a TestProgress>, test_name: &'static str, action: TestAction,
    ) -> (Self, TestBlock<'a>) {
        // The extent is the first `extent_size` bytes of the thread's span (TODO 76).
        let (extent, extent_size) = test_extent(blocks, config, test_name);
        if extent.test_size > extent_size {
            log::error!("{}: extent of {} bytes is below 4 KiB; testing 4 KiB instead", test_name, extent_size);
        }
        let total_test_size = extent.test_size;
        let chunk = config.calculate_chunk_size(test_name, total_test_size);

        // This test's failed checks, counted from here by the verifies' cold path (TODO 27)
        crate::tests::reset_rescan_counts();
        let now = Instant::now();
        let runner = TestRunner {
            test_name,
            action,
            thread_id,
            error_mode,
            timing,
            progress,
            chunk,
            start: now,
            ops: Default::default(),
            inside: Duration::ZERO,
            cycle: 0,
            total_error_count: 0,
            total_bytes_processed: 0,
            last_progress_update: now,
            seal: config.seal,
            seal_base: extent.ptr as *mut u64,
            seal_words: extent.test_size / 8,
            seal_errors: 0,
            kept: false,
            since_check: 0,
            every: 1,
            last_check: now,
        };
        // The untimed setup a latency or bandwidth test does before `restart_clock`, for the ticker
        match action {
            TestAction::Latency => runner.set_stage(Stage::BuildingPointerChain),
            _ if test_name.starts_with("Spd-") => runner.set_stage(Stage::FillingMemory),
            _ => {}
        }

        // Log the registration name (carries the `_A` auto-dispatch suffix and distinguishes registrations that share one test fn, e.g.
        // Mem-StuckBit-Flush128); fall back to the fn's baked-in name. Sizing above still keys off `test_name` — do not swap that. At
        // debug: the coordinator logs the step's one line from the same sizes (`step_line`, TODO 105: on EC2 each line cost ~1.8 ms,
        // one after another, which staggered the threads' starts)
        if log::log_enabled!(log::Level::Debug) {
            let log_name = config.display_name.as_deref().unwrap_or(test_name);
            log::debug!("[Thread {}] Running {} on {}", thread_id, log_name, layout_text(test_name, total_test_size, extent_size, chunk));
        }
        (runner, extent)
    }

    /// The chunks of an extent `len` bytes long: each exactly the test's chunk (or the extent, when it is shorter), spread evenly from 0 to
    /// `len` (TODO 76). The test converts the byte offsets to its own element/operation units.
    #[inline]
    pub fn chunks(&self, len: usize) -> crate::test_memory::ChunkSpread {
        crate::test_memory::ChunkSpread::new(len, self.chunk)
    }

    /// Half-chunks over the first half of an extent, for tests that copy it to the second half: `chunks(len)` halved, on a 2 KiB granule.
    #[inline]
    pub fn half_chunks(&self, len: usize) -> crate::test_memory::ChunkSpread {
        crate::test_memory::ChunkSpread::with_granule(len / 2, self.chunk.min(len) / 2, crate::test_memory::GRANULE / 2)
    }

    /// The test's chunk in bytes, for tests whose chunks aren't byte ranges (Mem-Random's are batches of random reads).
    #[inline]
    pub fn chunk_bytes(&self) -> usize {
        self.chunk
    }

    /// Start the clock again, leaving out what came before, with no record of it. A test with setup to leave out says what it was:
    /// `setup_done`. Call it before counting any bytes.
    #[inline]
    pub fn restart_clock(&mut self) {
        self.set_stage(Stage::Testing);
        let now = Instant::now();
        self.start = now;
        self.inside = Duration::ZERO;
        self.last_progress_update = now;
        self.last_check = now;
    }

    /// Setup since the clock started is done (TODO 90): recorded as `op` over `bytes`, and the clock starts again, so it counts toward
    /// neither the test's time nor its throughput. A fill (Mem-Random's, a bandwidth test's first touch) or a latency test's chain build.
    #[inline]
    pub fn setup_done(&mut self, op: crate::ops::Op, bytes: u64) {
        self.ops.add(op, self.start.elapsed(), bytes);
        self.restart_clock();
    }

    /// Run `f`, setup inside the test's clock (TODO 90): recorded as `op` over `bytes` and left out of the test's time, as a sealed step's
    /// per-chunk fill. Two clock reads a call, so for per-chunk work, not per word.
    #[inline]
    pub fn untimed<R>(&mut self, op: crate::ops::Op, bytes: u64, f: impl FnOnce() -> R) -> R {
        let at = Instant::now();
        let r = f();
        let time = at.elapsed();
        self.ops.add(op, time, bytes);
        self.inside += time;
        r
    }

    /// Whether this step wraps each chunk in the seal (TODO 74): `check_seal` before the test works it, `reseal` after.
    #[inline]
    pub fn seal_wrap(&self) -> bool {
        self.seal.wrap
    }

    /// Check the seal on bytes `[start, start + len)` of the extent before the test works them (TODO 74); a no-op unless the step wraps,
    /// and after the step's first cycle. Bad words count as seal errors, not the test's, and halt it under `errors=halt`.
    ///
    /// Only the first cycle: a later one finds the chunks as the test left them, so a test that runs many cycles of its own (a duration)
    /// pays for the wrap once, and its extent is resealed once, when it finishes.
    ///
    /// The guard, every chunk, is inlined; the work, a chunk's worth of the seal kernel, is a call. It names no stage, nor does
    /// `reseal`: through a sealed pass the ticker shows the test, not one thread's moment around a chunk (the owner, TODO 109).
    #[inline(always)]
    pub fn check_seal(&mut self, start: usize, len: usize) {
        if self.seal.wrap && self.cycle <= 1 {
            self.check_seal_chunk(start, len);
        }
    }

    #[inline(never)]
    fn check_seal_chunk(&mut self, start: usize, len: usize) {
        let at = Instant::now();
        let (from, to) = (start / 8, (start + len) / 8);
        // SAFETY: the range is inside the extent, which the test is about to work
        self.seal_errors += unsafe { self.seal.kernel.check(self.seal_base, from, to, "seal check before") };
        // The seal's work, not the test's (TODO 90)
        let time = at.elapsed();
        self.ops.add(crate::ops::Op::SealCheck, time, len as u64);
        self.inside += time;
    }

    /// Check the seal on `len` bytes at `ptr`, in another thread's span: a tile's first claim in the page exchange (TODO 28), which
    /// `check_seal` can't take, as it indexes from this thread's extent. In any cycle, as a tile's first claim of the step comes when it
    /// comes; a no-op unless the step wraps. Bad words count as seal errors, as `check_seal`'s.
    ///
    /// Returns the bad words it found, for the caller to say whose memory they were in. Like `check_seal`, it names no stage.
    ///
    /// # Safety
    /// `ptr..ptr + len` must be readable and held by this thread (the exchange's claim protocol), 64 B aligned and a whole number of 64 B.
    #[inline(never)]
    pub unsafe fn check_seal_of(&mut self, ptr: *const u64, len: usize) -> u64 {
        if !self.seal.wrap {
            return 0;
        }
        let at = Instant::now();
        // SAFETY: the caller's
        let found = unsafe { self.seal.kernel.check(ptr, 0, len / 8, "seal check before") };
        self.seal_errors += found;
        let time = at.elapsed();
        self.ops.add(crate::ops::Op::SealCheck, time, len as u64);
        self.inside += time;
        found
    }

    /// Another thread halted the step on an error in memory this test shares (the page exchange, TODO 28): finishing leaves the extent as
    /// it is, so the bad words stay where they were found, for a look after the run.
    pub fn keep_memory(&mut self) {
        self.kept = true;
    }

    /// Reseal bytes `[start, start + len)` of the extent once the test is done with them (TODO 74); a no-op unless the step wraps, and
    /// after its first cycle (see `check_seal`, which splits the same way).
    #[inline(always)]
    pub fn reseal(&mut self, start: usize, len: usize) {
        if self.seal.wrap && self.cycle <= 1 {
            self.reseal_chunk(start, len);
        }
    }

    #[inline(never)]
    fn reseal_chunk(&mut self, start: usize, len: usize) {
        let at = Instant::now();
        // SAFETY: as `check_seal`
        unsafe { self.seal.kernel.fill(self.seal_base, start / 8, (start + len) / 8) };
        let time = at.elapsed();
        self.ops.add(crate::ops::Op::SealFill, time, len as u64);
        self.inside += time;
    }

    /// Name what the worker is doing, for the ticker.
    #[inline]
    pub fn set_stage(&self, stage: Stage) {
        if let Some(progress) = self.progress {
            progress.set_stage(stage);
        }
    }

    /// What's left of a wait, of its length, for the ticker (Mem-Refresh's, TODO 112)
    pub fn set_wait(&self, left: Duration, of: Duration) {
        if let Some(progress) = self.progress {
            progress.wait_left_ms.store(left.as_millis() as u64, Ordering::Relaxed);
            progress.wait_ms.store(of.as_millis() as u64, Ordering::Relaxed);
        }
    }

    /// Increment and return the new cycle number. Call at the top of each outer cycle.
    #[inline]
    pub fn begin_cycle(&mut self) -> u32 {
        self.cycle += 1;
        self.cycle
    }

    /// Whether a latency test's check is due (TODO 105 (2)): after `every` samples, which `check` keeps about `CHECK_INTERVAL` apart,
    /// and at the cycle limit (a latency test's cycle is a sample), which reads no clock, so a step stops there exactly.
    #[inline]
    pub fn check_due(&mut self) -> bool {
        self.since_check += 1;
        if self.since_check >= self.every || self.timing.cycles == Some(self.cycle) {
            self.since_check = 0;
            return true;
        }
        false
    }

    /// The passes a bandwidth test runs as one loop before its next check (TODO 105 (2), `passes_before`)
    #[inline]
    pub fn passes_to_check(&self) -> u32 {
        passes_before(self.every, self.cycle, self.timing.cycles)
    }

    /// A bandwidth test's `passes` passes of `pass_bytes` each are done: counted, then checked (`check`). Whether the step stops.
    #[inline(never)]
    pub fn passes_done(&mut self, passes: u32, pass_bytes: usize) -> bool {
        self.cycle = self.cycle.saturating_add(passes);
        self.total_bytes_processed = self.total_bytes_processed.saturating_add(passes as usize * pass_bytes);
        self.check()
    }

    /// The check of a bandwidth or latency test (TODO 105 (2)): one clock read for the progress, the time limit and the next interval
    /// (`next_every`), and the stop flag. Whether the step stops.
    #[inline(never)]
    pub fn check(&mut self) -> bool {
        let now = Instant::now();
        self.every = next_every(self.every, now.duration_since(self.last_check));
        self.last_check = now;
        self.publish_progress(self.cycle, now);
        // The count is a u32: stop where the passes or samples before the next check (`MAX_EVERY` at most) could run it past the top, where
        // a bandwidth step's count stuck at 4294967295 and a latency step's wrapped to 0 (an L1 bandwidth step of two minutes got there)
        if self.cycle > u32::MAX - MAX_EVERY {
            log::info!(
                "[Thread {}] {}: stopped at {} passes or samples, as many as a step counts",
                self.thread_id,
                self.test_name,
                self.cycle
            );
            return true;
        }
        self.shutdown_requested() || !self.timing.should_continue(self.cycle, now.duration_since(self.start).as_secs() as u32)
    }

    /// Accumulate processed bytes (called per block, between chunks).
    #[inline]
    pub fn add_bytes(&mut self, n: usize) {
        self.total_bytes_processed = self.total_bytes_processed.saturating_add(n);
    }

    #[inline]
    pub fn bytes_processed(&self) -> usize {
        self.total_bytes_processed
    }

    /// Fold this cycle's error count into the running total. Call once at cycle end.
    #[inline]
    pub fn commit_cycle_errors(&mut self, cycle_errors: u64) {
        self.total_error_count += cycle_errors;
    }

    /// Error-mode dispatch for a mid-chunk error check.
    ///
    /// - `Panic`: panics immediately (debug builds / strict runs).
    /// - `Halt`: returns `true` when `cycle_errors > 0` so the test can break its own (possibly labeled) loop and `finish_aborted`.
    /// - `Log`: returns `false` (errors already logged in the hot loop).
    #[inline]
    pub fn should_halt(&self, cycle_errors: u64) -> bool {
        let cycle_errors = cycle_errors + self.seal_errors;
        if cycle_errors == 0 {
            return false;
        }
        match self.error_mode {
            ErrorMode::Panic => {
                panic!("{}: {} memory errors detected in cycle {} (see logs above)", self.test_name, cycle_errors, self.cycle)
            }
            ErrorMode::Halt => true,
            // errors=halt:N's stop is the monitor's, never a test's (TODO 106)
            ErrorMode::Log | ErrorMode::HaltAfter(_) => false,
        }
    }

    /// Cooperative shutdown check (Relaxed, between chunks — never in the SIMD loop).
    #[inline]
    pub fn shutdown_requested(&self) -> bool {
        SHUTDOWN_REQUESTED.load(Ordering::Relaxed)
    }

    /// Throttled (250 ms) progress publish at the end of a cycle. No-op if no progress sink.
    ///
    /// Out of line, it and `update_progress_in_cycle`, as LLVM had them until the publish grew (TODO 109): inlined at each chunk's end,
    /// their bookkeeping took registers from the kernels' loops (stuck-bit 512, stride and sequence each gained a reload). A call a chunk.
    #[inline(never)]
    pub fn update_progress(&mut self) {
        self.publish_progress(self.cycle, Instant::now());
    }

    /// The same from inside a cycle, between chunks: the current cycle isn't complete yet.
    #[inline(never)]
    pub fn update_progress_in_cycle(&mut self) {
        self.publish_progress(self.cycle.saturating_sub(1), Instant::now());
    }

    #[inline]
    fn publish_progress(&mut self, cycles_completed: u32, now: Instant) {
        if let Some(progress) = self.progress
            && now.duration_since(self.last_progress_update).as_millis() >= 250
        {
            progress.cycles_completed.store(cycles_completed, Ordering::Relaxed);
            progress.bytes_processed.store(self.total_bytes_processed as u64, Ordering::Relaxed);
            progress.errors_found.store(self.total_error_count + self.seal_errors, Ordering::Relaxed);
            progress.seal_errors_found.store(self.seal_errors, Ordering::Relaxed);
            // The test's own time, as its report's speed takes it (TODO 109): without the seal's work around its chunks and its setup,
            // whose bytes aren't the test's. Over the wall clock, a sealed test's first cycle, where every chunk is checked and resealed,
            // drew a flat line low and the rest climbing toward the speed. At least 1: 0 is "nothing published yet".
            let timed = now.duration_since(self.start).saturating_sub(self.inside);
            let timed_ms = (timed.as_millis() as u64).max(1);
            progress.last_update_ms.store(timed_ms, Ordering::Relaxed);
            // The chart's line, the speed over its last seconds, and whether this pass is the sealed one of a step that makes more
            let recent = progress.recent.push(timed_ms, self.total_bytes_processed as u64);
            progress.recent_bytes_per_sec.store(recent.to_bits(), Ordering::Relaxed);
            let sealed_pass = self.seal.wrap && self.cycle <= 1 && self.timing.cycles != Some(1);
            progress.sealed_pass.store(sealed_pass, Ordering::Relaxed);
            self.last_progress_update = now;
        }
    }

    /// Timing/cycle gate. `true` => run another cycle.
    #[inline]
    pub fn should_continue(&self) -> bool {
        let elapsed_secs = self.start.elapsed().as_secs() as u32;
        self.timing.should_continue(self.cycle, elapsed_secs)
    }

    /// A step that wrapped its chunks in the seal reseals its whole extent as it finishes when it ran past its first cycle (TODO 74,
    /// `check_seal`), or was cut short (`aborted`), which can leave a chunk it was working unsealed. Returns the test's time, taken before,
    /// without its setup (TODO 90).
    ///
    /// Not when an error halts it: the bad words stay in memory as the test found them, for a look after the run, and the run stops at this
    /// step anyway.
    fn reseal_extent(&mut self, aborted: bool, cycle_errors: u64) -> std::time::Duration {
        let timed = self.start.elapsed().saturating_sub(self.inside);
        let own = matches!(self.error_mode, ErrorMode::Halt) && self.total_error_count + cycle_errors + self.seal_errors > 0;
        let halted = own || self.kept;
        if own {
            log::info!(
                "[Thread {}] {}: halted on an error, so the extent keeps what the test found (no reseal)",
                self.thread_id,
                self.test_name
            );
        } else if self.kept {
            log::info!(
                "[Thread {}] {}: another thread halted the step on an error in memory they share, so the extent keeps what the test left (no \
                 reseal)",
                self.thread_id,
                self.test_name
            );
        }
        if self.seal.wrap && (self.cycle > 1 || aborted) && !halted {
            self.set_stage(Stage::Resealing);
            let at = Instant::now();
            // SAFETY: the extent the test has just finished with
            unsafe { self.seal.kernel.fill(self.seal_base, 0, self.seal_words) };
            // After the test's time: the seal's work, on its own record (TODO 90)
            self.ops.add(crate::ops::Op::SealFill, at.elapsed(), (self.seal_words * 8) as u64);
            self.set_stage(Stage::Testing);
        }
        timed
    }

    /// Build `TestStats` for a mid-cycle abort (Halt on error, or shutdown). `error_count = running total + this cycle's errors`,
    /// `stopped_by_time_limit = false`.
    #[inline]
    pub fn finish_aborted(&mut self, cycle_errors: u64, total_operations: u64) -> TestStats {
        let timed = Some(self.reseal_extent(true, cycle_errors));
        let rescans = crate::tests::rescan_counts();
        TestStats {
            name: self.test_name,
            action: self.action,
            bytes_processed: self.total_bytes_processed,
            timed,
            thread_id: self.thread_id,
            error_count: self.total_error_count + cycle_errors,
            total_operations,
            cycles_completed: self.cycle,
            cycles_planned: self.timing.cycles,
            stopped_by_time_limit: false,
            seal_errors: self.seal_errors,
            alarms: rescans.alarms,
            not_reproduced: rescans.not_reproduced,
            ops: self.ops,
        }
    }

    /// Build `TestStats` for a normal completion (timing/cycle limit reached).
    /// Assumes the final cycle's errors were already folded via `commit_cycle_errors`.
    #[inline]
    pub fn finish_completed(&mut self, total_operations: u64) -> TestStats {
        let timed = Some(self.reseal_extent(false, 0));
        let rescans = crate::tests::rescan_counts();
        TestStats {
            name: self.test_name,
            action: self.action,
            bytes_processed: self.total_bytes_processed,
            timed,
            thread_id: self.thread_id,
            error_count: self.total_error_count,
            total_operations,
            cycles_completed: self.cycle,
            cycles_planned: self.timing.cycles,
            stopped_by_time_limit: self.timing.cycles.is_none_or(|limit| self.cycle < limit),
            seal_errors: self.seal_errors,
            alarms: rescans.alarms,
            not_reproduced: rescans.not_reproduced,
            ops: self.ops,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// TODO 105 (2): the checks keep about 10 ms apart: the count doubles while they come under 5 ms apart, up to its cap, halves past
    /// 20 ms, to one at least, and stays between; a bandwidth test runs that many passes, but never past its cycle limit.
    #[test]
    fn checks_keep_about_ten_milliseconds_apart() {
        let ms = Duration::from_millis;
        assert_eq!([ms(0), ms(4), ms(5), ms(20), ms(21), ms(500)].map(|since| next_every(64, since)), [128, 128, 64, 64, 32, 32]);
        assert_eq!((next_every(MAX_EVERY, ms(1)), next_every(1, ms(100))), (MAX_EVERY, 1));
        let mut every = 1;
        for _ in 0..24 {
            every = next_every(every, Duration::from_nanos(62 * u64::from(every)));
        }
        assert!((1 << 17..=1 << 18).contains(&every), "an L1 pass of 62 ns settles at 5-20 ms of passes: {every}");
        assert_eq!([None, Some(10), Some(100), Some(3)].map(|cycles| passes_before(64, 3, cycles)), [64, 7, 64, 64]);
        assert_eq!(passes_before(64, 0, Some(1)), 1, "cycles=1 is one pass");
    }

    /// A bandwidth or latency step stops before its count of passes or samples, a u32, can pass the top, however much of its time is
    /// left: at a check within `MAX_EVERY` of it, so the passes or samples up to the next check can't stick a bandwidth step's count at
    /// the top (it saturated) or wrap a latency step's (in a test build, an overflow panic)
    #[test]
    fn a_step_stops_before_its_count_passes_the_top() {
        use crate::runner::test_support::{KIB, Region};
        use crate::tests::{ChunkMode, ExtentMode};
        let region = Region::new(&[64 * KIB]);
        let config = TestMemoryConfig::new(ExtentMode::Absolute { size_bytes: 4 * KIB }, ChunkMode::Whole)
            .with_timing(TestTiming::duration_only(3600));
        let runner = |name, action| TestRunner::new(&region.blocks, 0, ErrorMode::Log, &config.timing, &config, None, name, action).0;

        // A bandwidth step: MAX_EVERY short of the top it goes on, its last batch reaches the top, and there it stops, an hour left
        let mut bandwidth = runner("Spd-L1-Read-Auto", TestAction::Read);
        bandwidth.cycle = u32::MAX - MAX_EVERY;
        assert!(!bandwidth.check(), "MAX_EVERY short of the top, the step goes on");
        bandwidth.every = MAX_EVERY;
        let passes = bandwidth.passes_to_check();
        assert!(bandwidth.passes_done(passes, 4 * KIB), "at the top, the step stops");
        let stats = bandwidth.finish_completed(0);
        assert_eq!((stats.cycles_completed, stats.bytes_processed), (u32::MAX, MAX_EVERY as usize * 4 * KIB));

        // A latency step, a sample a cycle: its check after MAX_EVERY samples comes at the top, and stops it
        let mut latency = runner("Lat-L1-Read", TestAction::Latency);
        latency.cycle = u32::MAX - MAX_EVERY;
        latency.every = MAX_EVERY;
        loop {
            latency.begin_cycle();
            if latency.check_due() && latency.check() {
                break;
            }
        }
        assert_eq!(latency.cycle, u32::MAX);
    }

    /// TODO 105: a step logs one line, not one a thread; threads whose spans give the same layout are counted together, in the order they
    /// come, and a thread with no memory says so
    #[test]
    fn a_step_has_one_line_its_threads_counted_by_layout() {
        use crate::tests::{ChunkMode, ExtentMode};
        const MIB: usize = 1024 * 1024;
        let config = TestMemoryConfig::new(ExtentMode::FullAllocation, ChunkMode::Absolute { size_bytes: 4 * MIB });
        let line = |spans: &[usize]| step_line("Mem-SimpleV2-Auto_A", "Mem-SimpleV2-Auto", &config, spans);
        assert_eq!(line(&[8 * MIB; 3]), "Running Mem-SimpleV2-Auto_A on 3 threads, each 8 MiB (extent 8 MiB), 2 x 4 MiB chunks, overlap 0");
        assert_eq!(line(&[8 * MIB]), "Running Mem-SimpleV2-Auto_A on 1 thread, 8 MiB (extent 8 MiB), 2 x 4 MiB chunks, overlap 0");
        assert_eq!(
            line(&[8 * MIB, 4 * MIB, 8 * MIB, 0]),
            "Running Mem-SimpleV2-Auto_A on 4 threads: 2 on 8 MiB (extent 8 MiB), 2 x 4 MiB chunks, overlap 0; 1 on 4 MiB (extent 4 MiB), \
             1 x 4 MiB chunks, overlap 0; 1 on no memory"
        );
    }

    /// TODO 119: a planned latency step's line counts its measurers alone, over their plan's block, and the threads that sit out
    #[test]
    fn a_planned_steps_line_counts_its_measurers_and_who_sits_out() {
        use crate::measure::{Plan, Record, Role};
        use crate::tests::{ChunkMode, ExtentMode};
        const MIB: usize = 1024 * 1024;
        let record = Record {
            threads: "clean".to_string(),
            cores: "ranked".to_string(),
            measurers: 1,
            per_l3: 1,
            per_core: 1,
            placement: vec![crate::measure::Measurer { thread: 0, cpu: Some(0), block_bytes: Some(4 * MIB as u64) }],
            block_bytes: Some(4 * MIB as u64),
            l2_bytes: None,
            l3_share_estimated: None,
            target: None,
            target_unmet: false,
        };
        let plan = |roles: Vec<Role>| {
            let mut config = TestMemoryConfig::new(ExtentMode::Absolute { size_bytes: MIB }, ChunkMode::Whole);
            config.measure = Some(std::sync::Arc::new(Plan { allocated: vec![8 << 20; roles.len()], roles, record: record.clone() }));
            config
        };
        let one = plan(vec![Role::Measures { extent: Some(4 * MIB) }, Role::SitsOut, Role::SitsOut, Role::SitsOut]);
        assert_eq!(
            step_line("Lat-DRAM-Read-Clean", "ReadLatency", &one, &[8 * MIB; 4]),
            "Running Lat-DRAM-Read-Clean on 1 of 4 threads, 4 MiB (extent 4 MiB), 1 x 4 MiB chunks, overlap 0; 3 sit out"
        );
        let two = plan(vec![Role::Measures { extent: None }, Role::SitsOut, Role::Measures { extent: None }]);
        assert_eq!(
            step_line("Lat-L2-Read", "ReadLatency", &two, &[8 * MIB; 3]),
            "Running Lat-L2-Read on 2 of 3 threads, each 1 MiB (extent 1 MiB), 1 x 1 MiB chunks, overlap 0; 1 sits out"
        );
    }

    /// TODO 109: the chart's speed is the last `RECENT_MS` of the test's own time: the average from the start until the publishes reach
    /// that far back, then the newest window, so a fast first pass shows for its own time and goes, where the average from the start kept
    /// it for the whole step
    #[test]
    fn the_recent_speed_is_the_last_seconds_of_the_tests_own_time() {
        let recent = Recent::new(0);
        // 2 bytes a ms for 2 s, then 1 byte a ms; a publish every 250 ms
        let bytes_at = |ms: u64| if ms <= 2000 { 2 * ms } else { 4000 + (ms - 2000) };
        let mut speeds = Vec::new();
        for k in 1..=40 {
            let ms = 250 * k;
            speeds.push((ms, recent.push(ms, bytes_at(ms))));
        }
        let at = |ms: u64| speeds.iter().find(|&&(m, _)| m == ms).unwrap().1;
        assert_eq!(at(1000), 2000.0, "under 3 s in: since the clock started");
        assert_eq!(at(3000), 5000.0 * 1000.0 / 3000.0, "3 s in: still since the clock started, the fast 2 s and the slow 1 s");
        assert_eq!(at(6000), 1000.0, "past the change by 3 s: the new speed alone");
        assert_eq!(at(10_000), 1000.0, "and on, with the ring full");
        assert!(at(4000) > 1000.0 && at(4000) < 2000.0, "inside the window, a mix");
    }

    /// A window starts at the clock, from the bytes done then, and needs time; the clock restarting (`restart_clock`, its time going
    /// back) starts it again
    #[test]
    fn a_window_starts_at_the_clock_and_needs_time() {
        let recent = Recent::new(500);
        assert_eq!(recent.push(1000, 1500), 1000.0);
        assert_eq!(Recent::new(0).push(0, 10), 0.0);
        recent.push(5000, 9000);
        assert_eq!(recent.push(250, 100), 400.0, "restarted: since the new clock's start");
    }
}
