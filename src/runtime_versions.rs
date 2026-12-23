//! Runtime versions captured at process startup for About and the run transcript.

use std::path::Path;
use std::sync::OnceLock;

use windows::Win32::Storage::FileSystem::{
    GetFileVersionInfoSizeW, GetFileVersionInfoW, VS_FFI_SIGNATURE, VS_FIXEDFILEINFO, VerQueryValueW,
};
use windows::Win32::System::LibraryLoader::{GetModuleFileNameW, GetModuleHandleW};
use windows::core::{HSTRING, w};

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
    let data = file_version_data(&HSTRING::from_wide(&path[..length]))?;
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

fn file_version_data(filename: &HSTRING) -> Option<Vec<u32>> {
    // SAFETY: filename owns the NUL-terminated path through both calls. Version resources are read as data.
    let bytes = unsafe { GetFileVersionInfoSizeW(filename, None) };
    if bytes == 0 || bytes > 1 << 20 {
        return None;
    }
    let mut data = vec![0u32; (bytes as usize).div_ceil(size_of::<u32>())];
    // SAFETY: data provides at least `bytes` writable, DWORD-aligned bytes.
    unsafe { GetFileVersionInfoW(filename, None, bytes, data.as_mut_ptr().cast()) }.ok()?;
    Some(data)
}

/// Reads a VERSIONINFO string using a language and code page declared by the file.
pub(crate) fn file_version_string(path: &Path, field: &str) -> Option<String> {
    let data = file_version_data(&HSTRING::from(path.as_os_str()))?;
    let words = |key: &HSTRING, text: bool| {
        let mut ptr = std::ptr::null_mut();
        let mut length = 0;
        // SAFETY: the version buffer and query key outlive the call and the returned slice.
        if !unsafe { VerQueryValueW(data.as_ptr().cast(), key, &mut ptr, &mut length) }.as_bool() {
            return None;
        }
        let n = usize::try_from(length).ok()?;
        let bytes = if text { n.checked_mul(size_of::<u16>())? } else { n };
        let offset = ptr.addr().checked_sub(data.as_ptr().addr())?;
        if !ptr.cast::<u16>().is_aligned() || !bytes.is_multiple_of(2) || offset.checked_add(bytes)? > size_of_val(data.as_slice()) {
            return None;
        }
        // SAFETY: the returned value is a checked, aligned range of initialized words inside data.
        Some(unsafe { std::slice::from_raw_parts(ptr.cast::<u16>(), bytes / 2) })
    };
    let languages = words(&HSTRING::from(r"\VarFileInfo\Translation"), false)?;
    languages.as_chunks::<2>().0.iter().find_map(|pair| {
        let key = format!(r"\StringFileInfo\{:04x}{:04x}\{field}", pair[0], pair[1]);
        let value = words(&HSTRING::from(key), true)?;
        String::from_utf16(value.strip_suffix(&[0]).unwrap_or(value)).ok()
    })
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

    #[test]
    fn pe_string_uses_the_resources_declared_translation() {
        let kernel = Path::new(&std::env::var_os("SystemRoot").unwrap()).join("System32").join("kernel32.dll");
        let original = file_version_string(&kernel, "OriginalFilename").expect("kernel32 has version information");
        assert!(original.to_ascii_lowercase().starts_with("kernel32"), "{original}");
        assert!(file_version_string(&kernel, "AbsentFixtureKey").is_none());
    }
}
