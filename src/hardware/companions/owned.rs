use std::ffi::OsString;
use std::fs::OpenOptions;
use std::io::{self, ErrorKind};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{CloseHandle, HANDLE, HWND, LPARAM, WAIT_OBJECT_0, WPARAM};
use windows::Win32::System::SystemInformation::GetSystemWindowsDirectoryW;
use windows::Win32::System::Threading::{
    ABOVE_NORMAL_PRIORITY_CLASS, CREATE_NO_WINDOW, CREATE_UNICODE_ENVIRONMENT, CreateProcessW, GetPriorityClass, NORMAL_PRIORITY_CLASS,
    PROCESS_CREATION_FLAGS, PROCESS_INFORMATION, STARTF_USESHOWWINDOW, STARTUPINFOW, SetPriorityClass, WaitForSingleObject,
};
use windows::Win32::UI::WindowsAndMessaging::{EnumWindows, GetWindowThreadProcessId, PostMessageW, SW_HIDE, WM_CLOSE};
use windows::core::{BOOL, HSTRING, PWSTR};

use super::{Companion, CompanionPriority, Request, Selection};

// Zen's shutdown helper has the same executable name as the GUI. Its own single-instance check uses this per-process marker.
pub(super) fn zen_driver_cleanup(pid: u32) -> bool {
    use windows::Win32::System::Threading::{OpenMutexW, SYNCHRONIZATION_SYNCHRONIZE};
    let name = HSTRING::from(format!(r"Local\ZenTimings.DriverCleanup.Process.{pid}"));
    // SAFETY: the local mutex is only inspected, never acquired. A missing or inaccessible marker does not exclude a running provider.
    unsafe { OpenMutexW(SYNCHRONIZATION_SYNCHRONIZE, false, &name) }.map(|handle| unsafe { OwnedHandle::from_raw_handle(handle.0) }).is_ok()
}

/// Hold the process object while querying its PID and closing its windows. Windows cannot recycle the PID while the object is referenced.
struct Owned {
    process: OwnedHandle,
    pid: u32,
    request: Request,
    enhanced: bool,
    original_priority: u32,
}

impl Owned {
    fn apply_priority(&self, selected: CompanionPriority) -> Result<u32, String> {
        let class = match selected {
            CompanionPriority::Auto => self.original_priority,
            CompanionPriority::Normal => NORMAL_PRIORITY_CLASS.0,
            CompanionPriority::AboveNormal => ABOVE_NORMAL_PRIORITY_CLASS.0,
        };
        self.priority(class)?;
        Ok(class)
    }
    fn handle(&self) -> HANDLE {
        HANDLE(self.process.as_raw_handle())
    }

    fn finished(&self, ms: u32) -> bool {
        // SAFETY: the process handle remains owned throughout the wait.
        unsafe { WaitForSingleObject(self.handle(), ms) == WAIT_OBJECT_0 }
    }

    fn priority(&self, class: u32) -> Result<(), String> {
        // SAFETY: this is the process object returned when TMR created the child.
        unsafe {
            if GetPriorityClass(self.handle()) != class {
                SetPriorityClass(self.handle(), PROCESS_CREATION_FLAGS(class))
                    .map_err(|e| format!("Cannot set PID {} priority: {e}", self.pid))?;
            }
        }
        Ok(())
    }

    fn close(&self) -> Result<(), String> {
        unsafe extern "system" fn close_window(hwnd: HWND, param: LPARAM) -> BOOL {
            let mut pid = 0;
            // SAFETY: EnumWindows supplied this HWND, and pid is writable. Send only a graceful request to this child's windows.
            unsafe {
                GetWindowThreadProcessId(hwnd, Some(&mut pid));
                if pid == param.0 as u32 {
                    let _ = PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
                }
            }
            BOOL(1)
        }
        let deadline = Instant::now() + Duration::from_secs(10);
        while !self.finished(0) {
            // SAFETY: synchronous enumeration with a static callback and a numeric PID. A newly launched GUI can create its window late.
            unsafe { EnumWindows(Some(close_window), LPARAM(self.pid as isize)) }.map_err(|e| e.to_string())?;
            if self.finished(250) {
                break;
            }
            if Instant::now() >= deadline {
                return Err(format!("PID {} is still running after the graceful close request", self.pid));
            }
        }
        Ok(())
    }
}

