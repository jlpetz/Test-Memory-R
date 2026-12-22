use std::io::Cursor;

use serde_json::json;

use super::*;

fn lines(rows: &[Value]) -> Vec<u8> {
    let mut bytes = Vec::new();
    for row in rows {
        let mut row = row.clone();
        row.as_object_mut().unwrap().entry("run_id").or_insert(json!("r"));
        serde_json::to_writer(&mut bytes, &row).unwrap();
        bytes.push(b'\n');
    }
    bytes
}

fn head() -> Value {
    json!({"format":"tmr.live","version":3,"sample_period_ms":1000,"sources":[],"sensors":[]})
}

fn sample(ms: u64, seq: u64) -> Value {
    json!({"kind":"sample","run_ms":ms,"at_unix_ms":100000 + ms,"seq":seq,"cycle":1,"step":seq,"name":"Read",
        "step_ms":500,"values":[],"feeds":[]})
}

fn load(rows: &[Value]) -> Recording {
    parse(Cursor::new(lines(rows)), None, None, &|| false).unwrap()
}

#[test]
fn counters_summaries_and_detail_describe_one_failure_each() {
    let mut tick = sample(3000, 2);
    tick["test_errors"] = json!(2);
    tick["whea_errors"] = json!(1);
    tick["ended"] = json!(true);
    let detail = json!({"kind":"failed_check","class":"test","thread":1,"run_ms":2200,"cycle":1,"step":2,"name":"Read"});
    let summary = json!({"kind":"failed_check_summary","class":"test","count":2,"first_run_ms":2200,"last_run_ms":2210,"dropped_detail":1});
    let rec = load(&[head(), sample(900, 1), detail, summary, tick]);
    assert_eq!(rec.start_unix_ms, Some(100000));
    assert!(rec.ended && !rec.incomplete);
    assert_eq!(rec.total_errors, 3);
    let errors = rec.markers.iter().filter(|m| m.kind == MarkerKind::Error).collect::<Vec<_>>();
    assert_eq!(errors.iter().map(|m| m.ms).collect::<Vec<_>>(), [2200, 2210, 3000]);
    assert!(errors[0].label.contains("Worker 1"));
    assert_eq!(errors[2].origin, MarkerOrigin::Counter { since_ms: 900, count: 1 });
    let steps = rec.markers.iter().filter(|m| m.kind == MarkerKind::Step).map(|m| m.ms).collect::<Vec<_>>();
    assert_eq!(steps, [400, 2500]);
    assert!(rec.series.is_empty());
}

#[test]
fn summary_at_the_same_time_keeps_an_explicitly_different_step() {
    let detail = json!({"kind":"failed_check","class":"test","run_ms":500,"cycle":1,"step":2,"thread":0});
    let summary = |step| json!({"kind":"failed_check_summary","class":"test","cycle":1,"step":step,"count":1,"first_run_ms":500});
    let rec = load(&[head(), detail, summary(2), summary(3)]);
    let labels: Vec<_> = rec.markers.iter().filter(|m| m.kind == MarkerKind::Error).map(|m| &m.label).collect();
    assert_eq!(labels.len(), 2);
    assert!(labels[0].contains("Step 2") && labels[0].contains("Worker 0"));
    assert!(labels[1].contains("Step 3") && labels[1].contains("recorded summary"));
}

#[test]
fn the_count_includes_a_short_step_entirely_between_samples() {
    let sample = |ms, cycle, step, n| json!({"kind":"sample","run_ms":ms,"cycle":cycle,"step":step,"test_errors":n});
    let failed = |ms, cycle, step| json!({"kind":"failed_check","class":"test","run_ms":ms,"cycle":cycle,"step":step});
    let rec = load(&[
        head(),
        sample(0, 1, 11, 0),
        failed(1000, 1, 12),
        sample(2000, 1, 13, 1),
        failed(2500, 1, 14),
        failed(3500, 2, 1),
        sample(4000, 2, 2, 3),
        // The timestamp is in this interval, but this check's recorded step is outside its numbered steps.
        failed(4500, 2, 8),
        sample(6000, 2, 4, 4),
    ]);
    let intervals: Vec<_> = rec
        .markers
        .iter()
        .filter_map(|m| match m.origin {
            MarkerOrigin::Counter { count, .. } => Some((m.ms, count)),
            _ => None,
        })
        .collect();
    assert_eq!(intervals, [(6000, 1)]);
}

