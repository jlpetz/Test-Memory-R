//! Runtime versions captured at process startup for About and the run transcript.

use std::sync::OnceLock;

use windows::Win32::Storage::FileSystem::{
    GetFileVersionInfoSizeW, GetFileVersionInfoW, VS_FFI_SIGNATURE, VS_FIXEDFILEINFO, VerQueryValueW,
};
use windows::Win32::System::LibraryLoader::{GetModuleFileNameW, GetModuleHandleW};
use windows::core::{PCWSTR, w};

static VC_RUNTIME: OnceLock<Option<String>> = OnceLock::new();
static GUI_RUNTIME: OnceLock<Option<String>> = OnceLock::new();

/// Called at startup in both frontends, before any run can start.
pub fn capture_vc() {
    VC_RUNTIME.get_or_init(vc_runtime_version);
}

/// Only the GUI calls this, after Reactor has initialized the Windows App Runtime.
pub fn capture_gui(read: impl FnOnce() -> Option<String>) {
    GUI_RUNTIME.get_or_init(read);
}

/// Uses only startup observations so opening About, starting a run or copying its details never probes again.
pub fn summary() -> String {
    let vc = VC_RUNTIME.get().and_then(Option::as_deref).unwrap_or("unavailable");
    match GUI_RUNTIME.get() {
        Some(gui) => format!("VC++ Runtime (x64) {vc} · Windows App Runtime (x64) {}", gui.as_deref().unwrap_or("unavailable")),
        None => format!("VC++ Runtime (x64) {vc}"),
    }
}

fn vc_runtime_version() -> Option<String> {
    // SAFETY: TMR imports this DLL at process load. Its handle stays valid for the lifetime of the executable.
    let module = unsafe { GetModuleHandleW(w!("vcruntime140.dll")) }.ok()?;
    let mut path = vec![0u16; 32_768];
    // SAFETY: Windows receives the writable slice and its size. A successful untruncated path has a trailing NUL.
    let length = unsafe { GetModuleFileNameW(Some(module), &mut path) } as usize;
    if length == 0 || length >= path.len() {
        return None;
    }
    let filename = PCWSTR(path.as_ptr());
    // SAFETY: `path` owns the NUL-terminated filename and remains in scope for both version-info calls.
    let bytes = unsafe { GetFileVersionInfoSizeW(filename, None) };
    if bytes == 0 {
        return None;
    }
    let mut data = vec![0u32; (bytes as usize).div_ceil(size_of::<u32>())];
    // SAFETY: `data` provides at least `bytes` writable, DWORD-aligned bytes.
    unsafe { GetFileVersionInfoW(filename, None, bytes, data.as_mut_ptr().cast()) }.ok()?;
    let mut root = std::ptr::null_mut();
    let mut root_bytes = 0;
    // SAFETY: `data` remains in scope through the read below. The root query returns a VS_FIXEDFILEINFO inside it.
    let queried = unsafe { VerQueryValueW(data.as_ptr().cast(), w!("\\"), &mut root, &mut root_bytes) };
    if !queried.as_bool() || root.is_null() || (root_bytes as usize) < size_of::<VS_FIXEDFILEINFO>() {
        return None;
    }
    // SAFETY: The successful query supplied at least one full VS_FIXEDFILEINFO and its backing buffer is still alive.
    let info = unsafe { root.cast::<VS_FIXEDFILEINFO>().read_unaligned() };
    if info.dwSignature != VS_FFI_SIGNATURE as u32 {
        return None;
    }
    let (ms, ls) = (info.dwFileVersionMS, info.dwFileVersionLS);
    Some(format!("{}.{}.{}.{}", ms >> 16, ms as u16, ls >> 16, ls as u16))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_loaded_vc_runtime_file_version() {
        let version = vc_runtime_version().expect("the test executable imports the VC++ runtime");
        let fields: Vec<u16> = version.split('.').map(|field| field.parse().expect("numeric version field")).collect();
        assert_eq!(fields.len(), 4);
        assert!(fields[0] > 0);
    }
}
