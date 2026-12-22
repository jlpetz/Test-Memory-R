//! WinAppSDK supplies Ctrl+wheel on the recorder's content island. Reactor exposes its mounted plot borders to accessibility,
//! but neither their window-relative bounds nor a wheel event (TODO 142). Query those native bounds on an MTA, off the XAML thread.
mod island;

use std::sync::mpsc;

use windows::Win32::Foundation::{HWND, POINT, RECT};
use windows::Win32::Graphics::Gdi::ClientToScreen;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize};
use windows::Win32::UI::Accessibility::{
    AutomationElementMode_None, CUIAutomation, IUIAutomation, IUIAutomationCacheRequest, IUIAutomationCondition, IUIAutomationElement,
    TreeScope_Descendants, UIA_AutomationIdPropertyId, UIA_BoundingRectanglePropertyId, UIA_HelpTextPropertyId, UIA_IsOffscreenPropertyId,
};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::core::Result;
use windows_reactor::ComponentCompletion;

use super::recording_chart::{Action, Surface};
use super::{Message, recording_viewer};

pub(super) struct Subscription {
    _registration: island::Subscription,
}

#[derive(Clone, Copy)]
struct Wheel {
    point: POINT,
    delta: i32,
}

pub(super) fn install(owner: usize, generation: u64, completion: ComponentCompletion<Message>) -> Option<Subscription> {
    let (sender, queue) = mpsc::channel::<Wheel>();
    let registration = island::subscribe(owner, move |x, y, delta| {
        let hwnd = HWND(owner as _);
        // SAFETY: The island's UI-thread callback uses the owner HWND supplied by Reactor.
        let dpi = unsafe { GetDpiForWindow(hwnd) };
        if dpi != 0 {
            let scale = f64::from(dpi) / 96.;
            let mut point = POINT { x: (x * scale).round() as i32, y: (y * scale).round() as i32 };
            // SAFETY: `point` is writable for the synchronous conversion using the same owner HWND.
            if unsafe { ClientToScreen(hwnd, &mut point) }.as_bool() {
                let _ = sender.send(Wheel { point, delta });
            }
        }
        // WinUI retains normal native input routing while the MTA checks whether the pointer hit a timeline.
    });
    match registration {
        Ok(registration) => {
            // The sender belongs to the native delegate. Revoking that delegate closes the channel without joining a UIA call on XAML.
            let thread = std::thread::Builder::new().name("Recorder wheel".into()).spawn(move || {
                // SAFETY: This dedicated thread has never joined a COM apartment. Release every UIA object here before uninitializing COM.
                if unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok() {
                    if let Err(error) = observe(owner, generation, completion, queue) {
                        log::warn!("Could not locate recorder plots for wheel input: {error}");
                    }
                    // SAFETY: Initialization succeeded on this thread and observe has returned, dropping its UIA references.
                    unsafe { CoUninitialize() };
                }
            });
            if let Err(error) = thread {
                log::warn!("Could not start recorder input observer: {error}");
                return None;
            }
            Some(Subscription { _registration: registration })
        }
        Err(error) => {
            log::warn!("Could not subscribe to recorder wheel input: {error}");
            None
        }
    }
}

fn observe(owner: usize, generation: u64, completion: ComponentCompletion<Message>, queue: mpsc::Receiver<Wheel>) -> Result<()> {
    // SAFETY: All UIA objects stay on this MTA. Search only inside the application window identified at mount.
    let client: IUIAutomation = unsafe { CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER)? };
    // SAFETY: The client belongs to this MTA. The string VARIANT for AutomationId lives through the call.
    let by_id = |id: &str| unsafe { client.CreatePropertyCondition(UIA_AutomationIdPropertyId, &id.into()) };
    // SAFETY: This MTA owns the client; the help-text VARIANT lives through the call. It identifies every unit's detail chart.
    let mut filter = unsafe { client.CreatePropertyCondition(UIA_HelpTextPropertyId, &super::recording_chart::DETAIL_HELP.into())? };
    for id in ["tmr-recording-detail-scroll", "tmr-overview-selection"] {
        // SAFETY: The existing and temporary conditions are both owned COM references from this client, alive through this call.
        filter = unsafe { client.CreateOrCondition(&filter, &by_id(id)?)? };
    }
    // SAFETY: This MTA owns the client and its cache request. The mode and property IDs are UIA constants.
    let cache = unsafe {
        let cache = client.CreateCacheRequest()?;
        cache.SetAutomationElementMode(AutomationElementMode_None)?;
        for id in [UIA_AutomationIdPropertyId, UIA_BoundingRectanglePropertyId, UIA_IsOffscreenPropertyId] {
            cache.AddProperty(id)?;
        }
        cache
    };
    let mut pending = Vec::new();
    while let Ok(first) = queue.recv() {
        pending.push(first);
        let hwnd = HWND(owner as _);
        // SAFETY: UIA takes the mount's HWND by value on this MTA. A failed lookup after teardown skips the queued events.
        let result = unsafe { client.ElementFromHandle(hwnd) }.and_then(|root| bounds(&root, &filter, &cache));
        let Ok((plots, clip)) = result else {
            pending.clear();
            continue;
        };
        pending.extend(queue.try_iter());
        let mut action = None;
        for event in pending.drain(..) {
            let Some(&(surface, rect)) = plots.iter().find(|&&(surface, rect)| {
                contains(rect, event.point) && (surface == Surface::Overview || clip.is_some_and(|r| contains(r, event.point)))
            }) else {
                continue;
            };
            let x = f64::from(event.point.x - rect.left) / f64::from(rect.right - rect.left);
            match &mut action {
                Some(Action::Wheel(last_surface, last_x, delta)) if *last_surface == surface && *last_x == x => {
                    *delta = i32::saturating_add(*delta, event.delta);
                }
                _ => {
                    if let Some(previous) = action.take() {
                        deliver(&completion, generation, previous);
                    }
                    action = Some(Action::Wheel(surface, x, event.delta));
                }
            }
        }
        if let Some(action) = action {
            deliver(&completion, generation, action);
        }
    }
    Ok(())
}
fn deliver(completion: &ComponentCompletion<Message>, generation: u64, action: Action) {
    let _ = completion.clone().complete_with(move || Message::Recording(recording_viewer::Action::Wheel(generation, action)));
}
fn contains(rect: RECT, point: POINT) -> bool {
    (rect.left..rect.right).contains(&point.x) && (rect.top..rect.bottom).contains(&point.y)
}

type PlotBounds = (Vec<(Surface, RECT)>, Option<RECT>);

fn bounds(window: &IUIAutomationElement, filter: &IUIAutomationCondition, cache: &IUIAutomationCacheRequest) -> Result<PlotBounds> {
    let mut plots = Vec::new();
    let mut clip = None;
    // SAFETY: This MTA owns the UIA interfaces. The restricted condition returns only the chart borders and their scrolling viewport.
    unsafe {
        let items = window.FindAllBuildCache(TreeScope_Descendants, filter, cache)?;
        for i in 0..items.Length()? {
            let item = items.GetElement(i)?;
            if item.CachedIsOffscreen()?.as_bool() {
                continue;
            }
            let id = String::from_utf16_lossy(&item.CachedAutomationId()?);
            let rect = item.CachedBoundingRectangle()?;
            match id.as_str() {
                "tmr-recording-detail-scroll" => clip = Some(rect),
                "tmr-overview-selection" => plots.push((Surface::Overview, rect)),
                _ => plots.push((Surface::Detail, rect)),
            }
        }
    }
    Ok((plots, clip))
}
