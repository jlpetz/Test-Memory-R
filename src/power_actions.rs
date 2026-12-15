//! Windows power transitions and the machine-wide EFI request to enter firmware setup at the next boot.
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::os::windows::process::CommandExt;
use std::process::{Command, Stdio};
use std::str::FromStr;
use std::sync::Mutex;
use std::{io, thread};

use serde::{Deserialize, Serialize};
use windows::Win32::Foundation::{
    ERROR_ALREADY_EXISTS, ERROR_ENVVAR_NOT_FOUND, ERROR_NO_TOKEN, ERROR_SUCCESS, GetLastError, HANDLE, LUID, SetLastError,
};
use windows::Win32::Security::{
    AdjustTokenPrivileges, DuplicateTokenEx, LUID_AND_ATTRIBUTES, LookupPrivilegeValueW, SE_PRIVILEGE_ENABLED, SE_SHUTDOWN_NAME,
    SE_SYSTEM_ENVIRONMENT_NAME, SecurityImpersonation, TOKEN_ADJUST_PRIVILEGES, TOKEN_DUPLICATE, TOKEN_IMPERSONATE, TOKEN_PRIVILEGES,
    TOKEN_QUERY, TokenImpersonation,
};
use windows::Win32::System::Power::{
    GetPwrCapabilities, IsPwrHibernateAllowed, IsPwrSuspendAllowed, SYSTEM_POWER_CAPABILITIES, SetSuspendState,
};
use windows::Win32::System::SystemInformation::{FIRMWARE_TYPE, FirmwareTypeBios, FirmwareTypeUefi, GetFirmwareType};
use windows::Win32::System::SystemServices::HIBERFILE_TYPE_FULL;
use windows::Win32::System::Threading::{
    CREATE_NO_WINDOW, CreateEventW, GetCurrentProcess, GetCurrentThread, OpenProcessToken, OpenThreadToken, SetThreadToken,
};
use windows::Win32::System::WindowsProgramming::{GetFirmwareEnvironmentVariableExW, SetFirmwareEnvironmentVariableExW};
use windows::core::{PCWSTR, w};

use crate::notification_actions::system_directory;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PowerAction {
    #[default]
    Off,
    Shutdown,
    Restart,
    Sleep,
    Hibernate,
    #[serde(rename = "restart-uefi")]
    Firmware,
}

impl PowerAction {
    pub const ALL: [Self; 6] = [Self::Off, Self::Shutdown, Self::Restart, Self::Sleep, Self::Hibernate, Self::Firmware];

    pub const fn name(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Shutdown => "shutdown",
            Self::Restart => "restart",
            Self::Sleep => "sleep",
            Self::Hibernate => "hibernate",
            Self::Firmware => "restart-uefi",
        }
    }
}

impl FromStr for PowerAction {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Self::ALL.into_iter().find(|v| v.name().eq_ignore_ascii_case(value)).ok_or_else(|| format!("Invalid power action '{value}'"))
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum UefiArm {
    #[default]
    Off,
    Scoped,
    Keep,
}

impl UefiArm {
    pub const ALL: [Self; 3] = [Self::Off, Self::Scoped, Self::Keep];

    pub const fn name(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Scoped => "scoped",
            Self::Keep => "keep",
        }
    }
}

impl FromStr for UefiArm {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Self::ALL.into_iter().find(|v| v.name().eq_ignore_ascii_case(value)).ok_or_else(|| format!("Invalid UEFI arm mode '{value}'"))
    }
}

