use std::path::PathBuf;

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
fn saved_provider_controls_preserve_legacy_pipe_periods_and_explicit_match() {
    let mut errors = Vec::new();
    let migrated = Integrations::parse(&json!({"zen_priority":"auto", "lhm_priority":"normal"}), &mut errors);
    assert_eq!(migrated.zen_priority, CompanionPriority::OneAbove);
    assert_eq!(serde_json::to_value(&migrated).unwrap()["zen_priority"], "tmr+1");
    assert_eq!(migrated.lhm_priority, CompanionPriority::Normal);
    for choice in CompanionPriority::OPTIONS {
        assert_eq!(CompanionPriority::parse(choice.as_str()), Some(choice));
    }
    let mut value = json!({"zen_transport":"named-pipe", "zen_expected_seconds":3, "sample_seconds":2});
    let legacy = Integrations::parse(&value, &mut errors);
    assert_eq!(legacy.zen_expected_period().as_millis(), 3000);
    assert!(!legacy.zen_start && !legacy.lhm_start && legacy.zen_close_on_exit && legacy.lhm_close_on_exit);
    value["zen_interval_ms"] = Value::Null;
    let matched = Integrations::parse(&value, &mut errors);
    assert_eq!(matched.zen_expected_period(), matched.period());
    assert_eq!(matched.zen_expected_seconds, Some(3));
    value["zen_interval_ms"] = json!(1750);
    value["lhm_interval_ms"] = json!(500);
    value["zen_priority"] = json!("above-normal");
    let configured = Integrations::parse(&value, &mut errors);
    assert_eq!(configured.zen_expected_period().as_millis(), 1750);
    assert_eq!(configured.lhm_interval(), 500);
    assert_eq!(configured.zen_priority, CompanionPriority::AboveNormal);
    assert!(errors.is_empty());
    value["zen_interval_ms"] = json!(999);
    value["lhm_interval_ms"] = json!(3000);
    value["lhm_close_on_exit"] = json!(2);
    value["lhm_priority"] = json!("tmr+7");
    let rejected = Integrations::parse(&value, &mut errors);
    assert_eq!(errors.len(), 4);
    assert!(rejected.lhm_close_on_exit);
    assert_eq!((rejected.zen_interval_ms, rejected.lhm_interval_ms), (None, None));
}

#[test]
fn a_long_negotiated_zen_pipe_period_is_fresh_between_updates() {
    let mut doc = am4();
    doc["readings"]["dimm"] = json!([{"module_index":0, "slot":"A2", "dimm_temp_c":41}]);
    let mut diag = poll::Diagnostics { provider_interval_ms: Some(60_000), ..Default::default() };
    let now = "2026-11-05T10:00:45Z".parse().unwrap();
    let sampled = zen::sampled_at(&doc, now, &mut diag).unwrap();
    let mut live = HardwareView::waiting(&Integrations::default()).zen;
    live.receive_batch(
        Companion::Zen,
        &zen::readings(&doc, integrations::SensorScope::Light),
        Some(sampled),
        now.timestamp_millis(),
        std::time::Instant::now(),
        Some(&diag),
    );
    assert_eq!(live.status(std::time::Instant::now() + std::time::Duration::from_secs(10)), FeedStatus::Receiving);
    assert!(zen::sampled_at(&doc, now + chrono::TimeDelta::minutes(3), &mut diag).is_err());
}

#[test]
fn freshness_and_export_privacy_follow_the_snapshot_sections() {
    let mut doc = am4();
    let now = "2026-11-05T10:00:30Z".parse().unwrap();
    let sampled = |doc: &Value, now| zen::sampled_at(doc, now, &mut poll::Diagnostics::default());
    assert!(sampled(&doc, now).is_ok());
    assert!(sampled(&doc, now + chrono::TimeDelta::milliseconds(1)).is_err());
    assert!(sampled(&doc, now - chrono::TimeDelta::seconds(31)).is_err());
    doc["readings"]["stale"] = json!(true);
    assert!(sampled(&doc, now).is_err());
    doc.as_object_mut().unwrap().remove("readings");
    doc["generated_at"] = json!("2026-11-05T10:00:29Z");
    doc["app"] = json!({"auto_refresh":true});
    assert!(sampled(&doc, now).is_ok());
    doc["schema_version"] = json!("2");
    assert!(sampled(&doc, now).is_err());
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
    let by_id: BTreeMap<_, _> =
        zen::readings(&doc, integrations::SensorScope::Full).into_iter().map(|r| (r.id, (r.label, r.unit, r.value))).collect();
    assert_eq!(by_id.len(), 13);
    assert_eq!(by_id["power_table/fclk_mhz"], ("FCLK".into(), "MHz".into(), Some(2000.0)));
    assert_eq!(by_id["power_table/vdd_misc_v"].2, None);
    assert_eq!(by_id["dimm/1/pmic_temp_c"].2, None);
    assert_eq!(by_id["dimm/1/spd_hub_temp_c"], ("B1 SPD hub".into(), "°C".into(), Some(39.25)));
    assert_eq!(by_id["dimm/0/vddq_mv"].1, "V");
    assert!((by_id["dimm/0/vddq_mv"].2.unwrap() - 1.380).abs() < 1e-10);
    assert!((by_id["dimm/1/vddq_mv"].2.unwrap() - 1.365).abs() < 1e-10);
    assert_eq!(by_id["power_table/vddcr_soc_v"].2, Some(1.2153));
}

