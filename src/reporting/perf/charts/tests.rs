use super::*;
use crate::test_support::{PerfStep, loaded_summary, perf_run_of};

#[test]
fn latency_kernel_and_measurer_setup_are_compared_separately() {
    let kernel = "Lat-DRAM-Read-Clean";
    let step = PerfStep::clean(kernel, 146.4375, 1, 7 << 30, None);
    let mut a = perf_run_of(&[step], &[]);
    a.run_config.tests[0].function = kernel.into();
    let mut b = a.clone();
    let plan = b.run_config.tests[0].measure.as_mut().unwrap();
    plan.block_bytes = Some(6 << 30);
    plan.placement[0].block_bytes = plan.block_bytes;

    let a = ChartRun::saved(&a).points.remove(0);
    let changed_size = ChartRun::saved(&b).points.remove(0);
    assert_eq!(a.method.as_deref(), Some(kernel));
    assert_eq!(a.method, changed_size.method);
    assert!(a.same_measurer_placement(&changed_size));
    assert!(!a.same_working_sets(&changed_size));

    b.run_config.tests[0].measure.as_mut().unwrap().placement[0].cpu = Some(4);
    let moved = ChartRun::saved(&b).points.remove(0);
    assert!(!changed_size.same_measurer_placement(&moved));
    assert!(changed_size.same_working_sets(&moved));
}

#[test]
fn chart_start_uses_the_recorded_local_minute_and_identifies_utc_fallback() {
    let mut metadata = crate::results::TestRunMetadata {
        start_time_local: "2026-12-17 00:06:14 +11:00".into(),
        start_time_utc: "2026-12-16 13:06:14 UTC".into(),
        ..Default::default()
    };
    assert_eq!(start_minute(&metadata), "2026-12-17 00:06");
    metadata.start_time_local = "malformed".into();
    assert_eq!(start_minute(&metadata), "2026-12-16 13:06 UTC");
    metadata.start_time_utc.clear();
    assert_eq!(start_minute(&metadata), "Start time unavailable");
}

#[test]
fn results_without_performance_points_retain_the_saved_machine_and_start_time() {
    let mut run = perf_run_of(&[], &[]);
    run.run_config.config_name = Some("TM5 config".into());
    run.identity.machine.cpu_brand = "Test CPU".into();
    run.metadata.start_time_local = "2026-12-17 14:06:00 +11:00".into();
    run.overall_stats.total_runtime_secs = 325;
    let chart = ChartRun::saved(&run);
    assert!(chart.points.is_empty());
    assert!(chart.notes.is_empty());
    assert_eq!((chart.cpu.as_str(), chart.started.as_str(), chart.elapsed_secs), ("Test CPU", "2026-12-17 14:06", 325));
    run.overall_stats.in_progress = true;
    let checkpoint = ChartRun::saved(&run);
    assert!(checkpoint.points.is_empty());
    assert_eq!(checkpoint.notes, ["This checkpoint has no performance measurements to plot."]);
}

#[test]
fn small_and_full_bandwidth_survive_summary_reconstruction() {
    let steps = [
        PerfStep { extent_bytes: 1 << 30, ..PerfStep::speed("Spd-DRAMSmall-Read-Auto", "Spd-DRAMSmall-Read-512_A", 51_200.0) },
        PerfStep { extent_bytes: 4 << 30, stopped: true, ..PerfStep::speed("Spd-DRAMFull-Read-Auto", "Spd-DRAMFull-Read-512_A", 46_080.0) },
        PerfStep::speed("Spd-DRAMFull-Copy-Auto", "Spd-DRAMFull-Copy-512_A", 0.0),
    ];
    let mut result = perf_run_of(&steps, &[]);
    let saved = ChartRun::saved(&result);
    assert!(result.overall_stats.perf.take().is_some());
    let historical = ChartRun::saved(&result);
    for run in [saved, historical] {
        let rows: Vec<_> = run.points.iter().map(|p| (p.label.as_str(), p.extent_bytes, p.value)).collect();
        assert_eq!(rows, [
            ("DRAM Small · Read", Some(1 << 30), ChartValue::Measured { value: 50.0, partial: false }),
            ("DRAM Full · Read", Some(4 << 30), ChartValue::Measured { value: 45.0, partial: true }),
            ("DRAM Full · Copy", None, ChartValue::NotReached),
        ]);
        assert!(run.points.iter().all(|p| p.panel == ChartPanel::DramBandwidth && p.workers == Some(6) && p.width_bits == Some(512)));
    }
}