// Enable an already assigned right only on a private copy of the caller's effective token. Other work in TMR and child processes
// continue under their original tokens. Never grant an account right, request elevation or replace an impersonating caller's identity.
fn privileged_token(name: PCWSTR) -> Result<OwnedHandle, String> {
    let mut source = HANDLE::default();
    let mut private = HANDLE::default();
    let mut luid = LUID::default();
    // SAFETY: all token outputs are local and each successful open transfers exactly one owned handle.
    unsafe {
        match OpenThreadToken(GetCurrentThread(), TOKEN_DUPLICATE, true, &mut source) {
            Ok(()) => {}
            Err(e) if e.code() == ERROR_NO_TOKEN.to_hresult() => {
                OpenProcessToken(GetCurrentProcess(), TOKEN_DUPLICATE, &mut source).map_err(|e| format!("Open process token: {e}"))?;
            }
            Err(e) => return Err(format!("Open effective thread token: {e}")),
        }
        let source = OwnedHandle::from_raw_handle(source.0);
        let access = TOKEN_QUERY | TOKEN_ADJUST_PRIVILEGES | TOKEN_IMPERSONATE;
        DuplicateTokenEx(HANDLE(source.as_raw_handle()), access, None, SecurityImpersonation, TokenImpersonation, &mut private)
            .map_err(|e| format!("Duplicate current token: {e}"))?;
        let token = OwnedHandle::from_raw_handle(private.0);
        LookupPrivilegeValueW(None, name, &mut luid).map_err(|e| format!("Look up Windows privilege: {e}"))?;
        let privileges =
            TOKEN_PRIVILEGES { PrivilegeCount: 1, Privileges: [LUID_AND_ATTRIBUTES { Luid: luid, Attributes: SE_PRIVILEGE_ENABLED }] };
        SetLastError(ERROR_SUCCESS);
        AdjustTokenPrivileges(private, false, Some(&privileges), 0, None, None).map_err(|e| format!("Enable Windows privilege: {e}"))?;
        let error = GetLastError();
        if error != ERROR_SUCCESS {
            return Err(format!("Enable Windows privilege: {}", io::Error::from_raw_os_error(error.0 as i32)));
        }
        Ok(token)
    }
}

fn with_privilege<T: Send>(name: PCWSTR, operation: impl FnOnce() -> Result<T, String> + Send) -> Result<T, String> {
    let token = privileged_token(name)?;
    // A short-lived OS thread confines impersonation to this call, including errors and unwinding. Its exit releases the token.
    thread::scope(|scope| {
        thread::Builder::new()
            .spawn_scoped(scope, move || {
                // SAFETY: the owned token is a live impersonation token with TOKEN_IMPERSONATE. None selects this worker thread.
                unsafe { SetThreadToken(None, Some(HANDLE(token.as_raw_handle()))) }
                    .map_err(|e| format!("Use current Windows privilege: {e}"))?;
                operation()
            })
            .map_err(|e| format!("Start Windows power operation: {e}"))?
            .join()
            .map_err(|_| "Windows power operation panicked".to_string())?
    })
}

fn sleep_available(action: PowerAction) -> Result<(), String> {
    let mut caps = SYSTEM_POWER_CAPABILITIES::default();
    // SAFETY: caps is a correctly sized writable structure. The other two functions read Windows power policy with no arguments.
    unsafe {
        if GetPwrCapabilities(&mut caps) == 0 {
            return Err(format!("Windows power capabilities unknown: {}", io::Error::last_os_error()));
        }
        if action == PowerAction::Hibernate {
            if caps.SystemS4 == 0
                || caps.HiberFilePresent == 0
                || u32::from(caps.HiberFileType) != HIBERFILE_TYPE_FULL
                || IsPwrHibernateAllowed() == 0
            {
                return Err("Windows hibernation requires S4 and an enabled full hibernation file".into());
            }
        } else if caps.AoAc == 0 && IsPwrSuspendAllowed() == 0 {
            return Err("Windows reports no available sleep state".into());
        }
    }
    Ok(())
}

/// Reads capabilities for a settings editor. This never writes an EFI variable or requests a power transition.
pub fn availability(action: PowerAction) -> Result<(), String> {
    match action {
        PowerAction::Off => return Ok(()),
        PowerAction::Firmware => firmware_availability()?,
        PowerAction::Sleep | PowerAction::Hibernate => sleep_available(action)?,
        PowerAction::Restart | PowerAction::Shutdown => {}
    }
    privileged_token(SE_SHUTDOWN_NAME).map(drop).map_err(|e| format!("SeShutdownPrivilege unavailable: {e}"))
}

