use std::fs;

use super::*;
use crate::recording::{ErrorClass, Marker, MarkerKind, MarkerOrigin};

fn load(result: Option<&Path>, recording: Option<&Path>) -> Result<LoadedRecording, String> {
    super::load(result.map(|path| (path, None)), recording, &|| false)
}

fn load_live(id: &str, log: &Path, recording: Option<&Path>) -> Result<LoadedRecording, String> {
    super::load_live(id, log, recording, &|| false)
}

fn home(name: &str) -> PathBuf {
    let root = tmr::test_support::test_home().join(name);
    fs::create_dir_all(&root).unwrap();
    root
}

fn result(path: &Path, id: &str) {
    let json = serde_json::json!({"metadata":{"run_id":id,"filename":"results/original.json"},
        "overall_stats":{"status":"passed","outcome":"completed"}});
    fs::write(path, json.to_string()).unwrap();
}

fn capture(path: &Path, id: &str, rows: &[serde_json::Value]) {
    let header = serde_json::json!({"format":"tmr.live","version":3,"run_id":id,"run_stem":"original","sample_period_ms":1000});
    let mut text = format!("{header}\n");
    for row in rows {
        text.push_str(&format!("{row}\n"));
    }
    fs::write(path, text).unwrap();
}

fn sample(id: &str, ms: u64) -> serde_json::Value {
    serde_json::json!({"kind":"sample","run_id":id,"seq":ms / 1000,"run_ms":ms,"at_unix_ms":1699992000000u64 + ms,"ended":true})
}

