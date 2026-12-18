use std::collections::HashMap;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Barrier};
use std::thread;
use std::time::{Duration, Instant};

use crate::cpu_topology::get_numa_node_for_cpu;
use crate::failing_bits::FailingBits;
use crate::latency_tests::LatencyTestStats;
use crate::runner::{TestFunction, ThreadPriority};
use crate::seal::SealKernel;
use crate::tests::{Stage, TestMemoryConfig, TestProgress};
use crate::{AllocationBlock, ErrorMode};

/// A worker thread's CPU assignment: `(thread_id, logical_cpu, numa_node)`.
pub type CpuAssignment = (usize, usize, u32);

#[derive(Debug)]
pub enum WorkItem {
    RunTest {
        test_name: &'static str, // Keep as static throughout
        test_func: TestFunction,
        test_config: Box<TestMemoryConfig>, // Boxed: the variant would otherwise be ~300 bytes against a unit `Shutdown`
        error_mode: ErrorMode,
        barrier: Arc<Barrier>,
        /// Where the step is in the run, for its error lines: `step 7 (Test 12, Mem-SimpleV2-512_A), cycle 2`
        context: String,
    },
    /// Before a step in a sealed run, the seal work between steps (TODO 74, `seal_before_step`): its own dispatch, so the step's time
    /// doesn't include it.
    SealBeforeStep {
        test_name: &'static str,
        test_config: Box<TestMemoryConfig>,
        barrier: Arc<Barrier>,
        context: String,
    },
    /// A run-wide seal stage over the worker's whole span (TODO 74).
    Seal {
        op: SealOp,
        kernel: SealKernel,
        barrier: Arc<Barrier>,
        /// As `RunTest`'s, e.g. `cycle 2`
        context: String,
    },
    Shutdown,
}

/// The seal's run-wide stages (TODO 74).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SealOp {
    /// Seal all of memory, at a cycle's start.
    SealAll,
    /// Check all of memory still holds the seal, at a cycle's end.
    FinalCheck,
}

// Result from worker thread for standard tests
#[derive(Debug)]
pub struct WorkResult {
    pub thread_id: usize,
    pub total_bytes: u64,
    /// The worker's time on the item, setup included
    pub elapsed: Duration,
    /// The test's own time (`TestStats::timed`): without setup it restarts its clock after, such as a Bench-Verify's fill (TODO 90). The
    /// step's throughput divides by the longest; `None` when the test didn't run.
    pub timed: Option<Duration>,
    pub total_errors: u64,
    pub total_operations: u64,                   // Add operations tracking from runner.rs
    pub cycles_completed: u32,                   // Cycles completed (from last block processed)
    pub cycle_limit: Option<u32>,                // Planned cycles (None = unlimited)
    pub stopped_by_time_limit: bool,             // True if stopped due to time limit
    pub latency_stats: Option<LatencyTestStats>, // Set for latency tests - includes percentiles
    /// Bad words the seal checks found during the step: before its chunks, or before a step that never takes the seal overwrote them (TODO
    /// 74). For a final check, its errors.
    pub seal_errors: u64,
    /// The test's failed checks, and those its rescans didn't reproduce (`TestStats`, TODO 27)
    pub alarms: u64,
    pub not_reproduced: u64,
    /// The bits that failed the test's own checks, and the seal's (TODO 97)
    pub failing_bits: FailingBits,
    pub seal_failing_bits: FailingBits,
    /// It sat the step out (TODO 119, `measure::Role::SitsOut`): ran nothing, so its cycles count for nothing
    pub idle: bool,
    /// The work around the test, by operation (TODO 90): for a seal stage, the stage itself
    pub ops: crate::ops::OpTally,
}

impl WorkResult {
    /// A thread that sat a latency step out (TODO 119): nothing run, nothing touched, no cycles
    fn idle(thread_id: usize, elapsed: Duration) -> Self {
        WorkResult {
            thread_id,
            total_bytes: 0,
            elapsed,
            timed: None,
            total_errors: 0,
            total_operations: 0,
            cycles_completed: 0,
            cycle_limit: None,
            stopped_by_time_limit: false,
            latency_stats: None,
            seal_errors: 0,
            alarms: 0,
            not_reproduced: 0,
            failing_bits: FailingBits::default(),
            seal_failing_bits: FailingBits::default(),
            ops: crate::ops::OpTally::default(),
            idle: true,
        }
    }
}

