//! Window-scoped WinAppSDK pointer input for Reactor 0.101 (TODO 142). All registrations live on the XAML UI thread.
//! ABI prefixes below correspond to Microsoft.UI.winmd in Microsoft.WindowsAppRuntime.2 2.7.2.0. Inspect them with the SDK's
//! `cppwinrt -in <runtime>/Microsoft.UI.winmd -ref <runtime> -ref sdk -out <temp>`, in impl/Microsoft.UI.{Content,Input}.0.h.

use std::ffi::c_void;
use std::marker::PhantomData;
use std::rc::Rc;

use windows::Foundation::{Point, TypedEventHandler};
use windows::Win32::Foundation::{ERROR_NOT_FOUND, ERROR_PROC_NOT_FOUND, HWND};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows::Win32::System::WinRT::RoGetActivationFactory;
use windows::core::{Array, Error, HRESULT, HSTRING, IInspectable_Vtbl, Interface, Result, RuntimeType, imp, s, w};

type ObjectGetter = unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> HRESULT;

imp::define_interface!(IslandStatics, IslandStaticsVtbl, 0x7b9eb7cc_8c43_5e0a_ab23_ab48628fd223, inspectable);
#[repr(C)]
pub struct IslandStaticsVtbl {
    base: IInspectable_Vtbl,
    create_and_find_for_compositor: [usize; 2],
    find_for_thread: unsafe extern "system" fn(*mut c_void, *mut u32, *mut *mut Option<Island>) -> HRESULT,
}
imp::define_interface!(Island, IslandVtbl, 0x5b2504ba_361c_50aa_bd6e_4122c6d93889, inspectable);
#[repr(C)]
pub struct IslandVtbl {
    base: IInspectable_Vtbl,
    through_dispatcher_queue: [usize; 6],
    environment: ObjectGetter,
}
imp::define_interface!(Environment, EnvironmentVtbl, 0xc334236d_da88_566d_811d_74aef2eba978, inspectable);
#[repr(C)]
pub struct EnvironmentVtbl {
    base: IInspectable_Vtbl,
    window_id: unsafe extern "system" fn(*mut c_void, *mut u64) -> HRESULT,
}
imp::define_interface!(SourceStatics, SourceStaticsVtbl, 0xe8a19fd1_a914_533f_9b0f_6bf0065e6781, inspectable);
#[repr(C)]
pub struct SourceStaticsVtbl {
    base: IInspectable_Vtbl,
    for_island: unsafe extern "system" fn(*mut c_void, *mut c_void, *mut *mut c_void) -> HRESULT,
}
imp::define_interface!(Source, SourceVtbl, 0x6a6c2764_c3f4_5be5_8447_c9a98766c240, inspectable);
#[repr(C)]
pub struct SourceVtbl {
    base: IInspectable_Vtbl,
    through_pointer_routed_to: [usize; 21],
    add_wheel: unsafe extern "system" fn(*mut c_void, *mut c_void, *mut i64) -> HRESULT,
    remove_wheel: unsafe extern "system" fn(*mut c_void, i64) -> HRESULT,
}
imp::define_interface!(Args, ArgsVtbl, 0x865b188c_2ed5_5df8_829f_ac0701d5c51a, inspectable);
#[repr(C)]
pub struct ArgsVtbl {
    base: IInspectable_Vtbl,
    current_point: ObjectGetter,
    handled_properties: [usize; 2],
    modifiers: unsafe extern "system" fn(*mut c_void, *mut u32) -> HRESULT,
}
imp::define_interface!(PointerPoint, PointerPointVtbl, 0x0d430ee6_252c_59a4_b2a2_d44264dc6a40, inspectable);
#[repr(C)]
pub struct PointerPointVtbl {
    base: IInspectable_Vtbl,
    through_pointer_id: [usize; 4],
    position: unsafe extern "system" fn(*mut c_void, *mut Point) -> HRESULT,
    properties: ObjectGetter,
}
imp::define_interface!(Properties, PropertiesVtbl, 0xd760ed77_4b10_57a5_b3cc_d9bf3413e996, inspectable);
#[repr(C)]
pub struct PropertiesVtbl {
    base: IInspectable_Vtbl,
    through_is_eraser: [usize; 4],
    horizontal: unsafe extern "system" fn(*mut c_void, *mut bool) -> HRESULT,
    through_xbutton2: [usize; 8],
    wheel_delta: unsafe extern "system" fn(*mut c_void, *mut i32) -> HRESULT,
}

// TypedEventHandler's IID uses the two runtime classes. Their default interfaces above own each ABI reference.
impl RuntimeType for Source {
    const SIGNATURE: imp::ConstBuffer =
        imp::ConstBuffer::from_slice(b"rc(Microsoft.UI.Input.InputPointerSource;").push_guid(&Self::IID).push_slice(b")");
}
impl RuntimeType for Args {
    const SIGNATURE: imp::ConstBuffer =
        imp::ConstBuffer::from_slice(b"rc(Microsoft.UI.Input.PointerEventArgs;").push_guid(&Self::IID).push_slice(b")");
}

