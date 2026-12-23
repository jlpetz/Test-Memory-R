//! The original TMR process owns the local control pipe. The elevated process can only operate on its own provider handles.
use std::ffi::OsString;
use std::fs::File;
use std::io::{self, Read, Write};
use std::os::windows::ffi::OsStringExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use serde::Serialize;
use serde::de::DeserializeOwned;
use windows::Win32::Foundation::{ERROR_CANCELLED, ERROR_PIPE_CONNECTED, ERROR_PIPE_LISTENING, HANDLE, HLOCAL, LocalFree, WAIT_OBJECT_0};
use windows::Win32::Security::Authorization::ConvertSidToStringSidW;
use windows::Win32::Security::{GetTokenInformation, TOKEN_QUERY, TOKEN_USER, TokenUser};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_READ_DATA, FILE_SHARE_NONE, FILE_WRITE_DATA, OPEN_EXISTING, PIPE_ACCESS_DUPLEX,
    SECURITY_IDENTIFICATION, SECURITY_SQOS_PRESENT,
};
use windows::Win32::System::Com::CoCreateGuid;
use windows::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, GetNamedPipeClientProcessId, GetNamedPipeServerProcessId, PIPE_NOWAIT, PIPE_REJECT_REMOTE_CLIENTS,
    PeekNamedPipe,
};
use windows::Win32::System::RemoteDesktop::ProcessIdToSessionId;
use windows::Win32::System::StationsAndDesktops::{GetProcessWindowStation, GetUserObjectInformationW, UOI_FLAGS, USEROBJECTFLAGS};
use windows::Win32::System::Threading::{
    GetExitCodeProcess, GetProcessId, OpenProcess, OpenProcessToken, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
    QueryFullProcessImageNameW, WaitForSingleObject,
};
use windows::Win32::UI::Shell::{SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW};
use windows::Win32::UI::WindowsAndMessaging::{SW_HIDE, WSF_VISIBLE};
use windows::core::{HSTRING, PCWSTR, PWSTR, w};

use super::Operation;
use super::owned::Manager;

// Requests are under 256 bytes. Bound diagnostic responses too; nothing in the protocol names a file, command or target PID.
const MAX_FRAME: usize = 8192;

pub(super) enum LaunchError {
    Cancelled,
    /// The helper's administrator answered No to its question (`crate::home::companion_helper_allows`)
    Unprotected,
    Other(String),
}

/// The helper's exit code for that No, which its parent reads when the helper ends before it connects
pub(super) const DECLINED_EXIT: i32 = 10;
/// How long the parent waits for the helper to connect. The helper's question comes first, and an administrator may take a while.
const CONNECT_WAIT: Duration = Duration::from_secs(300);

/// Why the helper ended without serving
pub(super) enum Refused {
    Declined,
    Error(String),
}

impl From<String> for Refused {
    fn from(error: String) -> Self {
        Self::Error(error)
    }
}

impl From<&str> for Refused {
    fn from(error: &str) -> Self {
        Self::Error(error.into())
    }
}
impl From<String> for LaunchError {
    fn from(s: String) -> Self {
        Self::Other(s)
    }
}

fn pipe_name(pid: u32, nonce: &str) -> Result<String, String> {
    if pid == 0 || nonce.len() != 32 || !nonce.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("Invalid companion helper identity".into());
    }
    Ok(format!(r"\\.\pipe\TMR.Companions.{pid}.{nonce}"))
}

pub(super) fn session(pid: u32) -> Result<u32, String> {
    let mut session = 0;
    // SAFETY: session is writable and the PID is supplied by Windows or checked against a connected peer.
    unsafe { ProcessIdToSessionId(pid, &mut session) }.map_err(|e| e.to_string())?;
    Ok(session)
}

pub(super) fn interactive() -> Result<bool, String> {
    if session(std::process::id())? == 0 {
        return Ok(false);
    }
    let mut flags = USEROBJECTFLAGS::default();
    // SAFETY: the process window station is borrowed, and Windows fills this correctly sized structure.
    unsafe {
        let station = GetProcessWindowStation().map_err(|e| e.to_string())?;
        GetUserObjectInformationW(HANDLE(station.0), UOI_FLAGS, Some((&raw mut flags).cast()), size_of_val(&flags) as u32, None)
            .map_err(|e| e.to_string())?;
    }
    Ok(flags.dwFlags & WSF_VISIBLE as u32 != 0)
}

