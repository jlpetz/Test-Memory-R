//! Open or save files with Microsoft's Common Item Dialog wrapper. The picker pumps a modal loop, so give it a dedicated STA while Reactor
//! continues rendering live data. Reactor supplies the actual owner. Its close is deferred until the picker returns.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};

use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoUninitialize};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::{
    EnumThreadWindows, GW_OWNER, GetClassNameW, GetWindow, KillTimer, PostMessageW, SW_SHOWNORMAL, SetTimer, WM_CLOSE,
};
use windows::core::{BOOL, HSTRING, PCWSTR, w};
use windows_pickers::{OpenFilePicker, SaveFilePicker};
use windows_reactor::ComponentContext;

use crate::window::{Message, Window};

/// The filters, starting folder and selection mode for one TMR file dialog.
pub struct Open {
    pub title: &'static str,
    pub filters: Vec<(&'static str, &'static str)>,
    pub folder: PathBuf,
    pub multiple: bool,
}

type Paths = Result<Vec<PathBuf>, String>;

// A directory on a disconnected share can take time to open. The worker may set OWNER_IN_USE only before the UI requests close.
const OWNER_IN_USE: u8 = 1;
const CLOSE_REQUESTED: u8 = 2;

thread_local! {
    // The UI thread may close immediately during folder lookup. Once the STA uses the HWND, its lease lasts until the picker returns.
    static ACTIVE: RefCell<Option<Arc<AtomicU8>>> = const { RefCell::new(None) };
    // On the STA, the modal timer can see only this picker's owner and close state.
    static WORKER: RefCell<Option<(HWND, Arc<AtomicU8>)>> = const { RefCell::new(None) };
}

pub(crate) fn defer_close() -> bool {
    ACTIVE.with_borrow(|active| active.as_ref().is_some_and(|state| state.fetch_or(CLOSE_REQUESTED, Ordering::AcqRel) & OWNER_IN_USE != 0))
}

pub(crate) fn owner_destroyed() {
    if let Some(state) = ACTIVE.take() {
        state.fetch_or(CLOSE_REQUESTED, Ordering::Release);
    }
}

pub(crate) fn finished() -> bool {
    ACTIVE.take().is_some_and(|state| state.load(Ordering::Acquire) & CLOSE_REQUESTED != 0)
}

pub(crate) fn open(context: &ComponentContext<Window>, ask: Open, map: impl FnOnce(Paths) -> Message + Copy + Send + 'static) {
    pick(context, move |owner, state| ask.show(owner, state), map);
}

/// The Shell completes a bare name with the first extension, but checks an already typed suffix against its last component.
fn save_dialog_name<'a, 'b>(name: &'a str, extension: &'b str) -> (&'a str, Option<&'b str>) {
    let Some((_, last)) = extension.rsplit_once('.') else { return (name, None) };
    let suffix = format!(".{extension}");
    let mut stem = name;
    while let Some(end) = stem.len().checked_sub(suffix.len()) {
        if end == 0 || !stem.get(end..).is_some_and(|tail| tail.eq_ignore_ascii_case(&suffix)) {
            break;
        }
        stem = &stem[..end];
    }
    (stem, Some(last))
}

pub(crate) fn save(
    context: &ComponentContext<Window>, title: &'static str, filter: (&'static str, &'static str), suggested_name: String,
    write: impl FnOnce(&Path) -> Result<(), String> + Send + 'static,
    map: impl FnOnce(Result<Option<PathBuf>, String>) -> Message + Copy + Send + 'static,
) {
    pick(
        context,
        move |owner, state| {
            let (name, last) = save_dialog_name(&suggested_name, filter.1);
            let picker = SaveFilePicker::new()
                .title(title)
                .filter_extensions(filter.0, std::iter::once(filter.1).chain(last))
                .suggested_name(name)
                .default_extension(filter.1)
                .overwrite_prompt(true);
            // Desktop fixtures accept the suggested filename. Keep it in their disposable home even if Explorer remembers a real folder.
            #[cfg(test)]
            let picker = picker.folder(tmr::test_support::test_home());
            let path = show_owned(owner, state, || picker.show_for_hwnd(owner.0))?;
            // Keep the owner's close lease until the selected file has been published, even if the user closes the app at once.
            if let Some(path) = &path {
                write(path).inspect_err(|error| log::warn!("Could not save {}: {error}", path.display()))?;
            }
            Ok(path)
        },
        map,
    );
}

/// Start one request. Errors, including another pending window operation, go to the original caller's normal result handler.
fn pick<T: Send + 'static>(
    context: &ComponentContext<Window>, show: impl FnOnce(HWND, Arc<AtomicU8>) -> Result<T, String> + Send + 'static,
    map: impl FnOnce(Result<T, String>) -> Message + Copy + Send + 'static,
) {
    let completion = context.completion();
    let staged = context.run_window(move |window| {
        if ACTIVE.with_borrow(Option::is_some) {
            return map(Err("A file picker is already open.".into()));
        }
        if !crate::placement::attach(&window) {
            return map(Err("Could not attach the file picker to the TMR window.".into()));
        }
        let state = Arc::new(AtomicU8::new(0));
        ACTIVE.replace(Some(Arc::clone(&state)));
        // This is a Win32 handle, not a COM pointer. The attached owner procedure defers WM_CLOSE, and TMR's own close request uses
        // the same guard. No window operation waits for the worker. Completion releases the lease on the owner's thread.
        let owner = window.as_raw() as usize;
        let worker = std::thread::Builder::new().name("TMR file picker".into()).spawn(move || {
            let selection = with_apartment(|| show(HWND(owner as *mut _), state));
            _ = completion.complete(Message::PickerFinished(Box::new(map(selection))));
        });
        match worker {
            Ok(_) => Message::PickerStarted,
            Err(error) => Message::PickerFinished(Box::new(map(Err(error.to_string())))),
        }
    });
    if !staged {
        _ = context.sender().send(map(Err("The window could not start a file picker.".into())));
    }
}

