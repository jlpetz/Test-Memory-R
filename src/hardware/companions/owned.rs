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
    ABOVE_NORMAL_PRIORITY_CLASS, BELOW_NORMAL_PRIORITY_CLASS, CREATE_NO_WINDOW, CREATE_UNICODE_ENVIRONMENT, CreateProcessW,
    GetPriorityClass, HIGH_PRIORITY_CLASS, IDLE_PRIORITY_CLASS, NORMAL_PRIORITY_CLASS, PROCESS_CREATION_FLAGS, PROCESS_INFORMATION,
    REALTIME_PRIORITY_CLASS, STARTF_USESHOWWINDOW, STARTUPINFOW, SetPriorityClass, WaitForSingleObject,
};
use windows::Win32::UI::WindowsAndMessaging::{EnumWindows, GetWindowThreadProcessId, PostMessageW, SW_HIDE, WM_CLOSE};
use windows::core::{BOOL, HSTRING, PWSTR};

use super::{Companion, CompanionClass, Request, Selection};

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
    launch_summary: String,
    launch_interval: bool,
    original_priority: u32,
}

impl Owned {
    fn apply_priority(&self, priority: CompanionClass) -> String {
        let class = match priority {
            CompanionClass::Idle => IDLE_PRIORITY_CLASS.0,
            CompanionClass::BelowNormal => BELOW_NORMAL_PRIORITY_CLASS.0,
            CompanionClass::Normal => NORMAL_PRIORITY_CLASS.0,
            CompanionClass::AboveNormal => ABOVE_NORMAL_PRIORITY_CLASS.0,
            CompanionClass::High => HIGH_PRIORITY_CLASS.0,
            CompanionClass::Realtime => REALTIME_PRIORITY_CLASS.0,
        };
        let applied = self.priority(class);
        let observed = crate::hardware::process::priority_name(&self.process);
        if let Err(error) = applied {
            return format!("{observed} (requested {}: {error})", priority.as_str());
        }
        let expected = crate::hardware::process::priority_class_name(class);
        if observed != expected {
            return format!("{observed} (requested {expected})");
        }
        observed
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
        let deadline = Instant::now() + super::CLOSE_TIMEOUT;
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
    switches: LaunchSwitches,
}

#[derive(Clone, Copy, Debug, Default)]
struct LaunchSwitches {
    pipe: bool,
    file: bool,
    interval: bool,
}

impl LaunchSwitches {
    fn zen(lab: bool, comments: &str) -> Self {
        let advertises = |feature| comments.split_ascii_whitespace().any(|word| word == feature);
        let interval = advertises("ZenTimings.SnapshotCadence/1");
        Self { pipe: lab || advertises("ZenTimings.SnapshotPipe/1"), file: lab || interval, interval }
    }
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
            Companion::Zen => {
                &["da3a8dc0641c", "f779b7805d15", "164beaad1d79", "194a4f131a36", "f5d88461590f", "0b954559e475", "ba601523cfac"]
            }
            Companion::Libre => &["0b4714a0f44c"],
        };
        let stock = program_files.join(kind.name());
        for (dir, known_lab) in versions.iter().map(|v| (lab.join(v), true)).chain([(stock.clone(), false)]) {
            for name in kind.names() {
                let exe = dir.join(name);
                if !exe.try_exists().map_err(|e| io::Error::new(e.kind(), format!("Cannot inspect {}: {e}", exe.display())))? {
                    continue;
                }
                let switches = match kind {
                    Companion::Zen => {
                        let comments = crate::runtime_versions::file_version_string(&exe, "Comments");
                        LaunchSwitches::zen(known_lab, comments.as_deref().unwrap_or_default())
                    }
                    Companion::Libre => LaunchSwitches { pipe: known_lab, interval: known_lab, file: false },
                };
                if pipe && !switches.pipe {
                    return Err(io::Error::new(ErrorKind::Unsupported, match kind {
                        Companion::Zen => format!(
                            "{} does not advertise named-pipe support. Install a pipe-capable ZenTimings build in {} or the tested build in {}.",
                            exe.display(),
                            stock.display(),
                            lab.join(versions[0]).display()
                        ),
                        Companion::Libre => format!("named pipe requires the integration build under {}.", lab.display()),
                    }));
                }
                return Ok(Self { exe, switches });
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

fn arguments(kind: Companion, request: Request, switches: LaunchSwitches, reader_sid: Option<&str>) -> Vec<String> {
    let mut args = match kind {
        Companion::Zen => {
            let mut args = Vec::new();
            if switches.pipe {
                args.push(if request.pipe { "--snapshot-pipe=on" } else { "--snapshot-pipe=off" }.into());
            }
            if switches.file {
                args.push(if request.pipe { "--snapshot-file=off" } else { "--snapshot-file=on" }.into());
            }
            if switches.interval {
                args.push(format!("--refresh-interval-ms={}", request.interval_ms));
                if !request.pipe {
                    args.push("--snapshot-interval-ms=0".into());
                }
            }
            args
        }
        Companion::Libre if switches.interval => {
            let mut args = vec!["--enable-categories=cpu,memory".into(), format!("--update-interval={}", request.interval_ms)];
            if request.pipe {
                args.extend(["--named-pipe=on".into(), "--web-server=off".into()]);
            } else {
                args.extend(["--web-server=on".into(), "--web-port=8085".into(), "--web-no-auth".into(), "--named-pipe=off".into()]);
            }
            args
        }
        Companion::Libre => Vec::new(),
    };
    if switches.pipe
        && request.pipe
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
    // Windows expands this variable in known-folder paths such as %SystemDrive%\ProgramData even in a session without a desktop.
    let system_drive = Path::new(&windows).components().next().ok_or("Missing Windows system drive")?;
    let program_files = crate::home::program_files()?;
    // Do not inherit user-controlled .NET profiling, startup hooks, PATH, or TEMP into the elevated provider.
    let mut env = Vec::new();
    for (name, value) in [
        ("PATH=", system32.as_os_str()),
        ("ProgramFiles=", program_files.as_os_str()),
        ("ProgramW6432=", program_files.as_os_str()),
        ("SystemDrive=", system_drive.as_os_str()),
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
            let restart = owned.request.pipe != request.pipe || (owned.launch_interval && owned.request.interval_ms != request.interval_ms);
            if !restart {
                let priority = owned.apply_priority(request.priority);
                owned.request = request;
                report.push(format!(
                    "Reusing owned {} PID {} with priority {priority}. Image: {}. Expected feed: {}. Close on exit: {}. {}",
                    kind.name(),
                    owned.pid,
                    super::process_image_for_log(&owned.process),
                    kind.expected_feed(request.pipe),
                    request.close,
                    owned.launch_summary
                ));
                return Ok(());
            }
            replacement = Some(Install::find(kind, request.pipe)?);
            owned.close()?;
            *slot = None;
        }
        if let Some(processes) = kind.running_processes()? {
            report.push(kind.reuse_report(&processes, request.pipe));
            return Ok(());
        }
        let temp = crate::home::companion_temp()?;
        let _guard = lock_launch(&temp)?;
        if let Some(processes) = kind.running_processes()? {
            report.push(format!("{} Detected after acquiring the launch lock.", kind.reuse_report(&processes, request.pipe)));
            return Ok(());
        }
        let install = match replacement {
            Some(install) => install,
            None => Install::find(kind, request.pipe)?,
        };
        let args = arguments(kind, request, install.switches, reader);
        let (process, pid) = spawn(&install.exe, &args, &temp)?;
        // SAFETY: we own the process handle returned at creation.
        let original = unsafe { GetPriorityClass(HANDLE(process.as_raw_handle())) };
        let owned = slot.insert(Owned {
            process,
            pid,
            request,
            launch_summary: if args.is_empty() {
                "Using the installed version’s saved feed and hardware interval.".into()
            } else {
                format!("Launch switches: {}", args.join(" "))
            },
            launch_interval: install.switches.interval,
            original_priority: if original == 0 { NORMAL_PRIORITY_CLASS.0 } else { original },
        });
        let priority = owned.apply_priority(request.priority);
        report.push(format!(
            "Started {} PID {pid} with priority {priority} from {}. {}",
            kind.name(),
            install.exe.display(),
            owned.launch_summary
        ));
        Ok(())
    }

    pub(super) fn restore(&self) -> Vec<String> {
        self.zen.iter().chain(&self.libre).filter(|p| !p.finished(0)).filter_map(|p| p.priority(p.original_priority).err()).collect()
    }

    pub(super) fn set_priorities(&mut self, zen: Option<CompanionClass>, libre: Option<CompanionClass>) -> Vec<String> {
        let mut report = Vec::new();
        for (kind, slot, priority) in [(Companion::Zen, &mut self.zen, zen), (Companion::Libre, &mut self.libre, libre)] {
            if let (Some(owned), Some(priority)) = (slot.as_mut(), priority)
                && !owned.finished(0)
            {
                let observed = owned.apply_priority(priority);
                owned.request.priority = priority;
                report.push(format!("{} PID {} now running with priority {observed}.", kind.name(), owned.pid));
            }
        }
        report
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
        let windows = PathBuf::from(std::env::var_os("SystemRoot").unwrap());
        assert_eq!(PathBuf::from(std::env::var_os("PATH").unwrap()), windows.join("System32"));
        assert_eq!(std::env::var_os("SystemDrive").as_deref(), windows.components().next().map(|c| c.as_os_str()));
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
        let args = ["--ignored".into(), "--exact".into(), test.into()];
        let (process, pid) = spawn(&std::env::current_exe().unwrap(), &args, &temp).unwrap();
        let launch_summary = format!("Launch switches: {}", args.join(" "));
        let observer = process.try_clone().unwrap();
        let original_priority = unsafe { GetPriorityClass(HANDLE(process.as_raw_handle())) };
        assert_ne!(original_priority, 0);
        (Owned { process, pid, request, launch_summary, launch_interval: true, original_priority }, observer)
    }

    #[test]
    fn owned_window_reuse_priority_graceful_shutdown_and_leave_open() {
        let request = Request { enabled: true, pipe: true, close: true, priority: CompanionClass::AboveNormal, interval_ms: 0 };
        let (zen, observer) = fixture(request);
        let pid = zen.pid;
        let original = zen.original_priority;
        let mut manager = Manager { zen: Some(zen), libre: None };
        let report = manager.prepare(Selection { zen: Some(request), ..Default::default() }, None);
        assert!(report[0].contains(&format!("Reusing owned ZenTimings PID {pid} with priority Above normal.")));
        let exe = std::env::current_exe().unwrap();
        assert!(report[0].contains(exe.file_name().unwrap().to_str().unwrap()));
        assert!(report[0].contains("Launch switches: --ignored --exact hardware::companions::owned::tests::companion_fixture_window"));
        assert_eq!(manager.zen.as_ref().unwrap().pid, pid);
        assert_eq!(unsafe { GetPriorityClass(HANDLE(observer.as_raw_handle())) }, ABOVE_NORMAL_PRIORITY_CLASS.0);
        for priority in [CompanionClass::Idle, CompanionClass::BelowNormal, CompanionClass::High, CompanionClass::Realtime] {
            let report = manager.set_priorities(Some(priority), None);
            let actual = crate::hardware::process::priority_name(&observer);
            assert!(report[0].contains(&format!("with priority {actual}")), "{}", report[0]);
            if priority != CompanionClass::Realtime {
                assert_eq!(actual.to_ascii_lowercase().replace(' ', "-"), priority.as_str());
            } else if actual != "Realtime" {
                assert!(report[0].to_ascii_lowercase().contains("requested realtime"), "{}", report[0]);
            }
        }
        manager.libre = manager.zen.take();
        assert!(manager.set_priorities(Some(CompanionClass::Normal), None).is_empty());
        assert!(manager.set_priorities(None, Some(CompanionClass::AboveNormal))[0].contains("with priority Above normal."));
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
        let cleanup = Owned { process: observer, pid, request, launch_summary: String::new(), launch_interval: true, original_priority };
        assert!(!cleanup.finished(0));
        cleanup.close().unwrap();
    }

    #[test]
    fn zen_launch_uses_only_advertised_switches_and_exports_each_completed_file_refresh() {
        let mut request = Request { enabled: true, pipe: false, close: false, priority: CompanionClass::Normal, interval_ms: 1000 };
        let file_only = LaunchSwitches::zen(false, "ZenTimings.SnapshotCadence/1");
        assert_eq!(arguments(Companion::Zen, request, file_only, None), [
            "--snapshot-file=on", "--refresh-interval-ms=1000", "--snapshot-interval-ms=0"
        ]);
        assert!(!file_only.pipe);
        let combined = LaunchSwitches::zen(false, "ZenTimings.SnapshotPipe/1 ZenTimings.SnapshotCadence/1");
        request.pipe = true;
        request.interval_ms = 1750;
        assert_eq!(arguments(Companion::Zen, request, combined, Some("S-1-5-21-8")), [
            "--snapshot-pipe=on", "--snapshot-file=off", "--refresh-interval-ms=1750", "--snapshot-pipe-reader=S-1-5-21-8"
        ]);
        let older = LaunchSwitches::zen(false, "ZenTimings.SnapshotCadence/10");
        assert!(arguments(Companion::Zen, request, older, None).is_empty());
    }

    #[test]
    fn temporary_switches_select_one_transport_without_changing_stock_startup() {
        let request = Request { enabled: true, pipe: true, close: true, priority: CompanionClass::Normal, interval_ms: 500 };
        assert!(arguments(Companion::Zen, request, LaunchSwitches::default(), None).is_empty());
        assert_eq!(arguments(Companion::Zen, request, LaunchSwitches::zen(true, ""), Some("S-1-5-21-8")), [
            "--snapshot-pipe=on", "--snapshot-file=off", "--snapshot-pipe-reader=S-1-5-21-8"
        ]);
        let libre = LaunchSwitches { pipe: true, interval: true, file: false };
        let pipe = arguments(Companion::Libre, request, libre, None);
        assert_eq!(pipe, ["--enable-categories=cpu,memory", "--update-interval=500", "--named-pipe=on", "--web-server=off"]);
        let http = arguments(Companion::Libre, Request { pipe: false, ..request }, libre, None);
        assert_eq!(http, [
            "--enable-categories=cpu,memory", "--update-interval=500", "--web-server=on", "--web-port=8085", "--web-no-auth",
            "--named-pipe=off"
        ]);
    }
}