fn shutdown(action: PowerAction) -> Result<(), String> {
    let system = system_directory().map_err(|e| e.to_string())?;
    let args = match action {
        PowerAction::Shutdown => &["/s", "/t", "0"][..],
        PowerAction::Restart => &["/r", "/t", "0"][..],
        PowerAction::Firmware => &["/r", "/fw", "/t", "0"][..],
        _ => return Err("Invalid Windows shutdown action".into()),
    };
    // CreateProcess uses the process account even on an impersonating thread. The executable fronts TMR's own account only.
    let mut token = HANDLE::default();
    // SAFETY: OpenThreadToken fills a handle only on success. We take and close that handle before refusing the launch.
    unsafe {
        match OpenThreadToken(GetCurrentThread(), TOKEN_QUERY, true, &mut token) {
            Ok(()) => {
                drop(OwnedHandle::from_raw_handle(token.0));
                return Err("Cannot launch Windows shutdown while impersonating a different token".into());
            }
            Err(e) if e.code() == ERROR_NO_TOKEN.to_hresult() => {}
            Err(e) => return Err(format!("Check Windows shutdown identity: {e}")),
        }
    }
    // The documented /fw option selects firmware setup. Boot-options flags enter a different Windows UI.
    let output = Command::new(system.join("shutdown.exe"))
        .args(args)
        .creation_flags(CREATE_NO_WINDOW.0)
        .stdin(Stdio::null())
        .current_dir(&system)
        .env_clear()
        .env("SystemRoot", system.parent().ok_or("Missing Windows directory")?)
        .env("PATH", &system)
        .output()
        .map_err(|e| format!("Start Windows shutdown: {e}"))?;
    if !output.status.success() {
        return Err(format!("Windows rejected {} ({}): {}", action.name(), output.status, String::from_utf8_lossy(&output.stderr).trim()));
    }
    Ok(())
}

pub fn perform(action: PowerAction) -> Result<(), String> {
    availability(action)?;
    match action {
        PowerAction::Off => Ok(()),
        PowerAction::Restart | PowerAction::Shutdown => FIRMWARE.ordinary_transition(|| shutdown(action)),
        PowerAction::Firmware => FIRMWARE.restart(|| shutdown(action)),
        PowerAction::Sleep | PowerAction::Hibernate => with_privilege(SE_SHUTDOWN_NAME, || {
            // SAFETY: these are boolean flags. Force and disable-wake-events are both false.
            if unsafe { SetSuspendState(u8::from(action == PowerAction::Hibernate), 0, 0) } == 0 {
                return Err(format!("Windows rejected {}: {}", action.name(), io::Error::last_os_error()));
            }
            Ok(())
        }),
    }
}

const EFI_GLOBAL: PCWSTR = w!("{8BE4DF61-93CA-11D2-AA0D-00E098032B8C}");
const BOOT_TO_FW_UI: u64 = 1;
// UEFI 2.11 table 3.1: OsIndications has NV | BS | RT attributes.
const OS_INDICATIONS_ATTRIBUTES: u32 = 0x1 | 0x2 | 0x4;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Variable {
    Supported,
    Request,
}

impl Variable {
    fn name(self) -> PCWSTR {
        match self {
            Self::Supported => w!("OsIndicationsSupported"),
            Self::Request => w!("OsIndications"),
        }
    }
}

trait Firmware {
    type Claim;
    fn claim(&self) -> Result<Self::Claim, String>;
    fn uefi(&self) -> Result<bool, String>;
    fn read(&self, var: Variable) -> Result<Option<u64>, String>;
    fn write(&self, request: u64) -> Result<(), String>;
}

struct Windows;
impl Firmware for Windows {
    type Claim = OwnedHandle;

