//! Worker pools and their physical allocations. A manifest can replace them while its recorder and WHEA subscription remain live.
use super::*;
#[cfg(test)]
mod tests;
pub(super) fn validate_blocks(defs: &[TestDefinition], ranges: &[Option<std::ops::Range<usize>>]) -> Vec<(usize, String)> {
    ranges.iter().flatten().flat_map(|r| validate_test_plan(&defs[r.clone()]).into_iter().map(move |(i, msg)| (r.start + i, msg))).collect()
}

#[test]
fn independent_plan_cannot_inherit_another_plans_verify_pattern() {
    let registry = create_test_definitions(&CacheInfo::default());
    let mut steps: Vec<_> = ["Bench-Init-TMR-10", "Bench-Verify-TMR-10"]
        .into_iter()
        .map(|name| registry.iter().find(|s| s.actual_name == name).unwrap().clone())
        .collect();
    steps[1].config.skip_init = true;
    assert!(validate_blocks(&steps, &[Some(0..2)]).is_empty());
    assert!(validate_blocks(&steps, &[Some(0..1), Some(1..2)]).iter().any(|(i, _)| *i == 1));
}
pub(super) fn group_blocks(layout: &EnhancedMemoryLayout) -> HashMap<usize, Vec<BlockInfo>> {
    let mut thread_blocks: HashMap<usize, Vec<BlockInfo>> = HashMap::new();
    for block in &layout.blocks {
        thread_blocks.entry(block.thread_id).or_default().push(block.clone());
    }

    thread_blocks
}
pub(super) struct PoolSettings<'a> {
    pub record: crate::results::Record,
    pub command_line: &'a [String],
    pub single_test_filter: Option<&'a str>,
    pub plan: Option<&'static crate::plans::Plan>,
    pub effective_channels: u32,
    pub channels_override: Option<u32>,
    pub tm5: Option<(u32, u32)>,
    pub tm5_run: bool,
    pub plan_sequence: &'a crate::reporting::converters::PlanSequence<'a>,
    pub calibrate_first: Option<CalibrateFirst>,
    pub cache_info: &'a CacheInfo,
    pub progress: &'a Arc<ProgressTracker>,
    pub fe: &'a dyn Frontend,
    pub error_mode: ErrorMode,
    pub suite_timing: &'a TestSuiteTiming,
    pub seal: Option<(crate::seal::SealKernel, crate::seal::SealWidthSource)>,
    pub left_out: &'a [(String, String)],
    pub manifest: Option<&'a crate::manifest::Resolved>,
    pub config: Option<&'a crate::config::ModernConfig>,
}
pub(super) struct PreparedPool {
    pub pool: ThreadPool,
    receiver: Receiver<WorkResult>,
    pub snapshot: crate::run_context::RunConfigSnapshot,
}
impl PoolSettings<'_> {
    pub fn open(
        &self, layout: &EnhancedMemoryLayout, runtime_config: &RuntimeConfig, test_definitions: &mut [TestDefinition],
        block: Option<usize>, calibration_started: impl FnOnce(CalibrateFirst),
    ) -> Result<PreparedPool, String> {
        let &Self {
            record,
            command_line,
            single_test_filter,
            plan,
            effective_channels,
            channels_override,
            tm5,
            tm5_run,
            plan_sequence,
            calibrate_first,
            cache_info,
            progress,
            fe,
            error_mode,
            suite_timing,
            seal,
            left_out,
            manifest,
            config,
        } = self;
        let local = manifest.zip(block).map(|(m, n)| &m.blocks[n].config);
        let config = local.or(config);
        let effective_channels = local.map_or(effective_channels, |c| channels_override.unwrap_or_else(|| c.channels()));
        let timing = local.map(|c| c.to_test_suite_timing());
        let suite_timing = timing.as_ref().unwrap_or(suite_timing);
        let tm5_run = local.map_or(tm5_run, |c| c.legacy_metadata.is_some());
        let tm5 = local.map_or(tm5, |c| c.legacy_metadata.as_ref().map(|t| (t.tm5_window_mb, t.tm5_lock_mb)));
        let plan_sequence = &crate::reporting::converters::PlanSequence { tm5: tm5_run, ..*plan_sequence };
        let thread_blocks = group_blocks(layout);
        // Stage 1: Pre-allocate all memory blocks, between the page sizes allowed, which are shown first: parsed the way the allocator parses
        // them, so "2mb" or "Large" show as what they mean
        {
            use crate::memory::allocator::PageSizeLevel;
            let min = PageSizeLevel::from_config_str(&runtime_config.memory_allocation.min_page_size);
            let max = PageSizeLevel::from_config_str(&runtime_config.memory_allocation.max_page_size);
            fe.event(Run::AllocationStarting { min, max }.into());
        }

        let crate::memory::stitched::StitchedAllocation { blocks: mut allocated_blocks, spans, elapsed, numa_nodes, regular } =
            match allocate_all_blocks_new(&thread_blocks, runtime_config) {
                Ok(allocation) => allocation,
                Err(e) => {
                    fe.event(Run::NotRun(NotRun::Allocation(e.clone())).into());
                    return Err(e);
                }
            };

        // The results file's page mix and request counts, from the spans, before the report takes them. Outcomes, not requests: 1 GiB pages
        // come only when physical memory is contiguous enough.
        let page_mix = crate::run_context::PageSizeMix::from_spans(&spans);
        let requests: usize = spans.iter().map(|s| s.commits.len()).sum();
        let refused = spans.iter().flat_map(|s| &s.commits).filter(|c| c.refused).count();

        // The calibration's NUMA node, and the memory on it a calibration or recheck measures on (`calibration_span`, TODO 22): its CPUs are
        // that node's (`calibration::CalibrationCpus`), as a run's thread uses its own node's memory. The largest span alone picked any
        // thread's, all of them the same size: on the m8i.metal-48xl (SNC3, 2026-11-05) one on another node read the L3 at 57 ns, not 37, and
        // its sweep lost the L3's edge and took 475 MB.
        let calibration_on = calibrate_first.map(|first| {
            let node = crate::calibration::CalibrationCpus::detect().node;
            (first, node, calibration_span(&spans, node))
        });

        // The allocation report (TODO 81). The request record goes with it.
        let mut report = crate::reporting::converters::create_allocation_report(spans, elapsed, numa_nodes);
        report.regular = regular;
        fe.event(Run::Allocated(Box::new(report)).into());
        if let Some((kind, _, Some(_))) = calibration_on {
            calibration_started(kind);
        }

        // The cache calibration on the run's own memory, before anything sizes from it (TODO 22): the plan's extents, the steps'
        // A recheck first, when that is all it asks (TODO 116): a calibration that holds is the run's as it is
        let measure_on = match calibration_on {
            // None of the run's memory on the calibration's node (`cpus=` or `skip-cores=` left its CPUs out, or it has no memory of its own):
            // measured on another's, a remote node's latencies would be saved, or held up against the stored ones
            Some((_, node, None)) => {
                fe.event(Run::NoMemoryOnCalibrationNode { node, stored: crate::tests::get_calibration_data().is_some() }.into());
                None
            }
            Some((CalibrateFirst::Recheck, _, Some(on))) => {
                let rechecked = recheck_on_allocation(&mut allocated_blocks, on, cache_info);
                let held = matches!(&rechecked, Ok(recheck) if recheck.held);
                // Its probes read otherwise: the stored calibration no longer fits this machine (`drifted`, below)
                let drifted = matches!(&rechecked, Ok(recheck) if !recheck.held && !recheck.probes.is_empty());
                fe.event(Run::Rechecked(rechecked.map(Box::new)).into());
                (!held).then_some((on, drifted))
            }
            Some((CalibrateFirst::Measure, _, on)) => on.map(|on| (on, false)),
            None => None,
        };
        if let Some((on, drifted)) = measure_on {
            let calibrated = calibrate_on_allocation(&mut allocated_blocks, on, cache_info, record);
            match &calibrated {
                Ok(now) => crate::tests::set_calibration_data(Some(now.results.clone())),
                // One the recheck just found drifted is wrong for this machine now: CPUID's sizes, not it. Any other stored one (`always`, a
                // one-thread one, a recheck that couldn't probe) is still this machine's and nearer than CPUID's (on an SNC Xeon CPUID's L3
                // is the package's, three nodes')
                Err(_) if drifted => crate::tests::set_calibration_data(None),
                Err(_) => {}
            }
            let calibrated = calibrated.map(Box::new).map_err(|why| crate::frontend::CalibrationFailed {
                why,
                sizes_from: crate::tests::get_calibration_data().map(|stored| stored.timestamp),
            });
            fe.event(Run::Calibrated(calibrated).into());
        }

        // Which threads measure each latency step that asks for fewer than all, built once from the run's threads and the calibration just
        // taken (TODO 119): a setting no thread fits stops the run here, before any worker starts
        if let Err(e) = plan_latency_steps(test_definitions, &allocated_blocks, runtime_config.cpu_list.as_deref(), cache_info) {
            fe.event(Run::NotRun(NotRun::Config(e.clone())).into());
            log::error!(target: crate::logfile::FILE_ONLY_TARGET, "Config error: {}", e);
            return Err(e);
        }

        let allocated: Vec<usize> = allocated_blocks.values().map(|blocks| blocks.iter().map(|b| b.buffer.size()).sum()).collect();
        fe.event(Run::Channels { channels: effective_channels, cache_line: cache_info.cache_line_size }.into());
        fe.event(test_plan(test_definitions, suite_timing, cache_info, &allocated, tm5, plan_sequence, manifest).into());

        // Create thread pool with pre-allocated blocks
        let thread_count = allocated_blocks.len();

        // Set thread_count, cache_line_bytes and the TSC rate on all test configs (a config's latency tests need the TSC rate as the built-in
        // ones do, TODO 94)
        for test_def in test_definitions.iter_mut() {
            test_def.config.thread_count = thread_count;
            test_def.config.cache_line_bytes = cache_info.cache_line_size;
            if test_def.config.tsc_frequency_ghz == 0.0 {
                test_def.config.tsc_frequency_ghz = cache_info.tsc_frequency_ghz;
            }
        }

        let thread_priority = runtime_config.thread_priority;

        // The real allocated total while we still own the blocks (`ThreadPool::new` takes them by value below). An outcome: a partially
        // satisfied request still runs, so it can't come from `layout.allocation_result`.
        let allocated_bytes: u64 = allocated_blocks.values().flat_map(|blocks| blocks.iter()).map(|block| block.buffer.size() as u64).sum();

        log::debug!(
            "Creating thread pool: {} persistent workers at {} priority ({})",
            thread_count,
            thread_priority,
            thread_priority.win32_name()
        );
        let (thread_pool, result_receiver) = ThreadPool::new(
            allocated_blocks,
            runtime_config.pin_threads,
            thread_priority,
            thread_count,
            runtime_config.cpu_list.as_deref(), // Pass the CPU list
            &progress.timeline,
        );
        fe.event(
            Run::Workers(Box::new(crate::frontend::WorkersReport {
                priority: thread_priority,
                pinning: runtime_config.pin_threads,
                starts: thread_pool.starts().to_vec(),
            }))
            .into(),
        );

        let mut snapshot = crate::run_context::RunConfigSnapshot::capture(crate::run_context::RunConfigInputs {
            command_line,
            system_memory_info: &layout.system_memory_info,
            allocation_result: &layout.allocation_result,
            strategy: &layout.strategy,
            runtime_config,
            page_mix,
            requests,
            refused,
            thread_memory_least: allocated.iter().copied().min().unwrap_or(0),
            allocated_bytes,
            thread_count,
            cpu_assignments: thread_pool.get_cpu_assignments(),
            pinned: runtime_config.pin_threads,
            thread_priority,
            suite_timing,
            error_mode,
            test_filter: single_test_filter.map(|s| s.to_string()),
            plan: config.is_none().then(|| plan.map_or("all", |p| p.name).to_string()),
            channels: effective_channels,
            config_name: config.map(|c| c.metadata.name.clone()),
            tests: test_definitions,
            tm5: tm5_run,
            left_out,
            cache_info,
            seal,
        });
        if let Some(m) = manifest {
            m.annotate(&mut snapshot.tests, channels_override);
        }
        Ok(PreparedPool { pool: thread_pool, receiver: result_receiver, snapshot })
    }
}
impl PreparedPool {
    pub fn release(self) -> Vec<CpuAssignment> {
        let (blocks, assignments) = self.pool.shutdown();
        drop(blocks);
        assignments
    }
    pub fn cycle<'a>(
        &'a self, settings: &'a PoolSettings<'a>, steps: &'a [TestDefinition], offset: usize, visit: Option<&'a crate::manifest::Visit>,
        result: &'a Arc<Mutex<TestRunResult>>, totals: &'a Arc<Mutex<ThreadTotals>>,
    ) -> CycleContext<'a> {
        CycleContext {
            step_offset: offset,
            visit,
            test_definitions: steps,
            thread_pool: &self.pool,
            result_receiver: &self.receiver,
            thread_count: self.pool.span_bytes().len(),
            error_mode: settings.error_mode,
            progress: settings.progress,
            test_run_result: result,
            thread_totals: totals,
            cache_info: settings.cache_info,
            seal: settings.seal.map(|(k, _)| k).filter(|_| steps.iter().any(|s| s.config.seal.expects)),
            tm5: settings.tm5_run,
            fe: settings.fe,
        }
    }
}

