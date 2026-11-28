//! Read the previous recorded GUI session's own transcript. There is no periodic recovery writer.
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom};
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

pub const STARTED: &str = "# TMR GUI session started";
pub const ENDED: &str = "# TMR GUI session ended";
pub const CLOSED: &str = "# TMR window closed normally";

pub struct Observation {
    pub id: String,
    pub log: PathBuf,
    pub results: Option<PathBuf>,
    pub last_line: String,
}

/// Exactly TMR's own timestamped filenames. Ignore sanitized copies, directories and links.
fn run_log(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|s| s.to_str()) else { return false };
    let pattern = b"TMR_0000-00-00_00-00-00.log";
    name.len() == pattern.len() && name.bytes().zip(pattern).all(|(b, &p)| if p == b'0' { b.is_ascii_digit() } else { b == p })
}

pub fn previous(logs: &Path, results: &Path) -> Option<Observation> {
    let mut files: Vec<_> = fs::read_dir(logs)
        .ok()?
        .flatten()
        .filter(|e| run_log(&e.path()) && e.file_type().is_ok_and(|t| t.is_file()))
        .map(|e| e.path())
        .collect();
    files.sort_unstable_by(|a, b| b.cmp(a));
    // An existing writer is another live window or CLI. Windows refuses this non-write-sharing reader in that case.
    for log in files.into_iter().take(32) {
        let Ok(mut file) = OpenOptions::new().read(true).share_mode(1).open(&log) else { continue };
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
        return Some(Observation { id, log, results, last_line });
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
        fs::remove_file(path).unwrap();
        fs::remove_file(result).unwrap();
        fs::remove_dir(root).unwrap();
    }
}