    fn claim(&self) -> Result<Self::Claim, String> {
        // The existence of this kernel object protects the machine-wide flag across processes and sessions. No thread owns a mutex;
        // the last handle may close on any thread. Windows closes it automatically if TMR crashes, leaving the EFI bit for the next boot.
        // SAFETY: static name, default security and a non-inheritable handle which is transferred once to OwnedHandle.
        unsafe {
            SetLastError(ERROR_SUCCESS);
            let event = CreateEventW(None, true, false, w!("Global\\TMR.NextBootToFirmware.v1"))
                .map_err(|e| format!("Cannot reserve the machine-wide UEFI request: {e}"))?;
            let exists = GetLastError() == ERROR_ALREADY_EXISTS;
            let event = OwnedHandle::from_raw_handle(event.0);
            if exists { Err("Another TMR process is managing the machine-wide UEFI request".into()) } else { Ok(event) }
        }
    }

    fn uefi(&self) -> Result<bool, String> {
        let mut kind = FIRMWARE_TYPE::default();
        // SAFETY: kind is valid writable storage for the returned firmware type.
        unsafe { GetFirmwareType(&mut kind) }.map_err(|e| e.to_string())?;
        if kind == FirmwareTypeUefi {
            Ok(true)
        } else if kind == FirmwareTypeBios {
            Ok(false)
        } else {
            Err(format!("Windows returned unknown firmware type {}", kind.0))
        }
    }

    fn read(&self, var: Variable) -> Result<Option<u64>, String> {
        with_privilege(SE_SYSTEM_ENVIRONMENT_NAME, move || {
            let mut value = [0u8; 8];
            // SAFETY: the two names are static UTF-16, and the output buffer is eight writable bytes.
            let len = unsafe { GetFirmwareEnvironmentVariableExW(var.name(), EFI_GLOBAL, Some(value.as_mut_ptr().cast()), 8, None) };
            match len {
                8 => Ok(Some(u64::from_le_bytes(value))),
                0 => {
                    let error = io::Error::last_os_error();
                    if error.raw_os_error() == Some(ERROR_ENVVAR_NOT_FOUND.0 as i32) { Ok(None) } else { Err(error.to_string()) }
                }
                n => Err(format!("Malformed EFI variable: expected 8 bytes, read {n}")),
            }
        })
    }

    fn write(&self, request: u64) -> Result<(), String> {
        with_privilege(SE_SYSTEM_ENVIRONMENT_NAME, move || {
            let bytes = request.to_le_bytes();
            // SAFETY: bytes lives through the synchronous write; only the eight-byte OsIndications variable is written.
            unsafe {
                SetFirmwareEnvironmentVariableExW(
                    Variable::Request.name(),
                    EFI_GLOBAL,
                    Some(bytes.as_ptr().cast()),
                    8,
                    OS_INDICATIONS_ATTRIBUTES,
                )
            }
            .map_err(|e| format!("Write OsIndications: {e}"))
        })
    }
}

struct Active<C> {
    _claim: C,
    holders: usize,
    owned: bool,
    keep: bool,
    rollback: bool,
}

struct Coordinator<F: Firmware> {
    backend: F,
    active: Mutex<Option<Active<F::Claim>>>,
}

// One application and its runs may all request the same boot bit. Only the last release may clear it, and only if TMR set it.
static FIRMWARE: Coordinator<Windows> = Coordinator { backend: Windows, active: Mutex::new(None) };

struct Lease {
    mode: UefiArm,
    preexisting: bool,
    warning: Option<String>,
}

impl<F: Firmware> Coordinator<F> {
    fn supported(&self) -> Result<(), String> {
        let unknown = |e| format!("UEFI setup support unknown: {e}");
        if !self.backend.uefi().map_err(unknown)? {
            return Err("Windows started in legacy BIOS mode".into());
        }
        if self.backend.read(Variable::Supported).map_err(unknown)?.unwrap_or_default() & BOOT_TO_FW_UI == 0 {
            return Err("Firmware does not advertise boot to its setup UI".into());
        }
        Ok(())
    }