struct Install {
    exe: PathBuf,
    enhanced: bool,
}

/// The installation folder each companion would start from, as `Install::find` picks it, for the helper's question before it connects
pub(super) fn install_roots() -> Vec<PathBuf> {
    let Ok(program_files) = crate::home::program_files() else { return Vec::new() };
    [Companion::Zen, Companion::Libre]
        .into_iter()
        .filter_map(|kind| Install::locate(&program_files, kind, false).ok())
        .filter_map(|install| install.exe.parent().map(Path::to_path_buf))
        .collect()
}

impl Install {
    fn find(kind: Companion, pipe: bool) -> Result<Self, String> {
        let install = Self::locate(&crate::home::program_files()?, kind, pipe).map_err(|e| e.to_string())?;
        crate::home::check_companion_install(install.exe.parent().expect("companion is inside its install directory"))?;
        Ok(install)
    }

    fn locate(program_files: &Path, kind: Companion, pipe: bool) -> io::Result<Self> {
        let lab = program_files.join("TMR Lab Companions").join(kind.name());
        let versions: &[&str] = match kind {
            Companion::Zen => &["f5d88461590f", "0b954559e475", "ba601523cfac"],
            Companion::Libre => &["0b4714a0f44c"],
        };
        let stock = program_files.join(kind.name());
        for (dir, enhanced) in versions.iter().map(|v| (lab.join(v), true)).chain([(stock.clone(), false)]) {
            for name in kind.names() {
                let exe = dir.join(name);
                if !exe.try_exists().map_err(|e| io::Error::new(e.kind(), format!("Cannot inspect {}: {e}", exe.display())))? {
                    continue;
                }
                if pipe && !enhanced {
                    return Err(io::Error::new(
                        ErrorKind::Unsupported,
                        format!("named pipe requires the integration build under {}.", lab.display()),
                    ));
                }
                return Ok(Self { exe, enhanced });
            }
        }
        Err(io::Error::new(
            ErrorKind::NotFound,
            format!("not found. Install it in {} or its tested build in {}.", stock.display(), lab.join(versions[0]).display()),
        ))
    }
}

/// An ordinary user may lack access to inspect an installed companion. In that case the elevated launcher does its own lookup.
pub(super) fn install_problem(program_files: &Path, kind: Companion, pipe: bool) -> Option<String> {
    let error = Install::locate(program_files, kind, pipe).err()?;
    matches!(error.kind(), ErrorKind::NotFound | ErrorKind::Unsupported).then(|| format!("{}: {error}", kind.name()))
}

fn arguments(kind: Companion, request: Request, enhanced: bool, reader_sid: Option<&str>) -> Vec<String> {
    if !enhanced {
        return Vec::new();
    }
    let mut args: Vec<String> = match (kind, request.pipe) {
        (Companion::Zen, true) => vec!["--snapshot-pipe=on".into(), "--snapshot-file=off".into()],
        (Companion::Zen, false) => vec!["--snapshot-pipe=off".into(), "--snapshot-file=on".into()],
        (Companion::Libre, pipe) => {
            let mut args = vec!["--enable-categories=cpu,memory".into(), format!("--update-interval={}", request.interval_ms)];
            if pipe {
                args.extend(["--named-pipe=on".into(), "--web-server=off".into()]);
            } else {
                args.extend(["--web-server=on".into(), "--web-port=8085".into(), "--web-no-auth".into(), "--named-pipe=off".into()]);
            }
            args
        }
    };
    if request.pipe
        && let Some(sid) = reader_sid
    {
        let switch = if kind == Companion::Zen { "snapshot-pipe-reader" } else { "named-pipe-reader" };
        args.push(format!("--{switch}={sid}"));
    }
    args
}