unsafe fn object<T: Interface>(owner: &impl Interface, get: ObjectGetter) -> Result<T> {
    let mut raw = std::ptr::null_mut();
    // SAFETY: The caller pairs the owner's getter with its declared return interface. Success transfers one COM reference.
    unsafe {
        get(owner.as_raw(), &mut raw).ok()?;
        imp::from_abi(raw)
    }
}

pub(super) struct Subscription {
    tokens: Vec<(Source, i64)>,
    thread: PhantomData<Rc<()>>,
}

impl Drop for Subscription {
    fn drop(&mut self) {
        for (source, token) in &self.tokens {
            // SAFETY: Tokens are revoked once, on the thread and source where the WinRT event was registered.
            let _ = unsafe { (source.vtable().remove_wheel)(source.as_raw(), *token) };
        }
    }
}

fn wheel(args: &Args, on_wheel: &impl Fn(f64, f64, i32)) -> Result<()> {
    let mut modifiers = 0;
    // SAFETY: The event owns Args through this callback. All getters below use their declared types and stack-local out parameters.
    unsafe {
        (args.vtable().modifiers)(args.as_raw(), &mut modifiers).ok()?;
        if modifiers & 1 == 0 {
            return Ok(());
        } // Windows.System.VirtualKeyModifiers.Control
        let point: PointerPoint = object(args, args.vtable().current_point)?;
        let properties: Properties = object(&point, point.vtable().properties)?;
        let mut horizontal = false;
        (properties.vtable().horizontal)(properties.as_raw(), &mut horizontal).ok()?;
        if horizontal {
            return Ok(());
        }
        let mut delta = 0;
        (properties.vtable().wheel_delta)(properties.as_raw(), &mut delta).ok()?;
        let mut position = Point::default();
        (point.vtable().position)(point.as_raw(), &mut position).ok()?;
        if delta != 0 {
            on_wheel(position.X.into(), position.Y.into(), delta);
        }
    }
    Ok(())
}

fn window_id(owner: usize) -> Result<u64> {
    type GetWindowId = unsafe extern "system" fn(HWND, *mut u64) -> HRESULT;
    // Microsoft.UI.Interop.h resolves this export for GetWindowIdFromWindow. Reactor's active XAML host holds the runtime loaded.
    // SAFETY: Use only the resident module. The documented ABI accepts the borrowed HWND and writes one WindowId.Value.
    unsafe {
        let module = GetModuleHandleW(w!("Microsoft.Internal.FrameworkUdk.dll"))?;
        let entry =
            GetProcAddress(module, s!("Windowing_GetWindowIdFromWindow")).ok_or_else(|| Error::from(ERROR_PROC_NOT_FOUND.to_hresult()))?;
        let convert = std::mem::transmute::<unsafe extern "system" fn() -> isize, GetWindowId>(entry);
        let mut id = 0;
        convert(HWND(owner as *mut c_void), &mut id).ok()?;
        Ok(id)
    }
}

pub(super) fn subscribe(owner: usize, on_wheel: impl Fn(f64, f64, i32) + Send + Sync + 'static) -> Result<Subscription> {
    let owner = window_id(owner)?;
    let mut registration = Subscription { tokens: Vec::new(), thread: PhantomData };
    let handler = TypedEventHandler::<Source, Args>::new(move |_, args| wheel(args.ok()?, &on_wheel));
    // SAFETY: Reactor initialized WinAppSDK on this UI thread. WinRT queries each runtime class for the specified statics IID.
    let factory: IslandStatics = unsafe { RoGetActivationFactory(&HSTRING::from("Microsoft.UI.Content.ContentIsland"))? };
    // SAFETY: The same initialized UI thread requests the InputPointerSource statics. The class name lives through the call.
    let sources: SourceStatics = unsafe { RoGetActivationFactory(&HSTRING::from("Microsoft.UI.Input.InputPointerSource"))? };
    let mut count = 0;
    let mut data = std::ptr::null_mut();
    // SAFETY: WinRT allocates an array of default IContentIsland references with CoTaskMemAlloc. Array takes ownership of all of it.
    let islands = unsafe {
        (factory.vtable().find_for_thread)(factory.as_raw(), &mut count, &mut data).ok()?;
        Array::<Island>::from_raw_parts(data, count)
    };
    for island in islands.iter().flatten() {
        // SAFETY: Each owned island supplies its environment and its matching input source. WindowId stores one u64.
        unsafe {
            let env: Environment = object(island, island.vtable().environment)?;
            let mut id = 0;
            (env.vtable().window_id)(env.as_raw(), &mut id).ok()?;
            if id != owner {
                continue;
            }
            let mut raw = std::ptr::null_mut();
            (sources.vtable().for_island)(sources.as_raw(), island.as_raw(), &mut raw).ok()?;
            let source: Source = imp::from_abi(raw)?;
            let mut token = 0;
            // WinRT retains the delegate until removed. Its closure owns on_wheel for that same lifetime.
            (source.vtable().add_wheel)(source.as_raw(), handler.as_raw(), &mut token).ok()?;
            registration.tokens.push((source, token));
        }
    }
    if registration.tokens.is_empty() {
        return Err(Error::new(ERROR_NOT_FOUND.to_hresult(), "No content island is attached to the recording window"));
    }
    Ok(registration)
}