    fn request(&self) -> Result<u64, String> {
        self.backend.read(Variable::Request).map(Option::unwrap_or_default).map_err(|e| format!("Read OsIndications: {e}"))
    }

    fn requested(&self) -> Result<(), String> {
        if self.request()? & BOOT_TO_FW_UI == 0 {
            return Err("Firmware has not retained the boot-to-setup bit".into());
        }
        Ok(())
    }

    fn clear_owned_bit(&self) -> Result<(), String> {
        let bits = self.request()?;
        if bits & BOOT_TO_FW_UI != 0 {
            self.backend.write(bits & !BOOT_TO_FW_UI)?;
            if self.request()? & BOOT_TO_FW_UI != 0 {
                return Err("Firmware still reports boot to setup".into());
            }
        }
        Ok(())
    }

    fn finish_released(&self, state: &mut Option<Active<F::Claim>>) -> Result<(), String> {
        let Some(active) = state.as_ref().filter(|scope| scope.holders == 0) else { return Ok(()) };
        if active.owned && (!active.keep || active.rollback) {
            // Keep the claim if any operation fails. A later arm, orderly process exit or ordinary restart/shutdown will retry.
            self.clear_owned_bit().map_err(|e| format!("UEFI cleanup failed; next boot may still enter setup: {e}"))?;
        }
        *state = None;
        Ok(())
    }

    fn ordinary_transition(&self, transition: impl FnOnce() -> Result<(), String>) -> Result<(), String> {
        let mut active = self.active.lock().unwrap_or_else(|p| p.into_inner());
        self.finish_released(&mut active)?;
        transition()
    }

    fn arm(&self, mode: UefiArm) -> Result<Lease, String> {
        let mut lease = Lease { mode, preexisting: false, warning: None };
        if mode == UefiArm::Off {
            return Ok(lease);
        }
        self.supported()?;
        let mut active = self.active.lock().unwrap_or_else(|p| p.into_inner());
        self.finish_released(&mut active)?;
        if let Some(prior) = active.as_mut() {
            if prior.rollback {
                return Err("Another scope is cleaning up an unverified UEFI request".into());
            }
            self.requested()?;
            prior.holders += 1;
            lease.preexisting = !prior.owned;
            return Ok(lease);
        }
        let claim = self.backend.claim()?;
        let bits = self.request()?;
        lease.preexisting = bits & BOOT_TO_FW_UI != 0;
        if !lease.preexisting {
            self.backend.write(bits | BOOT_TO_FW_UI)?;
            if let Err(verify) = self.requested() {
                match self.clear_owned_bit() {
                    Ok(()) => return Err(format!("Could not verify the UEFI request ({verify}); the boot-to-setup bit is clear")),
                    Err(rollback) => {
                        lease.warning = Some(format!(
                            "Could not verify ({verify}) or undo ({rollback}) the UEFI request. Next boot may enter setup; cleanup will retry."
                        ))
                    }
                }
            }
        }
        *active = Some(Active { _claim: claim, holders: 1, owned: !lease.preexisting, keep: false, rollback: lease.warning.is_some() });
        Ok(lease)
    }

    fn release(&self, lease: Lease, keep: bool) -> Result<(), String> {
        if lease.mode == UefiArm::Off {
            return Ok(());
        }
        let mut state = self.active.lock().unwrap_or_else(|p| p.into_inner());
        let active = state.as_mut().expect("an active lease retains its UEFI claim");
        active.holders -= 1;
        active.keep |= keep || lease.mode == UefiArm::Keep;
        self.finish_released(&mut state)
    }

    fn restart(&self, reboot: impl FnOnce() -> Result<(), String>) -> Result<(), String> {
        let mut state = self.active.lock().unwrap_or_else(|p| p.into_inner());
        // With no local lease, exclude a different TMR process which could otherwise disarm the accepted firmware restart.
        let _claim = if state.is_none() { Some(self.backend.claim()?) } else { None };
        reboot()?;
        if let Some(active) = state.as_mut() {
            // The accepted explicit reboot supersedes any pending scoped cleanup, even a previously unverified write.
            active.keep = true;
            active.rollback = false;
            if active.holders == 0 {
                *state = None;
            }
        }
        Ok(())
    }
}