pub(super) struct ManifestExecution<'a> {
    pub definitions: &'a mut [TestDefinition],
    pub ranges: &'a [Option<std::ops::Range<usize>>],
    pub initial: &'a RuntimeConfig,
    pub companions: &'a mut crate::companion_startup::Run,
    pub result: &'a Arc<Mutex<TestRunResult>>,
    pub totals: &'a Arc<Mutex<ThreadTotals>>,
    pub start: Instant,
}

pub(super) fn execute_manifest(
    manifest: &crate::manifest::Resolved, settings: &PoolSettings, pool: &mut Option<PreparedPool>, execution: ManifestExecution<'_>,
) -> RunOutcome {
    let ManifestExecution { definitions, ranges, initial, companions, result, totals, start } = execution;
    let mut cycles_done = 0u32;
    let mut saves = SaveSchedule::new(start);
    let progress = settings.progress;
    let timing = settings.suite_timing;
    let timeout = timing.global_duration_secs.map(|s| Duration::from_secs(s.into()));
    save_if_due(result, SavePoint::Setup, &mut saves, start, progress);
    let per_plan = manifest.recipe.run.allocation == crate::manifest::Allocation::PerPlan;
    let displayed_cycles = manifest.cycle_limit(ranges, timing.global_cycles);
    let mut first = true;
    let mut allocation_id = 1;
    for outer in 1..=timing.global_cycles.unwrap_or(u32::MAX) {
        for (n, (block, range)) in manifest.blocks.iter().zip(ranges).enumerate() {
            let Some(range) = range else { continue };
            let steps = &mut definitions[range.clone()];
            let local_timing = block.config.to_test_suite_timing();
            for pass in 1..=block.passes {
                if let Some(stop) = stop_requested() {
                    return stop;
                }
                if timeout.is_some_and(|t| start.elapsed() >= t) {
                    return RunOutcome::TimeLimit;
                }
                if !first && per_plan {
                    progress.between_allocations();
                    let previous_pool = pool.take().expect("a completed pass owns its worker pool");
                    let pinned = previous_pool.snapshot.threads.pinned;
                    let previous = previous_pool.release();
                    {
                        let mut work = totals.lock().unwrap_or_else(PoisonError::into_inner);
                        if !work.is_empty() {
                            settings.fe.event(
                                Run::CpuPerformance(Box::new(cpu_performance_summary(&work, &previous, progress.whea.counts(), pinned)))
                                    .into(),
                            );
                            work.clear();
                        }
                    }
                    let since = Instant::now();
                    let new = manifest.allocation(n, initial).and_then(|(layout, runtime)| {
                        settings.fe.event(Run::MemoryPlan(Box::new(layout.memory_plan())).into());
                        if stop_requested().is_some() {
                            return Err("stopped during allocation setup".into());
                        }
                        companions.change_worker(runtime.thread_priority);
                        settings.open(&layout, &runtime, steps, Some(n), |_| {})
                    });
                    let new = match new {
                        Ok(new) => new,
                        Err(reason) => {
                            if let Some(stop) = stop_requested() {
                                return stop;
                            }
                            let why = format!("block {} ({}) · outer cycle {outer}, pass {pass}: {reason}", block.id, block.label);
                            result.lock().unwrap_or_else(PoisonError::into_inner).manifest_setup_failure = Some(why.clone());
                            settings.fe.event(Run::NotRun(NotRun::Allocation(why)).into());
                            return RunOutcome::Halted;
                        }
                    };
                    allocation_id += 1;
                    progress.replace_workers(new.pool.live_progress());
                    {
                        let mut r = result.lock().unwrap_or_else(PoisonError::into_inner);
                        r.run_config.tests[range.clone()].clone_from_slice(&new.snapshot.tests);
                        r.allocations.push(crate::manifest::AllocationRecord {
                            id: allocation_id,
                            first_step: range.start + 1,
                            setup_ms: since.elapsed().as_millis(),
                            config: new.snapshot.clone(),
                        });
                    }
                    *pool = Some(new);
                    save_if_due(result, SavePoint::Setup, &mut saves, start, progress);
                }
                first = false;
                let local_start = Instant::now();
                for local in 1..=local_timing.global_cycles.unwrap_or(u32::MAX) {
                    if let Some(stop) = stop_requested() {
                        return stop;
                    }
                    if timeout.is_some_and(|t| start.elapsed() >= t) {
                        return RunOutcome::TimeLimit;
                    }
                    if local > 1
                        && local_timing.global_duration_secs.is_some_and(|s| local_start.elapsed() >= Duration::from_secs(s.into()))
                    {
                        break;
                    }
                    let Some(cycle) = cycles_done.checked_add(1) else {
                        return RunOutcome::Completed;
                    };
                    let visit =
                        crate::manifest::Visit { outer_cycle: outer, block: block.id.clone(), pass, local_cycle: local, allocation_id };
                    let active = pool.as_ref().expect("allocation succeeded before this pass");
                    let mut sub = active.cycle(settings, steps, range.start, Some(&visit), result, totals);
                    sub.tm5 = block.config.legacy_metadata.is_some();
                    progress.start_cycle_at(cycle, Some((range.start, range.len())));
                    settings.fe.event(Run::CycleStarted { cycle, limit: displayed_cycles }.into());
                    log::info!(target:crate::logfile::SHOWN_TARGET,"Plan {} · {} · pass {} · local cycle {}",outer,block.label,pass,local);
                    let end = execute_test_cycle(&sub, cycle.into());
                    after_cycle(&end, cycle, result, progress, start, &mut saves, settings.fe);
                    if let Some(stop) = end.stop {
                        return stop;
                    }
                    cycles_done = cycle;
                }
            }
        }
    }
    RunOutcome::Completed
}