#[test]
fn selected_transcript_requires_a_matching_result_even_when_neighbors_share_its_name() {
    let root = home("recording-selected-log");
    let logs = root.join("logs");
    let results = root.join("results");
    fs::create_dir_all(&logs).unwrap();
    fs::create_dir_all(&results).unwrap();
    let log = logs.join("renamed.LOG");
    let matched = results.join("original.json");
    let checkpoint = results.join("checkpoint.json");
    result(&log.with_extension("json"), "other");
    result(&matched, "A");
    result(&checkpoint, "other");
    fs::write(&log, "# paired result file: results/original.json\n# run id: A\n").unwrap();
    assert_eq!(result_for_log(&log).unwrap().0, matched);

    fs::remove_file(&matched).unwrap();
    assert!(result_for_log(&log).is_err(), "a same-name result and a checkpoint for other runs must both be rejected");
    fs::write(&checkpoint, r#"{"metadata":{"run_id":"A"},"overall_stats":{"in_progress":true}}"#).unwrap();
    assert_eq!(result_for_log(&log).unwrap().0, checkpoint);
    assert!(result_file_identity(&checkpoint, &|| false).unwrap().status.is_none());

    fs::remove_file(&checkpoint).unwrap();
    result(&root.join("outside.json"), "A");
    fs::write(&log, "# paired result file: results/../outside.json\n# run id: A\n").unwrap();
    assert!(result_for_log(&log).is_err(), "a header cannot redirect the search outside its local directories");
    fs::write(&log, "test data\n# run id: A\n").unwrap();
    assert!(result_for_log(&log).unwrap_err().contains("has no run ID"));
}

#[test]
fn renamed_result_resolves_by_id_and_can_locate_an_independently_renamed_recording() {
    let root = home("recording-lookup");
    let results = root.join("results");
    let logs = root.join("logs");
    fs::create_dir_all(&results).unwrap();
    fs::create_dir_all(&logs).unwrap();
    let res = results.join("Ryzen-A.json");
    let other = logs.join("elsewhere.jsonl");
    result(&res, "A");
    capture(&results.join("Ryzen-A.live.jsonl"), "collision", &[sample("collision", 0)]);
    capture(&logs.join("Live.jsonl"), "latest-replaced", &[sample("latest-replaced", 0)]);
    let dated = logs.join("original.live.jsonl");
    capture(&dated, "A", &[sample("A", 0)]);
    let log = logs.join("original.log");
    fs::write(&log, "# run id: A\n").unwrap();
    assert!(super::load(Some((&res, Some("a replaced ID"))), None, &|| false).is_err());
    let loaded = load(Some(&res), None).unwrap();
    assert_eq!((loaded.path, loaded.log_path, loaded.outcome), (dated.clone(), Some(log.clone()), Some(RunStatus::Passed)));
    fs::copy(&dated, &other).unwrap();
    fs::remove_file(&dated).unwrap();
    assert!(load(Some(&res), None).is_err());
    assert!(load(Some(&res), Some(&logs.join("Live.jsonl"))).is_err());
    assert_eq!(load(Some(&res), Some(&other)).unwrap().recording.run_id, "A");
    result(&results.join("original.json"), "A");
    assert_eq!(load(None, Some(&other)).unwrap().outcome, Some(RunStatus::Passed));
    fs::write(&log, "# run id: wrong\n").unwrap();
    assert!(load(None, Some(&other)).unwrap().log_path.is_none());
}

#[test]
fn in_progress_result_matches_latest_without_claiming_a_final_verdict() {
    let root = home("recording-progress");
    let res = root.join("result.json");
    fs::write(&res, r#"{"metadata":{"run_id":"A"},"overall_stats":{"in_progress":true,"outcome":"completed","status":"passed"}}"#).unwrap();
    let latest = root.join("Live.jsonl");
    capture(&latest, "A", &[sample("A", 0)]);
    let loaded = load(Some(&res), None).unwrap();
    assert_eq!(loaded.path, latest);
    assert!(loaded.outcome.is_none());
    fs::write(&res, r#"{"metadata":{}}"#).unwrap();
    assert!(load(Some(&res), Some(&latest)).is_err());
    assert!(load_live("B", &root.join("original.log"), Some(&latest)).is_err());
}

#[test]
fn live_without_a_result_uses_its_captured_stem_after_the_next_run_starts() {
    let root = home("recording-live-id");
    let log = root.join("before.log");
    let paired = root.join("before.the-id.gui.live.jsonl");
    capture(&paired, "the-id", &[sample("the-id", 0)]);
    capture(&root.join("Live.jsonl"), "newer", &[sample("newer", 0)]);
    assert_eq!(load_live("the-id", &log, None).unwrap().path, paired);
    assert!(load_live("unknown", &log, None).is_err());
}

#[test]
fn verified_transcript_supplies_missing_steps_and_timed_faults_without_duplicate_reports() {
    let root = home("recording-events");
    let path = root.join("original.live.jsonl");
    let mut last = sample("A", 2000);
    last["test_errors"] = 2.into();
    last["whea_errors"] = 1.into();
    last["seal_errors"] = 3.into();
    let failure = serde_json::json!({"kind":"failed_check","class":"test","run_id":"A","run_ms":500});
    capture(&path, "A", &[sample("A", 0), failure, last]);
    let stamp =
        chrono::DateTime::from_timestamp_millis(1699992000000).unwrap().with_timezone(&chrono::FixedOffset::east_opt(11 * 3600).unwrap());
    let day = stamp.format("%Y-%m-%d %H:%M:%S");
    let log = format!(
        "# TMR 1 — run started {day} +11:00 (UTC ignored); local time\n# run id: A\n\
        [{day}.020 INFO tmr::runner] Running Sleep with 1 sleeping worker(s), no test memory traffic\n\
        📊 Test report - Cycle 1 - Step 2 Sleep: ✅ 0.1s\n\
        [{day}.120 INFO tmr::runner] Running Write on L3 on 2 threads: 1 on 2 MiB; 1 on 3 MiB\n\
        📊 Test report - Cycle 1 - Step 3 Write on L3: ✅ 0.1s\n\
        [{day}.520 ERROR tmr::tests] Error found by Test, idx 5: expected 4, got 5\n\
        [{day}.520 ERROR tmr::tests] Error found by Test in idx 0..4: 2 bad words on rescan; the check's differences, ORed: 0x1\n\
        [{day}.600 WARN tmr::whea] WHEA [corrected] id=47 warning: Memory error\n\
        [{day}.650 ERROR tmr::tests] Error found by the final seal check of cycle 1: the check's differences, ORed: 0x8\n\
        [{day}.701 ERROR tmr::runner] The final seal check of cycle 1 found 1 errors\n\
        [{day}.710 WARN tmr::whea] WHEA raw event XML (no formatted message available): xml\n\
        [{day}.720 ERROR tmr::runner] Failed to write results\n"
    );
    fs::write(path.with_extension("").with_extension("log"), log).unwrap();
    let recording = load(None, Some(&path)).unwrap().recording;
    let errors: Vec<_> = recording.markers.iter().filter(|m| m.kind == MarkerKind::Error).collect();
    assert_eq!(errors.len(), 4);
    assert_eq!(errors[0].ms, 500);
    assert!(errors[0].label.contains("2 bad words"));
    assert_eq!(errors[1].class, Some(ErrorClass::WheaCorrected));
    assert_eq!(errors[1].ms, 600);
    assert_eq!(errors[2].class, Some(ErrorClass::Seal));
    assert_eq!(errors[3].class, Some(ErrorClass::Seal));
    assert_eq!(errors[3].origin, MarkerOrigin::Counter { since_ms: 0, count: 2 });
    assert!(recording.markers.iter().any(|m| m.label == "Cycle 1 · Step 2 · Sleep" && m.ms == 20));
    assert!(recording.markers.iter().any(|m| m.label == "Cycle 1 · Step 3 · Write on L3" && m.ms == 120));
    assert_eq!(recording.total_errors, 6);
    let diagnostics: Vec<_> = recording.markers.iter().filter(|m| m.kind == MarkerKind::LogError).collect();
    assert_eq!(diagnostics.len(), 1);
    assert!(diagnostics[0].label.contains("Failed to write results"));
}

#[test]
fn a_log_write_error_does_not_create_a_test_error_or_change_the_clean_verdict() {
    let root = home("recording-diagnostic");
    let path = root.join("original.live.jsonl");
    capture(&path, "A", &[sample("A", 0)]);
    result(&root.join("original.json"), "A");
    let stamp = chrono::DateTime::from_timestamp_millis(1699992000000).unwrap().format("%Y-%m-%d %H:%M:%S").to_string();
    fs::write(root.join("original.log"), format!("# TMR 1 — run started {stamp} +00:00 (UTC {stamp}); all timestamps below are local time\n# run id: A\n[{stamp}.719 ERROR tmr::runner] Failed to write results\n")).unwrap();
    let loaded = load(None, Some(&path)).unwrap();
    assert_eq!(loaded.outcome, Some(RunStatus::Passed));
    assert_eq!(loaded.recording.total_errors, 0);
    assert!(!loaded.recording.markers.iter().any(|m| m.kind == MarkerKind::Error));
    assert!(loaded.recording.markers.iter().any(|m| m.kind == MarkerKind::LogError && m.ms == 719));
}

#[test]
fn matching_simultaneous_failures_requires_worker_identity_and_preserves_ambiguous_log_entries() {
    let mut rec = Recording::default();
    rec.period_ms = 1000;
    rec.markers = [Some(1), Some(2), None]
        .into_iter()
        .map(|worker| Marker {
            ms: if worker.is_some() { 500 } else { 0 },
            kind: MarkerKind::Error,
            label: format!("Worker {worker:?}"),
            origin: worker.map_or(MarkerOrigin::Setup, |worker| MarkerOrigin::Checked {
                cycle: Some(1),
                step: Some(2),
                worker: Some(worker),
            }),
            class: Some(ErrorClass::Test),
            counter_units: 1,
        })
        .collect();
    let file = home("recording-worker-identity").join("paired.log");
    rec.run_id = "A".into();
    rec.start_unix_ms = Some(1000);
    fs::write(&file, "# TMR 1 — run started 1970-01-01 00:00:00 +00:00 (UTC ignored)\n# run id: A\n\
        [1970-01-01 00:00:01.500 ERROR tmr::tests] Error found by Test in step 2 (Read), cycle 1: the check's differences, ORed: ambiguous\n\
        [1970-01-01 00:00:01.501 ERROR tmr::tests] Error found by Test in step 2 (Read), cycle 1, thread 2: the check's differences, ORed: b\n\
        [1970-01-01 00:00:01.002 ERROR tmr::tests] Error found by Test in step 3 (Read), cycle 5, thread 8: the check's differences, ORed: separate\n").unwrap();
    assert!(transcript::merge(&file, &mut rec, &|| false));
    assert_eq!(rec.markers.len(), 5);
    assert_eq!(rec.markers[0].label, "Worker None");
    assert!(rec.markers.iter().any(|m| m.origin == MarkerOrigin::Transcript && m.label.ends_with("ambiguous")));
    assert!(rec.markers.iter().any(|m| m.label.starts_with("Worker Some(2)") && m.label.ends_with("ORed: b")));
    assert!(rec.markers.iter().any(|m| m.label == "Worker Some(1)"));
}

#[test]
fn cancelled_source_load_stops_before_matches_are_returned() {
    let root = home("recording-cancel");
    let res = root.join("original.json");
    result(&res, "A");
    let path = root.join("original.live.jsonl");
    capture(&path, "A", &[sample("A", 0)]);
    assert!(super::load(Some((&res, None)), None, &|| true).is_err());
    assert!(super::load(None, Some(&path), &|| true).is_err());
}

/// Supply a platform-separated list of local result paths whose completed captures and transcripts were retained.
#[test]
#[ignore = "requires local result, flight recording and transcript triplets"]
fn field_captures() {
    let files = std::env::var_os("TMR_TEST_RESULT_FILES").expect("set TMR_TEST_RESULT_FILES to saved result paths");
    let mut count = 0;
    for result in std::env::split_paths(&files) {
        let matched = load(Some(&result), None).unwrap_or_else(|e| panic!("{}: {e}", result.display()));
        assert!(matched.log_path.is_some() && matched.outcome.is_some(), "{}", result.display());
        assert!(matched.recording.sample_count > 0, "{}", result.display());
        let direct = load(None, Some(&matched.path)).unwrap();
        assert_eq!(direct.recording.run_id, matched.recording.run_id);
        assert_eq!(direct.log_path, matched.log_path);
        assert_eq!(direct.outcome, matched.outcome);
        if direct.recording.run_id == "8eb27010c26c4693be5cc0dd65a72df2" {
            let errors = direct.recording.markers.iter().filter(|m| m.kind == MarkerKind::Error).collect::<Vec<_>>();
            assert_eq!(direct.recording.error_counts, [7, 0, 0, 0]);
            assert_eq!(errors.iter().map(|m| m.ms).collect::<Vec<_>>(), [3182205, 3182820, 3183406, 3184038, 3184795, 3449152, 3699788]);
            assert!(errors.iter().all(|m| matches!(m.origin, MarkerOrigin::Checked { cycle: Some(3), .. }) && m.label.contains("Log ·")));
        }
        eprintln!(
            "{}: {} samples, {} temperature series, {} markers, {} errors",
            matched.path.display(),
            direct.recording.sample_count,
            direct.recording.series.len(),
            direct.recording.markers.len(),
            direct.recording.total_errors
        );
        count += 1;
    }
    assert!(count > 0);
}