// Thread pool worker context
pub struct WorkerContext {
    pub thread_id: usize,
    pub cpu_id: usize,
    pub allocated_blocks: Vec<AllocationBlock>,
    pub receiver: Receiver<WorkItem>,
    pub result_sender: Sender<WorkResult>,
    /// Every worker's live-progress slot; this worker publishes into `live[thread_id]`.
    pub live: Arc<[TestProgress]>,
    /// In a sealed run, the first bytes of the span that don't hold the seal: what the steps that never take it have written since the last
    /// reseal (TODO 74). All of it until the first seal.
    pub unsealed: usize,
}

// Thread pool for persistent workers
pub struct ThreadPool {
    workers: Vec<thread::JoinHandle<Vec<AllocationBlock>>>,
    senders: Vec<Sender<WorkItem>>,
    cpu_assignments: Vec<CpuAssignment>, // (thread_id, logical_cpu, numa_node)
    live: Arc<[TestProgress]>,
    /// Each thread's span in bytes, by thread_id: what the coordinator sizes a step's line from (TODO 105)
    span_bytes: Vec<usize>,
    /// How each worker's start went, by thread_id (TODO 7): what the run's Workers line says
    starts: Vec<WorkerStart>,
}

/// How a worker's start went (TODO 7): its pinning, `None` when pinning is off, else the CPU it took or why not; and its priority
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkerStart {
    pub thread_id: usize,
    pub cpu_id: usize,
    pub pinned: Option<Result<usize, String>>,
    pub priority: Result<(), String>,
}

impl ThreadPool {
    pub fn new(
        mut thread_blocks: HashMap<usize, Vec<AllocationBlock>>, pin_threads: bool, thread_priority: ThreadPriority, thread_count: usize,
        cpu_list: Option<&[usize]>, timeline: &Arc<crate::timeline::Timeline>,
    ) -> (Self, Receiver<WorkResult>) {
        let (result_sender, result_receiver) = channel();
        let mut senders = Vec::new();
        let mut workers = Vec::new();
        let mut cpu_assignments = Vec::new();
        let mut span_bytes = Vec::new();
        let (start_sender, start_receiver) = channel();

        // Get CPU assignments from provided list or calculate
        let cpu_list_final: Vec<usize> = if let Some(list) = cpu_list { list.to_vec() } else { (0..thread_count).collect() };

        // One live-progress slot per worker, indexed by thread_id. They outlive every test, so the progress ticker can read the running
        // test's figures while its workers publish them.
        let live: Arc<[TestProgress]> = (0..cpu_list_final.len().min(thread_count)).map(|_| TestProgress::new()).collect();

        // Create persistent worker threads
        for (thread_id, &cpu_id) in cpu_list_final.iter().enumerate().take(thread_count) {
            let (work_sender, work_receiver) = channel();
            senders.push(work_sender.clone());
            let numa_node = get_numa_node_for_cpu(cpu_id);
            cpu_assignments.push((thread_id, cpu_id, numa_node));

            // Take ownership of this thread's blocks
            let blocks = thread_blocks.remove(&thread_id).unwrap_or_default();
            span_bytes.push(blocks.iter().map(|b| b.buffer.size()).sum());

            let result_sender = result_sender.clone();
            let live = Arc::clone(&live);
            let start_sender = start_sender.clone();
            let timeline = Arc::clone(timeline);

            let handle = thread::spawn(move || {
                crate::timeline::bind(timeline, thread_id);
                // Pin thread to CPU once at creation
                let pinned = pin_threads.then(|| crate::runner::pin_thread_to_cpu_with_config(thread_id, cpu_id, pin_threads));
                match &pinned {
                    Some(Ok(actual_cpu)) => {
                        log::debug!("Thread {} pinned to CPU {}", thread_id, actual_cpu);
                        // SAFETY: the current thread's pseudo-handle, needing no closing
                        let thread_handle = unsafe { windows::Win32::System::Threading::GetCurrentThread() };
                        let _ = crate::runner::set_thread_ideal_processor_ex(thread_handle, *actual_cpu as u32);
                    }
                    Some(Err(e)) => log::warn!("Thread {} pinning failed: {}", thread_id, e),
                    None => {}
                }

                let priority = thread_priority.apply();
                if let Err(e) = &priority {
                    log::warn!("Thread {} priority not set: {}", thread_id, e);
                }
                // The pool waits for every worker's, so the run's Workers line says how all of them started
                let _ =
                    start_sender.send(WorkerStart { thread_id, cpu_id, pinned: pinned.map(|r| r.map_err(|e| e.to_string())), priority });

                let mut context = WorkerContext {
                    thread_id,
                    cpu_id,
                    allocated_blocks: blocks,
                    receiver: work_receiver,
                    result_sender,
                    live,
                    unsealed: usize::MAX,
                };

                // Worker loop - process work items until shutdown
                worker_thread_loop(&mut context);

                // Return the allocated blocks when thread exits
                context.allocated_blocks
            });

            workers.push(handle);
        }

        // Each worker's start, in thread order: a worker that never reports (it panicked as it started) is left out after the wait
        drop(start_sender);
        let mut starts: Vec<WorkerStart> =
            (0..workers.len()).map_while(|_| start_receiver.recv_timeout(std::time::Duration::from_secs(30)).ok()).collect();
        starts.sort_by_key(|start| start.thread_id);
        (ThreadPool { workers, senders, cpu_assignments, live, span_bytes, starts }, result_receiver)
    }

