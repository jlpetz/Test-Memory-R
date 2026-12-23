//! Reactor observes and restores the native window's outer bounds in physical pixels. TMR's settings store a client size in DIPs,
//! a physical position and frame extent, and the maximized state. The monitor check keeps at least half the window and its title bar reachable.

use std::cell::Cell;

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{DWMWA_CAPTION_COLOR, DWMWA_COLOR_DEFAULT, DWMWA_TEXT_COLOR, DwmSetWindowAttribute};
use windows::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromRect, MonitorFromWindow,
};
use windows::Win32::UI::Accessibility::{HCF_HIGHCONTRASTON, HIGHCONTRASTW};
use windows::Win32::UI::HiDpi::{
    AdjustWindowRectExForDpi, DPI_AWARENESS_CONTEXT, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForMonitor, GetProcessDpiAwareness,
    MDT_EFFECTIVE_DPI, PROCESS_PER_MONITOR_DPI_AWARE, SetThreadDpiAwarenessContext,
};
use windows::Win32::UI::Shell::GetScaleFactorForMonitor;
use windows::Win32::UI::WindowsAndMessaging::{
    CallWindowProcW, DefWindowProcW, GWLP_WNDPROC, GetWindowPlacement, IsIconic, SIZE_MINIMIZED, SPI_GETHIGHCONTRAST, SW_SHOWMAXIMIZED,
    SW_SHOWMINIMIZED, SW_SHOWNORMAL, SetWindowLongPtrW, SystemParametersInfoW, WINDOWPLACEMENT, WM_CLOSE, WM_DESTROY,
    WM_DWMCOLORIZATIONCOLORCHANGED, WM_NCDESTROY, WM_SETTINGCHANGE, WM_SIZE, WM_THEMECHANGED, WNDPROC, WPF_RESTORETOMAXIMIZED,
    WS_EX_WINDOWEDGE, WS_OVERLAPPEDWINDOW,
};
use windows::core::BOOL;
use windows_reactor::{Color, WindowHandle, WindowPlacement};

const TITLE_BAR: i32 = 8;

/// A rectangle in screen pixels, as Win32's RECT has it: `right` and `bottom` just outside it
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl Rect {
    fn width(self) -> i32 {
        self.right.saturating_sub(self.left)
    }

    fn height(self) -> i32 {
        self.bottom.saturating_sub(self.top)
    }

    /// Its area in square pixels, none when it is empty
    fn area(self) -> i64 {
        i64::from(self.width().max(0)) * i64::from(self.height().max(0))
    }

    /// The area it shares with `other`
    fn overlap(self, other: Rect) -> i64 {
        let shared = Rect {
            left: self.left.max(other.left),
            top: self.top.max(other.top),
            right: self.right.min(other.right),
            bottom: self.bottom.min(other.bottom),
        };
        shared.area()
    }

    fn contains(self, (x, y): (i32, i32)) -> bool {
        (self.left..self.right).contains(&x) && (self.top..self.bottom).contains(&y)
    }
}

impl From<RECT> for Rect {
    fn from(rect: RECT) -> Self {
        Rect { left: rect.left, top: rect.top, right: rect.right, bottom: rect.bottom }
    }
}

/// Whether `window` would be mostly on a screen, `screens` being the work areas there now (each screen less its taskbar): at least half of
/// it on one of them, and the middle of its title bar on one, to drag it by. An empty one is on none.
pub fn on_screen(window: Rect, screens: &[Rect]) -> bool {
    let area = window.area();
    let title_bar = (window.left.saturating_add(window.width() / 2), window.top.saturating_add(TITLE_BAR));
    area > 0
        && screens.iter().any(|screen| screen.overlap(window).saturating_mul(2) >= area)
        && screens.iter().any(|screen| screen.contains(title_bar))
}

/// The non-client frame of the standard overlapped WinUI window at the restored monitor's scale.
struct Frame {
    dpi: u32,
    width: i32,
    height: i32,
}

/// Reactor's placement bounds are physical pixels even when an embedding host chose a different default DPI awareness.
struct PhysicalCoordinates(DPI_AWARENESS_CONTEXT);

