use serde_json::json;

use super::*;

pub(super) fn time_helper(command: &mut Command, operation: &str) -> io::Result<std::process::Output> {
    use std::time::Instant;

    use windows::Win32::System::Performance::QueryPerformanceCounter;

    let timer = Instant::now();
    let mut origin = 0;
    // SAFETY: the call writes one counter value to this local. .NET Stopwatch reads the same Windows counter in the child.
    if unsafe { QueryPerformanceCounter(&mut origin) }.is_ok() {
        command.env("TMR_BUNDLE_TIMING_ORIGIN", origin.to_string()).stdout(Stdio::piped());
    }
    let output = command.output()?;
    let elapsed_ms = timer.elapsed().as_millis();
    let marks = String::from_utf8_lossy(&output.stdout).lines().collect::<Vec<_>>().join(", ");
    eprintln!("ZIP PowerShell {operation} | elapsed from launch (ms) | {marks}, process returned {elapsed_ms} ({})", output.status);
    Ok(output)
}

#[test]
fn zip_roundtrip_reopens_the_matched_run_and_rejects_foreign_members() {
    let mut started = std::time::Instant::now();
    let mut report_stage = |stage: &str| {
        eprintln!("ZIP roundtrip | {stage} | {:.3} s", started.elapsed().as_secs_f64());
        started = std::time::Instant::now();
    };
    tmr::test_support::test_home();
    let fixture = tmr::test_support::results_file_finished();
    let result = Path::new(&fixture.path);
    let cal_id = "e5b85bf32ba74a82bdd6200719abcc7e";
    let mut saved: Value = serde_json::from_slice(&fs::read(result).unwrap()).unwrap();
    saved["run_config"]["calibration"] = json!({"calibration_id":cal_id,"timestamp":"2026-12-17T00:00:00Z","page_size":"large","tiers":[]});
    fs::write(result, serde_json::to_vec(&saved).unwrap()).unwrap();
    let id = saved["metadata"]["run_id"].as_str().unwrap();
    let log = result.with_extension("log");
    fs::write(&log, format!("# run id: {id}\nTest finished\n")).unwrap();
    let recording = result.with_extension("live.jsonl");
    let header = json!({"format":"tmr.live","version":3,"run_id":id,"sensors":[],"sources":[]});
    let sample = json!({"kind":"sample","run_id":id,"seq":1,"run_ms":0,"at_unix_ms":1000,"values":[],"feeds":[],"ended":true});
    fs::write(&recording, format!("{header}\n{sample}\n{{\"torn\":")).unwrap();
    let cal = result.with_file_name(format!("{cal_id}.calibration.json"));
    fs::write(
        &cal,
        json!({"format":"tmr-calibration-curve","version":1,"calibration_id":cal_id,"started_at":"2026-12-17T00:00:00Z",
        "status":"complete","cpu":{"vendor":"AMD","brand":"fixture","l1d_size":32768,"l2_size":524288,"l3_size":33554432},
        "placement":{"single":0,"node":0,"nodes":1,"all":[0],"per_l3":1},"page_size":"large","phases":[]})
        .to_string(),
    )
    .unwrap();
    report_stage("Prepare fixture files");
    let set = inspect(result, Some(id)).unwrap();
    assert_eq!((&set.log, &set.recording, &set.calibration), (&Some(log), &Some(recording.clone()), &Some(cal.clone())));
    report_stage("Find matching run files");
    let dest = result.with_file_name("user's [run] $1.tmrrun.zip");
    export(&set, &dest, true).unwrap();
    report_stage("Export sanitized ZIP");
    let loaded = open(&dest).unwrap();
    report_stage("Open valid ZIP");
    let linked = inspect(&loaded.result, Some(id)).unwrap();
    assert!(linked.log.unwrap().exists());
    assert!(fs::read(linked.recording.unwrap()).unwrap().ends_with(b"\n"));
    assert!(fs::read(&recording).unwrap().ends_with(b"{\"torn\":"));
    assert_eq!(linked.calibration.unwrap().file_name(), cal.file_name());
    let copy = loaded.clone();
    let dir = copy.result.parent().unwrap().to_owned();
    drop(loaded);
    assert!(copy.result.is_file());
    drop(copy);
    assert!(!dir.exists());
    report_stage("Verify and release extracted files");

    let mut bytes = fs::read(&dest).unwrap();
    let original = bytes.clone();
    let aliased = dest.with_file_name("alias.zip");
    fs::hard_link(result, &aliased).unwrap();
    assert!(export(&set, &aliased, false).is_err());
    assert_eq!(fs::read(result).unwrap(), fs::read(&aliased).unwrap());
    report_stage("Reject hard-linked destination");
    // Both local and central entries are renamed to a non-whitelisted relative path. The archive size and counts remain plausible.
    for i in 0..bytes.len() - RESULT.len() {
        if &bytes[i..i + RESULT.len()] == RESULT.as_bytes() {
            bytes[i..i + RESULT.len()].copy_from_slice(b"../x.log");
        }
    }
    let bad = result.with_file_name("invalid.zip");
    fs::write(&bad, &bytes).unwrap();
    assert!(open(&bad).is_err());
    report_stage("Reject invalid member path");
    fs::write(recording, format!("{header}\n{}\n", json!({"kind":"sample","run_id":"another"}))).unwrap();
    assert!(export(&set, &dest, false).is_err());
    assert_eq!(fs::read(dest).unwrap(), original);
    report_stage("Reject mismatched recording ID");
}