fn server(name: &str) -> Result<File, String> {
    // SAFETY: the name lives through creation. The default descriptor allows an elevated administrator to open the parent's pipe.
    let handle = unsafe {
        CreateNamedPipeW(
            &HSTRING::from(name),
            PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE,
            PIPE_REJECT_REMOTE_CLIENTS | PIPE_NOWAIT,
            1,
            MAX_FRAME as u32 + 4,
            MAX_FRAME as u32 + 4,
            0,
            None,
        )
    };
    if handle.is_invalid() {
        return Err(io::Error::last_os_error().to_string());
    }
    // SAFETY: transfer the validated server handle into a single owner.
    Ok(unsafe { File::from_raw_handle(handle.0) })
}

fn client(name: &str, parent: u32) -> Result<File, String> {
    // SAFETY: the elevated client explicitly restricts the server to identification. The name lives through CreateFileW.
    let raw = unsafe {
        CreateFileW(
            &HSTRING::from(name),
            FILE_READ_DATA.0 | FILE_WRITE_DATA.0,
            FILE_SHARE_NONE,
            None,
            OPEN_EXISTING,
            SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION,
            None,
        )
    }
    .map_err(|e| e.to_string())?;
    // SAFETY: transfer the newly opened handle into a single owner.
    let file = unsafe { File::from_raw_handle(raw.0) };
    let mut pid = 0;
    // SAFETY: file is a connected, live pipe handle and pid is writable.
    unsafe { GetNamedPipeServerProcessId(raw, &mut pid) }.map_err(|e| e.to_string())?;
    verify_peer(parent, pid, session(std::process::id())?, session(pid)?)?;
    Ok(file)
}

fn verify_peer(expected: u32, observed: u32, own_session: u32, peer_session: u32) -> Result<(), String> {
    if expected != observed || own_session != peer_session {
        Err("The companion control pipe belongs to another process or session".into())
    } else {
        Ok(())
    }
}

fn parent_sid(parent: HANDLE) -> Result<String, String> {
    let mut raw = HANDLE::default();
    // SAFETY: request only query access to the pipe server's process token.
    unsafe { OpenProcessToken(parent, TOKEN_QUERY, &mut raw) }.map_err(|e| e.to_string())?;
    // SAFETY: OpenProcessToken granted exactly one owned handle.
    let token = unsafe { OwnedHandle::from_raw_handle(raw.0) };
    let mut bytes = 0;
    // SAFETY: the first call queries required size, the second writes into a suitably aligned and bounded live buffer.
    unsafe {
        let handle = HANDLE(token.as_raw_handle());
        let _ = GetTokenInformation(handle, TokenUser, None, 0, &mut bytes);
        if !(size_of::<TOKEN_USER>()..=4096).contains(&(bytes as usize)) {
            return Err("Cannot determine the caller's account".into());
        }
        let mut buf = vec![0usize; (bytes as usize).div_ceil(size_of::<usize>())];
        GetTokenInformation(handle, TokenUser, Some(buf.as_mut_ptr().cast()), bytes, &mut bytes).map_err(|e| e.to_string())?;
        let user = &*buf.as_ptr().cast::<TOKEN_USER>();
        let mut text = PWSTR::null();
        ConvertSidToStringSidW(user.User.Sid, &mut text).map_err(|e| e.to_string())?;
        let result = text.to_string().map_err(|e| e.to_string());
        LocalFree(Some(HLOCAL(text.0.cast())));
        result
    }
}

fn parent_image(parent: HANDLE) -> Result<PathBuf, String> {
    let mut image = vec![0u16; 32768];
    let mut len = image.len() as u32;
    // SAFETY: this is the process handle retained for the connected server. The output buffer remains allocated until the call returns.
    unsafe { QueryFullProcessImageNameW(parent, PROCESS_NAME_WIN32, PWSTR(image.as_mut_ptr()), &mut len) }.map_err(|e| e.to_string())?;
    Ok(PathBuf::from(OsString::from_wide(&image[..len as usize])))
}

fn encode<T: Serialize>(value: &T) -> Result<Vec<u8>, String> {
    let data = serde_json::to_vec(value).map_err(|e| e.to_string())?;
    if data.is_empty() || data.len() > MAX_FRAME {
        return Err("Companion control frame is too large".into());
    }
    let mut frame = Vec::with_capacity(data.len() + 4);
    frame.extend_from_slice(&(data.len() as u32).to_le_bytes());
    frame.extend(data);
    Ok(frame)
}

fn send<T: Serialize>(pipe: &mut File, value: &T) -> Result<(), String> {
    pipe.write_all(&encode(value)?).map_err(|e| format!("Companion control write: {e}"))
}

fn receive<T: DeserializeOwned>(pipe: &mut File) -> Result<T, String> {
    let mut length = [0; 4];
    pipe.read_exact(&mut length).map_err(|e| format!("Companion control read: {e}"))?;
    let len = u32::from_le_bytes(length) as usize;
    if len == 0 || len > MAX_FRAME {
        return Err("Invalid companion control frame length".into());
    }
    let mut data = vec![0; len];
    pipe.read_exact(&mut data).map_err(|e| e.to_string())?;
    serde_json::from_slice(&data).map_err(|e| format!("Invalid companion control frame: {e}"))
}

