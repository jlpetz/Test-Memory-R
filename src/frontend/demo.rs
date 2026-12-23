//! A fixed, one-minute example on a virtual clock. All output is frontend data in memory.
//! No session, workers, hardware probes, event-log subscription or results files.
use std::time::Duration;

use super::*;
use crate::results::{CycleSeal, TestRunResult};

const STEPS: [(&str, u64); 3] = [("Mem-StuckBit256", 28_000), ("Mem-SimpleV2-256", 48_000), ("Mem-Random", 18_000)];
const TICKS_PER_STEP: u32 = 40;

/// A Ryzen 5 8600G's, as setup reports it
pub fn system_info() -> SystemInfoReport {
    SystemInfoReport {
        cpu_info: CpuInfo {
            brand: "AMD Ryzen 5 8600G w/ Radeon 760M Graphics".to_string(),
            vendor: "AuthenticAMD".to_string(),
            family: 25,
            model: 117,
            stepping: 2,
            physical_cores: 6,
            logical_cores: 12,
            has_hyperthreading: true,
            simd_capabilities: vec!["AVX2".to_string()],
        },
        cache_info: CacheInfo {
            l1_data_total: 6 * (32 << 10),
            l1_instruction_total: 6 * (32 << 10),
            l2_total: 6 << 20,
            l3_total: 16 << 20,
            per_core_l1d: 32 << 10,
            per_core_l1i: 32 << 10,
            per_core_l2: 1 << 20,
            cache_line_size: 64,
            detection_method: "raw_cpuid leaf 4".to_string(),
        },
        tsc_info: TscCalibrationInfo {
            frequency_ghz: 4.3,
            detection_method: "cpuid".to_string(),
            is_invariant: true,
            confidence_percent: 99.0,
            samples: 5,
            calibration_time_ms: 50,
            std_dev_ghz: 0.001,
            converged: true,
        },
        calibration: None,
    }
}

pub struct Replay {
    tick: u32,
    steps: Vec<TestSummary>,
    current: TestSummary,
    errors: ErrorCounts,
}

impl Default for Replay {
    fn default() -> Self {
        Self { tick: 0, steps: Vec::new(), current: TestSummary::default(), errors: ErrorCounts { sealed: true, ..Default::default() } }
    }
}

pub struct Frame {
    pub snapshot: ProgressSnapshot,
    pub events: Vec<Run>,
    pub observation: Option<String>,
}

impl Replay {
    pub fn opening() -> Vec<Event> {
        let mut progress = ProgressTracker::new();
        *progress.hardware.get_mut().expect("new demo tracker") = crate::hardware::Cache::demo();
        let mut events = vec![
            Setup::CpuCount { percent: 17, available: 6, threads: 1 }.into(),
            Setup::SystemInfo {
                report: Box::new(system_info()),
                memory_modules: vec![MemoryModule { slot: "A2".into(), capacity_bytes: 32 << 30, memory_type: 0x22, ..Default::default() }],
                system: Default::default(),
                bios: Default::default(),
                hypervisor: None,
                os: None,
            }
            .into(),
            Setup::MemoryStatus(Some(MemoryStatus {
                total_phys: 32 << 30,
                avail_phys: 24 << 30,
                total_page_file: 40 << 30,
                avail_page_file: 30 << 30,
            }))
            .into(),
        ];
        events.extend(
            [
                Run::Allocated(Box::new(AllocationReport {
                    allocator: "demo".into(),
                    elapsed: Duration::from_millis(400),
                    numa_nodes: 1,
                    threads: vec![AllocationThread {
                        thread_id: 0,
                        numa_node: Some(0),
                        target_bytes: 4 << 30,
                        allocated_bytes: 4 << 30,
                        huge_bytes: 0,
                        large_bytes: 4 << 30,
                        regular_bytes: 0,
                        remote_bytes: 0,
                        commits: vec![],
                    }],
                    nodes: vec![],
                    commit_groups: vec![],
                    fairness: vec![],
                    regular: None,
                })),
                Run::TestPlan(Box::new(TestConfigurationReport {
                    suite_timing: "Demo · one simulated minute".into(),
                    test_count: STEPS.len(),
                    step_count: STEPS.len(),
                    sealed: true,
                    tests: STEPS
                        .iter()
                        .enumerate()
                        .map(|(i, (name, _))| crate::reporting::models::TestConfigurationEntry {
                            number: i + 1,
                            name: (*name).into(),
                            timing: "20 seconds".into(),
                            per_chunk: "2×(1+1)".into(),
                            parameter: "–".into(),
                            extent_mode: "4 GiB".into(),
                            chunk_mode: "64 MiB".into(),
                            seal: "✓".into(),
                        })
                        .collect(),
                    notes: vec![],
                })),
                Run::SuiteStarted {
                    progress: Arc::new(progress),
                    seed: 123,
                    transfer_bits: Some(32),
                    transfer_source: "demo".into(),
                    rescan: true,
                },
                Run::CycleStarted { cycle: 1, limit: Some(1) },
            ]
            .map(Event::from),
        );
        events
    }

