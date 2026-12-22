//! Reopen the observations in a saved run. Paths come from the file picker. Paths embedded in a result belong to its originating PC.

mod log_latency;
mod step;
use std::collections::{BTreeMap, VecDeque};
use std::fs::File;
use std::io::{BufRead, BufReader, Read, Seek};
use std::path::{Path, PathBuf};

pub use step::{needs_logged_latency, step_report};

use super::SavedRun;
use crate::frontend::TableData;
pub use crate::results::TestResult;
use crate::results::{CycleResult, TestRunResult};
pub use crate::run_context::TestConfigSnapshot;
use crate::run_context::{RunConfigSnapshot, RunIdentity};
pub use crate::timeline::{FailureClass, FailureSummary};

pub struct History {
    pub run_id: Option<String>,
    pub saved: SavedRun,
    pub cycles: Vec<CycleResult>,
    pub config: RunConfigSnapshot,
    pub allocations: Vec<crate::manifest::AllocationRecord>,
    pub identity: RunIdentity,
    pub failed_checks: Vec<FailureSummary>,
    pub elapsed_secs: u64,
    pub log: Result<SavedLog, String>,
    /// Full percentile rows printed in older runs' logs, for steps whose results JSON lacks those measurements.
    pub logged_latency: BTreeMap<(u64, usize), TableData>,
}

pub struct SavedLog {
    pub path: PathBuf,
    pub lines: VecDeque<String>,
    pub total: u64,
}

/// Read the JSON once and keep at most `keep_lines` lines of the matching log. A missing log still leaves the entire JSON inspectable.
pub fn load(path: &Path, keep_lines: usize) -> Result<History, String> {
    load_with_log(path, keep_lines, None)
}

pub fn load_with_log(path: &Path, keep_lines: usize, transcript: Option<(&Path, &str)>) -> Result<History, String> {
    let name = path.to_str().ok_or_else(|| "The results path cannot be represented as text".to_string())?;
    let result = TestRunResult::load_from_file(name).map_err(|e| format!("{}: {e}", path.display()))?;
    if let Some((log, id)) = transcript
        && result.metadata.run_id.as_deref() != Some(id)
    {
        return Err(format!("The results file no longer matches {}.", log.display()));
    }
    let wanted = log_latency::wanted(&result);
    let (log, logged_latency) =
        match paired_log(path, result.metadata.run_id.as_deref(), keep_lines, &wanted, transcript.map(|(log, _)| log)) {
            Ok((log, tables)) => (Ok(log), tables),
            Err(e) => (Err(e), BTreeMap::new()),
        };
    Ok(History {
        saved: super::summarize(&result),
        run_id: result.metadata.run_id,
        elapsed_secs: result.overall_stats.total_runtime_secs,
        cycles: result.cycles,
        config: result.run_config,
        allocations: result.allocations,
        identity: result.identity,
        failed_checks: result.failed_checks,
        log,
        logged_latency,
    })
}

fn paired_log(
    path: &Path, id: Option<&str>, keep_lines: usize, wanted: &log_latency::Wanted<'_>, selected: Option<&Path>,
) -> Result<(SavedLog, log_latency::Tables), String> {
    let id = id.filter(|s| !s.trim().is_empty()).ok_or("This result has no saved run ID to match a log.")?;
    let mut reasons = Vec::new();
    for candidate in selected.map(Path::to_owned).into_iter().chain(crate::sanitize::partner_paths(path, "logs", "log")) {
        let read = || -> Result<_, String> {
            let mut file = File::open(&candidate).map_err(|e| e.to_string())?;
            if crate::logfile::read_run_id(BufReader::new(&mut file)).map_err(|e| e.to_string())?.as_deref() != Some(id) {
                return Err("run ID differs or is missing".into());
            }
            // Verify and read the same open file. An active run may append after this snapshot.
            file.rewind().map_err(|e| e.to_string())?;
            let length = file.metadata().map_err(|e| e.to_string())?.len();
            let mut lines = VecDeque::new();
            let mut latency = log_latency::Reader::new(wanted);
            let mut total = 0;
            for line in BufReader::new(file.take(length)).lines() {
                let line = line.map_err(|e| e.to_string())?;
                if !wanted.is_empty() {
                    latency.line(&line);
                }
                if keep_lines > 0 {
                    if lines.len() == keep_lines {
                        lines.pop_front();
                    }
                    lines.push_back(line);
                }
                total += 1;
            }
            Ok((SavedLog { path: candidate.clone(), lines, total }, latency.tables))
        };
        match read() {
            Ok(log) => return Ok(log),
            Err(e) => reasons.push(format!("{} — {e}", candidate.display())),
        }
    }
    Err(format!("No matching log could be opened.\n{}", reasons.join("\n")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::results::TempDir;

    #[test]
    fn history_log_uses_the_matching_local_copy_and_keeps_a_bounded_tail() {
        let dir = TempDir::new("history-pair");
        let path = PathBuf::from(dir.file("results/example.json"));
        std::fs::create_dir(path.parent().unwrap()).unwrap();
        let standard = PathBuf::from(dir.file("logs/example.log"));
        std::fs::create_dir(standard.parent().unwrap()).unwrap();
        std::fs::write(&standard, "# run id: different\nother machine's log").unwrap();
        let wanted = BTreeMap::new();
        assert!(paired_log(&path, Some("matching"), 2, &wanted, None).is_err());
        assert!(paired_log(&path, None, 2, &wanted, None).is_err());
        let beside = path.with_extension("log");
        std::fs::write(&beside, "# run id: matching\nfirst\nsecond\nthird").unwrap();
        let (log, _) = paired_log(&path, Some("matching"), 2, &wanted, None).unwrap();
        assert_eq!((log.path, log.total), (beside, 4));
        assert_eq!(log.lines.into_iter().collect::<Vec<_>>(), ["second", "third"]);
    }
}
