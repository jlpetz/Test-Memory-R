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
    assert_eq!((chart.cpu.as_str(), chart.started.as_str(), chart.elapsed_secs), ("Test CPU", "2026-12-17 14:06", 325));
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

/// Inspect the same saved Performance files through both public entry points without running their workloads.
#[test]
#[ignore = "set TMR_TEST_CHART_BASELINE and TMR_TEST_CHART_CURRENT to two saved Performance results"]
fn inspect_saved_performance_pair() {
    let file = |name| std::env::var(name).expect("set both test file paths");
    let paths = [file("TMR_TEST_CHART_BASELINE"), file("TMR_TEST_CHART_CURRENT")];
    let compared = crate::commands::compare_results(&paths[0], &paths[1]).expect("load pair");
    for (path, chart) in paths.iter().zip(compared.charts) {
        let saved = crate::commands::saved_run(path).expect("load single file");
        assert!(!chart.points.is_empty(), "expected a saved Performance result");
        assert_eq!(chart.points.len(), saved.summary.chart.points.len());
        println!("{}", chart.context);
        for (a, b) in chart.points.iter().zip(&saved.summary.chart.points) {
            assert_eq!((&a.label, a.value, a.extent_bytes), (&b.label, b.value, b.extent_bytes));
            println!("  {:?}  {}  {:?}  {:?} B/thread  target {:?} MiB/s", a.panel, a.label, a.value, a.extent_bytes, a.target_mib_s);
        }
    }
}