#[test]
fn full_read_alone_has_a_chart_without_a_legacy_grid() {
    let step = PerfStep { extent_bytes: 4 << 30, ..PerfStep::latency("Lat-DRAMFull-Read", 135.5) };
    let mut result = perf_run_of(&[step], &[]);
    assert!(result.overall_stats.perf.is_none());
    let average = &mut result.overall_stats.per_step_averages[0];
    (average.latency_p5_ns, average.latency_p95_ns, average.latency_p99_ns) = (Some(120.0), Some(157.0), Some(190.0));
    let chart = ChartRun::saved(&result);
    let [read] = chart.points.as_slice() else { panic!("expected a single full-read measurement") };
    assert_eq!(read.panel, ChartPanel::DramLatency);
    assert_eq!(read.value, ChartValue::Measured { value: 135.5, partial: false });
    assert_eq!((read.extent_bytes, read.p5_ns, read.p95_ns, read.p99_ns), (Some(4 << 30), Some(120.0), Some(157.0), Some(190.0)));
}

#[test]
fn turnaround_keeps_target_range_achieved_rates_and_unreached_levels() {
    let mut first = loaded_summary(true);
    let mut second = first.clone();
    for (capture, target, read, write, ns) in [(&mut first, 1000.0, 995.0, 1002.0, -2.0), (&mut second, 3000.0, 2995.0, 2998.0, 1.0)] {
        let row = capture.rows.iter_mut().find(|r| r.load == Load::Level(0)).unwrap();
        row.target_mib_s = Some(target);
        row.reads.as_mut().unwrap().mib_s = read;
        row.writes.as_mut().unwrap().mib_s = write;
        let turnaround = row.turnaround.as_mut().unwrap();
        turnaround.ns = ns;
        turnaround.pairs = vec![ns - 1., ns, ns + 1.];
    }
    let result = perf_run_of(&[PerfStep::turnaround()], &[Some(first), Some(second)]);
    let chart = ChartRun::saved(&result);
    let low = &chart.points[0];
    assert_eq!(low.panel, ChartPanel::Turnaround);
    assert_eq!(low.value, ChartValue::Measured { value: -0.5, partial: false });
    assert_eq!((low.target_mib_s, low.target_range_mib_s), (Some(2000.0), Some((1000.0, 3000.0))));
    assert_eq!((low.actual_read_mib_s, low.actual_write_mib_s), (Some(1995.0), Some(2000.0)));
    assert_eq!(low.paired_range_ns, Some((-3., 2.)));
    assert_eq!(low.label, "25%");
    assert_eq!(chart.points[2].value, ChartValue::NotMatched);
    assert_eq!(chart.points[2].paired_range_ns, None);

    let mut mixed = result;
    mixed.cycles[1].tests[0].loaded.as_mut().unwrap().rows.iter_mut().find(|r| r.load == Load::Level(0)).unwrap().matched = Some(false);
    mixed.overall_stats.perf = None;
    let chart = ChartRun::saved(&mixed);
    assert_eq!(chart.points[0].paired_range_ns, Some((-3., -1.)), "the unmatched cycle cannot extend the range");

    let mut stopped = loaded_summary(true);
    stopped.levels = None;
    stopped.partial = true;
    stopped.rows.retain(|r| r.load == Load::Idle);
    for captures in [[None], [Some(stopped)]] {
        let chart = ChartRun::saved(&perf_run_of(&[PerfStep::turnaround()], &captures));
        let [missing] = chart.points.as_slice() else { panic!("expected one gap") };
        assert_eq!((missing.value, missing.target_mib_s, missing.actual_read_mib_s), (ChartValue::NotReached, None, None));
        assert_eq!(missing.paired_range_ns, None);
    }
}