fn environment(temp: &Path) -> Result<Vec<u16>, String> {
    let mut buffer = vec![0u16; 32768];
    // SAFETY: the system API fills the supplied buffer with the trusted system-wide Windows path.
    let length = unsafe { GetSystemWindowsDirectoryW(Some(&mut buffer)) } as usize;
    if length == 0 || length >= buffer.len() {
        return Err("Cannot locate the Windows installation".into());
    }
    let windows = OsString::from_wide(&buffer[..length]);
    let system32 = Path::new(&windows).join("System32");
    let program_files = crate::home::program_files()?;
    // Do not inherit user-controlled .NET profiling, startup hooks, PATH, or TEMP into the elevated provider.
    let mut env = Vec::new();
    for (name, value) in [
        ("PATH=", system32.as_os_str()),
        ("ProgramFiles=", program_files.as_os_str()),
        ("ProgramW6432=", program_files.as_os_str()),
        ("SystemRoot=", windows.as_os_str()),
        ("TEMP=", temp.as_os_str()),
        ("TMP=", temp.as_os_str()),
        ("windir=", windows.as_os_str()),
    ] {
        env.extend(name.encode_utf16());
        env.extend(value.encode_wide());
        env.push(0);
    }
    env.push(0);
    Ok(env)
}

fn spawn(exe: &Path, args: &[String], temp: &Path) -> Result<(OwnedHandle, u32), String> {
    let dir = exe.parent().ok_or("No companion installation directory")?;
    let mut command = OsString::from("\"");
    command.push(exe.as_os_str());
    command.push("\"");
    for arg in args {
        // The only caller-supplied field is a SID derived from a live kernel token. All switches are generated here.
        command.push(" ");
        command.push(arg);
    }
    let mut command: Vec<u16> = command.encode_wide().chain([0]).collect();
    let env = environment(temp)?;
    let startup = STARTUPINFOW {
        cb: size_of::<STARTUPINFOW>() as u32,
        dwFlags: STARTF_USESHOWWINDOW,
        wShowWindow: SW_HIDE.0 as u16,
        ..Default::default()
    };
    let mut info = PROCESS_INFORMATION::default();
    // SAFETY: all strings and the UTF-16 environment remain live for this call. Do not inherit elevated handles into providers.
    unsafe {
        CreateProcessW(
            &HSTRING::from(exe.as_os_str()),
            Some(PWSTR(command.as_mut_ptr())),
            None,
            None,
            false,
            CREATE_NO_WINDOW | CREATE_UNICODE_ENVIRONMENT,
            Some(env.as_ptr().cast()),
            &HSTRING::from(dir.as_os_str()),
            &startup,
            &mut info,
        )
        .map_err(|e| format!("Cannot start {}: {e}", exe.display()))?;
        let _ = CloseHandle(info.hThread);
        Ok((OwnedHandle::from_raw_handle(info.hProcess.0), info.dwProcessId))
    }
}

// An exclusive Windows file handle coordinates elevated helpers and direct launches across accounts and Windows sessions.
// Windows releases it on any exit. Nobody outside the administrator-controlled directory can create or replace it.
fn lock_launch(temp: &Path) -> Result<std::fs::File, String> {
    let deadline = Instant::now() + Duration::from_secs(4);
    loop {
        match OpenOptions::new().read(true).write(true).create(true).truncate(false).share_mode(0).open(temp.join("companion-launch.lock"))
        {
            Ok(lock) => return Ok(lock),
            Err(e) if e.raw_os_error() == Some(32) && Instant::now() < deadline => std::thread::sleep(Duration::from_millis(50)),
            Err(e) => return Err(format!("Cannot coordinate companion launch: {e}")),
        }
    }
}

#[derive(Default)]
pub(super) struct Manager {
    zen: Option<Owned>,
    libre: Option<Owned>,
}

impl Manager {
    pub(super) fn empty(&self) -> bool {
        self.zen.is_none() && self.libre.is_none()
    }

    pub(super) fn prepare(&mut self, selection: Selection, reader: Option<&str>) -> Vec<String> {
        let mut report = Vec::new();
        for (kind, slot, request) in [(Companion::Zen, &mut self.zen, selection.zen), (Companion::Libre, &mut self.libre, selection.libre)]
        {
            if let Some(request) = request
                && let Err(e) = Self::one(kind, slot, request, reader, &mut report)
            {
                report.push(format!("{}: {e}", kind.name()));
            }
        }
        report
    }