impl PhysicalCoordinates {
    fn enter() -> Option<Self> {
        // SAFETY: changes only the current thread; the guard restores its previous context at the end of this synchronous query.
        let previous = unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
        // A null return signals failure; -1 is a valid previous DPI_AWARENESS_CONTEXT_UNAWARE.
        (!previous.0.is_null()).then(|| Self(previous))
    }
}

impl Drop for PhysicalCoordinates {
    fn drop(&mut self) {
        // SAFETY: this is the context returned by the corresponding call on this thread.
        let _ = unsafe { SetThreadDpiAwarenessContext(self.0) };
    }
}

impl Frame {
    fn at(rect: &RECT) -> Option<Self> {
        let mut frame = RECT::default();
        // SAFETY: the nearest monitor belongs to the current desktop; all outputs live through their calls. A zero-sized client
        // measures the WinUI window's standard caption and resize borders.
        let dpi = unsafe {
            let monitor = MonitorFromRect(rect, MONITOR_DEFAULTTONEAREST);
            // GetDpiForMonitor uses the process awareness. In a host with a lower process default the shell exposes the monitor's scale.
            let dpi = if GetProcessDpiAwareness(None).ok() == Some(PROCESS_PER_MONITOR_DPI_AWARE) {
                let (mut x, mut y) = (0, 0);
                GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut x, &mut y).ok()?;
                x
            } else {
                let percent = u32::try_from(GetScaleFactorForMonitor(monitor).ok()?.0).ok()?;
                (percent * 96 + 50) / 100
            };
            AdjustWindowRectExForDpi(&mut frame, WS_OVERLAPPEDWINDOW, false, WS_EX_WINDOWEDGE, dpi).ok()?;
            dpi
        };
        (dpi > 0).then_some(Self { dpi, width: frame.right - frame.left, height: frame.bottom - frame.top })
    }

    fn bounds(&self, (x, y): (i32, i32), (width, height): (f64, f64)) -> Option<RECT> {
        let pixels = |dips: f64, border: i32| {
            let v = (dips * f64::from(self.dpi) / 96.).round();
            if !v.is_finite() || v <= 0. || v > f64::from(i32::MAX) {
                return None;
            }
            (v as i32).checked_add(border)
        };
        Some(RECT {
            left: x,
            top: y,
            right: x.checked_add(pixels(width, self.width)?)?,
            bottom: y.checked_add(pixels(height, self.height)?)?,
        })
    }

    fn dips(&self, placement: WindowPlacement) -> Option<(f64, f64)> {
        let width = placement.width.checked_sub(self.width)?;
        let height = placement.height.checked_sub(self.height)?;
        (width > 0 && height > 0).then(|| (f64::from(width) * 96. / f64::from(self.dpi), f64::from(height) * 96. / f64::from(self.dpi)))
    }
}

pub fn initial(position: Option<(i32, i32)>, size: (f64, f64), frame_size: Option<(i32, i32)>, maximized: bool) -> Option<WindowPlacement> {
    let (x, y) = position?;
    let _coordinates = PhysicalCoordinates::enter()?;
    let monitor_rect = saved_frame((x, y), size, frame_size)?;
    let physical = Frame::at(&monitor_rect)?.bounds((x, y), size)?;
    let rect = Rect::from(physical);
    on_screen(rect, &screens()).then(|| WindowPlacement { x, y, width: rect.width(), height: rect.height(), maximized })
}

/// Prefer the last physical bounds when choosing a monitor: assuming 96 DPI can put a straddling window's centre on the other screen.
/// Files written before Reactor placement only have client DIPs, so those use the logical size as the estimate on first restore.
fn saved_frame((x, y): (i32, i32), size: (f64, f64), frame_size: Option<(i32, i32)>) -> Option<RECT> {
    match frame_size {
        Some((width, height)) => Some(RECT { left: x, top: y, right: x.checked_add(width)?, bottom: y.checked_add(height)? }),
        None => Frame { dpi: 96, width: 0, height: 0 }.bounds((x, y), size),
    }
}

