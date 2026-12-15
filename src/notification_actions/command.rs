use std::ffi::OsString;
use std::os::windows::ffi::OsStringExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::os::windows::process::{CommandExt, ProcThreadAttributeList};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};
use std::{io, thread};

use windows::Win32::System::JobObjects::{
    CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOBOBJECT_BASIC_ACCOUNTING_INFORMATION, JOBOBJECT_BASIC_LIMIT_INFORMATION,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectBasicAccountingInformation, JobObjectExtendedLimitInformation,
    QueryInformationJobObject, SetInformationJobObject, TerminateJobObject,
};
use windows::Win32::System::SystemInformation::GetSystemDirectoryW;
use windows::Win32::System::Threading::{CREATE_NO_WINDOW, PROC_THREAD_ATTRIBUTE_JOB_LIST};

use super::{ACTION_LIMIT, EventKind, NotificationEvent};
use crate::notification_settings::check_command;

pub(super) fn run(
    target: &Path, event: &NotificationEvent, active: &dyn Fn() -> bool, launch: std::sync::mpsc::Sender<()>,
) -> Result<Option<ExitStatus>, String> {
    if !active() {
        return Ok(None);
    }
    check_command(target)?;
    let system = system_directory().map_err(|e| e.to_string())?;
    let elevated = crate::home::elevated();
    let mut cmd = if target.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("ps1")) {
        let host = system.join(r"WindowsPowerShell\v1.0\powershell.exe");
        check_command(&host)?;
        let mut cmd = Command::new(host);
        cmd.args(["-NoLogo", "-NoProfile", "-NonInteractive", "-File"]).arg(target);
        cmd
    } else {
        Command::new(target)
    };
    if elevated {
        let home = crate::home::dir();
        let windows = system.parent().ok_or("Windows returned an invalid system directory")?;
        // Discard user-controlled loader hooks, PATH and module search paths. The protected home is also safe for temporary files.
        cmd.env_clear()
            .env("SystemRoot", windows)
            .env("windir", windows)
            .env("SystemDrive", windows.components().next().ok_or("Missing system drive")?.as_os_str())
            .env("PATH", &system)
            .env("ComSpec", system.join("cmd.exe"))
            .env("PSModulePath", system.join(r"WindowsPowerShell\v1.0\Modules"))
            .env("TEMP", home)
            .env("TMP", home)
            .current_dir(home);
    } else {
        cmd.current_dir(target.parent().ok_or("The command needs an absolute path")?);
    }
    event_environment(&mut cmd, event);
    supervise(&mut cmd, ACTION_LIMIT, active, || drop(launch)).map_err(|e| e.to_string())
}

pub(crate) fn system_directory() -> io::Result<PathBuf> {
    let mut buffer = vec![0; 32768];
    // SAFETY: the binding passes the writable slice and its length. Resolve the host from Windows, independent of parent environment.
    let len = unsafe { GetSystemDirectoryW(Some(&mut buffer)) } as usize;
    if len == 0 {
        return Err(io::Error::last_os_error());
    }
    if len >= buffer.len() {
        return Err(io::Error::other("Windows returned an oversized system directory"));
    }
    Ok(PathBuf::from(OsString::from_wide(&buffer[..len])))
}

fn event_environment(cmd: &mut Command, event: &NotificationEvent) {
    // Optional fields may already be in TMR's own environment, for instance when a script starts TMR itself.
    for key in ["TMR_OUTCOME", "TMR_END_REASON", "TMR_EXIT_CODE", "TMR_LOG", "TMR_RESULTS"] {
        cmd.env_remove(key);
    }
    cmd.env("TMR_EVENT", event.kind.name())
        .env("TMR_ERRORS", event.errors.to_string())
        .env("TMR_RUNTIME_SECS", event.runtime.as_secs().to_string());
    if let Some(log) = &event.log {
        cmd.env("TMR_LOG", log.path());
    }
    if let EventKind::End(status, reason) = event.kind {
        cmd.env("TMR_OUTCOME", status.key()).env("TMR_EXIT_CODE", status.exit_code().to_string());
        if let Some(reason) = reason {
            cmd.env("TMR_END_REASON", reason.key());
        }
        if let Some(results) = &event.results {
            cmd.env("TMR_RESULTS", results);
        }
    }
}