/// Inspect saved Performance results, optionally paired with an incomplete checkpoint, through both public entry points.
#[test]
#[ignore = "set TMR_TEST_CHART_BASELINE and TMR_TEST_CHART_CURRENT to two results, at least one with performance measurements"]
fn inspect_saved_performance_pair() {
    let file = |name| std::env::var(name).expect("set both test file paths");
    let paths = [file("TMR_TEST_CHART_BASELINE"), file("TMR_TEST_CHART_CURRENT")];
    let compared = crate::commands::compare_results(&paths[0], &paths[1]).expect("load pair");
    assert!(compared.charts.iter().any(|chart| !chart.points.is_empty()), "expected a saved Performance result in the pair");
    for (path, chart) in paths.iter().zip(compared.charts) {
        let saved = crate::commands::saved_run(path).expect("load single file");
        assert_eq!(chart.points.len(), saved.summary.chart.points.len());
        assert_eq!(chart.notes, saved.summary.chart.notes);
        println!("{}", chart.context);
        for note in &chart.notes {
            println!("  {note}");
        }
        for (a, b) in chart.points.iter().zip(&saved.summary.chart.points) {
            assert_eq!((&a.label, a.value, a.extent_bytes), (&b.label, b.value, b.extent_bytes));
            println!("  {:?}  {}  {:?}  {:?} B/thread  target {:?} MiB/s", a.panel, a.label, a.value, a.extent_bytes, a.target_mib_s);
        }
    }
}

#[test]
fn named_configs_recover_registered_measurements_at_actual_sizes_and_keep_occurrences() {
    let mut result = perf_run_of(
        &[
            PerfStep { extent_bytes: 2 << 30, ..PerfStep::speed("Spd-DRAMFull-Read-Auto", "Spd-DRAMFull-Read-512_A", 59_900.364779) },
            PerfStep { extent_bytes: 512 << 10, ..PerfStep::latency("Lat-DRAM-Read", 7.) },
            PerfStep { extent_bytes: 2 << 20, ..PerfStep::latency("Lat-DRAM-Read", 19.) },
            PerfStep { extent_bytes: 1 << 20, ..PerfStep::speed("Mem-Random", "Mem-Random", 12_000.) },
        ],
        &[],
    );
    result.run_config.config_name = Some("custom".into());
    for c in &mut result.run_config.tests {
        c.function = c.name.trim_end_matches("_A").into();
        c.id = Some(c.test.clone());
        c.label = "L1 read".into();
    }
    result.run_config.tests[0].chunk_bytes = 256 << 20;
    let rows = ChartRun::saved(&result).points;
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[0].panel, ChartPanel::ConfiguredBandwidth);
    assert_eq!(rows[0].registered_method, Some(MeasurementMethod::SequentialReadV1));
    assert_eq!(rows[0].chunk_bytes, Some(256 << 20));
    assert!(matches!(rows[0].value,ChartValue::Measured{value,partial:false} if (value-59_900.364779/1024.).abs()<1e-9));
    assert_eq!(rows[0].extent_bytes, Some(2 << 30));
    assert_eq!(rows[1].panel, ChartPanel::ConfiguredLatency);
    assert_eq!(rows[1].label, "Lat-DRAM-Read");
    assert_eq!(rows[1].step_label.as_deref(), Some("Step 2"));
    assert_ne!(rows[1].step_key, rows[2].step_key);
    assert_eq!((rows[1].extent_bytes, rows[2].extent_bytes), (Some(512 << 10), Some(2 << 20)));
    result.run_config.tests[1].id = Some("warm-512K".into());
    result.run_config.tests[2].id = Some("cold-2M".into());
    let named = ChartRun::saved(&result);
    assert_eq!(named.points.iter().map(|p| p.step_alias.as_deref()).collect::<Vec<_>>(), [None, Some("warm-512K"), Some("cold-2M")]);
    // Legacy result where the user-visible label is all that remains, or the actual size wasn't captured.
    result.run_config.tests[0].extent_bytes = 0;
    result.run_config.tests[1].function.clear();
    result.run_config.tests[2].measurement = Some(MeasurementMethod::Unknown);
    let archive = ChartRun::saved(&result);
    assert!(archive.points.is_empty());
    assert_eq!(archive.notes.len(), 3);
}

#[test]
fn indexed_methods_record_traffic_order_and_copy_policy_separately_from_direct_streams() {
    use MeasurementMethod::*;
    assert_eq!(MeasurementMethod::registered("Spd-Indexed-Rand-Copy-256"), Some(IndexedRandomCopyV1));
    assert_eq!(MeasurementMethod::registered("Spd-Indexed-Seq-Copy-256"), Some(IndexedSequentialCopyV1));
    assert_eq!(MeasurementMethod::registered("Spd-DRAMFull-Copy-256"), Some(SequentialStreamingCopyV1));
    assert_eq!(MeasurementMethod::registered("Spd-L3-Copy-256"), Some(SequentialCachedCopyV1));
    assert_eq!(MeasurementMethod::registered("Lat-DRAM-Copy"), None);
    assert_eq!(MeasurementMethod::registered("Spd-Indexed-Rand-Copy-512"), None);
}