pub fn client_size(p: WindowPlacement) -> Option<(f64, f64)> {
    let _coordinates = PhysicalCoordinates::enter()?;
    let physical = RECT { left: p.x, top: p.y, right: p.x.checked_add(p.width)?, bottom: p.y.checked_add(p.height)? };
    Frame::at(&physical)?.dips(p)
}

thread_local! {
    /// One GUI window per thread. Windows keeps the subclass until destruction; the borrowed Reactor HWND is never retained.
    static PREVIOUS: Cell<WNDPROC> = const { Cell::new(None) };
    static CLOSING_PLACEMENT: Cell<Option<WindowPlacement>> = const { Cell::new(None) };
    static HIGH_CONTRAST: Cell<Option<bool>> = const { Cell::new(None) };
    static THEME_REVISION: Cell<u64> = const { Cell::new(0) };
    static MINIMIZED: Cell<bool> = const { Cell::new(false) };
}

pub(crate) fn minimized() -> bool {
    MINIMIZED.get()
}

pub(crate) fn take_closing_placement() -> Option<WindowPlacement> {
    CLOSING_PLACEMENT.take()
}

/// Reactor 0.101 drops queued placement changes once Closed fires. Snapshot only at close, before the live owner leaves its window proc.
fn read_closing_placement(window: HWND) -> Option<WindowPlacement> {
    let _coordinates = PhysicalCoordinates::enter()?;
    let mut placement = WINDOWPLACEMENT { length: size_of::<WINDOWPLACEMENT>() as u32, ..Default::default() };
    let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
    // SAFETY: the owner procedure received this live HWND; Windows fills both stack-owned output structures during these calls.
    unsafe {
        GetWindowPlacement(window, &mut placement).ok()?;
        GetMonitorInfoW(MonitorFromWindow(window, MONITOR_DEFAULTTONEAREST), &mut info).ok().ok()?;
    }
    let maximized = match placement.showCmd as i32 {
        state if state == SW_SHOWMAXIMIZED.0 => true,
        state if state == SW_SHOWNORMAL.0 => false,
        state if state == SW_SHOWMINIMIZED.0 => placement.flags.contains(WPF_RESTORETOMAXIMIZED),
        _ => return None,
    };
    // A standard main window's normal bounds are workspace coordinates. Reactor publishes physical screen coordinates.
    let rect = placement.rcNormalPosition;
    let width = rect.right.checked_sub(rect.left)?;
    let height = rect.bottom.checked_sub(rect.top)?;
    let x = rect.left.checked_add(info.rcWork.left.checked_sub(info.rcMonitor.left)?)?;
    let y = rect.top.checked_add(info.rcWork.top.checked_sub(info.rcMonitor.top)?)?;
    (width > 0 && height > 0).then_some(WindowPlacement { x, y, width, height, maximized })
}

pub(crate) fn theme_revision() -> u64 {
    THEME_REVISION.get()
}

pub(crate) fn high_contrast() -> bool {
    if let Some(enabled) = HIGH_CONTRAST.get() {
        return enabled;
    }
    let size = size_of::<HIGHCONTRASTW>() as u32;
    let mut state = HIGHCONTRASTW { cbSize: size, ..Default::default() };
    // SAFETY: SPI_GETHIGHCONTRAST writes a HIGHCONTRASTW of the indicated size during this call.
    let result = unsafe { SystemParametersInfoW(SPI_GETHIGHCONTRAST, size, Some((&raw mut state).cast()), Default::default()) };
    let enabled = result.is_err() || state.dwFlags.contains(HCF_HIGHCONTRASTON);
    HIGH_CONTRAST.set(Some(enabled));
    enabled
}

/// Register the theme/picker notifications on the actual window while Reactor lends its handle on the owner thread.
pub(crate) fn attach(window: &WindowHandle<'_>) -> bool {
    if PREVIOUS.get().is_some() {
        return true;
    }
    // SAFETY: Reactor owns this live HWND for the duration of this callback. Windows calls the installed static function on the same
    // thread with a fresh HWND for each message. Store only the previous window procedure that must receive those messages.
    let previous = unsafe { SetWindowLongPtrW(HWND(window.as_raw()), GWLP_WNDPROC, follow as *const () as isize) };
    if previous == 0 {
        return false;
    }
    // SAFETY: the previous GWLP_WNDPROC denotes a WNDPROC and must only be forwarded through CallWindowProcW.
    PREVIOUS.set(unsafe { std::mem::transmute::<isize, WNDPROC>(previous) });
    // SAFETY: Reactor supplied this window's live borrowed HWND for this call.
    MINIMIZED.set(unsafe { IsIconic(HWND(window.as_raw())) }.as_bool());
    true
}

