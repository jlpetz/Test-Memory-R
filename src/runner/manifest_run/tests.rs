use super::*;
use crate::frontend::{Event, LargePageAnswer, LargePageQuestion};
use crate::manifest::{Allocation, Manifest, PlanDefinition};

#[test]
fn indexed_preparation_without_a_measurement_halts_and_keeps_its_diagnostic() {
    let capture = Capture::default();
    let cycle = crate::runner::test_support::FakeCycle::unavailable_index().run(&capture);
    assert_eq!(cycle.ended(), (Some(RunOutcome::Halted), true));
    let step = &cycle.result.cycles[0].tests[0];
    assert_eq!(step.stopped_by.as_deref(), Some("index_unavailable"));
    assert_eq!((step.bytes_processed, step.errors), (0, 0));
    assert_eq!(capture.events.lock().unwrap().steps_done, [0]);
}

/// A real session in a child of libtest gives the stop flag, recorder, log and temporary TMR home the same lifetime as the executable's.
/// Separate test runner processes cannot interrupt one another's workers.
#[test]
fn manifest_lifecycle_preserves_completed_work_and_finishes_recording() {
    const SCENARIO: &str = "TMR_TEST_MANIFEST_LIFECYCLE";
    if let Ok(case) = std::env::var(SCENARIO) {
        exercise_session(&case);
        return;
    }
    let test = "runner::manifest_run::tests::manifest_lifecycle_preserves_completed_work_and_finishes_recording";
    for case in ["stop", "setup_failure"] {
        let child = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", test, "--nocapture"])
            .env(SCENARIO, case)
            .output()
            .unwrap();
        assert!(
            child.status.success() && String::from_utf8_lossy(&child.stdout).contains("1 passed"),
            "{case}: {}\n{}",
            String::from_utf8_lossy(&child.stdout),
            String::from_utf8_lossy(&child.stderr)
        );
    }
}

#[derive(Default)]
struct Capture {
    stop_in_second_visit: bool,
    events: Mutex<Events>,
}

#[derive(Default)]
struct Events {
    starts: u32,
    steps_done: Vec<u64>,
    progress: Option<Arc<ProgressTracker>>,
    ends: Vec<(RunOutcome, RunStatus)>,
    saved: Vec<String>,
    setup_errors: Vec<String>,
}

impl Frontend for Capture {
    fn event(&self, event: Event) {
        let Event::Run(run) = event else { return };
        let mut events = self.events.lock().unwrap();
        match run {
            Run::SuiteStarted { progress, .. } => {
                events.starts += 1;
                events.progress = Some(progress);
            }
            Run::StepFinished(step) => {
                events.steps_done.push(step.stamp.as_ref().unwrap().tests_done);
                if step.cycle == 2 && self.stop_in_second_visit {
                    crate::request_stop();
                }
            }
            Run::SuiteEnded { outcome, status, .. } => events.ends.push((outcome, status)),
            Run::ResultsSaved { path } => events.saved.push(path),
            Run::NotRun(NotRun::Allocation(reason) | NotRun::Config(reason)) => events.setup_errors.push(reason),
            _ => {}
        }
    }

    fn ask_large_pages(&self, _: &LargePageQuestion) -> LargePageAnswer {
        panic!("the fixture explicitly requests ordinary 4 KiB pages");
    }
}

