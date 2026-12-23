use std::io;
use std::os::windows::ffi::OsStringExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::PathBuf;

use windows::Win32::Foundation::{ERROR_NO_MORE_FILES, HANDLE};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::Threading::{
    ABOVE_NORMAL_PRIORITY_CLASS, BELOW_NORMAL_PRIORITY_CLASS, GetPriorityClass, HIGH_PRIORITY_CLASS, IDLE_PRIORITY_CLASS,
    NORMAL_PRIORITY_CLASS, OpenProcess, PROCESS_CREATION_FLAGS, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
    QueryFullProcessImageNameW, REALTIME_PRIORITY_CLASS,
};
use windows::core::PWSTR;

pub(super) fn visit_named(names: &[&str], mut visit: impl FnMut(u32) -> io::Result<()>) -> io::Result<()> {
    // Snapshot entries are hints. Users of their PIDs recheck the actual image from an opened process or connected server.
    // SAFETY: a successful snapshot creation transfers one handle that OwnedHandle closes once.
    let processes = unsafe { OwnedHandle::from_raw_handle(CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0)?.0) };
    let snapshot = HANDLE(processes.as_raw_handle());
    let mut entry = PROCESSENTRY32W { dwSize: size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
    // SAFETY: processes owns the snapshot and entry is writable with the size required by Tool Help.
    unsafe { Process32FirstW(snapshot, &mut entry)? };
    loop {
        let end = entry.szExeFile.iter().position(|&c| c == 0).unwrap_or(entry.szExeFile.len());
        let image = String::from_utf16_lossy(&entry.szExeFile[..end]);
        if names.iter().any(|name| name.eq_ignore_ascii_case(&image)) {
            visit(entry.th32ProcessID)?;
        }
        // SAFETY: the snapshot stays open throughout iteration. Each call writes into the same initialized entry.
        if let Err(e) = unsafe { Process32NextW(snapshot, &mut entry) } {
            return if e.code() == ERROR_NO_MORE_FILES.to_hresult() { Ok(()) } else { Err(e.into()) };
        }
    }
}

pub(super) fn open_for_query(pid: u32) -> io::Result<OwnedHandle> {
    // SAFETY: OpenProcess returns an owned handle on success. OwnedHandle takes sole responsibility for closing it.
    Ok(unsafe { OwnedHandle::from_raw_handle(OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid)?.0) })
}

pub(super) fn image_path(pid: u32) -> io::Result<PathBuf> {
    image_from_handle(&open_for_query(pid)?)
}

pub(super) fn image_from_handle(process: &OwnedHandle) -> io::Result<PathBuf> {
    let mut image = vec![0u16; 32768];
    let mut len = image.len() as u32;
    // SAFETY: the process owns its handle, and the wide output buffer lives through this call.
    unsafe { QueryFullProcessImageNameW(HANDLE(process.as_raw_handle()), PROCESS_NAME_WIN32, PWSTR(image.as_mut_ptr()), &mut len)? };
    Ok(std::ffi::OsString::from_wide(&image[..len as usize]).into())
}

pub(super) fn priority_name(process: &OwnedHandle) -> String {
    // SAFETY: the process handle has query access and stays live through the call. Windows returns zero if the query fails.
    priority_class_name(unsafe { GetPriorityClass(HANDLE(process.as_raw_handle())) })
}

pub(super) fn priority_class_name(class: u32) -> String {
    match PROCESS_CREATION_FLAGS(class) {
        IDLE_PRIORITY_CLASS => "Idle",
        BELOW_NORMAL_PRIORITY_CLASS => "Below normal",
        NORMAL_PRIORITY_CLASS => "Normal",
        ABOVE_NORMAL_PRIORITY_CLASS => "Above normal",
        HIGH_PRIORITY_CLASS => "High",
        REALTIME_PRIORITY_CLASS => "Realtime",
        PROCESS_CREATION_FLAGS(0) => "unavailable",
        _ => return format!("Unknown ({class:#x})"),
    }
    .into()
}