pub fn firmware_availability() -> Result<(), String> {
    FIRMWARE.supported()
}

/// Called after releasing the app guard on orderly process exit. Outstanding scopes and intentionally retained requests survive.
pub(crate) fn retry_pending_cleanup() -> Result<(), String> {
    let mut state = FIRMWARE.active.lock().unwrap_or_else(|p| p.into_inner());
    FIRMWARE.finish_released(&mut state)
}

/// Owns this scope's share of a boot-to-firmware request. A crash leaves the bit available to firmware on the next boot.
#[must_use]
pub struct ArmGuard(Option<Lease>);

pub fn arm(mode: UefiArm) -> Result<ArmGuard, String> {
    FIRMWARE.arm(mode).map(|lease| ArmGuard(Some(lease)))
}

impl ArmGuard {
    pub fn preexisting(&self) -> bool {
        self.0.as_ref().is_some_and(|l| l.preexisting)
    }
    /// A write whose verification and rollback both failed. Retain this guard for cleanup; do not announce a verified arm.
    pub fn warning(&self) -> Option<&str> {
        self.0.as_ref().and_then(|l| l.warning.as_deref())
    }
    pub fn release(mut self) -> Result<(), String> {
        FIRMWARE.release(self.0.take().expect("a live guard owns its lease until consumed"), false)
    }
    /// Preserve the request once Windows accepts an explicit restart into firmware setup.
    pub fn keep(mut self) {
        if let Err(e) = FIRMWARE.release(self.0.take().expect("a live guard owns its lease until consumed"), true) {
            log::error!("{e}");
        }
    }
}

