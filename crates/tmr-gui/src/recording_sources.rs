//! Pair files by run identity. Input paths come from the picker or the window; embedded paths may be from a different machine.

#[cfg(test)]
mod tests;
mod transcript;

use std::ffi::OsStr;
use std::fs::File;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use tmr::commands::{ResultFileIdentity, result_file_identity};
use tmr::frontend::RunStatus;

use crate::recording::{self, Recording};

pub(crate) struct LoadedRecording {
    pub recording: Arc<Recording>,
    pub path: PathBuf,
    pub log_path: Option<PathBuf>,
    pub outcome: Option<RunStatus>,
}

/// A transcript selected in Compare identifies the result JSON used by the report, the recorder, Open in Run and Share.
#[derive(Clone, Debug)]
pub(crate) struct Transcript {
    pub path: PathBuf,
    pub run_id: String,
}

pub(crate) fn result_for_log(log: &Path) -> Result<(PathBuf, Transcript), String> {
    let header = || -> std::io::Result<String> {
        let mut reader = BufReader::new(File::open(log)?.take(64 * 1024));
        let mut header = String::new();
        while reader.fill_buf()?.starts_with(b"#") {
            reader.read_line(&mut header)?;
        }
        Ok(header)
    };
    let header = header().map_err(|e| format!("{}: {e}", log.display()))?;
    let id = tmr::logfile::read_run_id(header.as_bytes())
        .map_err(|e| format!("{}: {e}", log.display()))?
        .filter(|id| !id.trim().is_empty())
        .ok_or_else(|| format!("{} has no run ID to match a results file.", log.display()))?;
    let mut stems = Vec::new();
    push_stem(&mut stems, log.file_stem());
    // Only accept a simple stem in TMR's header format. Never follow an embedded path from another machine.
    if let Some(stem) = header.lines().find_map(|line| line.strip_prefix("# paired result file: results/")?.strip_suffix(".json")) {
        push_stem(&mut stems, Some(OsStr::new(stem)));
    }
    let dirs = companion_dirs(log, "logs", "results");
    let candidates = neighbors(&dirs, &stems, "json").into_iter().chain(dirs.iter().map(|dir| dir.join("checkpoint.json")));
    candidates
        .filter(|path| path.is_file())
        .find(|path| tmr::commands::has_run_id(path, &id))
        .map(|path| (path, Transcript { path: log.to_owned(), run_id: id }))
        .ok_or_else(|| {
            format!("No results JSON with the same run ID as {} was found. Choose its results JSON or run bundle.", log.display())
        })
}

/// Open a result's matching capture, a recording by itself, or a user-located recording for a particular result.
pub(crate) fn load(
    result: Option<(&Path, Option<&str>)>, recording: Option<&Path>, cancelled: &dyn Fn() -> bool,
) -> Result<LoadedRecording, String> {
    load_with_log(result, recording, None, cancelled)
}

pub(crate) fn load_with_log(
    result: Option<(&Path, Option<&str>)>, recording: Option<&Path>, log: Option<&Path>, cancelled: &dyn Fn() -> bool,
) -> Result<LoadedRecording, String> {
    let identity = result
        .map(|(path, expected)| {
            let identity = result_file_identity(path, cancelled)?;
            if expected.is_some_and(|id| id != identity.run_id) {
                return Err("The result file has been replaced since this run was opened.".to_owned());
            }
            Ok(identity)
        })
        .transpose()?;
    let result = result.map(|(path, _)| path);
    let id = identity.as_ref().map(|r| r.run_id.as_str());
    let (path, recording) = match (recording, result.zip(identity.as_ref())) {
        (Some(path), _) => (path.to_owned(), recording::read_matching(path, id, cancelled)?),
        (None, Some((path, identity))) => {
            let (mut recordings, _) = result_neighbors(path, identity);
            if let Some(log) = log {
                recordings.insert(0, log.with_extension("live.jsonl"));
            }
            discover(recordings, &identity.run_id, cancelled)?
        }
        (None, None) => return Err("Choose a result or flight recording.".into()),
    };
    finish(path, recording, result, identity, log, cancelled)
}

/// Nearby filenames only. A caller must verify identities again after opening its chosen files.
pub(crate) fn result_neighbors(path: &Path, identity: &ResultFileIdentity) -> (Vec<PathBuf>, Vec<PathBuf>) {
    let mut stems = Vec::new();
    push_stem(&mut stems, path.file_stem());
    push_stem(&mut stems, identity.filename.as_deref().and_then(|f| Path::new(f).file_stem()));
    let dirs = companion_dirs(path, "results", "logs");
    let mut recordings = neighbors(&dirs, &stems, "live.jsonl");
    recordings.extend(dirs.iter().map(|d| d.join(tmr::live_history::LATEST_FILE)));
    (recordings, neighbors(&dirs, &stems, "log"))
}