    fn one(
        kind: Companion, slot: &mut Option<Owned>, request: Request, reader: Option<&str>, report: &mut Vec<String>,
    ) -> Result<(), String> {
        if slot.as_ref().is_some_and(|p| p.finished(0)) {
            *slot = None;
        }
        if let Some(owned) = slot {
            owned.request.close = request.close;
        }
        if !request.enabled {
            return Ok(());
        }
        let mut replacement = None;
        if let Some(owned) = slot {
            let restart = owned.request.pipe != request.pipe || (owned.enhanced && owned.request.interval_ms != request.interval_ms);
            if !restart {
                let class = owned.apply_priority(request.priority)?;
                owned.request = request;
                report.push(format!(
                    "Reusing owned {} PID {} ({} priority, class {class:#x}).",
                    kind.name(),
                    owned.pid,
                    request.priority.as_str()
                ));
                return Ok(());
            }
            replacement = Some(Install::find(kind, request.pipe)?);
            owned.close()?;
            *slot = None;
        }
        if kind.running()? {
            report.push(format!("Reusing existing {} with its configured feed and priority.", kind.name()));
            return Ok(());
        }
        let temp = crate::home::companion_temp()?;
        let _guard = lock_launch(&temp)?;
        if kind.running()? {
            report.push(format!("Reusing newly started {}.", kind.name()));
            return Ok(());
        }
        let install = match replacement {
            Some(install) => install,
            None => Install::find(kind, request.pipe)?,
        };
        let args = arguments(kind, request, install.enhanced, reader);
        let (process, pid) = spawn(&install.exe, &args, &temp)?;
        // SAFETY: we own the process handle returned at creation.
        let original = unsafe { GetPriorityClass(HANDLE(process.as_raw_handle())) };
        let owned = slot.insert(Owned {
            process,
            pid,
            request,
            enhanced: install.enhanced,
            original_priority: if original == 0 { NORMAL_PRIORITY_CLASS.0 } else { original },
        });
        let class = owned.apply_priority(request.priority)?;
        report.push(format!(
            "Started {} PID {pid} ({} priority, class {class:#x}) from {}. {}",
            kind.name(),
            request.priority.as_str(),
            install.exe.display(),
            if install.enhanced { args.join(" ") } else { "Using the installed version’s saved feed and hardware interval.".into() }
        ));
        Ok(())
    }

    pub(super) fn restore(&self) -> Vec<String> {
        self.zen.iter().chain(&self.libre).filter(|p| !p.finished(0)).filter_map(|p| p.priority(p.original_priority).err()).collect()
    }

    pub(super) fn close_preference(&mut self, zen: Option<bool>, libre: Option<bool>) {
        for (slot, option) in [(&mut self.zen, zen), (&mut self.libre, libre)] {
            if let (Some(owned), Some(close)) = (slot, option) {
                owned.request.close = close;
            }
        }
    }

    pub(super) fn shutdown(&mut self) -> Vec<String> {
        let mut report = self.restore();
        for owned in [self.zen.take(), self.libre.take()].into_iter().flatten().filter(|p| p.request.close) {
            if let Err(e) = owned.close() {
                report.push(e);
            }
        }
        report
    }
}

impl Drop for Manager {
    fn drop(&mut self) {
        for line in self.shutdown() {
            log::warn!("{line}");
        }
    }
}