impl Open {
    fn show(self, owner: HWND, state: Arc<AtomicU8>) -> Paths {
        let mut picker = OpenFilePicker::new().title(self.title);
        for (name, patterns) in self.filters {
            picker = picker.filter_patterns(name, patterns.split(';'));
        }
        picker = picker.filter_all().initial_filter(0);
        // The folder is a preference. Leave the Shell's remembered location in place when access is denied or a share is offline.
        if self.folder.read_dir().and_then(|mut entries| entries.next().transpose()).is_ok() {
            picker = picker.folder(self.folder);
        }
        show_owned(owner, state, || {
            if self.multiple {
                picker.show_multiple_for_hwnd(owner.0)
            } else {
                picker.show_for_hwnd(owner.0).map(|path| path.into_iter().collect())
            }
        })
    }
}

fn show_owned<T: Default>(owner: HWND, state: Arc<AtomicU8>, show: impl FnOnce() -> windows::core::Result<T>) -> Result<T, String> {
    if state.compare_exchange(0, OWNER_IN_USE, Ordering::AcqRel, Ordering::Acquire).is_err() {
        return Ok(T::default());
    }
    WORKER.replace(Some((owner, state)));
    // SAFETY: This thread owns the modal loop. The callback is static and reads only the per-thread lease.
    let timer = unsafe { SetTimer(None, 0, 125, Some(cancel_on_close)) };
    if timer == 0 {
        WORKER.take();
        return Err("Could not watch the file picker's owner.".into());
    }
    let result = show();
    // SAFETY: Release this thread's timer before releasing its lease and COM apartment.
    let _ = unsafe { KillTimer(None, timer) };
    WORKER.take();
    result.map_err(|error| error.message())
}

unsafe extern "system" fn cancel_on_close(_: HWND, _: u32, _: usize, _: u32) {
    let owner = WORKER.with_borrow(|worker| {
        worker.as_ref().and_then(|(owner, state)| (state.load(Ordering::Acquire) & CLOSE_REQUESTED != 0).then_some(*owner))
    });
    if let Some(owner) = owner {
        // SAFETY: EnumThreadWindows invokes the callback synchronously on the STA that created this one dialog.
        let _ = unsafe { EnumThreadWindows(GetCurrentThreadId(), Some(cancel_owned_dialog), LPARAM(owner.0 as isize)) };
    }
}

unsafe extern "system" fn cancel_owned_dialog(dialog: HWND, owner: LPARAM) -> BOOL {
    let mut class = [0u16; 16];
    // SAFETY: Only inspect top-level dialogs enumerated on our picker STA. The name buffer lives through the call.
    if unsafe { GetClassNameW(dialog, &mut class) } == 6 && class[..6].iter().copied().eq("#32770".encode_utf16()) {
        let mut window = dialog;
        // SAFETY: Start with the enumerated HWND and traverse only the owner handles returned by GetWindow on this picker STA.
        while let Ok(parent) = unsafe { GetWindow(window, GW_OWNER) } {
            if parent.0 as isize == owner.0 {
                // SAFETY: The enumerated dialog and its modal loop belong to this dedicated thread.
                let _ = unsafe { PostMessageW(Some(dialog), WM_CLOSE, WPARAM(0), LPARAM(0)) };
                break;
            }
            window = parent;
        }
    }
    true.into()
}

/// This thread's COM apartment, ended when the dialog or shell operation returns.
struct Apartment;

impl Drop for Apartment {
    fn drop(&mut self) {
        // SAFETY: paired with the successful CoInitializeEx on this thread.
        unsafe { CoUninitialize() };
    }
}

fn with_apartment<T>(work: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    // SAFETY: both callers start a fresh thread for this STA.
    unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) }.ok().map_err(|error| error.message())?;
    let _apartment = Apartment;
    work()
}

/// Open a file or folder using Explorer's association on its own STA (shell extensions may block).
pub fn shell_open(path: PathBuf) -> Result<(), String> {
    let worker = std::thread::Builder::new().name("opening a file".into()).spawn(move || with_apartment(|| shell_open_here(&path)));
    worker.map_err(|error| error.to_string())?.join().map_err(|_| "opening a file failed".to_string())?
}

fn shell_open_here(path: &Path) -> Result<(), String> {
    let file = HSTRING::from(path.as_os_str());
    // SAFETY: the strings outlive the call; no owner window.
    let result = unsafe { ShellExecuteW(None, w!("open"), &file, PCWSTR::null(), PCWSTR::null(), SW_SHOWNORMAL) };
    match result.0 as isize {
        code if code > 32 => Ok(()),
        code => Err(format!("Windows couldn't open {} (ShellExecute error {code})", path.display())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn save_picker_suggests_the_base_of_a_compound_suffix_and_accepts_explicit_json() {
        for (name, stem) in [
            ("experiment", "experiment"),
            ("tuning.v2.tmrplan.json", "tuning.v2"),
            ("Δ.TMRPLAN.JSON.tmrplan.json", "Δ"),
            ("old.json", "old.json"),
        ] {
            assert_eq!(save_dialog_name(name, "tmrplan.json"), (stem, Some("json")));
        }
        assert_eq!(save_dialog_name("tmr-custom.theme.json", "json"), ("tmr-custom.theme.json", None));
    }
}
