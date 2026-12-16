//! Reopen the observations in a saved run. Paths come from the file picker. Paths embedded in a result belong to its originating PC.

use std::collections::VecDeque;
use std::fs::File;
use std::io::{BufRead, BufReader, Read, Seek};
use std::path::{Path, PathBuf};

use super::SavedRun;
pub use crate::results::TestResult;
use crate::results::{CycleResult, TestRunResult};
pub use crate::run_context::TestConfigSnapshot;
use crate::run_context::{RunConfigSnapshot, RunIdentity};
pub use crate::timeline::{FailureClass, FailureSummary};

pub struct History {
    pub saved: SavedRun,
    pub cycles: Vec<CycleResult>,
    pub config: RunConfigSnapshot,
    pub identity: RunIdentity,
    pub failed_checks: Vec<FailureSummary>,
    pub elapsed_secs: u64,
    pub log: Result<SavedLog, String>,
}

pub struct SavedLog {
    pub path: PathBuf,
    pub lines: VecDeque<String>,
    pub total: u64,
}

/// Read the JSON once and keep at most `keep_lines` lines of the matching log. A missing log still leaves the entire JSON inspectable.
pub fn load(path: &Path, keep_lines: usize) -> Result<History, String> {
    let name = path.to_str().ok_or_else(|| "The results path cannot be represented as text".to_string())?;
    let result = TestRunResult::load_from_file(name).map_err(|e| format!("{}: {e}", path.display()))?;
    let log = paired_log(path, result.metadata.run_id.as_deref(), keep_lines);
    Ok(History {
        saved: super::summarize(&result),
        elapsed_secs: result.overall_stats.total_runtime_secs,
        cycles: result.cycles,
        config: result.run_config,
        identity: result.identity,
        failed_checks: result.failed_checks,
        log,
    })
}

fn paired_log(path: &Path, id: Option<&str>, keep_lines: usize) -> Result<SavedLog, String> {
    let id = id.filter(|s| !s.trim().is_empty()).ok_or("This result has no saved run ID to match a log.")?;
    let mut reasons = Vec::new();
    for candidate in crate::sanitize::partner_paths(path, "logs", "log") {
        let read = || -> Result<SavedLog, String> {
            let mut file = File::open(&candidate).map_err(|e| e.to_string())?;
            if crate::logfile::read_run_id(BufReader::new(&mut file)).map_err(|e| e.to_string())?.as_deref() != Some(id) {
                return Err("run ID differs or is missing".into());
            }
            // Verify and read the same open file. An active run may append after this snapshot.
            file.rewind().map_err(|e| e.to_string())?;
            let length = file.metadata().map_err(|e| e.to_string())?.len();
            let mut lines = VecDeque::new();
            let mut total = 0;
            for line in BufReader::new(file.take(length)).lines() {
                let line = line.map_err(|e| e.to_string())?;
                if keep_lines > 0 {
                    if lines.len() == keep_lines {
                        lines.pop_front();
                    }
                    lines.push_back(line);
                }
                total += 1;
            }
            Ok(SavedLog { path: candidate.clone(), lines, total })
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
        assert!(paired_log(&path, Some("matching"), 2).is_err());
        assert!(paired_log(&path, None, 2).is_err());
        let beside = path.with_extension("log");
        std::fs::write(&beside, "# run id: matching\nfirst\nsecond\nthird").unwrap();
        let log = paired_log(&path, Some("matching"), 2).unwrap();
        assert_eq!((log.path, log.total), (beside, 4));
        assert_eq!(log.lines.into_iter().collect::<Vec<_>>(), ["second", "third"]);
    }
}