    pub fn get_cpu_assignments(&self) -> &[CpuAssignment] {
        &self.cpu_assignments
    }

    /// Each thread's span in bytes, by thread_id
    pub fn span_bytes(&self) -> &[usize] {
        &self.span_bytes
    }

    /// How each worker's start went, by thread_id
    pub fn starts(&self) -> &[WorkerStart] {
        &self.starts
    }

    /// The workers' live-progress slots, for the progress ticker. Reset one only while no test is running.
    pub fn live_progress(&self) -> Arc<[TestProgress]> {
        Arc::clone(&self.live)
    }

    pub fn execute_test(
        &self,
        test_name: &'static str, // Must be static for WorkItem
        test_func: &TestFunction,
        test_config: &TestMemoryConfig,
        error_mode: ErrorMode,
        context: &str,
    ) {
        let thread_count = self.senders.len();
        let barrier = Arc::new(Barrier::new(thread_count));
        // The page exchange's workers share one step (TODO 28): its tiles, claims and barrier, with each worker's node; the coherence
        // storm's, its lines; the loaded latency tests', their roles, phase word and pace and the loaders' counts (TODO 117)
        let shared;
        let nodes = || self.cpu_assignments.iter().map(|&(_, _, node)| node).collect();
        let test_config = if test_name.starts_with("Spd-Indexed-") {
            shared = TestMemoryConfig {
                indexed_start: Some(Arc::new(crate::bandwidth_tests::indexed::Start::new(thread_count))),
                ..test_config.clone()
            };
            &shared
        } else if crate::exchange::is_exchange(test_name) {
            shared = TestMemoryConfig { exchange: Some(Arc::new(crate::exchange::Step::new(nodes()))), ..test_config.clone() };
            &shared
        } else if test_name == crate::storm::TEST_NAME {
            shared = TestMemoryConfig { storm: Some(Arc::new(crate::storm::Step::new(nodes(), test_config))), ..test_config.clone() };
            &shared
        } else if crate::loaded::is_loaded(test_name) {
            let step = crate::loaded::Step::new(test_name, &self.cpu_assignments, test_config);
            shared = TestMemoryConfig { loaded: Some(Arc::new(step)), ..test_config.clone() };
            &shared
        } else {
            test_config
        };

        // Send work to all threads
        for sender in &self.senders {
            let work_item = WorkItem::RunTest {
                test_name, // Already &'static str
                test_func: test_func.clone(),
                test_config: Box::new(test_config.clone()),
                error_mode,
                barrier: Arc::clone(&barrier),
                context: context.to_string(),
            };

            if sender.send(work_item).is_err() {
                log::error!("Failed to send work to thread");
            }
        }
    }

    /// The seal work before a step, on every worker (TODO 74); each sends one `WorkResult`.
    pub fn execute_seal_before_step(&self, test_name: &'static str, test_config: &TestMemoryConfig, context: &str) {
        let barrier = Arc::new(Barrier::new(self.senders.len()));
        for sender in &self.senders {
            let work_item = WorkItem::SealBeforeStep {
                test_name,
                test_config: Box::new(test_config.clone()),
                barrier: Arc::clone(&barrier),
                context: context.to_string(),
            };
            if sender.send(work_item).is_err() {
                log::error!("Failed to send work to thread");
            }
        }
    }

    /// Run a seal stage on every worker's span (TODO 74); each sends one `WorkResult`.
    pub fn execute_seal(&self, op: SealOp, kernel: SealKernel, context: &str) {
        let barrier = Arc::new(Barrier::new(self.senders.len()));
        for sender in &self.senders {
            let work_item = WorkItem::Seal { op, kernel, barrier: Arc::clone(&barrier), context: context.to_string() };
            if sender.send(work_item).is_err() {
                log::error!("Failed to send work to thread");
            }
        }
    }