pub(super) struct Broker {
    pipe: File,
    process: OwnedHandle,
}

impl Broker {
    pub(super) fn open() -> Result<Self, LaunchError> {
        crate::home::precheck_companion_helper(&std::env::current_exe().map_err(|e| e.to_string())?)?;
        let pid = std::process::id();
        // SAFETY: Windows returns a new random GUID by value.
        let nonce = format!("{:032x}", unsafe { CoCreateGuid() }.map_err(|e| e.to_string())?.to_u128());
        let pipe = server(&pipe_name(pid, &nonce)?)?;
        let dir = crate::home::program_files()?.join("TMR");
        let exe = dir.join("tmr.exe");
        // LIFETIME: exe, args and cwd own their nul-terminated strings until ShellExecuteExW returns.
        let exe = HSTRING::from(exe.as_os_str());
        let args = HSTRING::from(format!("--tmr-companion-helper {pid} {nonce}"));
        let cwd = HSTRING::from(dir.as_os_str());
        let mut command = SHELLEXECUTEINFOW {
            cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
            fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_FLAG_NO_UI | SEE_MASK_NOASYNC,
            lpVerb: w!("runas"),
            lpFile: PCWSTR(exe.as_ptr()),
            lpParameters: PCWSTR(args.as_ptr()),
            lpDirectory: PCWSTR(cwd.as_ptr()),
            nShow: SW_HIDE.0,
            ..Default::default()
        };
        // SAFETY: every pointer in command stays valid for the call. NOCLOSEPROCESS requests an owned process handle.
        unsafe { ShellExecuteExW(&mut command) }.map_err(|e| {
            if e.code() == ERROR_CANCELLED.to_hresult() { LaunchError::Cancelled } else { LaunchError::Other(e.to_string()) }
        })?;
        if command.hProcess.is_invalid() {
            return Err("Windows returned no handle for the companion launcher".to_string().into());
        }
        // SAFETY: ownership of the process handle transfers once to this guard.
        let process = unsafe { OwnedHandle::from_raw_handle(command.hProcess.0) };
        let start = Instant::now();
        let raw = HANDLE(pipe.as_raw_handle());
        loop {
            // SAFETY: this is a nonblocking single-instance server. Wait only while the newly created helper is alive.
            let result = unsafe { ConnectNamedPipe(raw, None) };
            match result {
                Ok(()) => break,
                Err(e) if e.code() == ERROR_PIPE_CONNECTED.to_hresult() => break,
                Err(e) if e.code() == ERROR_PIPE_LISTENING.to_hresult() => {}
                Err(e) => return Err(e.to_string().into()),
            }
            // SAFETY: process owns the valid child handle for this bounded wait.
            let exited = unsafe { WaitForSingleObject(command.hProcess, 20) == WAIT_OBJECT_0 };
            let mut code = 0;
            // SAFETY: as above; the exit code is read only once the helper has ended.
            if exited && unsafe { GetExitCodeProcess(command.hProcess, &mut code) }.is_ok() && code as i32 == DECLINED_EXIT {
                return Err(LaunchError::Unprotected);
            }
            if exited || start.elapsed() > CONNECT_WAIT {
                return Err("The elevated companion launcher did not connect. Check the installed TMR version.".to_string().into());
            }
        }
        let mut helper = 0;
        // SAFETY: both process objects stay live. Only the actual child returned by runas is accepted.
        unsafe { GetNamedPipeClientProcessId(raw, &mut helper) }.map_err(|e| e.to_string())?;
        // SAFETY: process still owns the same handle ShellExecuteExW returned.
        verify_peer(unsafe { GetProcessId(command.hProcess) }, helper, session(pid)?, session(helper)?)?;
        Ok(Self { pipe, process })
    }

    pub(super) fn request(&mut self, op: &Operation) -> Result<Vec<String>, String> {
        send(&mut self.pipe, op)?;
        let until = Instant::now() + Duration::from_secs(35);
        loop {
            let mut available = 0;
            let mut length = [0u8; 4];
            let mut copied = 0;
            // SAFETY: the helper writes each bounded response as one frame. The server never waits indefinitely for it.
            unsafe {
                PeekNamedPipe(
                    HANDLE(self.pipe.as_raw_handle()),
                    Some(length.as_mut_ptr().cast()),
                    4,
                    Some(&mut copied),
                    Some(&mut available),
                    None,
                )
            }
            .map_err(|e| e.to_string())?;
            if copied == 4 {
                let size = u32::from_le_bytes(length) as usize;
                if size == 0 || size > MAX_FRAME {
                    return Err("Invalid companion response length".into());
                }
                if available as usize >= size + 4 {
                    return receive(&mut self.pipe);
                }
            }
            if Instant::now() >= until {
                return Err("Companion launcher exited or did not answer in time".into());
            }
            // SAFETY: self owns the process handle. A shutdown reply can arrive at exit, so check the pipe again after waking.
            unsafe { WaitForSingleObject(HANDLE(self.process.as_raw_handle()), 20) };
        }
    }
}

