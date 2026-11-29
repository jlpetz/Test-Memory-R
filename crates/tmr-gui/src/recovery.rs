//! Detect interruption from the GUI session's transcript and recover the last complete sample with the same run ID.
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom};
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

pub const STARTED: &str = "# TMR GUI session started";
pub const ENDED: &str = "# TMR GUI session ended";
pub const CLOSED: &str = "# TMR window closed normally";

pub struct Observation {
    pub id: String,
    pub source: PathBuf,
    pub history_only: bool,
    pub results: Option<PathBuf>,
    pub last_line: String,
    pub sample: Option<tmr::live_history::Sample>,
}

/// Exactly TMR's own timestamped filenames. Ignore sanitized copies, directories and links.
fn run_stem(name: &str) -> bool {
    let pattern = b"TMR_0000-00-00_00-00-00";
    name.len() == pattern.len() && name.bytes().zip(pattern).all(|(b, &p)| if p == b'0' { b.is_ascii_digit() } else { b == p })
}

fn standalone_gui_id(name: &str) -> Option<&str> {
    let (stem, id) = name.strip_suffix(".gui.live.jsonl").or_else(|| name.strip_suffix(".gui.live-a.jsonl"))?.rsplit_once('.')?;
    (run_stem(stem) && id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit())).then_some(id)
}

pub fn previous(logs: &Path, results: &Path) -> Option<Observation> {
    let mut files: Vec<_> = fs::read_dir(logs)
        .ok()?
        .flatten()
        .filter(|e| {
            let name = e.file_name();
            name.to_str().is_some_and(|s| s.strip_suffix(".log").is_some_and(run_stem) || standalone_gui_id(s).is_some())
                && e.file_type().is_ok_and(|t| t.is_file())
        })
        .map(|e| e.path())
        .collect();
    files.sort_unstable_by(|a, b| b.cmp(a));
    // An existing writer is another live window or CLI. Windows refuses this non-write-sharing reader in that case.
    for log in files.into_iter().take(32) {
        let Ok(mut file) = OpenOptions::new().read(true).share_mode(1).open(&log) else { continue };
        if let Some(id) = log.file_name().and_then(|s| s.to_str()).and_then(standalone_gui_id) {
            let base = log.with_extension("").with_extension("log");
            let Some(sample) = tmr::live_history::latest(&base, id) else { continue };
            if sample.ended {
                return None;
            }
            return Some(Observation {
                id: id.into(),
                source: log,
                history_only: true,
                results: None,
                last_line: String::new(),
                sample: Some(sample),
            });
        }
        let Some(id) = gui_id(&mut file) else { continue };
        let length = file.metadata().ok()?.len();
        file.seek(SeekFrom::Start(length.saturating_sub(16 * 1024))).ok()?;
        let mut tail = Vec::new();
        file.take(16 * 1024).read_to_end(&mut tail).ok()?;
        let tail = String::from_utf8_lossy(&tail);
        if tail.lines().any(|line| matches!(line, ENDED | CLOSED)) {
            return None;
        }
        let last_line = tail
            .lines()
            .rev()
            .map(str::trim)
            .find(|s| !s.starts_with('#') && s.chars().any(char::is_alphanumeric))
            .unwrap_or_default()
            .chars()
            .take(300)
            .collect();
        let path = results.join(log.with_extension("json").file_name()?);
        let results = fs::symlink_metadata(&path).is_ok_and(|m| m.is_file()).then_some(path);
        let sample = tmr::live_history::latest(&log, &id);
        return Some(Observation { id, source: log, history_only: false, results, last_line, sample });
    }
    None
}

fn gui_id(file: &mut File) -> Option<String> {
    let mut head = Vec::new();
    file.take(4096).read_to_end(&mut head).ok()?;
    let head = String::from_utf8_lossy(&head);
    let mut header = head.lines().take_while(|l| l.starts_with('#'));
    let id = header.find_map(|l| l.strip_prefix("# run id: "))?;
    (id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit()) && header.any(|line| line == STARTED)).then(|| id.to_owned())
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use super::*;

    #[test]
    fn only_an_unclosed_recorded_window_offers_its_last_observation() {
        let root = std::env::temp_dir().join(format!("tmr-recovery-{}", std::process::id()));
        fs::create_dir_all(&root).unwrap();
        let path = root.join("TMR_2026-11-29_01-01-01.log");
        let id = "0123456789abcdef0123456789abcdef";
        let mut writer = File::create(&path).unwrap();
        writeln!(writer, "# TMR\n# run id: {id}\n{STARTED}\nCycle 3 · Test 2").unwrap();
        assert!(previous(&root, &root).is_none());
        drop(writer);
        let found = previous(&root, &root).unwrap();
        assert_eq!((found.id.as_str(), found.last_line.as_str()), (id, "Cycle 3 · Test 2"));
        assert!(found.sample.is_none());
        assert!(found.results.is_none());
        let result = path.with_extension("json");
        fs::write(&result, serde_json::json!({"metadata":{"run_id":"another run"}}).to_string()).unwrap();
        let found = previous(&root, &root).unwrap();
        assert_eq!(found.results.as_ref(), Some(&result));
        assert!(!tmr::commands::has_run_id(&result, &found.id));
        fs::write(&result, serde_json::json!({"metadata":{"run_id":id},"cycles":[]}).to_string()).unwrap();
        assert!(tmr::commands::has_run_id(&result, &found.id));
        for marker in [CLOSED, ENDED] {
            fs::write(&path, format!("# TMR\n# run id: {id}\n{STARTED}\n{marker}\n")).unwrap();
            assert!(previous(&root, &root).is_none());
        }
        let mut sample = serde_json::json!({
            "run_id":id,"seq":1,"at_unix_ms":0,"run_ms":12000,"cycle":1,"steps_per_cycle":5,"step":2,"name":"Read",
            "test_errors":1,"seal_errors":0,"whea_errors":0,"whea_corrected":0
        });
        let header = serde_json::json!({"format":"tmr.live","version":1,"run_id":id,"sample_period_ms":2000});
        for (suffix, first_line) in [("live-a.jsonl", String::new()), ("live.jsonl", format!("{header}\n"))] {
            let journal = root.join(format!("TMR_2026-11-29_02-02-02.{id}.gui.{suffix}"));
            sample["ended"] = false.into();
            fs::write(&journal, format!("{first_line}{sample}\n{{\"seq\":2")).unwrap();
            let found = previous(&root, &root).unwrap();
            assert!(found.history_only && found.results.is_none());
            assert!(found.sample.unwrap().summary().contains("Step 2/5 Read"));
            sample["ended"] = true.into();
            fs::write(&journal, format!("{first_line}{sample}\n")).unwrap();
            assert!(previous(&root, &root).is_none());
            fs::remove_file(journal).unwrap();
        }
        fs::remove_file(path).unwrap();
        fs::remove_file(result).unwrap();
        fs::remove_dir(root).unwrap();
    }
}