    // Modified shutdown to return assignments along with blocks
    pub fn shutdown(self) -> (HashMap<usize, Vec<AllocationBlock>>, Vec<CpuAssignment>) {
        let cpu_assignments = self.cpu_assignments;

        // Send shutdown signal to all workers
        for sender in &self.senders {
            let _ = sender.send(WorkItem::Shutdown);
        }

        // Wait for all workers and collect their allocated blocks
        let mut thread_blocks = HashMap::new();
        for (idx, worker) in self.workers.into_iter().enumerate() {
            if let Ok(blocks) = worker.join() {
                thread_blocks.insert(idx, blocks);
            }
        }

        (thread_blocks, cpu_assignments)
    }
}

fn handle_test_errors(stats: &crate::tests::TestStats, error_mode: ErrorMode, test_name: &str) -> Result<(), String> {
    match error_mode {
        ErrorMode::Panic => panic!("Memory error detected in {} (see logs)", test_name),
        ErrorMode::Halt => {
            return Err(format!("Test halted due to {} errors + {} seal in {}", stats.error_count, stats.seal_errors, test_name));
        }
        // errors=halt:N's stop is the monitor's, never a test's (TODO 106)
        ErrorMode::Log | ErrorMode::HaltAfter(_) => {
            // Debug only (the owner, 0.1.1): the step report gives the count, and each bad word, reread and rescan has its own error line
            log::debug!(
                "[Thread {}] {} errors + {} seal detected in {} (continuing)",
                stats.thread_id,
                stats.error_count,
                stats.seal_errors,
                test_name
            );
        }
    }
    Ok(())
}

/// Before a step in a sealed run (TODO 74), on the worker's span: a step that takes the seal gets back the seal on what the steps before it
/// that don't left unsealed; one that doesn't has the sealed part of what it will overwrite checked first. Returns the bad words that check
/// found.
pub(crate) fn seal_before_step(
    blocks: &[AllocationBlock], config: &TestMemoryConfig, test_name: &str, progress: &TestProgress, unsealed: &mut usize,
) -> (u64, crate::ops::OpTally) {
    let seal = config.seal;
    let mut ops = crate::ops::OpTally::default();
    if !seal.on {
        return (0, ops);
    }
    let start = Instant::now();
    // A fresh reread budget: not what the last test on this worker left
    crate::tests::reset_rescan_counts();
    let span = crate::test_memory::extent(blocks, usize::MAX);
    let base = span.ptr as *mut u64;
    *unsealed = (*unsealed).min(span.test_size);
    let mut errors = 0;
    // In 64 MiB pieces, so Ctrl+C is seen within one
    const PIECE: usize = 64 << 20;
    let stop = || crate::runner::SHUTDOWN_REQUESTED.load(std::sync::atomic::Ordering::Relaxed);
    // Its figures after each piece, for the ticker and the window's chart (TODO 109), as a run-wide seal stage publishes its own: the
    // runner marks them the seal's, and zeroes them before the step's test starts
    let publish = |bytes: usize| {
        progress.bytes_processed.store(bytes as u64, std::sync::atomic::Ordering::Relaxed);
        progress.last_update_ms.store(start.elapsed().as_millis().max(1) as u64, std::sync::atomic::Ordering::Relaxed);
        // No recent speed of its own, so the chart takes its speed since it began, not the last test's (TODO 109)
        progress.recent_bytes_per_sec.store(0, std::sync::atomic::Ordering::Relaxed);
        progress.sealed_pass.store(false, std::sync::atomic::Ordering::Relaxed);
    };
    if seal.expects {
        if *unsealed > 0 {
            progress.set_stage(Stage::Resealing);
            let mut at = 0;
            while at < *unsealed && !stop() {
                let end = (at + PIECE).min(*unsealed);
                // SAFETY: the prefix of this worker's own span
                unsafe { seal.kernel.fill(base, at / 8, end / 8) };
                at = end;
                publish(at);
            }
            ops.add(crate::ops::Op::SealFill, start.elapsed(), at as u64);
            // A reseal cut short leaves the prefix counted unsealed; resealing it again is harmless
            if at >= *unsealed {
                *unsealed = 0;
            }
        }
    } else {
        let (extent, _) = crate::test_scaffolding::test_extent(blocks, config, test_name);
        if extent.test_size > *unsealed {
            progress.set_stage(Stage::CheckingSeal);
            let mut at = *unsealed;
            while at < extent.test_size && !stop() {
                let end = (at + PIECE).min(extent.test_size);
                // SAFETY: as above
                errors += unsafe { seal.kernel.check(base, at / 8, end / 8, "seal check before") };
                at = end;
                publish(at - *unsealed);
            }
            ops.add(crate::ops::Op::SealCheck, start.elapsed(), (at - *unsealed) as u64);
            *unsealed = extent.test_size;
        }
    }
    progress.set_stage(Stage::Testing);
    (errors, ops)
}