#[test]
fn delayed_step_totals_use_each_matching_failed_check_once() {
    let reading =
        |ms, step, errors, seal| json!({"kind":"sample","run_ms":ms,"cycle":3,"step":step,"test_errors":errors,"seal_errors":seal});
    let failed = |ms, step, worker| json!({"kind":"failed_check","class":"test","run_ms":ms,"cycle":3,"step":step,"thread":worker});
    let rec = load(&[
        head(),
        reading(0, 12, 0, 0),
        failed(1100, 12, 4),
        failed(1100, 12, 5),
        failed(1600, 12, 4),
        // A different step's checked event must not account for a missing check in step 12 or 13.
        failed(1900, 8, 2),
        reading(9000, 12, 0, 0),
        reading(11000, 13, 3, 0),
        reading(13000, 13, 4, 1),
    ]);
    let errors = rec.markers.iter().filter(|m| m.kind == MarkerKind::Error).collect::<Vec<_>>();
    assert_eq!(errors.iter().map(|m| m.ms).collect::<Vec<_>>(), [1100, 1100, 1600, 1900, 13000, 13000]);
    assert_eq!(errors[4].class, Some(ErrorClass::Test));
    assert_eq!(errors[5].class, Some(ErrorClass::Seal));
    assert!(errors[4..].iter().all(|m| m.origin == MarkerOrigin::Counter { since_ms: 11000, count: 1 }));
    assert_eq!(rec.total_errors, 5);
}

#[test]
fn version_one_opens_progress_without_sensor_columns_or_row_kinds() {
    let header = json!({"format":"tmr.live","version":1,"run_id":"r","sample_period_ms":2000});
    let sample = json!({"run_id":"r","seq":1,"run_ms":10500,"cycle":1,"step":2,"name":"Read","step_ms":500,"test_errors":1,"ended":true});
    let rec = parse(Cursor::new(lines(&[header, sample])), None, None, &|| false).unwrap();
    assert!(rec.ended && rec.series.is_empty());
    assert_eq!((rec.duration_ms, rec.sample_count, rec.total_errors), (10500, 1, 1));
    assert!(rec.markers.iter().any(|m| m.ms == 10000 && m.kind == MarkerKind::Step));
}