/// A completed run with recording enabled can have no saved result or transcript. Its captured ID still identifies its history.
pub(crate) fn load_live(id: &str, log: &Path, recording: Option<&Path>, cancelled: &dyn Fn() -> bool) -> Result<LoadedRecording, String> {
    let (path, recording) = if let Some(path) = recording {
        (path.to_owned(), recording::read_matching(path, Some(id), cancelled)?)
    } else {
        discover(
            [
                log.with_extension("live.jsonl"),
                log.with_extension(format!("{id}.gui.live.jsonl")),
                log.with_file_name(tmr::live_history::LATEST_FILE),
            ],
            id,
            cancelled,
        )?
    };
    finish(path, recording, None, None, None, cancelled)
}

fn discover(candidates: impl IntoIterator<Item = PathBuf>, id: &str, cancelled: &dyn Fn() -> bool) -> Result<(PathBuf, Recording), String> {
    let mut last_error = None;
    for candidate in candidates.into_iter().filter(|p| p.is_file()) {
        if cancelled() {
            return Err("Opening the recording was cancelled.".into());
        }
        match recording::read_matching(&candidate, Some(id), cancelled) {
            Ok(recording) => return Ok((candidate, recording)),
            Err(e) => {
                last_error.get_or_insert(e);
            }
        }
    }
    let detail = last_error.map(|e| format!(" {e}")).unwrap_or_default();
    Err(format!(
        "No matching flight recording found. Recording may have been off, the dated file moved, or the latest capture replaced.{detail}"
    ))
}

fn finish(
    path: PathBuf, mut recording: Recording, result: Option<&Path>, identity: Option<ResultFileIdentity>, log: Option<&Path>,
    cancelled: &dyn Fn() -> bool,
) -> Result<LoadedRecording, String> {
    let mut stems = Vec::new();
    push_stem(&mut stems, result.and_then(Path::file_stem));
    push_stem(&mut stems, identity.as_ref().and_then(|r| r.filename.as_deref()).and_then(|f| Path::new(f).file_stem()));
    // Strip both extensions for a dated recording, preserving dots in calibration and standalone names.
    if let Some(stem) = path.file_stem().and_then(OsStr::to_str) {
        push_stem(&mut stems, Some(OsStr::new(stem.strip_suffix(".live").unwrap_or(stem))));
    }
    push_stem(&mut stems, recording.run_stem.as_deref().map(OsStr::new));
    let mut log_dirs = vec![path.parent().unwrap_or(Path::new("")).to_owned()];
    if let Some(result) = result {
        for dir in companion_dirs(result, "results", "logs") {
            if !log_dirs.contains(&dir) {
                log_dirs.push(dir);
            }
        }
    }
    let log_path = log
        .map(Path::to_owned)
        .into_iter()
        .chain(neighbors(&log_dirs, &stems, "log"))
        .find(|p| !cancelled() && transcript::merge(p, &mut recording, cancelled));
    if cancelled() {
        return Err("Opening the recording was cancelled.".into());
    }
    let identity = identity.or_else(|| {
        neighbors(&companion_dirs(&path, "logs", "results"), &stems, "json")
            .into_iter()
            .take_while(|_| !cancelled())
            .filter_map(|result| result_file_identity(&result, cancelled).ok())
            .find(|r| r.run_id == recording.run_id)
    });
    let outcome = identity.and_then(|r| r.status);
    if cancelled() {
        return Err("Opening the recording was cancelled.".into());
    }
    recording::refine_first_error(&path, &mut recording, cancelled)?;
    Ok(LoadedRecording { recording: Arc::new(recording), path, log_path, outcome })
}

fn companion_dirs(path: &Path, from: &str, to: &str) -> Vec<PathBuf> {
    let here = path.parent().unwrap_or(Path::new(""));
    let mut dirs = vec![here.to_owned()];
    if here.file_name().and_then(OsStr::to_str).is_some_and(|s| s.eq_ignore_ascii_case(from))
        && let Some(parent) = here.parent()
    {
        dirs.push(parent.join(to));
    }
    dirs
}

fn push_stem(stems: &mut Vec<String>, stem: Option<&OsStr>) {
    if let Some(s) = stem.and_then(OsStr::to_str)
        && !s.is_empty()
        && s.len() < 240
        && s != "."
        && s != ".."
        && !s.contains(['/', '\\', ':', '*', '?', '"', '<', '>', '|'])
        && !s.chars().any(char::is_control)
        && !stems.iter().any(|existing| existing.eq_ignore_ascii_case(s))
    {
        stems.push(s.to_owned());
    }
}

fn neighbors(dirs: &[PathBuf], stems: &[String], extension: &str) -> Vec<PathBuf> {
    dirs.iter().flat_map(|dir| stems.iter().map(move |stem| dir.join(format!("{stem}.{extension}")))).collect()
}