#[test]
#[ignore = "uses the archived Petz007 result selected in TMR_BUNDLE_TEST_RESULT"]
fn archived_bundle_keeps_timeline_after_relocation() {
    tmr::test_support::test_home();
    let source = PathBuf::from(std::env::var_os("TMR_BUNDLE_TEST_RESULT").expect("set TMR_BUNDLE_TEST_RESULT"));
    let set = inspect(&source, None).unwrap();
    let original = crate::recording_sources::load(Some((&source, Some(&set.run_id))), None, &|| false).unwrap();
    // This early Petz007 capture has successful repeats between updates and two actual provider outages.
    if source.file_stem().is_some_and(|name| name == "TMR_2026-12-18_08-35-46") {
        use crate::recording::SensorUnit;
        let series = &original.recording.series;
        assert_eq!(original.recording.sample_count, 138);
        assert_eq!(series.iter().filter(|s| s.preferred && s.unit == SensorUnit::Temperature).count(), 2);
        assert_eq!(series.iter().filter(|s| s.bounds.is_some() && s.unit == SensorUnit::Voltage).count(), 8);
        for trace in series.iter().filter(|s| s.bounds.is_some()) {
            assert_eq!(trace.points.iter().filter(|p| p.value.is_some()).count(), 63);
            let observations: Vec<_> = trace.points.split(|p| p.value.is_none()).filter(|run| !run.is_empty()).collect();
            let outages: Vec<_> = observations.windows(2).map(|pair| pair[1][0].ms - pair[0].last().unwrap().ms).collect();
            assert_eq!(outages, [18_090, 18_065]);
        }
    }
    let folder = Stage::new().unwrap();
    let zip = folder.0.join("shared.tmrrun.zip");
    export(&set, &zip, true).unwrap();
    let loaded = open(&zip).unwrap();
    let copies = crate::recording_sources::load(Some((&loaded.result, Some(&set.run_id))), None, &|| false).unwrap();
    assert_eq!(copies.recording.sample_count, original.recording.sample_count);
    assert_eq!(copies.recording.total_errors, original.recording.total_errors);
    assert_eq!(copies.log_path.unwrap().parent(), loaded.result.parent());
    assert_eq!(copies.recording.series.len(), original.recording.series.len());
    for (copy, source) in copies.recording.series.iter().zip(original.recording.series.iter()) {
        assert_eq!((copy.unit, &copy.id, copy.bounds), (source.unit, &source.id, source.bounds));
        assert_eq!(copy.points, source.points);
    }
}