fn supervise(cmd: &mut Command, limit: Duration, active: &dyn Fn() -> bool, launched: impl FnOnce()) -> io::Result<Option<ExitStatus>> {
    // SAFETY: an unnamed job with default security is private to this launcher and its handle is not inheritable.
    let handle = unsafe { CreateJobObjectW(None, None) }?;
    // SAFETY: CreateJobObjectW returned a fresh owned handle. No other code closes it.
    let job = unsafe { OwnedHandle::from_raw_handle(handle.0) };
    let limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION {
        BasicLimitInformation: JOBOBJECT_BASIC_LIMIT_INFORMATION { LimitFlags: JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, ..Default::default() },
        ..Default::default()
    };
    // SAFETY: the class, pointer and byte count refer to the same initialized structure, and the job is open.
    unsafe { SetInformationJobObject(handle, JobObjectExtendedLimitInformation, (&raw const limits).cast(), size_of_val(&limits) as u32) }?;
    // Windows assigns the child at creation, before it can start a descendant. Keep the handle AND the job list storage alive through spawn.
    let jobs = [job.as_raw_handle()];
    let attributes = ProcThreadAttributeList::build().attribute(PROC_THREAD_ATTRIBUTE_JOB_LIST as usize, &jobs).finish()?;
    // Recheck after filesystem/ACL and job setup. Once Windows starts this command its supervised job runs to completion or timeout.
    if !active() {
        return Ok(None);
    }
    let mut child = cmd
        .creation_flags(CREATE_NO_WINDOW.0)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn_with_attributes(&attributes)?;
    launched();
    let deadline = Instant::now() + limit;
    loop {
        let mut accounting = JOBOBJECT_BASIC_ACCOUNTING_INFORMATION::default();
        // SAFETY: the job remains open. The output is a writable struct of the exact class and size requested.
        unsafe {
            QueryInformationJobObject(
                Some(handle),
                JobObjectBasicAccountingInformation,
                (&raw mut accounting).cast(),
                size_of_val(&accounting) as u32,
                None,
            )
        }?;
        if accounting.ActiveProcesses == 0 {
            return child.wait().map(Some);
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            // SAFETY: the private job contains only this notification and its descendants. Kill-on-close also covers errors or TMR exit.
            unsafe { TerminateJobObject(handle, 1) }?;
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                format!("timed out after {:.2}s; terminated its job", limit.as_secs_f64()),
            ));
        }
        thread::sleep(remaining.min(Duration::from_millis(100)));
    }
}

#[cfg(test)]
mod tests {
    use std::ffi::OsStr;

    use super::*;
    use crate::frontend::{RunOutcome, RunStatus};

    #[test]
    fn startup_commands_identify_their_scope_without_inheriting_a_previous_verdict() {
        for (kind, name) in [(EventKind::AppStart, "app_start"), (EventKind::TestStart, "test_start")] {
            let mut cmd = Command::new("unused.exe");
            let event = NotificationEvent { kind, errors: 0, runtime: Duration::ZERO, log: None, results: None };
            event_environment(&mut cmd, &event);
            assert!(cmd.get_envs().any(|(key, value)| key == "TMR_EVENT" && value == Some(OsStr::new(name))));
            for key in ["TMR_RESULTS", "TMR_LOG", "TMR_OUTCOME", "TMR_END_REASON", "TMR_EXIT_CODE"] {
                assert!(cmd.get_envs().any(|(k, v)| k.eq_ignore_ascii_case(key) && v.is_none()));
            }
        }
    }

    #[test]
    fn first_error_omits_inherited_artifacts_and_verdict_and_end_uses_final_status() {
        let mut cmd = Command::new("unused.exe");
        let mut event =
            NotificationEvent { kind: EventKind::FirstError, errors: 37, runtime: Duration::from_millis(3210), log: None, results: None };
        event_environment(&mut cmd, &event);
        let env =
            |cmd: &Command, key: &str| cmd.get_envs().find(|(k, _)| k.eq_ignore_ascii_case(key)).and_then(|(_, v)| v.map(OsStr::to_owned));
        assert_eq!(env(&cmd, "TMR_EVENT").as_deref(), Some(OsStr::new("first_error")));
        assert_eq!(env(&cmd, "TMR_ERRORS").as_deref(), Some(OsStr::new("37")));
        assert_eq!(env(&cmd, "TMR_RUNTIME_SECS").as_deref(), Some(OsStr::new("3")));
        for key in ["TMR_OUTCOME", "TMR_END_REASON", "TMR_EXIT_CODE", "TMR_LOG", "TMR_RESULTS"] {
            assert!(cmd.get_envs().any(|(k, v)| k.eq_ignore_ascii_case(key) && v.is_none()));
        }
        event.kind = EventKind::End(RunStatus::Failed, Some(RunOutcome::Interrupted));
        event.results = Some("saved.json".into());
        event_environment(&mut cmd, &event);
        for (key, value) in [
            ("TMR_EVENT", "end"),
            ("TMR_OUTCOME", "failed"),
            ("TMR_END_REASON", "interrupted"),
            ("TMR_EXIT_CODE", "1"),
            ("TMR_RESULTS", "saved.json"),
        ] {
            assert_eq!(env(&cmd, key).as_deref(), Some(OsStr::new(value)));
        }
    }

    #[test]
    fn job_reports_exit_code_and_times_out_an_orphaned_descendant() {
        let shell = system_directory().unwrap().join("cmd.exe");
        let mut immediate = Command::new(&shell);
        immediate.args(["/d", "/c", "exit 23"]);
        assert_eq!(supervise(&mut immediate, Duration::from_secs(10), &|| false, || {}).unwrap(), None);
        assert_eq!(supervise(&mut immediate, Duration::from_secs(10), &|| true, || {}).unwrap().unwrap().code(), Some(23));

        // cmd exits as soon as the background ping starts. A supervisor that only waits on cmd would incorrectly return success.
        let mut descendant = Command::new(shell);
        descendant.args(["/d", "/c"]).raw_arg(r#"start "" /b "%SystemRoot%\system32\ping.exe" -n 30 127.0.0.1"#);
        assert_eq!(supervise(&mut descendant, Duration::from_millis(800), &|| true, || {}).unwrap_err().kind(), io::ErrorKind::TimedOut);
    }
}
