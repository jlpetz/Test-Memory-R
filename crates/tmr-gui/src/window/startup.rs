//! Register this copy of TMR for an interactive sign-in of the current Windows account.

use std::os::windows::ffi::OsStrExt;
use std::path::Path;

use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND, ERROR_SUCCESS};
use windows::Win32::System::Registry::{HKEY_CURRENT_USER, REG_SZ, RRF_RT_REG_SZ, RegDeleteKeyValueW, RegGetValueW, RegSetKeyValueW};
use windows::core::{PCWSTR, w};

const RUN: PCWSTR = w!(r"Software\Microsoft\Windows\CurrentVersion\Run");
const NAME: PCWSTR = w!("TMR");
// Windows documents a 260-character limit on a Run command line. The buffer also holds its terminator.
const CAPACITY: usize = 261;

fn command(exe: &Path) -> Result<Vec<u16>, String> {
    let path: Vec<_> = exe.as_os_str().encode_wide().collect();
    if !exe.is_absolute() || path.contains(&0) || path.contains(&u16::from(b'"')) {
        return Err("The path to tmr.exe cannot be used for Windows sign-in.".into());
    }
    let mut command = vec![u16::from(b'"')];
    command.extend(path);
    command.extend("\" --gui\0".encode_utf16());
    if command.len() > CAPACITY {
        return Err("The path to tmr.exe exceeds the Windows sign-in command length limit.".into());
    }
    Ok(command)
}

fn current_command() -> Result<Vec<u16>, String> {
    command(&std::env::current_exe().map_err(|e| e.to_string())?)
}

fn registered(command: &[u16]) -> Result<bool, String> {
    let mut data = [0u16; CAPACITY];
    let mut bytes = std::mem::size_of_val(&data) as u32;
    // SAFETY: the names are static wide strings, data is writable for bytes and the API does not retain either output.
    let result =
        unsafe { RegGetValueW(HKEY_CURRENT_USER, RUN, NAME, RRF_RT_REG_SZ, None, Some(data.as_mut_ptr().cast()), Some(&mut bytes)) };
    match result {
        ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND => Ok(false),
        ERROR_SUCCESS => Ok(data.get(..bytes as usize / 2) == Some(command)),
        other => Err(format!("Could not read TMR's Windows sign-in entry: {}", other.to_hresult().message())),
    }
}

pub(super) fn read() -> Result<bool, String> {
    registered(&current_command()?)
}

pub(super) fn set(on: bool) -> Result<bool, String> {
    let command = current_command()?;
    if registered(&command)? == on {
        return Ok(on);
    }
    // SAFETY: the names are static. The REG_SZ buffer includes the terminating NUL and remains live for the call.
    let result = unsafe {
        if on {
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                RUN,
                NAME,
                REG_SZ.0,
                Some(command.as_ptr().cast()),
                std::mem::size_of_val(command.as_slice()) as u32,
            )
        } else {
            RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN, NAME)
        }
    };
    if result != ERROR_SUCCESS && !(matches!(result, ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND) && !on) {
        return Err(format!("Could not change TMR's Windows sign-in entry: {}", result.to_hresult().message()));
    }
    registered(&command)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registration_opens_only_the_window_and_quotes_the_absolute_executable() {
        let encoded = command(Path::new(r"C:\Users\An Owner\TMR & Co\tmr.exe")).unwrap();
        assert_eq!(String::from_utf16(&encoded).unwrap(), "\"C:\\Users\\An Owner\\TMR & Co\\tmr.exe\" --gui\0");
        for invalid in [r"relative\tmr.exe", "C:\\dir\"\\tmr.exe", "C:\\dir\0\\tmr.exe"] {
            assert!(command(Path::new(invalid)).is_err());
        }
        assert!(command(Path::new(&format!("C:\\{}\\tmr.exe", "a".repeat(CAPACITY)))).is_err());
    }
}