#[test]
fn zen_full_records_the_published_sensors_once_and_light_keeps_the_original_channels() {
    use integrations::SensorScope;

    let fan = "hardware/SuperIO/Nuvoton%20NCT6797D/0/Fan/6";
    let mut doc = json!({"readings": {
        "cpu_tdie_c":41.5,
        "power_table":{"fclk_mhz":1996.2,"vddcr_soc_v":1.1875},
        "dimm":[{"id":"dimm/spd-52","module_index":1,"slot":"SPD 0x52","spd_hub_temp_c":39.0,
                 "vdd_mv":1365,"vin_bulk_mv":5110,"total_power_w":0.125,"dimm_temp_limit_crit_c":null,"pmic_high_temp":false}],
        "sensors":{"hidden_by_user":2,"items":[
            {"group":"Nuvoton NCT6797D","name":"Fan #7","id":fan,"type":"fan","unit":"RPM","value":0,"min":0,"max":3534},
            {"group":"SVI3 Telemetry","name":"Core current","id":"svicore","type":"current","unit":"A","value":12.5},
            {"group":"Board","name":"Air","type":"temperature","unit":"C","value":null},
            {"group":"Board","name":"A/B","type":"factor","unit":null,"value":1.0},
            {"group":"Board","name":"State","type":"state","value":true}
        ]}
    }});
    let shape = |doc: &Value, scope| {
        let rows = zen::readings(doc, scope);
        let count = rows.len();
        let mapped: BTreeMap<_, _> = rows.into_iter().map(|r| (r.id, (r.label, r.unit, r.value))).collect();
        assert_eq!(mapped.len(), count, "duplicate sensor identities");
        mapped
    };
    let light = shape(&doc, SensorScope::Light);
    assert_eq!(light.keys().map(String::as_str).collect::<Vec<_>>(), [
        "cpu/tdie", "dimm/spd-52/spd_hub_temp_c", "dimm/spd-52/vdd_mv", "power_table/vddcr_soc_v"
    ]);
    let compact = shape(&doc, SensorScope::Full);
    assert_eq!(compact.len(), 12);
    for (id, value) in &light {
        assert_eq!(compact.get(id), Some(value));
    }
    assert_eq!(compact[fan], ("Nuvoton NCT6797D / Fan #7".into(), "RPM".into(), Some(0.0)));
    assert_eq!(compact["dimm/spd-52/vin_bulk_mv"].2, Some(5110.0));
    assert_eq!(compact["dimm/spd-52/vin_bulk_mv"].1, "mV");
    assert_eq!(compact["dimm/spd-52/total_power_w"].1, "W");
    assert_eq!(compact["dimm/spd-52/dimm_temp_limit_crit_c"].2, None);
    assert_eq!(compact["sensor/Board/temperature/Air"].1, "°C");
    assert_eq!(compact["sensor/Board/factor/A~1B"].1, "");
    doc["readings"]["dimm"][0]["module_serial_number"] = json!(100041);
    doc["readings"]["channels"] = json!([
        {"id":fan,"label":"Nuvoton / fan","unit":"RPM","pointer":"/readings/sensors/items/0/value"},
        {"id":"dimm/spd-52/vdd_mv","label":"VDD","unit":"mV","pointer":"/readings/dimm/0/vdd_mv"},
        {"id":"extra","label":"Value","unit":"RPM","pointer":"/readings/dimm/0/module_serial_number"},
        {"id":"cpu/tdie","label":"CPU","unit":"V","pointer":"/readings/dimm/0/module_serial_number"}
    ]);
    assert_eq!(shape(&doc, SensorScope::Full), compact);
    doc["readings"]["sensors"]["items"].as_array_mut().unwrap().reverse();
    doc["readings"]["channels"] = Value::Null;
    assert_eq!(shape(&doc, SensorScope::Full), compact);
    let readings = zen::readings(&doc, SensorScope::Full);
    let mut cache = Cache::default();
    cache.update(ZEN, &readings);
    let full_ticker = cache.lines();
    cache.update(ZEN, &zen::readings(&doc, SensorScope::Light));
    assert_eq!(full_ticker, cache.lines());
    assert!(full_ticker[0].contains("DIMM #2 VDD 1.365 V") && !full_ticker[0].contains("Fan #7"));
}