/// A run-wide seal stage on the worker's whole span, in 64 MiB pieces so Ctrl+C and the ticker see it move (TODO 74).
fn run_seal_stage(
    blocks: &[AllocationBlock], op: SealOp, kernel: SealKernel, progress: &TestProgress, unsealed: &mut usize, thread_id: usize,
) -> WorkResult {
    const PIECE: usize = 64 << 20;
    let start = Instant::now();
    crate::tests::reset_rescan_counts();
    let span = crate::test_memory::extent(blocks, usize::MAX);
    let base = span.ptr as *mut u64;
    let (from, stage) = match op {
        SealOp::SealAll => (0, Stage::SealingMemory),
        SealOp::FinalCheck => ((*unsealed).min(span.test_size), Stage::FinalSealCheck),
    };
    progress.set_stage(stage);
    let mut errors = 0;
    let mut at = from;
    while at < span.test_size && !crate::runner::SHUTDOWN_REQUESTED.load(std::sync::atomic::Ordering::Relaxed) {
        let end = (at + PIECE).min(span.test_size);
        // SAFETY: this worker's own span
        unsafe {
            match op {
                SealOp::SealAll => kernel.fill(base, at / 8, end / 8),
                SealOp::FinalCheck => errors += kernel.check(base, at / 8, end / 8, "final seal check of"),
            }
        }
        at = end;
        progress.bytes_processed.store((at - from) as u64, std::sync::atomic::Ordering::Relaxed);
        progress.last_update_ms.store(start.elapsed().as_millis().max(1) as u64, std::sync::atomic::Ordering::Relaxed);
        // As the seal's work before a step: its speed since it began stands in on the chart (TODO 109)
        progress.recent_bytes_per_sec.store(0, std::sync::atomic::Ordering::Relaxed);
        progress.sealed_pass.store(false, std::sync::atomic::Ordering::Relaxed);
    }
    if op == SealOp::SealAll {
        // Sealed up to where it got: a stage cut short leaves the rest unsealed
        *unsealed = if at >= span.test_size { 0 } else { span.test_size };
    }
    progress.set_stage(Stage::Testing);
    let bits = crate::tests::take_failing_bits();
    let mut ops = crate::ops::OpTally::default();
    let kind = if op == SealOp::SealAll { crate::ops::Op::SealFill } else { crate::ops::Op::SealCheck };
    ops.add(kind, start.elapsed(), (at - from) as u64);
    WorkResult {
        thread_id,
        total_bytes: (at - from) as u64,
        elapsed: start.elapsed(),
        timed: Some(start.elapsed()),
        total_errors: 0,
        total_operations: 0,
        cycles_completed: 1,
        cycle_limit: Some(1),
        stopped_by_time_limit: false,
        latency_stats: None,
        seal_errors: errors,
        alarms: 0,
        not_reproduced: 0,
        failing_bits: bits.test,
        seal_failing_bits: bits.seal,
        ops,
        idle: false,
    }
}

