use serde_json::{Value, json};

use super::*;

fn am4() -> Value {
    let timings = |dct, phyrdl| {
        json!({"dct":dct,"timings":{"Frequency":3600.0,"CL":14,"RCDRD":14,"RP":14,"RAS":28,
        "PHYRDL":phyrdl,"RFC":288,"REFI":14029,"REFIns":7793.8889}})
    };
    json!({"schema":"zentimings.snapshot","schema_version":"1.0","export":{"serial_numbers":"omitted","raw_dumps":"omitted"},
        "config":{"timings":{"per_dct":[timings(0,28),timings(1,26)]}},
        "readings":{"stale":false,"sampled_at":"2026-11-05T10:00:00Z"}})
}

#[test]
fn compare_tracks_each_dct_and_handles_old_results_and_clock_jitter() {
    let before = am4();
    let mut after = before.clone();
    let channels = after.pointer_mut("/config/timings/per_dct").unwrap().as_array_mut().unwrap();
    channels.reverse();
    channels[1]["timings"]["PHYRDL"] = json!(26);
    channels[1]["timings"]["Frequency"] = json!(3600.0002);
    channels[1]["timings"]["REFIns"] = json!(7793.8891);
    assert_eq!(zen::timing_line(&before).unwrap(), "ZenTimings 3600 MT/s · DCT 0 14-14-14-28");
    let changes = zen::differences(Some(&before), Some(&after));
    assert_eq!(changes.len(), 1);
    assert_eq!((&*changes[0].field, &*changes[0].baseline, &*changes[0].current), ("ZenTimings DCT 0 PHYRDL", "28", "26"));
    assert_eq!(zen::differences(None, Some(&before))[0].baseline, "unavailable");
    assert!(zen::differences(None, None).is_empty());
    after.pointer_mut("/config/timings/per_dct/1/timings").unwrap().as_object_mut().unwrap().remove("REFI");
    assert!(zen::differences(Some(&before), Some(&after)).iter().any(|d| d.field.ends_with("REFI") && d.current == "absent"));
    after["config"]["timings"]["per_dct"][1]["dct"] = json!(1);
    assert!(zen::timing_line(&after).is_err());
}

#[test]
fn freshness_and_export_privacy_follow_the_snapshot_sections() {
    let mut doc = am4();
    let now = "2026-11-05T10:00:30Z".parse().unwrap();
    assert!(zen::sampled_at(&doc, now).is_ok());
    assert!(zen::sampled_at(&doc, now + chrono::TimeDelta::milliseconds(1)).is_err());
    assert!(zen::sampled_at(&doc, now - chrono::TimeDelta::seconds(31)).is_err());
    doc["readings"]["stale"] = json!(true);
    assert!(zen::sampled_at(&doc, now).is_err());
    doc.as_object_mut().unwrap().remove("readings");
    doc["generated_at"] = json!("2026-11-05T10:00:29Z");
    doc["app"] = json!({"auto_refresh":true});
    assert!(zen::sampled_at(&doc, now).is_ok());
    doc["schema_version"] = json!("2");
    assert!(zen::sampled_at(&doc, now).is_err());
    assert!(zen::shareable(&doc));
    doc["static"] = json!({"spd":[{"info":{"ModuleSerialNumber":"0123"}}]});
    assert!(!zen::shareable(&doc));
    doc["static"] = json!({"memory":{"modules":[{"serial_number":null}]}});
    assert!(zen::shareable(&doc));
    doc["export"]["raw_dumps"] = json!("included");
    assert!(!zen::shareable(&doc));
}

#[test]
fn zen_preserves_per_module_rails_and_spd_temperatures() {
    let dimm = |index, slot, spd, vddq| {
        json!({"module_index":index,"slot":slot,"spd_hub_temp_c":spd,"vddq_mv":vddq,
        "vdd_mv":1365,"vpp_mv":1800,"pmic_temp_range":"< 85 C","pmic_temp_c":null})
    };
    let doc = json!({"readings":{"power_table":{"fclk_mhz":2000,"vddcr_soc_v":1.2153,"vdd_misc_v":null},
        "dimm":[dimm(0,"A1",38.25,1380),dimm(1,"B1",39.25,1365)]}});
    let by_id: BTreeMap<_, _> = zen::readings(&doc).into_iter().map(|r| (r.id, (r.label, r.unit, r.value))).collect();
    assert_eq!(by_id.len(), 9);
    assert_eq!(by_id["dimm/1/spd_hub_temp_c"], ("B1 SPD hub".into(), "°C", 39.25));
    assert_eq!(by_id["dimm/0/vddq_mv"].1, "V");
    assert!((by_id["dimm/0/vddq_mv"].2 - 1.380).abs() < 1e-10);
    assert!((by_id["dimm/1/vddq_mv"].2 - 1.365).abs() < 1e-10);
    assert_eq!(by_id["power_table/vddcr_soc_v"].2, 1.2153);
}