pub(super) fn serve(args: &[String], ask: &dyn Fn(&str) -> bool) -> Result<(), Refused> {
    let [_, pid, nonce] = args else { return Err("Invalid companion helper arguments".into()) };
    let pid: u32 = pid.parse().map_err(|_| "Invalid parent process")?;
    let name = pipe_name(pid, nonce)?;
    if !crate::home::elevation().map_err(|e| e.to_string())? {
        return Err("Companion launcher requires elevation".into());
    }
    // SAFETY: pin the proposed parent PID before connecting, so the image, pipe peer and token refer to the same process.
    let parent =
        unsafe { OwnedHandle::from_raw_handle(OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).map_err(|e| e.to_string())?.0) };
    let image = parent_image(HANDLE(parent.as_raw_handle()))?;
    // Before connecting, as its parent waits for that: whether to use what other accounts can change, the administrator's switch or answer
    if !crate::home::companion_helper_allows(&image, &super::owned::install_roots(), ask)? {
        return Err(Refused::Declined);
    }
    crate::home::check_companion_helper(&image)?;
    let mut pipe = client(&name, pid)?;
    let sid = parent_sid(HANDLE(parent.as_raw_handle()))?;
    let mut manager = Manager::default();
    loop {
        // Only the verified TMR client is expected here. Parent exit closes its pipe and drops the owned-process manager.
        let op = receive(&mut pipe)?;
        let report = match op {
            Operation::Prepare(selection) => {
                selection.validate()?;
                manager.prepare(selection, Some(&sid))
            }
            Operation::SetPriorities { zen, libre } => manager.set_priorities(zen, libre),
            Operation::RestorePriority => manager.restore(),
            Operation::ClosePreference { zen, libre } => {
                manager.close_preference(zen, libre);
                Vec::new()
            }
            Operation::Shutdown => {
                return Ok(send(&mut pipe, &manager.shutdown())?);
            }
        };
        send(&mut pipe, &report)?;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_declined_question_has_an_exit_code_of_its_own() {
        use crate::frontend::RunStatus;
        let statuses = [RunStatus::Passed, RunStatus::Failed, RunStatus::NotRun, RunStatus::Interrupted];
        assert!(statuses.iter().all(|status| status.exit_code() != DECLINED_EXIT));
    }
    #[test]
    fn helper_accepts_only_a_local_instance_and_the_requested_client_and_session() {
        let nonce = "0123456789abcdef0123456789abcdef";
        assert!(pipe_name(123, nonce).unwrap().ends_with(nonce));
        assert!(pipe_name(0, nonce).is_err());
        assert!(pipe_name(123, r"..\client").is_err());
        assert!(verify_peer(3, 3, 1, 1).is_ok());
        assert!(verify_peer(3, 4, 1, 1).is_err());
        assert!(verify_peer(3, 3, 1, 2).is_err());
        let malformed = r#"{"Prepare":{"zen":{"enabled":true,"pipe":true,"close":true,"priority":"normal","interval_ms":0,"exe":"other.exe"},"libre":null}}"#;
        assert!(serde_json::from_str::<Operation>(malformed).is_err());
    }

    #[test]
    fn real_control_pipe_checks_peer_pid_and_passes_bounded_operations() {
        let pid = std::process::id();
        let nonce = format!("{:032x}", unsafe { CoCreateGuid() }.unwrap().to_u128());
        let name = pipe_name(pid, &nonce).unwrap();
        let mut parent = server(&name).unwrap();
        let mut helper = client(&name, pid).unwrap();
        let mut peer = 0;
        unsafe { GetNamedPipeClientProcessId(HANDLE(parent.as_raw_handle()), &mut peer).unwrap() };
        assert_eq!(peer, pid);
        send(&mut parent, &Operation::RestorePriority).unwrap();
        assert!(matches!(receive::<Operation>(&mut helper).unwrap(), Operation::RestorePriority));
        send(&mut helper, &vec!["restored"]).unwrap();
        assert_eq!(receive::<Vec<String>>(&mut parent).unwrap(), ["restored"]);
        parent.write_all(&(32_768u32.to_le_bytes())).unwrap();
        assert!(receive::<Operation>(&mut helper).is_err());
    }
}