/// DWM keeps native caption buttons and dragging. DWMWA_COLOR_DEFAULT returns the colour choice to Windows.
pub(crate) fn caption_colours(window: &WindowHandle<'_>, colours: Option<(Color, Color)>) {
    let colorref = |c: Color| u32::from_le_bytes([c.r, c.g, c.b, 0]);
    let (fill, text) = colours
        .filter(|_| !high_contrast())
        .map_or((DWMWA_COLOR_DEFAULT, DWMWA_COLOR_DEFAULT), |(fill, text)| (colorref(fill), colorref(text)));
    for (attribute, colour) in [(DWMWA_CAPTION_COLOR, fill), (DWMWA_TEXT_COLOR, text)] {
        // SAFETY: Reactor lends the window on its owner thread. Each attribute reads one 32-bit COLORREF during this call.
        let _ = unsafe { DwmSetWindowAttribute(HWND(window.as_raw()), attribute, (&raw const colour).cast(), size_of_val(&colour) as u32) };
    }
}

/// The work areas of the screens there now (each screen less its taskbar), in screen pixels
fn screens() -> Vec<Rect> {
    unsafe extern "system" fn each(monitor: HMONITOR, _: HDC, _: *mut RECT, screens: LPARAM) -> BOOL {
        let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        // SAFETY: the enumeration's monitor; `info` is this frame's, its size set
        if unsafe { GetMonitorInfoW(monitor, &mut info) }.as_bool() {
            // SAFETY: `screens` is `screens`'s Vec, which outlives the enumeration, and the enumeration calls this on its thread
            unsafe { &mut *(screens.0 as *mut Vec<Rect>) }.push(info.rcWork.into());
        }
        true.into()
    }
    let mut screens: Vec<Rect> = Vec::new();
    // SAFETY: `screens` outlives the call, which calls `each` before it returns; every monitor, no clipping
    let _ = unsafe { EnumDisplayMonitors(None, None, Some(each), LPARAM(&mut screens as *mut Vec<Rect> as isize)) };
    screens
}