#[test]
fn address_based_dimm_numbers_follow_the_bus_across_gaps_and_reordering() {
    let doc = json!({"readings":{"dimm":[
        {"module_index":0,"id":"dimm/spd-52","slot":"SPD 0x52","spd_hub_temp_c":49.5,"vddq_mv":1350},
        {"module_index":1,"id":"dimm/spd-50","dimm_temp_c":45.5},
        {"module_index":2,"id":"dimm/spd-53","slot":"A2","dimm_temp_c":44}
    ]}});
    let readings = zen::readings(&doc, integrations::SensorScope::Light);
    let labels: BTreeMap<_, _> = readings.iter().map(|r| (r.id.as_str(), r.label.as_str())).collect();
    assert_eq!(labels["dimm/spd-52/spd_hub_temp_c"], "DIMM #2 SPD hub");
    assert_eq!(labels["dimm/spd-52/vddq_mv"], "DIMM #2 VDDQ");
    assert_eq!(labels["dimm/spd-50/dimm_temp_c"], "DIMM #0");
    assert_eq!(labels["dimm/spd-53/dimm_temp_c"], "A2 DIMM");
    assert_eq!(temperatures::summary(Companion::Zen, &readings), ["ZT DIMM #2 49.5 °C", "ZT DIMM #0 45.5 °C", "ZT DIMM A2 44.0 °C"]);
}

#[test]
fn file_snapshot_uses_its_native_batch_stamp_and_registers_cpu_die_temperature() {
    let now = Utc::now();
    let completed = (now - chrono::TimeDelta::milliseconds(53)).timestamp_millis();
    let stamp = json!({"instance_id":"d563f583-cbba-4cf4-8b41-80d8327ae77f", "sequence":4, "completed_at_unix_ms":completed});
    let mut doc = am4();
    doc["schema_version"] = json!("1.1");
    doc["refresh"] = stamp;
    doc["readings"]["cpu_tdie_c"] = json!(39.75);
    doc["readings"]["dimm"] = json!([{"module_index":0,"slot":"A2","id":"dimm/spd-51","vdd_mv":1350,"dimm_temp_c":42.5}]);
    let file = ZenFile::new(&Integrations::default(), false);
    let mut diag = poll::Diagnostics::default();
    let bytes = serde_json::to_vec(&doc).unwrap();
    let ZenCandidate::Fresh(data) = file.parse_candidate(&bytes, true, true, &mut diag).unwrap() else { panic!("expected a fresh batch") };
    assert_eq!(diag.provider_refresh.unwrap().sequence, 4);
    assert_eq!(diag.refresh_source, Some(poll::RefreshSource::HardwareRefresh));
    assert_eq!(data.sampled_at_unix_ms, Some(completed));
    assert_eq!(data.timings.unwrap().1["schema_version"], "1.1");
    assert_eq!(temperatures::summary(Companion::Zen, &data.readings), ["CPU Tctl/Tdie 39.8 °C", "ZT DIMM A2 42.5 °C"]);
    let ids: BTreeMap<_, _> = data.readings.iter().map(|r| (r.id.as_str(), (r.unit.as_str(), r.value))).collect();
    assert_eq!(ids["cpu/tdie"], ("°C", Some(39.75)));
    assert_eq!(ids["dimm/spd-51/vdd_mv"], ("V", Some(1.35)));
    doc["refresh"]["sequence"] = json!(0);
    // Invalid metadata cannot be replaced by a recent serialization clock.
    doc["readings"]["sampled_at"] = json!(now.to_rfc3339());
    assert!(zen::sampled_at(&doc, now, &mut poll::Diagnostics::default()).is_err());
}

fn source_tree(scope: integrations::SensorScope) -> Vec<Reading> {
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
    libre::parse(&serde_json::to_vec(&tree).unwrap(), scope).unwrap()
}

