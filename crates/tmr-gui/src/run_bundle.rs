//! Share a matched set of run files. ZIP entry names are fixed and the receiver picks every destination.

use std::fs::{self, File};
use std::io::{self, BufReader, Read};
use std::os::windows::ffi::OsStringExt;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;

use serde_json::Value;
use tmr::commands::result_file_identity;
use tmr::frontend::calibration_curve::Capture;
use windows::Win32::System::SystemInformation::GetSystemDirectoryW;
use windows::Win32::System::Threading::CREATE_NO_WINDOW;

const MIB: u64 = 1 << 20;
const MAX_TOTAL: u64 = 1024 * MIB;
const RESULT: &str = "run.json";
const LOG: &str = "run.log";
const RECORDING: &str = "run.live.jsonl";
const CALIBRATION: &str = "calibration.json";

#[derive(Debug, Clone)]
pub(crate) struct Contents {
    pub run_id: String,
    pub result: PathBuf,
    pub log: Option<PathBuf>,
    pub recording: Option<PathBuf>,
    pub calibration: Option<PathBuf>,
}

#[derive(Debug)]
struct Stage(PathBuf);

impl Stage {
    fn new() -> Result<Self, String> {
        tmr::home::new_bundle_directory().map(Self)
    }
}

impl Drop for Stage {
    fn drop(&mut self) {
        // The root was created exclusively by this object under the account's or administrator's private directory.
        if let Err(e) = fs::remove_dir_all(&self.0) {
            log::warn!("Couldn't remove temporary run bundle folder {}: {e}", self.0.display());
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct Opened {
    pub archive: PathBuf,
    pub result: PathBuf,
    _stage: Arc<Stage>,
}

pub(crate) fn is_bundle(path: &Path) -> bool {
    path.extension().is_some_and(|x| x.eq_ignore_ascii_case("zip"))
}

pub(crate) fn is_staged_result(path: &Path) -> bool {
    path.file_name() == Some(RESULT.as_ref())
        && path
            .parent()
            .and_then(Path::parent)
            .and_then(Path::file_name)
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.starts_with("tmr-run-bundle-"))
}

#[cfg(test)]
pub(crate) fn inspect(result: &Path, expected_id: Option<&str>) -> Result<Contents, String> {
    inspect_with_log(result, expected_id, None)
}

pub(crate) fn inspect_with_log(result: &Path, expected_id: Option<&str>, transcript: Option<&Path>) -> Result<Contents, String> {
    check_size(result, 64 * MIB)?;
    let identity = result_file_identity(result, &|| false)?;
    if identity.run_id.len() > 128 || identity.run_id.chars().any(char::is_control) {
        return Err("The result has an invalid run ID.".into());
    }
    if expected_id.is_some_and(|id| id != identity.run_id) {
        return Err("The result on disk now belongs to another run.".into());
    }
    let (recordings, logs) = crate::recording_sources::result_neighbors(result, &identity);
    let id = &identity.run_id;
    let recording =
        transcript.map(|p| p.with_extension("live.jsonl")).into_iter().chain(recordings).find(|p| crate::recording::has_run_id(p, id));
    let log = transcript.map(Path::to_owned).into_iter().chain(logs).find(|p| log_matches(p, id));
    let calibration = if let Some(id) = identity.calibration_id {
        let installed = Capture::path_for_id(&id)?;
        let sibling = result.with_file_name(installed.file_name().expect("calibration filename"));
        std::iter::once(sibling)
            .chain((!is_staged_result(result)).then_some(installed))
            .find(|p| check_size(p, 32 * MIB).is_ok() && Capture::load(p).is_ok_and(|curve| curve.calibration_id == id))
    } else {
        None
    };
    Ok(Contents { run_id: identity.run_id, result: result.into(), log, recording, calibration })
}

fn log_matches(path: &Path, id: &str) -> bool {
    // A foreign file selected beside a result may have a very long first line. Only the bounded TMR header is relevant.
    File::open(path).is_ok_and(|file| tmr::logfile::read_run_id(BufReader::new(file.take(64 * 1024))).ok().flatten().as_deref() == Some(id))
}

fn check_size(path: &Path, limit: u64) -> Result<u64, String> {
    let info = fs::metadata(path).map_err(|e| format!("{}: {e}", path.display()))?;
    if !info.is_file() || info.len() == 0 || info.len() > limit {
        return Err(format!("{} must be a nonempty regular file of at most {} MiB.", path.display(), limit / MIB));
    }
    Ok(info.len())
}

fn copy_snapshot(source: &Path, target: &Path, limit: u64) -> Result<u64, String> {
    let read = File::open(source).map_err(|e| format!("{}: {e}", source.display()))?;
    let info = read.metadata().map_err(|e| e.to_string())?;
    let length = info.len();
    if !info.is_file() || length == 0 || length > limit {
        return Err(format!("{} is empty or too large for this run bundle.", source.display()));
    }
    let mut out = File::create_new(target).map_err(|e| e.to_string())?;
    if io::copy(&mut read.take(length), &mut out).map_err(|e| e.to_string())? != length {
        return Err(format!("{} changed during export. Choose the run again.", source.display()));
    }
    Ok(length)
}

fn members(stage: &Path, run_id: &str) -> Contents {
    let optional = |name: &str| Some(stage.join(name)).filter(|p| p.is_file());
    Contents {
        run_id: run_id.into(),
        result: stage.join(RESULT),
        log: optional(LOG),
        recording: optional(RECORDING),
        calibration: optional(CALIBRATION),
    }
}

/// Check the copies after staging. A reusable Live.jsonl can move to the following run between the preview and export.
fn verify(files: &Contents, trim_incomplete_tail: bool) -> Result<Option<PathBuf>, String> {
    let identity = result_file_identity(&files.result, &|| false)?;
    if identity.run_id != files.run_id || files.log.as_ref().is_some_and(|p| !log_matches(p, &files.run_id)) {
        return Err("The result or log has a different run ID from the bundle.".into());
    }
    if let Some(recording) = &files.recording {
        if !crate::recording::has_run_id(recording, &files.run_id) {
            return Err("The flight recording has a different run ID or an invalid header.".into());
        }
        let mut reader = BufReader::new(File::open(recording).map_err(|e| e.to_string())?);
        let mut row = Vec::new();
        tmr_recorder::read_line(&mut reader, tmr_recorder::MAX_HEADER, &mut row).map_err(|e| e.to_string())?;
        while tmr_recorder::read_line(&mut reader, tmr_recorder::MAX_RECORD, &mut row).map_err(|e| e.to_string())? {
            let data: Value = serde_json::from_slice(&row).map_err(|e| format!("Invalid flight recording row: {e}"))?;
            if data["run_id"].as_str() != Some(&files.run_id) {
                return Err("A row in the flight recording belongs to a different run.".into());
            }
        }
        if !row.is_empty() {
            if !trim_incomplete_tail {
                return Err("The flight recording ends with a partial row.".into());
            }
            let complete = reader.get_ref().metadata().map_err(|e| e.to_string())?.len() - row.len() as u64;
            drop(reader);
            File::options().write(true).open(recording).and_then(|f| f.set_len(complete)).map_err(|e| e.to_string())?;
        }
    }
    if let Some(calibration) = &files.calibration {
        let curve = Capture::load(calibration)?;
        if identity.calibration_id.as_ref() != Some(&curve.calibration_id) {
            return Err("The calibration ID differs from the one recorded in the result.".into());
        }
        let filename = Capture::path_for_id(&curve.calibration_id)?;
        return Ok(Some(files.result.with_file_name(filename.file_name().expect("calibration filename"))));
    }
    Ok(None)
}

pub(crate) fn export(files: &Contents, destination: &Path, sanitize: bool) -> Result<(), String> {
    if !is_bundle(destination) {
        return Err("Choose a .zip filename for the run bundle.".into());
    }
    let existing = match File::open(destination) {
        Ok(file) => Some(file),
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => return Err(format!("{}: {error}", destination.display())),
    };
    let stage = Stage::new()?;
    let mut remaining = MAX_TOTAL;
    for (path, name, limit) in [
        (Some(&files.result), RESULT, 64 * MIB),
        (files.log.as_ref(), LOG, 64 * MIB),
        (files.recording.as_ref(), RECORDING, MAX_TOTAL),
        (files.calibration.as_ref(), CALIBRATION, 32 * MIB),
    ] {
        if let Some(path) = path {
            if let Some(existing) = &existing {
                let source = File::open(path).map_err(|e| e.to_string())?;
                if tmr::atomic_file::same_file(&source, existing).map_err(|e| e.to_string())? {
                    return Err("Choose a different destination. This file belongs to the run.".into());
                }
            }
            remaining -= copy_snapshot(path, &stage.0.join(name), limit.min(remaining))?;
        }
    }
    let staged = members(&stage.0, &files.run_id);
    verify(&staged, true)?;
    if sanitize {
        tmr::sanitize::bundle_files(&staged.result, staged.log.as_deref(), staged.recording.as_deref(), staged.calibration.as_deref())?;
        verify(&staged, false)?;
    }
    let archive = stage.0.join("export.zip");
    zip("write", &stage.0, &archive, &files.run_id, sanitize)?;
    let read = File::open(&archive).map_err(|e| e.to_string())?;
    tmr::atomic_file::write_export_from_reader(destination, read)
}

pub(crate) fn open(archive: &Path) -> Result<Opened, String> {
    check_size(archive, MAX_TOTAL + 2 * MIB)?;
    let stage = Arc::new(Stage::new()?);
    zip("read", &stage.0, archive, "", false)?;
    let manifest: Value = serde_json::from_reader(BufReader::new(File::open(stage.0.join("manifest.json")).map_err(|e| e.to_string())?))
        .map_err(|e| format!("Invalid run bundle manifest: {e}"))?;
    let id = manifest["run_id"].as_str().ok_or("The bundle has no run ID.")?;
    let files = members(&stage.0, id);
    if let (Some(to), Some(from)) = (verify(&files, false)?, files.calibration) {
        fs::rename(from, to).map_err(|e| e.to_string())?;
    }
    // Keep siblings of the `results` folder inside this package. The history reader also looks in a sibling `logs` folder.
    let results_dir = stage.0.join("results");
    fs::create_dir(&results_dir).map_err(|e| e.to_string())?;
    for entry in stage.0.read_dir().map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        if entry.file_type().map_err(|e| e.to_string())?.is_file() && entry.file_name() != "manifest.json" {
            fs::rename(entry.path(), results_dir.join(entry.file_name())).map_err(|e| e.to_string())?;
        }
    }
    Ok(Opened { archive: archive.into(), result: results_dir.join(RESULT), _stage: stage })
}

fn zip(operation: &str, stage: &Path, archive: &Path, id: &str, sanitized: bool) -> Result<(), String> {
    let mut dir = [0u16; 32768];
    // SAFETY: Windows writes at most the given slice's size. Use only the full path returned by the OS.
    let count = unsafe { GetSystemDirectoryW(Some(&mut dir)) } as usize;
    if count == 0 || count >= dir.len() {
        return Err("Could not locate the Windows ZIP helper.".into());
    }
    let system = PathBuf::from(std::ffi::OsString::from_wide(&dir[..count]));
    let windows = system.parent().ok_or("Windows system directory has no parent")?;
    let archive = std::path::absolute(archive).map_err(|e| e.to_string())?;
    let mut command = Command::new(system.join(r"WindowsPowerShell\v1.0\powershell.exe"));
    command
        .args(["-NoLogo", "-NoProfile", "-NonInteractive", "-Command", include_str!("run_bundle/zip.ps1")])
        .current_dir(&system)
        .env_clear()
        .env("SystemRoot", windows)
        .env("windir", windows)
        .env("SystemDrive", windows.components().next().ok_or("Missing system drive")?.as_os_str())
        .env("PATH", &system)
        .env("PSModulePath", system.join(r"WindowsPowerShell\v1.0\Modules"))
        .env("TEMP", stage)
        .env("TMP", stage)
        .env("TMR_BUNDLE_STAGE", stage)
        .env("TMR_BUNDLE_ARCHIVE", archive)
        .env("TMR_BUNDLE_OP", operation)
        .env("TMR_BUNDLE_ID", id)
        .env("TMR_BUNDLE_SANITIZED", if sanitized { "1" } else { "0" })
        .creation_flags(CREATE_NO_WINDOW.0)
        .stdin(Stdio::null())
        .stdout(Stdio::null());
    #[cfg(test)]
    let output = tests::time_helper(&mut command, operation);
    #[cfg(not(test))]
    let output = command.output();
    let output = output.map_err(|e| format!("Couldn't start the Windows ZIP helper: {e}"))?;
    if !output.status.success() {
        return Err(format!("Run bundle: {}", String::from_utf8_lossy(&output.stderr).trim()));
    }
    Ok(())
}

#[cfg(test)]
mod tests;