#[cfg(test)]
mod tests {
    use windows::Win32::System::Threading::GetExitCodeProcess;
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DispatchMessageW, GetMessageW, IsWindow, MSG, SetTimer, WM_TIMER, WS_OVERLAPPED,
    };
    use windows::core::w;

    use super::*;

    #[test]
    #[ignore = "child process for the headless owned-window test"]
    fn companion_fixture_window() {
        if !std::env::args().any(|arg| arg == "--exact")
            || !std::env::var_os("TEMP").is_some_and(|value| Path::new(&value).file_name().is_some_and(|n| n == "tmr-companion-fixture"))
        {
            return;
        }
        assert_eq!(PathBuf::from(std::env::var_os("PATH").unwrap()), Path::new(&std::env::var_os("SystemRoot").unwrap()).join("System32"));
        assert!(std::env::var_os("USERPROFILE").is_none());
        // A stock STATIC control is a top-level but never shown window. Its default window procedure destroys it on WM_CLOSE.
        // No call sets foreground focus, takes input, or opens a hardware driver.
        unsafe {
            let hwnd =
                CreateWindowExW(Default::default(), w!("STATIC"), w!("TMR fixture"), WS_OVERLAPPED, 0, 0, 0, 0, None, None, None, None)
                    .unwrap();
            let mut msg = MSG::default();
            assert_ne!(SetTimer(Some(hwnd), 1, 15_000, None), 0);
            while IsWindow(Some(hwnd)).as_bool() && GetMessageW(&mut msg, None, 0, 0).0 > 0 {
                assert_ne!(msg.message, WM_TIMER, "the parent did not issue the expected graceful close");
                DispatchMessageW(&msg);
            }
        }
    }

    fn fixture(request: Request) -> (Owned, OwnedHandle) {
        let test = "hardware::companions::owned::tests::companion_fixture_window";
        let temp = std::env::temp_dir().join("tmr-companion-fixture");
        std::fs::create_dir_all(&temp).unwrap();
        let (process, pid) = spawn(&std::env::current_exe().unwrap(), &["--ignored".into(), "--exact".into(), test.into()], &temp).unwrap();
        let observer = process.try_clone().unwrap();
        let original_priority = unsafe { GetPriorityClass(HANDLE(process.as_raw_handle())) };
        assert_ne!(original_priority, 0);
        (Owned { process, pid, request, enhanced: true, original_priority }, observer)
    }

    #[test]
    fn owned_window_reuse_priority_graceful_shutdown_and_leave_open() {
        let request = Request { enabled: true, pipe: true, close: true, priority: CompanionPriority::AboveNormal, interval_ms: 0 };
        let (zen, observer) = fixture(request);
        let pid = zen.pid;
        let original = zen.original_priority;
        let mut manager = Manager { zen: Some(zen), libre: None };
        let report = manager.prepare(Selection { zen: Some(request), libre: None }, None);
        assert!(report[0].contains("Reusing owned"));
        assert_eq!(manager.zen.as_ref().unwrap().pid, pid);
        assert_eq!(unsafe { GetPriorityClass(HANDLE(observer.as_raw_handle())) }, ABOVE_NORMAL_PRIORITY_CLASS.0);
        assert!(manager.restore().is_empty());
        assert_eq!(unsafe { GetPriorityClass(HANDLE(observer.as_raw_handle())) }, original);
        assert!(manager.shutdown().is_empty());
        assert_eq!(unsafe { WaitForSingleObject(HANDLE(observer.as_raw_handle()), 1000) }, WAIT_OBJECT_0);
        let mut status = 1;
        unsafe { GetExitCodeProcess(HANDLE(observer.as_raw_handle()), &mut status).unwrap() };
        assert_eq!(status, 0, "the hidden provider fixture observed the expected launch environment");
        let (zen, observer) = fixture(request);
        let pid = zen.pid;
        let original_priority = zen.original_priority;
        manager.zen = Some(zen);
        manager.close_preference(Some(false), None);
        assert!(manager.shutdown().is_empty());
        let cleanup = Owned { process: observer, pid, request, enhanced: true, original_priority };
        assert!(!cleanup.finished(0));
        cleanup.close().unwrap();
    }

    #[test]
    fn temporary_switches_select_one_transport_without_changing_stock_startup() {
        let request = Request { enabled: true, pipe: true, close: true, priority: CompanionPriority::Auto, interval_ms: 500 };
        assert!(arguments(Companion::Zen, request, false, None).is_empty());
        assert_eq!(arguments(Companion::Zen, request, true, Some("S-1-5-21-8")), [
            "--snapshot-pipe=on", "--snapshot-file=off", "--snapshot-pipe-reader=S-1-5-21-8"
        ]);
        let pipe = arguments(Companion::Libre, request, true, None);
        assert_eq!(pipe, ["--enable-categories=cpu,memory", "--update-interval=500", "--named-pipe=on", "--web-server=off"]);
        let http = arguments(Companion::Libre, Request { pipe: false, ..request }, true, None);
        assert_eq!(http, [
            "--enable-categories=cpu,memory", "--update-interval=500", "--web-server=on", "--web-port=8085", "--web-no-auth",
            "--named-pipe=off"
        ]);
    }
}