impl Drop for ArmGuard {
    fn drop(&mut self) {
        if let Some(lease) = self.0.take()
            && let Err(e) = FIRMWARE.release(lease, false)
        {
            log::error!("{e}");
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};
    use std::collections::VecDeque;
    use std::rc::Rc;

    use super::*;

    #[derive(Default)]
    struct Fake {
        claim: Rc<Cell<bool>>,
        uefi: Cell<bool>,
        supported: RefCell<ResultValue>,
        request: Cell<Option<u64>>,
        reads: RefCell<VecDeque<ResultValue>>,
        writes: RefCell<Vec<u64>>,
        reject_write: Cell<bool>,
    }

    // Unscripted request reads return the fake's current EFI contents. Scripted reads model firmware and access failures.
    #[derive(Clone, Default)]
    enum ResultValue {
        #[default]
        Missing,
        Value(u64),
        Error,
    }
    impl ResultValue {
        fn get(&self) -> Result<Option<u64>, String> {
            match *self {
                Self::Missing => Ok(None),
                Self::Value(v) => Ok(Some(v)),
                Self::Error => Err("access denied or malformed firmware response".into()),
            }
        }
    }

    struct TestClaim(Rc<Cell<bool>>);
    impl Drop for TestClaim {
        fn drop(&mut self) {
            self.0.set(false);
        }
    }

    impl Firmware for Rc<Fake> {
        type Claim = TestClaim;
        fn claim(&self) -> Result<TestClaim, String> {
            if self.claim.replace(true) { Err("busy".into()) } else { Ok(TestClaim(self.claim.clone())) }
        }
        fn uefi(&self) -> Result<bool, String> {
            Ok(self.uefi.get())
        }
        fn read(&self, var: Variable) -> Result<Option<u64>, String> {
            match var {
                Variable::Supported => self.supported.borrow().get(),
                Variable::Request => self.reads.borrow_mut().pop_front().map_or_else(|| Ok(self.request.get()), |v| v.get()),
            }
        }
        fn write(&self, value: u64) -> Result<(), String> {
            if self.reject_write.get() {
                return Err("write rejected".into());
            }
            self.writes.borrow_mut().push(value);
            self.request.set(Some(value));
            Ok(())
        }
    }

    fn firmware() -> Coordinator<Rc<Fake>> {
        let backend = Rc::new(Fake::default());
        backend.uefi.set(true);
        backend.supported.replace(ResultValue::Value(BOOT_TO_FW_UI));
        Coordinator { backend, active: Mutex::new(None) }
    }

    #[test]
    fn ids_match_saved_settings_and_cli_values() {
        for action in PowerAction::ALL {
            assert_eq!(serde_json::to_value(action).unwrap(), action.name());
            assert_eq!(action.name().parse(), Ok(action));
        }
        for mode in UefiArm::ALL {
            assert_eq!(serde_json::to_value(mode).unwrap(), mode.name());
            assert_eq!(mode.name().parse(), Ok(mode));
        }
    }

    #[test]
    fn capability_detection_only_reads_supported_and_distinguishes_unknown() {
        let f = firmware();
        f.backend.uefi.set(false);
        assert!(f.arm(UefiArm::Scoped).err().unwrap().contains("legacy BIOS"));
        f.backend.uefi.set(true);
        for unsupported in [ResultValue::Missing, ResultValue::Value(2)] {
            f.backend.supported.replace(unsupported);
            assert!(f.supported().unwrap_err().contains("does not advertise"));
        }
        f.backend.supported.replace(ResultValue::Error);
        assert!(f.supported().unwrap_err().contains("unknown"));
        let off = f.arm(UefiArm::Off).unwrap();
        f.release(off, false).unwrap();
        assert!(!f.backend.claim.get());
        assert!(f.backend.writes.borrow().is_empty());
    }

    #[test]
    fn lookup_and_write_failures_leave_the_machine_claim_available() {
        let f = firmware();
        f.backend.reads.borrow_mut().push_back(ResultValue::Error);
        assert!(f.arm(UefiArm::Scoped).is_err());
        assert!(!f.backend.claim.get());
        f.backend.reject_write.set(true);
        assert!(f.arm(UefiArm::Scoped).is_err());
        assert!(!f.backend.claim.get());
        assert!(f.backend.writes.borrow().is_empty());
    }

    #[test]
    fn release_keeps_preexisting_requests_and_concurrent_changes_to_other_bits() {
        let f = firmware();
        f.backend.request.set(Some(9));
        let prior = f.arm(UefiArm::Scoped).unwrap();
        assert!(prior.preexisting);
        f.release(prior, false).unwrap();
        assert!(f.backend.writes.borrow().is_empty());
        f.backend.request.set(Some(8));
        let own = f.arm(UefiArm::Scoped).unwrap();
        assert!(!own.preexisting);
        assert_eq!(f.backend.request.get(), Some(9));
        f.backend.request.set(Some(13));
        f.release(own, false).unwrap();
        assert_eq!(*f.backend.writes.borrow(), [9, 12]);
    }

    #[test]
    fn callers_share_one_arm_until_the_last_scope_and_another_process_cannot_disarm_it() {
        let f = firmware();
        let process = Coordinator { backend: f.backend.clone(), active: Mutex::new(None) };
        let app = f.arm(UefiArm::Scoped).unwrap();
        let plan = f.arm(UefiArm::Scoped).unwrap();
        assert_eq!(process.arm(UefiArm::Scoped).err().unwrap(), "busy");
        assert!(process.restart(|| panic!("foreign owner")).is_err());
        f.release(app, false).unwrap();
        assert_eq!(*f.backend.writes.borrow(), [1]);
        f.release(plan, false).unwrap();
        assert_eq!(f.backend.request.get(), Some(0));
        let next = process.arm(UefiArm::Scoped).unwrap();
        process.release(next, false).unwrap();
        assert!(!f.backend.claim.get());
    }

    #[test]
    fn keep_survives_orderly_release_and_a_crash_leaves_a_scoped_request_for_next_boot() {
        let f = firmware();
        let plan = f.arm(UefiArm::Keep).unwrap();
        let app = f.arm(UefiArm::Scoped).unwrap();
        f.release(plan, false).unwrap();
        f.release(app, false).unwrap();
        assert_eq!(f.backend.request.get(), Some(1));
        f.backend.request.set(None);
        let hardware = f.backend.clone();
        let _lease = f.arm(UefiArm::Scoped).unwrap();
        // Simulate process termination: the OS releases the machine claim, without TMR's orderly release callback.
        drop(f);
        assert_eq!(hardware.request.get(), Some(1));
        assert!(!hardware.claim.get());
    }

    #[test]
    fn failed_readback_rolls_back_or_retains_a_cleanup_guard_even_in_keep_mode() {
        let f = firmware();
        f.backend.reads.borrow_mut().extend([ResultValue::Missing, ResultValue::Error]);
        assert!(f.arm(UefiArm::Scoped).err().unwrap().contains("is clear"));
        assert_eq!(f.backend.request.get(), Some(0));
        f.backend.reads.borrow_mut().extend([ResultValue::Missing, ResultValue::Error, ResultValue::Error]);
        let uncertain = f.arm(UefiArm::Keep).unwrap();
        assert!(uncertain.warning.as_deref().unwrap().contains("may enter setup"));
        assert!(f.arm(UefiArm::Scoped).is_err());
        f.release(uncertain, false).unwrap();
        assert_eq!(f.backend.request.get(), Some(0));
    }

    #[test]
    fn failed_cleanup_is_reported_and_retried_before_rearming() {
        let f = firmware();
        let own = f.arm(UefiArm::Scoped).unwrap();
        f.backend.reject_write.set(true);
        assert!(f.release(own, false).unwrap_err().contains("may still enter setup"));
        assert!(f.backend.claim.get());
        f.backend.reject_write.set(false);
        let next = f.arm(UefiArm::Scoped).unwrap();
        assert!(!next.preexisting);
        f.release(next, false).unwrap();
        assert_eq!(*f.backend.writes.borrow(), [1, 0, 1, 0]);
    }

    #[test]
    fn ordinary_power_retries_failed_cleanup_and_preserves_foreign_and_kept_requests() {
        let f = firmware();
        f.backend.request.set(Some(8));
        let guard = f.arm(UefiArm::Scoped).unwrap();
        f.backend.reject_write.set(true);
        assert!(f.release(guard, false).is_err());
        for _ in 0..2 {
            let error = f.ordinary_transition(|| panic!("must not reboot with an outstanding cleanup")).unwrap_err();
            assert!(error.contains("may still enter setup"));
        }
        f.backend.request.set(Some(13));
        f.backend.reject_write.set(false);
        f.ordinary_transition(|| {
            assert_eq!(f.backend.request.get(), Some(12));
            Ok(())
        })
        .unwrap();
        assert!(!f.backend.claim.get());
        let keep = f.arm(UefiArm::Keep).unwrap();
        f.release(keep, false).unwrap();
        f.ordinary_transition(|| Ok(())).unwrap();
        assert_eq!(f.backend.request.get(), Some(13));
        let external = f.arm(UefiArm::Scoped).unwrap();
        assert!(external.preexisting);
        f.release(external, false).unwrap();
        f.ordinary_transition(|| Ok(())).unwrap();
        assert_eq!(*f.backend.writes.borrow(), [9, 12, 13]);
    }

    #[test]
    fn windows_must_accept_the_firmware_restart_before_scoped_cleanup_is_suppressed() {
        let f = firmware();
        let own = f.arm(UefiArm::Scoped).unwrap();
        assert!(f.restart(|| Err("restart rejected".into())).is_err());
        f.release(own, false).unwrap();
        assert_eq!(f.backend.request.get(), Some(0));
        let own = f.arm(UefiArm::Scoped).unwrap();
        f.restart(|| Ok(())).unwrap();
        f.release(own, false).unwrap();
        assert_eq!(f.backend.request.get(), Some(1));
    }
}