// Worker thread main loop
fn worker_thread_loop(context: &mut WorkerContext) {
    loop {
        match context.receiver.recv() {
            Ok(WorkItem::RunTest { test_name, test_func, test_config, error_mode, barrier, context: step }) => {
                // Wait for all threads to be ready
                barrier.wait();

                let thread_start = Instant::now();
                crate::error_context::set(format!("{step}, thread {}", context.thread_id));

                // A latency step's thread its plan sits out (TODO 119): no test and none of its memory touched, its core idle in the wait
                // for the next item; a measurer over its own block
                let Some(test_config) = test_config.as_planned(context.thread_id) else {
                    if context.result_sender.send(WorkResult::idle(context.thread_id, thread_start.elapsed())).is_err() {
                        log::error!("Failed to send result from thread {}", context.thread_id);
                    }
                    continue;
                };

                // MultiBlock tests receive ALL allocated blocks and handle interleaving internally
                let blocks_slice = &context.allocated_blocks[..];

                let progress = &context.live[context.thread_id];

                // Execute test based on function type
                let (stats, latency_stats) = match &test_func {
                    crate::runner::TestFunction::MultiBlock(f) => {
                        // Regular bandwidth test - returns TestStats only
                        // SAFETY: test_fn_safety.md's contract: this worker's own blocks, committed, page-aligned and live until the pool
                        // shuts down, and the run left out any test the CPU can't run
                        let stats =
                            unsafe { f(blocks_slice, context.thread_id, error_mode, &test_config.timing, &test_config, Some(progress)) };
                        (stats, None)
                    }
                    crate::runner::TestFunction::Latency(f) => {
                        // Latency test - returns LatencyTestStats with percentiles
                        // SAFETY: as for MultiBlock above
                        let latency_stats =
                            unsafe { f(blocks_slice, context.thread_id, error_mode, &test_config.timing, &test_config, Some(progress)) };
                        (latency_stats.basic_stats.clone(), Some(latency_stats))
                    }
                };

                // Handle any errors from the test, the seal's around its chunks too
                if stats.error_count + stats.seal_errors > 0
                    && let Err(e) = handle_test_errors(&stats, error_mode, test_name)
                {
                    log::error!("[Thread {} on CPU {}] {}", context.thread_id, context.cpu_id, e);
                }

                let bits = crate::tests::take_failing_bits();
                let result = WorkResult {
                    thread_id: context.thread_id,
                    total_bytes: stats.bytes_processed as u64,
                    elapsed: thread_start.elapsed(),
                    timed: stats.timed,
                    total_errors: stats.error_count,
                    total_operations: stats.total_operations,
                    cycles_completed: stats.cycles_completed,
                    cycle_limit: stats.cycles_planned,
                    stopped_by_time_limit: stats.stopped_by_time_limit,
                    latency_stats, // Include detailed latency stats when available
                    seal_errors: stats.seal_errors,
                    alarms: stats.alarms,
                    not_reproduced: stats.not_reproduced,
                    failing_bits: bits.test,
                    seal_failing_bits: bits.seal,
                    ops: stats.ops,
                    idle: false,
                };

                if context.result_sender.send(result).is_err() {
                    log::error!("Failed to send result from thread {}", context.thread_id);
                }
            }
            Ok(WorkItem::SealBeforeStep { test_name, test_config, barrier, context: step }) => {
                barrier.wait();
                let start = Instant::now();
                crate::error_context::set(format!("{step}, thread {}", context.thread_id));
                let progress = &context.live[context.thread_id];
                let (errors, ops) = match test_config.as_planned(context.thread_id) {
                    Some(config) => seal_before_step(&context.allocated_blocks, &config, test_name, progress, &mut context.unsealed),
                    // A thread that sits the step out overwrites none of its memory: nothing to check, nothing left to reseal (TODO 119)
                    None => (0, crate::ops::OpTally::default()),
                };
                let bits = crate::tests::take_failing_bits();
                let result = WorkResult {
                    thread_id: context.thread_id,
                    total_bytes: 0,
                    elapsed: start.elapsed(),
                    timed: Some(start.elapsed()),
                    total_errors: 0,
                    total_operations: 0,
                    cycles_completed: 1,
                    cycle_limit: Some(1),
                    stopped_by_time_limit: false,
                    latency_stats: None,
                    seal_errors: errors,
                    alarms: 0,
                    not_reproduced: 0,
                    failing_bits: bits.test,
                    seal_failing_bits: bits.seal,
                    ops,
                    idle: false,
                };
                if context.result_sender.send(result).is_err() {
                    log::error!("Failed to send result from thread {}", context.thread_id);
                }
            }
            Ok(WorkItem::Seal { op, kernel, barrier, context: cycle }) => {
                barrier.wait();
                crate::error_context::set(format!("{cycle}, thread {}", context.thread_id));
                let progress = &context.live[context.thread_id];
                let result = run_seal_stage(&context.allocated_blocks, op, kernel, progress, &mut context.unsealed, context.thread_id);
                if context.result_sender.send(result).is_err() {
                    log::error!("Failed to send result from thread {}", context.thread_id);
                }
            }
            Ok(WorkItem::Shutdown) => {
                log::debug!("Thread {} shutting down", context.thread_id);
                break;
            }
            Err(_) => {
                log::debug!("Thread {} channel closed, shutting down", context.thread_id);
                break;
            }
        }
    }
}