    /// A half second of simulated work, including any completed step reports, and finally the same summary builder a real run uses.
    pub fn advance(&mut self) -> Option<Frame> {
        let index = (self.tick / TICKS_PER_STEP) as usize;
        let &(name, mib_s) = STEPS.get(index)?;
        let part = self.tick % TICKS_PER_STEP + 1;
        self.tick += 1;
        let errors_before = self.errors;
        let s = &mut self.current;
        // The same bit appears in several checks; one check sees two bits. Rescans confirm one word per check.
        let failure = match (index, part) {
            (1, 8 | 16 | 24) => Some((false, 1u64 << 31)),
            (1, 32) => Some((false, 1 << 31 | 1 << 47)),
            (2, 8) => Some((true, 1 << 63)),
            _ => None,
        };
        let mut observation = None;
        if let Some((seal, mask)) = failure {
            let bits = if seal {
                s.seal_errors += 1;
                &mut s.seal_failing_bits
            } else {
                s.errors += 1;
                s.alarms += 1;
                &mut s.failing_bits
            };
            bits.add_check(mask);
            let mut tally = crate::failing_bits::WordTally::default();
            tally.add(0, mask);
            bits.add_words(&tally);
            let source = if seal { "seal" } else { "test" };
            observation = Some(format!("Demo {source} mismatch · step {} · expected 0x0000000000000000 · read 0x{mask:016x}", index + 1));
        }
        if (index, part) == (2, 24) {
            s.whea_total = 1;
            s.whea_corrected = 1;
            observation = Some("Demo WHEA · corrected memory error".into());
        }
        let runtime = Duration::from_millis(u64::from(self.tick) * 500);
        let elapsed = Duration::from_millis(u64::from(part) * 500);
        let speed = mib_s << 20;
        let bytes = speed * u64::from(part) / 2;
        let live_errors = s.errors + s.seal_errors;
        let whea = WheaCounts { total: s.whea_total, corrected: s.whea_corrected };
        let snapshot = ProgressSnapshot {
            runtime,
            time_limit: None,
            cycle: 1,
            cycle_limit: Some(1),
            cycle_elapsed: runtime,
            tests_done: index as u64,
            tests_per_cycle: STEPS.len() as u64,
            finished_errors: errors_before.test + errors_before.seal,
            live_errors,
            finished_seal_errors: errors_before.seal,
            live_seal_errors: s.seal_errors,
            sealed: true,
            whea,
            test: Some(TestSnapshot {
                number: index as u64 + 1,
                name: name.into(),
                elapsed,
                time_limit: Some(Duration::from_secs(20)),
                publishes: true,
                sealing: false,
                finished: false,
                live: LiveFigures {
                    published: true,
                    bytes,
                    errors: live_errors,
                    seal_errors: s.seal_errors,
                    bytes_per_sec: speed as f64,
                    recent_bytes_per_sec: speed as f64,
                    ..Default::default()
                },
            }),
        };
        let mut events = Vec::new();
        if part == TICKS_PER_STEP {
            let summary = TestSummary {
                step: index + 1,
                test_index: index,
                label: name.into(),
                name: name.into(),
                duration_ms: elapsed.as_millis(),
                timed_ms: elapsed.as_secs_f64() * 1000.,
                bytes_processed: bytes,
                cycles_completed: (1, 1),
                stopped_by: Some("cycles"),
                throughput_mib_s: mib_s as f64,
                threads: vec![crate::results::ThreadStepRecord {
                    cpu: Some(0),
                    core: Some(0),
                    node: Some(0),
                    bytes,
                    ms: elapsed.as_secs_f64() * 1000.,
                    errors: s.errors,
                    seal_errors: s.seal_errors,
                    alarms: s.alarms,
                    cycles: 1,
                    ..Default::default()
                }],
                ..std::mem::take(s)
            };
            self.errors.test += summary.errors;
            self.errors.seal += summary.seal_errors;
            self.errors.whea = whea;
            self.steps.push(summary.clone());
            events.push(Run::StepFinished(Box::new(StepReport {
                cycle: 1,
                summary,
                wall: elapsed,
                timed_secs: elapsed.as_secs_f64(),
                cycle_limit: Some(1),
                stopped_by_time: false,
                sealed: true,
                config: StepConfigLine {
                    parameter: "–".into(),
                    mode: "Demo".into(),
                    extent: "4 GiB".into(),
                    chunk: "64 MiB".into(),
                    test_reps: 1,
                    verify_reps: 1,
                    write_read_cycles: 2,
                },
                threads: ThreadTimingReport {
                    average_elapsed_ms: Some(elapsed.as_millis()),
                    thread_timings: vec![ThreadTiming {
                        thread_id: 0,
                        cpu_id: Some(0),
                        physical_core_id: Some(0),
                        numa_node: Some(0),
                        runtime_ms: elapsed.as_millis(),
                        deviation_ms: 0,
                        data_bytes: bytes,
                        deviation_data_bytes: 0,
                        throughput_mib_s: mib_s as f64,
                        deviation_speed_mib_s: 0.,
                        errors: live_errors,
                        cycles_completed: 1,
                    }],
                    whea,
                },
                latency: None,
                stamp: None,
            })));
            if self.steps.len() == STEPS.len() {
                let mut result = TestRunResult {
                    manifest: None,
                    allocations: Vec::new(),
                    manifest_setup_failure: None,
                    metadata: Default::default(),
                    identity: Default::default(),
                    run_config: Default::default(),
                    zen_timings: None,
                    sensors: Default::default(),
                    feed_reliability: Default::default(),
                    failed_checks: vec![],
                    cycles: vec![],
                    overall_stats: Default::default(),
                };
                result.add_cycle(1, runtime.as_secs() as u32, std::mem::take(&mut self.steps), Some(CycleSeal::default()), false);
                result.finalize(runtime);
                result.set_whea_totals(whea, true);
                events.extend([
                    Run::CycleFinished { cycle: 1, partial: false },
                    Run::SuiteEnded { outcome: RunOutcome::Completed, status: RunStatus::Failed, errors: self.errors },
                    Run::FinalSummary(Box::new(crate::reporting::converters::create_overall_stats_summary_report(&result))),
                ]);
            }
        }
        Some(Frame { snapshot, events, observation })
    }
}