fn exercise_session(case: &str) {
    let stop = case == "stop";
    assert!(stop || case == "setup_failure");
    crate::home::prepare().unwrap();
    crate::logfile::create_dir().unwrap();
    let log = crate::logfile::path();
    crate::logfile::open(&log).unwrap();
    let mut recipe = Manifest::new("three visits".into());
    recipe.run.allocation = Allocation::PerPlan;
    for (visit, count) in [1, 2, 1].into_iter().enumerate() {
        let mut config = crate::config::ModernConfig::create_demo_config();
        config.cycle_order = None;
        config.test_sequence = (0..count)
            .map(|index| {
                let bad_setup = !stop && visit == 1;
                crate::config::TestConfig {
                    id: Some(format!("step-{index}")),
                    enabled: true,
                    function: if bad_setup { "Lat-L1-Read" } else { "Spd-L1-Read-256" }.into(),
                    latency_threads: bad_setup.then(|| "2".into()),
                    cycles: Some(1),
                    ..Default::default()
                }
            })
            .collect();
        recipe.add_plan(format!("visit {}", visit + 1), PlanDefinition::Config { config: Box::new(config) });
    }
    let path = crate::home::dir().join("lifecycle.tmrplan.json");
    recipe.save(&path).unwrap();
    let mut args = vec!["tmr".into(), format!("config={}", path.display())];
    args.extend(
        [
            "--allow-admin", "cpus=1", "memory=32MiB-target", "blkroundtarget=16MiB", "minpage=reg-page", "maxpage=reg-page", "seal=off",
            "calibrate=off", "record=full", "live=on", "live-keep=paired",
        ]
        .map(String::from),
    );
    let capture = Arc::new(Capture { stop_in_second_visit: stop, ..Default::default() });
    let end = crate::session::run(args, capture.clone()).unwrap();
    let events = capture.events.lock().unwrap();
    let (outcome, status) = if stop { (RunOutcome::Interrupted, RunStatus::Interrupted) } else { (RunOutcome::Halted, RunStatus::Failed) };
    assert!(matches!(end, crate::session::SessionEnd::Ran {status: actual, ..} if actual == status), "{:?}", events.setup_errors);
    assert_eq!(events.starts, 1);
    assert_eq!(events.ends, [(outcome, status)]);
    assert_eq!(events.saved.len(), 1);
    assert_eq!(events.progress.as_ref().unwrap().hardware_view().history, crate::hardware::HistoryStatus::Finished);
    let result: TestRunResult = serde_json::from_slice(&std::fs::read(&events.saved[0]).unwrap()).unwrap();
    let stats = &result.overall_stats;
    assert_eq!(stats.status.as_deref(), Some(status.key()));
    assert_eq!(stats.outcome.as_deref(), Some(if stop { "interrupted" } else { "halted" }));
    assert_eq!(stats.total_errors, 0);
    assert!(!stats.in_progress);
    assert_eq!(result.manifest.as_ref().unwrap().blocks.len(), 3);
    assert_eq!(result.allocations.len(), if stop { 2 } else { 1 });
    assert_eq!(result.cycles.len(), result.allocations.len());
    for (i, cycle) in result.cycles.iter().enumerate() {
        let visit = cycle.visit.as_ref().unwrap();
        assert_eq!(visit.allocation_id as usize, i + 1);
        assert_eq!(visit.block, format!("block-{}", i + 1));
        assert_eq!(cycle.tests.len(), 1);
        assert!(cycle.tests[0].bytes_processed > 0);
        assert_eq!(cycle.partial, i == 1);
    }
    if stop {
        assert!(result.manifest_setup_failure.is_none());
    } else {
        let reason = result.manifest_setup_failure.as_deref().unwrap();
        assert!(reason.contains("block-2") && reason.contains("latency-threads=2"), "{reason}");
    }
    let id = result.metadata.run_id.as_deref().unwrap();
    assert!(crate::live_history::latest(&log, id).unwrap().ended);
    let recording = std::fs::read_to_string(log.with_extension("live.jsonl")).unwrap();
    let rows: Vec<serde_json::Value> = recording.lines().map(|line| serde_json::from_str(line).unwrap()).collect();
    assert_eq!(rows.iter().filter(|r| r["format"] == "tmr.live").count(), 1);
    assert_eq!(rows.iter().filter(|r| r["ended"] == true).count(), 1);
    assert!(rows.iter().all(|r| r["run_id"] == id));
    crate::logfile::close();
}