/// Windows supplies this live HWND. Forward every message other than a close deferred by an owned picker.
unsafe extern "system" fn follow(window: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let previous = PREVIOUS.get();
    match message {
        WM_SIZE => MINIMIZED.set(wparam.0 == SIZE_MINIMIZED as usize),
        WM_SETTINGCHANGE | WM_THEMECHANGED | WM_DWMCOLORIZATIONCOLORCHANGED => {
            HIGH_CONTRAST.set(None);
            THEME_REVISION.set(THEME_REVISION.get().wrapping_add(1));
        }
        WM_CLOSE if crate::dialogs::defer_close() => return LRESULT(0),
        WM_CLOSE => CLOSING_PLACEMENT.set(read_closing_placement(window)),
        WM_DESTROY => {
            // Programmatic WinUI Close can reach Destroy directly. Preserve an earlier WM_CLOSE snapshot from before the window was hidden.
            if CLOSING_PLACEMENT.get().is_none() {
                CLOSING_PLACEMENT.set(read_closing_placement(window));
            }
            crate::dialogs::owner_destroyed();
        }
        WM_NCDESTROY => {
            MINIMIZED.set(false);
            PREVIOUS.set(None);
            HIGH_CONTRAST.set(None);
        }
        _ => {}
    }
    match previous {
        // SAFETY: this is the procedure replaced on the same window; Windows supplied the arguments for this message.
        Some(previous) => unsafe { CallWindowProcW(Some(previous), window, message, wparam, lparam) },
        // SAFETY: fallback for a message with no previously installed procedure.
        None => unsafe { DefWindowProcW(window, message, wparam, lparam) },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(left: i32, top: i32, width: i32, height: i32) -> Rect {
        Rect { left, top, right: left + width, bottom: top + height }
    }

    #[test]
    fn saved_client_dips_and_reactors_restored_physical_bounds_round_trip_at_150_percent() {
        let frame = Frame { dpi: 144, width: 24, height: 59 };
        let rect = frame.bounds((-1800, 20), (800., 720.)).expect("saved coordinates");
        assert_eq!((rect.left, rect.top, rect.right, rect.bottom), (-1800, 20, -576, 1159));
        for maximized in [false, true] {
            let placement = WindowPlacement { x: -1800, y: 20, width: 1224, height: 1139, maximized };
            assert_eq!(frame.dips(placement), Some((800., 720.)));
        }
        assert!(frame.bounds((i32::MAX, 20), (800., 720.)).is_none());
        assert!(frame.bounds((0, 0), (f64::MAX, 720.)).is_none());
    }

    #[test]
    fn a_window_straddling_two_scales_uses_its_last_physical_extent_to_choose_the_monitor() {
        let left = rect(-2000, 0, 2000, 1600);
        let right = rect(0, 0, 2000, 1600);
        let pos = (-500, 20);
        let frame = Frame { dpi: 144, width: 24, height: 59 };
        // The 150% right display owns more of this window. Measuring the same client at 100% puts its centre on the left.
        let p = WindowPlacement { x: pos.0, y: pos.1, width: 1225, height: 1139, maximized: true };
        let size = frame.dips(p).unwrap();
        let estimate = Rect::from(saved_frame(pos, size, None).unwrap());
        assert!(estimate.overlap(left) > estimate.overlap(right));
        let extent = Rect::from(saved_frame(pos, size, Some((p.width, p.height))).unwrap());
        assert!(extent.overlap(right) > extent.overlap(left));
        assert_eq!(Rect::from(frame.bounds(pos, size).unwrap()), extent);
        // A change to the monitor's scale still respects the stored DIP preference.
        let scaled = Frame { dpi: 192, width: 32, height: 78 }.bounds(pos, size).unwrap();
        assert_eq!(Rect::from(scaled).width(), 1633);
    }

    /// A window is kept where it was while at least half of it, and its title bar, is on a screen there now; else it goes where Windows
    /// puts it
    #[test]
    fn a_placement_is_kept_only_mostly_on_a_screen_there_now() {
        // One 1920 x 1080 screen, its taskbar at the bottom; a second, 2560 x 1440, to its left
        let primary = rect(0, 0, 1920, 1032);
        let left = rect(-2560, 0, 2560, 1392);
        let window = |left: i32, top: i32| rect(left, top, 900, 1000);
        // On the screen, at its edge, and across both screens with half on one
        assert!(on_screen(window(100, 20), &[primary]));
        assert!(on_screen(window(0, 0), &[primary]));
        assert!(on_screen(window(-450, 20), &[primary, left]));
        // The screen on the left unplugged; the primary at a lower resolution than it closed on
        assert!(!on_screen(window(-1500, 20), &[primary]));
        assert!(!on_screen(window(2000, 600), &[primary]));
        // Under half on any screen, though all of it is on some: corners of four screens meeting under it
        let quarters = [rect(-1000, -1000, 1000, 1000), rect(0, -1000, 1000, 1000), rect(-1000, 0, 1000, 1000), rect(0, 0, 1000, 1000)];
        assert!(!on_screen(rect(-300, -300, 600, 600), &quarters));
        // Mostly on, but its title bar above the screen, or behind a taskbar at the top
        assert!(!on_screen(window(100, -40), &[primary]));
        assert!(!on_screen(window(100, 0), &[rect(0, 48, 1920, 1032)]));
        // Just over half on, its title bar's middle 10 pixels in; no screens, or an empty window, is never on one
        assert!(on_screen(window(1920 - 460, 20), &[primary]));
        assert!(!on_screen(window(100, 20), &[]));
        assert!(!on_screen(rect(100, 20, 0, 0), &[primary]));
        // A position near the ends of i32 (a hand-edited window.json) saturates instead of overflowing
        assert!(!on_screen(rect(i32::MAX - 10, i32::MAX - 10, 10, 10), &[primary]));
    }
}