#[test]
fn complete_rows_before_torn_tail_survive_and_wrong_runs_are_ignored() {
    let mut other = sample(10000, 9);
    other["run_id"] = json!("different");
    let mut bytes = lines(&[head(), sample(2000, 1), other]);
    bytes.extend(br#"{"kind":"sample","ended":true"#);
    let rec = parse(Cursor::new(bytes), Some("r"), None, &|| false).unwrap();
    assert_eq!((rec.duration_ms, rec.sample_count), (2000, 1));
    assert!(rec.incomplete && !rec.ended);
    assert!(parse(Cursor::new(lines(&[head()])), Some("different"), None, &|| false).is_err());
}

fn column(source: &str, id: &str, label: &str) -> Value {
    json!({"source":source,"id":id,"label":label,"unit":"°C"})
}

#[test]
fn address_based_dimm_numbers_apply_to_old_recordings_without_relabelling_named_slots() {
    let mut header = head();
    header["sources"] = json!(["ZenTimings", "LHM"]);
    header["sensors"] = json!([
        column("ZenTimings", "dimm/spd-52/spd_hub_temp_c", "SPD 0x52 SPD hub"),
        column("ZenTimings", "dimm/1/dimm_temp_c", "SPD 0x50 DIMM"),
        {"source":"ZenTimings","id":"dimm/spd-57/vddq_mv","label":"#1 VDDQ","unit":"V"},
        column("ZenTimings", "dimm/spd-51/dimm_temp_c", "B2 DIMM"),
        column("ZenTimings", "dimm/spd-58/dimm_temp_c", "SPD 0x58 DIMM"),
        column("LHM", "/memory/dimm/2/temperature/0", "DIMM #2 Temperature"),
    ]);
    let mut row = sample(1000, 1);
    row["feeds"] = json!([[1000, 101000, 101000], [1000, 101000, 101000]]);
    row["values"] = json!([49.5, 45.5, 1.35, 44, 41, 49.5]);
    let rec = load(&[header, row]);
    let label = |id| rec.series.iter().find(|s| s.id == id).unwrap().label.as_str();
    assert_eq!(label("dimm/spd-52/spd_hub_temp_c"), "DIMM #2 SPD hub");
    assert_eq!(label("dimm/1/dimm_temp_c"), "DIMM #0");
    assert_eq!(label("dimm/spd-57/vddq_mv"), "DIMM #7 VDDQ");
    assert_eq!(label("dimm/spd-51/dimm_temp_c"), "B2 DIMM");
    assert_eq!(label("dimm/spd-58/dimm_temp_c"), "SPD 0x58 DIMM");
    assert_eq!(label("/memory/dimm/2/temperature/0"), "DIMM #2 Temperature");
}

#[test]
fn fixed_schema_uses_source_times_and_physical_temperatures_with_visible_breaks() {
    let mut header = head();
    header["sources"] = json!(["LibreHardwareMonitor", "ZenTimings"]);
    header["sensors"] = json!([
        column("LibreHardwareMonitor", "/intelcpu/0/temperature/0", "CPU #0 CPU Core #1"),
        column("LibreHardwareMonitor", "/intelcpu/0/temperature/1", "CPU #0 CPU Core #2"),
        column("LibreHardwareMonitor", "/intelcpu/0/temperature/2", "CPU #0 CPU Package"),
        column("LibreHardwareMonitor", "/intelcpu/0/temperature/3", "CPU #0 Distance to TjMax"),
        column("ZenTimings", "dimm/spd-50/spd_hub_temp_c", "A1 SPD hub"),
        column("ZenTimings", "dimm/spd-50/pmic_temp_c", "A1 PMIC"),
    ]);
    let mut rows = vec![header.clone()];
    for (seq, ms, cpu, dimm) in [(1, 1000, Some(60.), Some(0.)), (2, 2000, None, None), (4, 4000, Some(70.), Some(40.))] {
        let mut row = sample(ms, seq);
        row["feeds"] = json!([[ms - 1, 100000 + ms - 1, 100000 + ms - 10], [ms - 2, 100000 + ms - 2, 100000 + ms - 20]]);
        row["values"] = json!([50, 60, cpu, 100, dimm, 80]);
        rows.push(row);
    }
    let rec = load(&rows);
    assert_eq!(rec.series.len(), 7);
    assert_eq!(rec.series.iter().filter(|s| s.preferred).count(), 2);
    let core = rec.series.iter().find(|s| s.id == "/intelcpu/0/temperature/0").unwrap();
    assert_eq!(core.bounds, Some((50., 50.)));
    assert!(!core.preferred);
    let cpu = &rec.series[0];
    assert_eq!(cpu.label, "CPU #0 package");
    assert_eq!(cpu.points[0], SensorPoint { ms: 999, value: Some(60.), age_ms: Some(9) });
    assert_eq!(cpu.points.iter().map(|p| p.value).collect::<Vec<_>>(), [Some(60.), None, None, Some(70.)]);
    let dimm = &rec.series[1];
    assert_eq!(dimm.label, "A1 SPD hub");
    assert_eq!(dimm.points[0].value, Some(0.));
    let mut invalid = sample(0, 1);
    invalid["feeds"] = json!([[null, null, null], [null, null, null]]);
    assert!(parse(Cursor::new(lines(&[header, invalid])), None, None, &|| false).unwrap_err().contains("sensor or source count"));
}

#[test]
fn v2_assembles_split_polls_rejects_partial_values_and_derives_one_cpu_average() {
    let mut definitions = vec![json!({"format":"tmr.live","version":2})];
    for (id, name) in [("0", "CPU #0 Core #1"), ("1", "CPU #0 Core #2")] {
        let mut def = column("LHM", &format!("/intelcpu/0/temperature/{id}"), name);
        def["kind"] = json!("sensor_definition");
        definitions.push(def);
    }
    let poll = |seq, ms, part, parts, id, v| {
        json!({"kind":"sensor_poll","seq":seq,"run_ms":ms,"source":"LHM","parts":parts,"part":part,
        "at_unix_ms":10000+ms,"sampled_at_unix_ms":9990+ms,"readings":[[format!("/intelcpu/0/temperature/{id}"),v]]})
    };
    definitions.extend([poll(1, 100, 1, 2, 0, 40), poll(1, 100, 2, 2, 1, 60), poll(3, 300, 1, 2, 0, 80)]);
    let rec = load(&definitions);
    assert!(rec.incomplete);
    assert_eq!(rec.series.len(), 3);
    assert_eq!(rec.series.iter().filter(|s| s.preferred).count(), 1);
    let series = &rec.series[0];
    assert_eq!(series.label, "CPU #0 core average");
    assert_eq!(series.points[0], SensorPoint { ms: 100, value: Some(50.), age_ms: Some(10) });
    assert_eq!(series.points.last().unwrap().value, None);
    assert_eq!(rec.duration_ms, 300);
}

#[test]
fn v2_unit_redefinitions_are_reused_and_bounded_across_one_sensor_id() {
    let mut sensors = Sensors::new(&json!({}), None).unwrap();
    let mut row = json!({"source":"Feed","id":"same","unit":"unit-0"});
    for i in 0..tmr_recorder::MAX_COLUMNS {
        row["unit"] = json!(format!("unit-{i}"));
        sensors.definition(&row).unwrap();
    }
    row["label"] = json!("Renamed channel");
    row["unit"] = json!("unit-0");
    sensors.definition(&row).unwrap();
    row["unit"] = json!("unseen");
    assert!(sensors.definition(&row).unwrap_err().contains("Too many distinct"));
}

#[test]
fn long_trace_is_bounded_and_preserves_extrema_gaps_and_exact_error_neighbours() {
    let mut header = head();
    header["sources"] = json!(["ZenTimings"]);
    header["sensors"] = json!([column("ZenTimings", "cpu/tdie", "CPU (Tctl/Tdie)")]);
    let mut rows = lines(&[header]);
    for seq in 1..=14500 {
        let ms = seq * 1000;
        let mut row = sample(ms, seq);
        row["step"] = json!(1);
        let value = match seq {
            200 => Some(98.),
            201 => Some(10.),
            202..=205 => None,
            _ => Some(40.),
        };
        row["values"] = json!([value]);
        row["feeds"] = json!([[ms, ms + 100000, ms + 99900]]);
        rows.extend(lines(&[row]));
    }
    let at = 6174000;
    let rec = parse(Cursor::new(rows), None, Some(at), &|| false).unwrap();
    let points = &rec.series[0].points;
    assert!(rec.downsampled && points.len() < 4102);
    assert!(points.iter().any(|p| p.value == Some(98.)) && points.iter().any(|p| p.value == Some(10.)));
    assert!(points.iter().any(|p| p.value.is_none() && (202000..=205000).contains(&p.ms)));
    assert!(points.iter().any(|p| p.ms == 6173000) && points.iter().any(|p| p.ms == 6174000));
    let buckets = &rec.series[0].buckets;
    assert!(buckets.len() <= 1024 && buckets.iter().any(|b| b.has_gap));
    let count: u64 = buckets.iter().map(|b| b.count).sum();
    assert_eq!(count, 14500 - 4);
    let sum: f64 = buckets.iter().map(|b| b.mean * b.count as f64).sum();
    assert!((sum - (count as f64 * 40. + 28.)).abs() < 1e-6);
}

#[test]
fn sensor_catalog_preserves_rails_rpm_and_channels_without_values() {
    let mut header = head();
    header["sources"] = json!(["ZenTimings", "LibreHardwareMonitor"]);
    header["sensors"] = json!([
        {"source":"ZenTimings","id":"dimm/a/vdd","label":"A VDD","unit":"V"},
        {"source":"ZenTimings","id":"dimm/a/vpp","label":"A VPP","unit":"V"},
        {"source":"LibreHardwareMonitor","id":"fan/0","label":"Case fan","unit":"RPM"}
    ]);
    let mut tick = sample(1000, 1);
    tick["feeds"] = json!([[999, 100999, 100990], [995, 100995, 100980]]);
    tick["values"] = json!([1.35, null, 0]);
    let rec = load(&[header, tick]);
    assert_eq!(rec.series.iter().map(|s| (s.unit, s.bounds)).collect::<Vec<_>>(), [
        (SensorUnit::Voltage, Some((1.35, 1.35))),
        (SensorUnit::Voltage, None),
        (SensorUnit::Fan, Some((0., 0.)))
    ]);
    assert!(rec.series.iter().all(|s| !s.preferred));
}

#[test]
fn arbitrary_units_keep_their_values_and_share_a_scale_only_when_the_symbols_match() {
    let mut header = head();
    let long_id = format!("hardware/{}/Voltage/7", "a".repeat(490));
    header["sources"] = json!(["ZenTimings", "LibreHardwareMonitor"]);
    header["sensors"] = json!([
        {"source":"ZenTimings","id":"fclk","label":"FCLK","unit":"MHz"},
        {"source":"LibreHardwareMonitor","id":"clock/0","label":"Core clock","unit":"MHz"},
        {"source":"LibreHardwareMonitor","id":"power/0","label":"Package power","unit":"W"},
        {"source":"LibreHardwareMonitor","id":"factor/0","label":"Ratio","unit":""},
        {"source":"LibreHardwareMonitor","id":"future/0","label":"New metric","unit":"widgets/s"},
        {"source":"ZenTimings","id":"dimm/a/limit_high_c","label":"High threshold","unit":"°C"},
        {"source":"ZenTimings","id":long_id,"label":"Remote rail","unit":"V"}
    ]);
    let mut tick = sample(1000, 1);
    tick["feeds"] = json!([[999, 100999, 100990], [995, 100995, 100980]]);
    tick["values"] = json!([2000, 5011.5, 42.25, 0, -0.03125, 85, 0.65]);
    let rec = load(&[header, tick]);
    let lookup = |id: &str| rec.series.iter().find(|s| s.id == id).unwrap();
    assert_eq!(lookup("fclk").unit, lookup("clock/0").unit);
    assert_eq!(lookup("power/0").unit.title(&rec), "Power");
    assert_eq!(lookup("factor/0").unit.title(&rec), "Unitless");
    assert_eq!(lookup("future/0").unit.symbol(&rec), "widgets/s");
    assert_eq!(lookup("future/0").bounds, Some((-0.03125, -0.03125)));
    assert_eq!(lookup("clock/0").bounds, Some((5011.5, 5011.5)));
    assert_eq!(lookup("factor/0").bounds, Some((0., 0.)));
    assert_eq!(lookup(&long_id).bounds, Some((0.65, 0.65)));
    assert_eq!(rec.other_units.len(), 4);
    assert!(rec.series.iter().all(|s| !s.preferred));
}

#[test]
fn healthy_repeated_exports_join_but_stale_and_unobserved_ticks_break_the_line() {
    let mut header = head();
    header["sources"] = json!(["ZenTimings"]);
    header["sensors"] = json!([column("ZenTimings", "cpu/tdie", "CPU Tctl/Tdie")]);
    header["sample_period_ms"] = json!(2000);
    header["zen_expected_period_ms"] = json!(4000);
    let mut rows = vec![header];
    for (i, (ms, refresh, value, connected)) in [
        (2000, 98000, Some(46.5), true),
        (4000, 98000, None, true),
        (6000, 102000, Some(47.), true),
        (8000, 102000, None, false),
        (10000, 106000, Some(48.), true),
        (12000, 106000, None, true),
        (14000, 106000, None, true),
        (16000, 106000, None, true),
        (18000, 106000, None, true),
        (20000, 106000, None, true),
        (22000, 120000, Some(49.), true),
    ]
    .into_iter()
    .enumerate()
    {
        let mut row = sample(ms, i as u64 + 1);
        row["feeds"] = if connected { json!([[ms, 100000 + ms, refresh]]) } else { json!([[null, null, refresh]]) };
        row["values"] = json!([value]);
        rows.push(row);
    }
    let rec = load(&rows);
    let trace = &rec.series[0].points;
    assert_eq!(trace.iter().map(|p| (p.ms, p.value)).collect::<Vec<_>>(), [
        (2000, Some(46.5)),
        (6000, Some(47.)),
        (8000, None),
        (10000, Some(48.)),
        (20000, None),
        (22000, Some(49.))
    ]);
}

/// Supply one archived JSONL or its containing directory. Runs on the test thread without creating a window.
#[test]
#[ignore = "requires TMR_TEST_RECORDINGS pointing at an archived capture or directory"]
fn archived_flight_recordings() {
    let path = std::path::PathBuf::from(std::env::var_os("TMR_TEST_RECORDINGS").expect("Set TMR_TEST_RECORDINGS"));
    let mut files = 0;
    let mut directories = vec![path];
    while let Some(path) = directories.pop() {
        if path.is_dir() {
            directories.extend(std::fs::read_dir(path).unwrap().map(|e| e.unwrap().path()));
        } else if path.extension().is_some_and(|e| e == "jsonl") {
            let rec = read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
            assert!(rec.sample_count > 0);
            assert!(rec.markers.windows(2).all(|p| p[0].ms <= p[1].ms));
            assert!(rec.series.iter().all(|s| s.points.windows(2).all(|p| p[0].ms <= p[1].ms)));
            eprintln!(
                "{}: {} samples, {} sensor series, {} markers, {} errors, ended={}",
                path.display(),
                rec.sample_count,
                rec.series.len(),
                rec.markers.len(),
                rec.total_errors,
                rec.ended
            );
            files += 1;
        }
    }
    assert!(files > 0);
}