#[test]
fn manifest_visit_counts_use_outer_cycles_even_when_the_first_block_requested_three() {
    use crate::manifest::{Allocation, AllocationRecord, Manifest};

    let mut manifest = Manifest::new("Combined run".into());
    manifest.add_preset("perf").unwrap();
    manifest.blocks[0].passes = 2;
    manifest.run.allocation = Allocation::PerPlan;
    let mut result = perf_run_of(&[], &[]);
    result.cycles.clear();
    result.run_config.execution.cycles_requested = Some(3);
    result.allocations.push(AllocationRecord { id: 1, first_step: 1, setup_ms: 0, config: result.run_config.clone() });
    result.manifest = Some(manifest);
    let check = |result: &TestRunResult, expected| {
        assert_eq!(configured::notes(result), [format!("perf [block-1] · 0 of {expected} planned block visits recorded")]);
    };
    check(&result, 2);
    result.run_config.command_line = ["tmr.exe", "cycles=5", "cycles=4"].map(String::from).into();
    check(&result, 8);
    result.manifest.as_mut().unwrap().run.cycles = 7;
    result.run_config.command_line = ["tmr.exe", "test=Lat-*"].map(String::from).into();
    check(&result, 2);
    result.run_config.command_line.push("duration=60".into());
    check(&result, 14);
    result.run_config.execution.cycles_requested = Some(2);
    check(&result, 4);
}

#[test]
fn manifest_visit_snapshots_do_not_blend_before_and_after_stress() {
    let step = PerfStep { extent_bytes: 65536, ..PerfStep::latency("Lat-DRAM-Read", 5.) };
    let mut result = perf_run_of(&[step], &[None, None]);
    let c = &mut result.run_config.tests[0];
    c.manifest_block = Some("warm".into());
    c.id = Some("b0.1:probe".into());
    c.function = "Lat-DRAM-Read".into();
    c.sweep = Some(SweepSample { series: "probe".into(), label: "Warm probe".into(), requested_bytes: 65536, repeat: 1, tier: None });
    for (i, cycle) in result.cycles.iter_mut().enumerate() {
        cycle.visit =
            Some(crate::manifest::Visit { outer_cycle: 1, block: "warm".into(), pass: i as u32 + 1, local_cycle: 1, allocation_id: 1 });
        cycle.tests[0].latency_p50_ns = Some([5., 11.][i]);
    }
    let mut a = result.run_config.clone();
    a.threads.thread_count = 1;
    let mut b = a.clone();
    b.threads.thread_count = 4;
    b.tests[0].extent_bytes = 32768;
    result.allocations =
        vec![crate::manifest::AllocationRecord { id: 1, first_step: 1, setup_ms: 1, config: a }, crate::manifest::AllocationRecord {
            id: 2,
            first_step: 1,
            setup_ms: 1,
            config: b,
        }];
    result.cycles[1].visit.as_mut().unwrap().allocation_id = 2;
    let chart = ChartRun::saved(&result);
    assert!(chart.context.contains("2 allocations · 1–4 workers"));
    assert_eq!((chart.points[0].workers, chart.points[1].workers), (Some(1), Some(4)));
    assert_eq!((chart.points[0].extent_bytes, chart.points[1].extent_bytes), (Some(65536), Some(32768)));
    assert_eq!(chart.points.len(), 2);
    assert_eq!(chart.points[0].value, ChartValue::Measured { value: 5., partial: false });
    assert_eq!(chart.points[1].value, ChartValue::Measured { value: 11., partial: false });
    assert_eq!(chart.points[0].step_key, chart.points[1].step_key);
    assert_ne!(chart.points[0].visit, chart.points[1].visit);
    assert_eq!(chart.points[0].label, "Lat-DRAM-Read");
    assert_eq!(chart.points[0].step_alias.as_deref(), Some("probe"));
    assert_eq!(chart.points[1].step_label.as_deref(), Some("warm · 1/2/1 · step 1"));
    assert_ne!(chart.points[0].sweep.as_ref().unwrap().series, chart.points[1].sweep.as_ref().unwrap().series);
}