fn source_tree() -> Vec<Reading> {
    let node = |id: &str, kind, name, value: Value| json!({"SensorId":id,"Type":kind,"Text":name,"RawValue":value});
    let mut sensors: Vec<_> =
        (0..4).map(|i| node(&format!("/memory/dimm/{i}/temperature/0"), "Temperature", "Memory", json!("39,25 °C"))).collect();
    sensors.extend([
        node("/memory/dimm/0/temperature/1", "Temperature", "Limit", json!(85)),
        node("/memory/dimm/9/temperature/0", "Temperature", "Empty", Value::Null),
        node("/gpu-amd/0/temperature/0", "Temperature", "GPU Package", json!(65)),
        node("/intelcpu/0/temperature/0", "Temperature", "CPU Package", json!(62)),
        node("/amdcpu/0/temperature/2", "Temperature", "Core (Tctl/Tdie)", json!(55)),
        node("/amdcpu/0/temperature/3", "Temperature", "CCD1", json!(60)),
        node("/amdcpu/0/voltage/1", "Voltage", "SoC (SVI2 TFN)", json!("1190 mV")),
        node("/intelcpu/0/voltage/1", "Voltage", "Vcore", json!(1.33)),
        node("/amdcpu/0/voltage/6", "Voltage", "Renamed SVI2", json!(1.33)),
    ]);
    let tree = json!({"Children":[{"Children":sensors}]});
    libre::parse(&serde_json::to_vec(&tree).unwrap()).unwrap()
}

#[test]
fn libre_filters_actual_readings_by_identity_and_normalizes_units() {
    let sensors = source_tree();
    assert_eq!(sensors.len(), 8);
    for (n, sensor) in sensors[..4].iter().enumerate() {
        assert_eq!(sensor.id, format!("/memory/dimm/{n}/temperature/0"));
        assert_eq!((sensor.unit, sensor.value), ("°C", 39.25));
    }
    assert_eq!((sensors[7].unit, sensors[7].value), ("V", 1.19));
    assert!(libre::parse(br#"{"error":"not a sensor tree"}"#).is_none());
}

#[test]
fn missing_reappearing_and_ambiguous_ids_do_not_reuse_previous_readings() {
    let progress = Arc::new(ProgressTracker::new());
    progress.timeline.begin(Instant::now());
    let (tx, rx) = mpsc::sync_channel(16);
    progress.timeline.connect(Some(tx));
    let mut ctx = Acquisition { progress: Arc::clone(&progress), coverage: Coverage::default() };
    let mut src = Source::new(LIBRE);
    let full = source_tree();
    let id = &full[2].id;
    src.publish(full.clone(), Some(10), &mut ctx);
    let mut ambiguous = full.clone();
    ambiguous.push(full[2].clone());
    src.publish(ambiguous, None, &mut ctx);
    src.publish(Vec::new(), None, &mut ctx);
    src.publish(Vec::new(), None, &mut ctx);
    src.publish(full.clone(), Some(30), &mut ctx);
    let polls: Vec<_> = rx
        .try_iter()
        .map(|e| match e {
            crate::live_history::Event::Sensors(p) => p,
            _ => panic!("expected poll"),
        })
        .collect();
    assert_eq!(polls.iter().map(|p| (p.seq, p.readings.len())).collect::<Vec<_>>(), [(1, 8), (2, 7), (3, 0), (4, 8)]);
    assert!(polls[1].readings.iter().all(|r| r.id != *id));
    let cache = progress.hardware.lock().unwrap();
    let summary = &cache.sensors[LIBRE][id];
    assert_eq!(summary.observations, 2);
    assert_eq!(summary.min.readings_in_step, 2);
    assert_eq!(summary.min.sampled_at_unix_ms, Some(10));
    assert_eq!(cache.sensors[LIBRE][&full[1].id].observations, 3);
}

#[test]
fn live_file_replacement_is_followed_and_a_repeated_export_counts_only_once() {
    let dir = crate::results::TempDir::new("zen-poll");
    let path = PathBuf::from(dir.file("live.json"));
    let mut file = ZenFile { paths: vec![path.clone()], explicit: false, sampled: None };
    let progress = Arc::new(ProgressTracker::new());
    progress.timeline.begin(Instant::now());
    let mut ctx = Acquisition { progress: Arc::clone(&progress), coverage: Coverage::default() };
    let mut src = Source::new(ZEN);
    let mut doc = am4();
    let now = Utc::now();
    let write = |doc: &Value| {
        let mut bytes = Vec::from(b"\xef\xbb\xbf" as &[u8]);
        bytes.extend(serde_json::to_vec(doc).unwrap());
        std::fs::write(&path, bytes).unwrap();
    };
    doc["readings"]["sampled_at"] = json!((now - chrono::TimeDelta::seconds(2)).to_rfc3339());
    doc["readings"]["dimm"] = json!([{"module_index":0,"slot":"A1","dimm_temp_c":32.25}]);
    write(&doc);
    file.poll(&mut ctx, &mut src, true);
    file.poll(&mut ctx, &mut src, false);
    doc["readings"]["sampled_at"] = json!(now.to_rfc3339());
    doc["config"]["timings"]["per_dct"][0]["timings"]["CL"] = json!(16);
    write(&doc);
    file.poll(&mut ctx, &mut src, false);
    let cache = progress.hardware.lock().unwrap();
    assert_eq!(cache.document.get().unwrap()["config"]["timings"]["per_dct"][0]["timings"]["CL"], 14);
    assert_eq!(cache.sensors[ZEN]["dimm/0/dimm_temp_c"].observations, 2);
}
