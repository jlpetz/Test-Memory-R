//! Settings' Allow unprotected locations, from a window that isn't elevated (`check_unprotected_as_administrator`). Its link asks
//! Windows to start tmr.exe as administrator in this mode, which shows the account's switch and offers to change it
//! (`unprotected_switch_main`), then reports the state in its exit code. The standard window never says which state to set: only the
//! question the elevated process shows changes it, and programs without administrator rights can't answer that.

use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};

use windows::Win32::Foundation::{ERROR_CANCELLED, HANDLE, WAIT_OBJECT_0};
use windows::Win32::System::Threading::{GetExitCodeProcess, INFINITE, WaitForSingleObject};
use windows::Win32::UI::Shell::{SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW};
use windows::Win32::UI::WindowsAndMessaging::SW_HIDE;
use windows::core::{HSTRING, PCWSTR, w};

/// tmr.exe's argument for this mode, which main.rs takes before either frontend starts
pub const UNPROTECTED_SWITCH_MODE: &str = "--tmr-unprotected-switch";
const OFF: i32 = 0;
const ON: i32 = 1;
const WARNING: &str = "WARNING: TMR, as administrator, will then use and run what any account that can change its home, the companions \
     it starts or a notification script puts there.";

/// `tmr.exe --tmr-unprotected-switch`: show the account's switch with `ask`, offering to change it, and return its state as the exit
/// code, 1 on and 0 off. A failure, such as no elevation, goes to `report` and returns RunStatus::NotRun's code.
pub fn unprotected_switch_main(ask: &dyn Fn(&str) -> bool, report: &dyn Fn(&str)) -> i32 {
    match change(ask) {
        Ok(true) => ON,
        Ok(false) => OFF,
        Err(e) => {
            report(&e);
            crate::frontend::RunStatus::NotRun.exit_code()
        }
    }
}

fn change(ask: &dyn Fn(&str) -> bool) -> Result<bool, String> {
    super::load_unprotected_switch().ok_or("Checking Allow unprotected locations requires TMR to run as administrator")?;
    let token = crate::memory::lsa::Token::read()?;
    let account = crate::memory::lsa::account_name(&token.user).map_or_else(|_| token.user.to_string(), |named| named.name);
    let on = super::admin::saved_waiver_on();
    let question = if on {
        format!("Allow unprotected locations is on for {account}.\n\nTurn it off?")
    } else {
        format!("Allow unprotected locations is off for {account}.\n\nTurn it on?\n\n{WARNING}")
    };
    if !ask(&question) {
        return Ok(on);
    }
    if on {
        super::initialize()?;
        super::set_unprotected_consent(false)?;
    } else {
        super::allow_unprotected_and_remember()?;
    }
    Ok(!on)
}

/// The Settings link in a window that isn't elevated: run this mode as administrator and wait for its answer, however long the question
/// stays open, so never on the window's thread. `Ok(None)` when the UAC prompt was declined.
pub fn check_unprotected_as_administrator() -> Result<Option<bool>, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    // LIFETIME: exe and args own their nul-terminated strings until ShellExecuteExW returns.
    let (exe, args) = (HSTRING::from(exe.as_os_str()), HSTRING::from(UNPROTECTED_SWITCH_MODE));
    let mut command = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_FLAG_NO_UI | SEE_MASK_NOASYNC,
        lpVerb: w!("runas"),
        lpFile: PCWSTR(exe.as_ptr()),
        lpParameters: PCWSTR(args.as_ptr()),
        // No console flashes on a Windows build that still opens one; the question box takes the hidden start first (tmr.exe's `ask`)
        nShow: SW_HIDE.0,
        ..Default::default()
    };
    // SAFETY: every pointer in command stays valid for the call. NOCLOSEPROCESS requests an owned process handle.
    match unsafe { ShellExecuteExW(&mut command) } {
        Err(e) if e.code() == ERROR_CANCELLED.to_hresult() => return Ok(None),
        Err(e) => return Err(format!("Couldn't start TMR as administrator: {e}")),
        Ok(()) => {}
    }
    if command.hProcess.is_invalid() {
        return Err("Windows returned no handle for TMR started as administrator".into());
    }
    // SAFETY: ownership of the process handle transfers once to this guard.
    let process = unsafe { OwnedHandle::from_raw_handle(command.hProcess.0) };
    let handle = HANDLE(process.as_raw_handle());
    let mut code = 0;
    // SAFETY: the guard owns the valid process handle through both calls, and code is a local.
    unsafe {
        if WaitForSingleObject(handle, INFINITE) != WAIT_OBJECT_0 {
            return Err("Couldn't wait for TMR started as administrator".into());
        }
        GetExitCodeProcess(handle, &mut code).map_err(|e| e.to_string())?;
    }
    state_of(code as i32)
}

fn state_of(code: i32) -> Result<Option<bool>, String> {
    match code {
        ON => Ok(Some(true)),
        OFF => Ok(Some(false)),
        other => Err(format!("TMR started as administrator couldn't check Allow unprotected locations (exit code {other})")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The mode itself reads the installed home's switch, which no test may load into its process: the other elevated tests check refusals.
    #[test]
    fn the_elevated_check_reports_its_state_in_its_exit_code() {
        assert_eq!(state_of(ON), Ok(Some(true)));
        assert_eq!(state_of(OFF), Ok(Some(false)));
        assert!(state_of(crate::frontend::RunStatus::NotRun.exit_code()).unwrap_err().contains("exit code 2"));
    }
}