#[test]
fn libre_light_keeps_its_previous_channels_and_full_adds_limits_gpu_and_vid_requests() {
    use integrations::SensorScope;

    let light = source_tree(SensorScope::Light);
    assert_eq!(light.len(), 9);
    for (n, sensor) in light[..4].iter().enumerate() {
        assert_eq!(sensor.id, format!("/memory/dimm/{n}/temperature/0"));
        assert_eq!((sensor.unit.as_str(), sensor.value), ("°C", Some(39.25)));
    }
    assert_eq!(light[4].value, None);
    assert_eq!((light[8].unit.as_str(), light[8].value), ("V", Some(1.19)));
    let full = source_tree(SensorScope::Full);
    assert_eq!(full.len(), 13);
    assert_eq!(full.iter().filter(|r| r.ticker).map(|r| &r.id).collect::<Vec<_>>(), light.iter().map(|r| &r.id).collect::<Vec<_>>());
    assert_eq!(temperatures::summary(Companion::Libre, &light), temperatures::summary(Companion::Libre, &full));
    let readings: BTreeMap<_, _> = full.iter().map(|r| (r.id.as_str(), r)).collect();
    assert_eq!(readings["/gpu-amd/0/temperature/0"].value, Some(65.0));
    assert_eq!(readings["/memory/dimm/0/temperature/1"].value, Some(85.0));
    assert_eq!(readings["/intelcpu/0/voltage/1"].label, "CPU #0 Vcore (VID request)");
    assert_eq!(readings["/amdcpu/0/voltage/6"].label, "CPU #0 Renamed SVI2 (VID request)");
    assert!(libre::parse(br#"{"error":"not a sensor tree"}"#, SensorScope::Full).is_none());
}

#[test]
fn live_file_replacement_is_followed_and_only_a_fresh_startup_snapshot_supplies_timings() {
    use std::os::windows::fs::OpenOptionsExt;

    let dir = crate::results::TempDir::new("zen-poll");
    let path = PathBuf::from(dir.file("live.json"));
    let mut file = ZenFile::new(&Integrations { zen_file: Some(path.clone()), ..Default::default() }, false);
    let mut doc = am4();
    let now = Utc::now();
    let write = |doc: &Value| {
        let mut bytes = Vec::from(b"\xef\xbb\xbf" as &[u8]);
        bytes.extend(serde_json::to_vec(doc).unwrap());
        std::fs::write(&path, bytes).unwrap();
    };
    doc["readings"]["sampled_at"] = json!((now - chrono::TimeDelta::seconds(2)).to_rfc3339());
    doc["generated_at"] = json!(now.to_rfc3339());
    doc["readings"]["dimm"] = json!([{"module_index":0,"slot":"A1","dimm_temp_c":32.25}]);
    write(&doc);
    let mut success = poll::Diagnostics::default();
    let first = file.poll_measured(true, &mut success).unwrap();
    assert_eq!(success.outcome, poll::Outcome::Ok);
    assert!(success.file_us.is_some() && success.parse_us.is_some() && success.os_error.is_none());
    assert_eq!(success.refresh_source, Some(poll::RefreshSource::SampledAt));
    assert_eq!(success.refresh_at_unix_ms, first.sampled_at_unix_ms);
    assert_eq!(success.generated_at_unix_ms, Some(now.timestamp_millis()));
    assert_eq!(success.generated_at_unix_ms.unwrap() - success.refresh_at_unix_ms.unwrap(), 2000);
    assert!(first.fresh);
    assert_eq!(first.timings.unwrap().1["config"]["timings"]["per_dct"][0]["timings"]["CL"], 14);
    assert_eq!(file.poll(false).unwrap().sampled_at_unix_ms, first.sampled_at_unix_ms);
    let lock = std::fs::OpenOptions::new().read(true).share_mode(0).open(&path).unwrap();
    let mut locked = poll::Diagnostics::default();
    assert_eq!(file.poll_measured(false, &mut locked).err().unwrap(), "open snapshot failed (Win32 32)");
    assert_eq!((locked.outcome, locked.os_error), (poll::Outcome::OpenFile, Some(32)));
    assert!(locked.file_us.is_some() && locked.parse_us.is_none() && locked.refresh_at_unix_ms.is_none());
    assert!(locked.generated_at_unix_ms.is_none());
    drop(lock);
    doc["readings"]["sampled_at"] = json!(now.to_rfc3339());
    doc["config"]["timings"]["per_dct"][0]["timings"]["CL"] = json!(16);
    write(&doc);
    let next = file.poll(false).unwrap();
    assert!(next.timings.is_none());
    assert!(next.sampled_at_unix_ms > first.sampled_at_unix_ms);
    doc["readings"]["stale"] = json!(true);
    write(&doc);
    let stale = file.poll(true).unwrap();
    assert!(!stale.fresh && stale.timings.is_none());
    assert_eq!(stale.readings[0].id, "dimm/0/dimm_temp_c");
    assert_eq!(stale.sampled_at_unix_ms, next.sampled_at_unix_ms);
}

#[test]
fn zen_diagnostics_time_decoding_and_report_the_source_selected_during_discovery() {
    let dir = crate::results::TempDir::new("zen-discovery-diagnostics");
    let path = PathBuf::from(dir.file("snapshot.json"));
    let missing = PathBuf::from(dir.file("absent.json"));
    let fresh = PathBuf::from(dir.file("timings.json"));
    let settings = Integrations { zen_file: Some(path.clone()), ..Default::default() };
    let mut file = ZenFile::new(&settings, false);
    std::fs::write(&path, "{").unwrap();
    let mut invalid = poll::Diagnostics::default();
    assert!(file.poll_measured(false, &mut invalid).is_err());
    assert_eq!(invalid.outcome, poll::Outcome::Parse);
    assert!(invalid.file_us.is_some() && invalid.parse_us.is_some() && invalid.os_error.is_none());
    std::fs::write(&path, "{}").unwrap();
    let mut unsupported = poll::Diagnostics::default();
    assert!(file.poll_measured(true, &mut unsupported).is_err());
    assert_eq!(unsupported.outcome, poll::Outcome::Validate);
    assert!(unsupported.parse_us.is_some() && unsupported.refresh_at_unix_ms.is_none());

    let mut doc = am4();
    let now = Utc::now();
    doc["readings"]["sampled_at"] = json!(now.to_rfc3339());
    let generated = now + chrono::TimeDelta::milliseconds(157);
    doc["generated_at"] = json!(generated.to_rfc3339());
    doc["readings"]["stale"] = json!(true);
    std::fs::write(&path, doc.to_string()).unwrap();
    file.candidates.paths.push(missing.clone());
    let mut fallback = poll::Diagnostics::default();
    let stale = file.poll_measured(true, &mut fallback).unwrap();
    assert!(!stale.fresh);
    assert_eq!(file.candidates.paths.as_slice(), std::slice::from_ref(&path));
    assert_eq!((fallback.outcome, fallback.os_error), (poll::Outcome::Stale, None));
    assert_eq!(fallback.refresh_at_unix_ms, Some(now.timestamp_millis()));
    assert_eq!(fallback.refresh_source, Some(poll::RefreshSource::SampledAt));
    assert_eq!(fallback.generated_at_unix_ms, Some(generated.timestamp_millis()));

    doc.as_object_mut().unwrap().remove("readings");
    doc["generated_at"] = json!(now.to_rfc3339());
    doc["app"] = json!({"auto_refresh": true});
    std::fs::write(&fresh, doc.to_string()).unwrap();
    file.candidates.paths = vec![path, missing, fresh.clone()];
    let mut measured = poll::Diagnostics { reader_wait_us: Some(65), ..Default::default() };
    let selected = file.poll_measured(true, &mut measured).unwrap();
    assert!(selected.fresh && selected.timings.is_some() && selected.readings.is_empty());
    assert_eq!(file.candidates.paths, [fresh]);
    assert_eq!(measured.refresh_source, Some(poll::RefreshSource::GeneratedAt));
    assert_eq!(measured.refresh_at_unix_ms, Some(now.timestamp_millis()));
    assert_eq!(measured.generated_at_unix_ms, measured.refresh_at_unix_ms);
    assert_eq!((measured.outcome, measured.os_error, measured.reader_wait_us), (poll::Outcome::Ok, None, Some(65)));
}

#[test]
fn startup_policy_uses_a_positive_shared_deadline_and_only_fails_when_wait_is_enabled() {
    let mut problems = Vec::new();
    let mut settings = Integrations::parse(&json!({}), &mut problems);
    assert_eq!((settings.wait_for_feeds, settings.wait_seconds, settings.fail_on_timeout), (false, 30, false));
    settings = Integrations::parse(&json!({"auto_detect":false, "wait_seconds":u32::MAX, "fail_on_timeout":true}), &mut problems);
    assert_eq!(settings.wait_seconds, u32::MAX);
    assert!(problems.is_empty());
    assert!(!settings.fail_startup());
    settings.wait_for_feeds = true;
    assert!(settings.fail_startup(), "can require a recording with all feeds disabled");
    for bad in [json!(0), json!(-1), json!(1.5), json!("60"), json!(u64::from(u32::MAX) + 1)] {
        problems.clear();
        let settings = Integrations::parse(&json!({"wait_seconds":bad,"wait_for_feeds":true}), &mut problems);
        assert_eq!(settings.wait_seconds, 30);
        assert!(settings.wait_for_feeds);
        assert_eq!(problems.len(), 1);
        assert!(problems[0].contains("integrations.wait_seconds"));
    }
}

#[test]
fn startup_timings_and_live_zen_readings_can_be_selected_independently() {
    use std::time::Instant;

    let dir = crate::results::TempDir::new("zen-integrations");
    let path = PathBuf::from(dir.file("snapshot.json"));
    let mut doc = am4();
    doc["readings"]["sampled_at"] = json!(Utc::now().to_rfc3339());
    doc["readings"]["dimm"] = json!([
        {"module_index":0,"slot":"A2","spd_hub_temp_c":42,"dimm_temp_c":41,"pmic_temp_c":60,"vdd_mv":1350},
        {"module_index":1,"slot":"B2","dimm_temp_c":null,"spd_hub_temp_c":43}
    ]);
    std::fs::write(&path, doc.to_string()).unwrap();
    let mut settings = Integrations { zen_file: Some(path.clone()), zen_sensors: false, ..Default::default() };
    let probe = |settings: &Integrations| Companion::Zen.preview(settings, HardwareView::waiting(settings));
    let startup = ZenFile::new(&settings, false).poll(true).unwrap();
    assert!(startup.readings.is_empty());
    let kept = startup.timings.unwrap().1;
    assert!(kept["readings"].get("dimm").is_none());
    assert!(kept["readings"].get("sampled_at").is_some());
    assert_eq!(kept["config"], doc["config"]);
    let preview = probe(&settings);
    assert_eq!((preview.timings, preview.zen.status(Instant::now())), (FeedStatus::Ready, FeedStatus::Off));
    assert!(preview.timing_line.contains("14-14-14-28"));
    settings.zen_timings = false;
    settings.zen_sensors = true;
    let sensors = ZenFile::new(&settings, false).poll(true).unwrap();
    assert!(sensors.timings.is_none());
    let preview = probe(&settings);
    let now = Instant::now();
    assert_eq!((preview.timings, preview.zen.status(now)), (FeedStatus::Off, FeedStatus::Receiving));
    assert_eq!(preview.zen.temperatures(now), ["ZT DIMM A2 41.0 °C", "ZT DIMM B2 43.0 °C"]);
    assert_eq!(preview.history, HistoryStatus::Off);
    doc["readings"]["stale"] = json!(true);
    std::fs::write(&path, doc.to_string()).unwrap();
    assert_eq!(probe(&settings).zen.status(Instant::now()), FeedStatus::Delayed);
    std::fs::remove_file(path).unwrap();
    assert_eq!(probe(&settings).zen.status(Instant::now()), FeedStatus::Unavailable);
    settings.auto_detect = false;
    assert!(!Companion::Zen.enabled(&settings) && !Companion::Libre.enabled(&settings));
    assert_eq!(probe(&settings).zen.status(Instant::now()), FeedStatus::Off);
}

#[test]
fn setup_carries_only_enabled_feed_faults_and_starts_with_empty_readings() {
    use std::time::Instant;

    let now = Instant::now();
    let settings = Integrations::default();
    let mut last = Cache::demo().view;
    last.history = HistoryStatus::Finished;
    last.zen.missing(FeedStatus::Delayed);
    let setup = last.awaiting_discovery(&settings, now, true);
    assert_eq!(
        (setup.timings, setup.zen.status(now), setup.libre.status(now)),
        (FeedStatus::Waiting, FeedStatus::Delayed, FeedStatus::Waiting)
    );
    assert!(setup.timing_line.is_empty() && setup.zen.temperatures(now).is_empty() && setup.libre.temperatures(now).is_empty());
    assert_eq!(setup.history, HistoryStatus::Off);

    let settings = Integrations { zen_sensors: false, ..settings };
    let setup = last.awaiting_discovery(&settings, now, true);
    assert_eq!(setup.zen.status(now), FeedStatus::Off);
    let unprobed = HardwareView::waiting(&settings);
    assert_eq!(unprobed.awaiting_discovery(&settings, now, false).timings, FeedStatus::Waiting);
    assert_eq!(unprobed.awaiting_discovery(&settings, now, true).timings, FeedStatus::Unavailable);
}

#[test]
fn startup_calibration_keeps_preflight_admission_without_aging_idle_readers() {
    use std::time::{Duration, Instant};

    let mut view = HardwareView::waiting(&Integrations::default());
    view.timings = FeedStatus::Captured;
    view.timing_line = "DDR5-6000".into();
    let readings = zen::readings(&json!({"readings":{"dimm":[{"module_index":0,"dimm_temp_c":41}]}}), integrations::SensorScope::Light);
    view.zen.receive(Companion::Zen, &readings, Some(1000), 1000);
    view.libre.missing(FeedStatus::Unavailable);
    let later = Instant::now() + Duration::from_secs(180);
    assert_eq!(view.zen.status(later), FeedStatus::Delayed);
    let view = view.before_calibration();
    assert_eq!((view.timings, view.timing_line.as_str()), (FeedStatus::Captured, "DDR5-6000"));
    assert_eq!(view.zen.status(later), FeedStatus::Ready);
    assert!(view.zen.temperatures(later).is_empty());
    assert_eq!(view.libre.status(later), FeedStatus::Unavailable);
}

#[test]
fn a_live_zen_feed_expires_after_three_observed_intervals_or_the_snapshot_age_limit() {
    use std::time::{Duration, Instant};

    let mut view = HardwareView::waiting(&Integrations::default());
    let readings =
        zen::readings(&json!({"readings":{"dimm":[{"module_index":0,"slot":"A2","dimm_temp_c":41}]}}), integrations::SensorScope::Light);
    let older =
        zen::readings(&json!({"readings":{"dimm":[{"module_index":0,"slot":"A2","dimm_temp_c":38}]}}), integrations::SensorScope::Light);
    let feed = &mut view.zen;
    feed.receive(Companion::Zen, &readings, Some(1000), 1000);
    let now = Instant::now();
    assert_eq!(feed.status(now + Duration::from_secs(25)), FeedStatus::Receiving, "the first export interval is unknown");
    feed.receive(Companion::Zen, &readings, Some(6000), 6000);
    let now = Instant::now();
    feed.receive(Companion::Zen, &older, Some(5000), 7000); // An older snapshot replaced the file.
    feed.receive(Companion::Zen, &older, Some(6000), 16000); // A repeated clock cannot change the reading or its deadline.
    assert_eq!(feed.temperatures(now + Duration::from_secs(14)), ["ZT DIMM A2 41.0 °C"]);
    assert!(feed.temperatures(now + Duration::from_secs(15)).is_empty(), "three five-second refreshes elapsed");
    feed.missing(FeedStatus::Unavailable);
    feed.receive(Companion::Zen, &readings, Some(6000), 16000);
    assert_eq!(feed.status(now), FeedStatus::Unavailable, "recovery needs a new snapshot");
    feed.receive(Companion::Zen, &readings, Some(26000), 26000);
    let now = Instant::now();
    assert_eq!(feed.status(now + Duration::from_secs(21)), FeedStatus::Receiving, "a twenty-second export stays healthy");
    assert_eq!(feed.status(now + Duration::from_secs(30)), FeedStatus::Delayed);
}

#[test]
fn zen_cadence_distinguishes_a_slow_export_from_a_slower_requested_target() {
    use std::time::{Duration, Instant};

    let readings =
        zen::readings(&json!({"readings":{"dimm":[{"module_index":0,"slot":"A2","dimm_temp_c":41}]}}), integrations::SensorScope::Light);
    let settings = Integrations::default();
    for (expected, state) in [(None, FeedStatus::SlowCadence), (Some(4), FeedStatus::Receiving)] {
        let mut view = HardwareView::waiting(&Integrations { zen_expected_seconds: expected, ..settings.clone() });
        for tick in 0..=12 {
            let poll_ms = tick * 2000;
            let stamp = poll_ms / 4000 * 4000;
            // The collector removes duplicate numeric values before handing a successful repeat to the live status.
            let values = if tick % 2 == 0 { readings.as_slice() } else { &[] };
            view.zen.receive(Companion::Zen, values, Some(stamp), poll_ms + 400);
            if tick < 12 {
                assert_eq!(view.zen.status(Instant::now()), FeedStatus::Receiving);
            }
        }
        let now = Instant::now();
        assert_eq!(view.zen.status(now), state);
        assert_eq!(view.zen.temperatures(now), ["ZT DIMM A2 41.0 °C"]);
        assert_eq!(view.at_end(now).zen.status(now + Duration::from_secs(30)), state);
        assert_eq!(view.zen.status(now + Duration::from_secs(13)), FeedStatus::Delayed);
        let cadence = view.zen.cadence().unwrap();
        assert_eq!((cadence.new, cadence.repeated), (7, 6));
        assert_eq!(cadence.observed_spacing(), Some(Duration::from_secs(4)));
        assert_eq!(cadence.poll_spacing, Some(Duration::from_secs(2)));
        assert_eq!(cadence.last_age, Duration::from_millis(400));
        for stamp in (26_000..=32_000).step_by(2000) {
            view.zen.receive(Companion::Zen, &readings, Some(stamp), stamp + 400);
        }
        assert_eq!(view.zen.status(now), FeedStatus::Receiving, "on-time publications recover");
    }
}

#[test]
fn zen_cadence_excludes_late_polls_and_requires_multiple_advances() {
    use std::time::Instant;

    let readings = zen::readings(&json!({"readings":{"dimm":[{"module_index":0,"dimm_temp_c":42}]}}), integrations::SensorScope::Light);
    let mut view = HardwareView::waiting(&Integrations::default());
    for stamp in (0..=48_000).step_by(6000) {
        // The producer publishes every two seconds. TMR repeats a poll after 200 ms, then misses the next two exports.
        view.zen.receive(Companion::Zen, &readings, Some(stamp), stamp);
        view.zen.receive(Companion::Zen, &[], Some(stamp), stamp + 200);
    }
    assert_eq!(view.zen.status(Instant::now()), FeedStatus::Receiving);
    view.zen.missing(FeedStatus::Unavailable);
    assert!(view.zen.cadence().unwrap().observed_spacing().is_none());
    for tick in 0..=8 {
        view.zen.receive(Companion::Zen, &readings, Some(50_000), 50_000 + tick * 2000);
    }
    assert!(view.zen.cadence().unwrap().observed_spacing().is_none());
    assert_ne!(view.zen.status(Instant::now()), FeedStatus::SlowCadence);
    view.libre.receive(Companion::Libre, &readings, None, 0);
    assert!(view.libre.cadence().is_none(), "LHM publishes no sensor refresh timestamp");
}

#[test]
fn cpu_display_prefers_reported_core_metrics_and_uses_only_current_core_temperatures_as_a_fallback() {
    let summary = |labels: &[(u32, &str, Option<f64>)]| {
        let nodes: Vec<_> = labels
            .iter()
            .enumerate()
            .map(|(i, (device, name, v))| {
                json!({
                    "SensorId": format!("/intelcpu/{device}/temperature/{i}"), "Text": name, "Type": "Temperature", "RawValue": v
                })
            })
            .collect();
        let bytes = serde_json::to_vec(&json!({"Children":nodes})).unwrap();
        temperatures::summary(Companion::Libre, &libre::parse(&bytes, integrations::SensorScope::Light).unwrap())
    };
    assert_eq!(
        summary(&[
            (0, "Core Average", Some(51.0)),
            (0, "Core Max", Some(62.0)),
            (0, "CPU Core #1", Some(59.0)),
            (0, "CPU Package", Some(65.0)),
            (0, "Distance to TjMax", Some(33.0)),
        ]),
        ["CPU core avg 51.0 °C", "CPU hotspot 62.0 °C"]
    );
    assert_eq!(
        summary(&[
            (0, "P-Core #1", Some(48.0)),
            (0, "E-Core #2", Some(52.0)),
            (0, "CPU Core #3", None),
            (0, "P-Core #1 Distance to TjMax", Some(90.0)),
            (1, "CPU Package", Some(61.0)),
        ]),
        ["CPU #0 core avg 50.0 °C", "CPU #0 hotspot 52.0 °C", "CPU #1 package 61.0 °C"]
    );
    assert_eq!(
        summary(&[(0, "CCDs Average (Tdie)", Some(57.0)), (0, "CCDs Max (Tdie)", Some(64.0)), (0, "Core (Tctl/Tdie)", Some(69.0))]),
        ["CPU CCD avg 57.0 °C", "CPU CCD max 64.0 °C"]
    );
    assert_eq!(summary(&[(0, "CCD1 (Tdie)", Some(56.0))]), ["CPU CCD1 56.0 °C"]);
}
