//! The active Windows App Runtime reports its own version after Reactor has bootstrapped the GUI.

use std::ffi::c_void;

use windows::ApplicationModel::PackageVersion;
use windows::Win32::System::WinRT::RoGetActivationFactory;
use windows::core::{HRESULT, HSTRING, IInspectable_Vtbl, Interface};

// IRuntimeInfoStatics from Microsoft.Windows.ApplicationModel.WindowsAppRuntime.winmd.
// https://github.com/microsoft/WindowsAppSDK/blob/main/dev/VersionInfo/VersionInfo.idl
windows::core::imp::define_interface!(IRuntimeInfoStatics, RuntimeInfoStaticsVtbl, 0xe5cb9549_8951_590e_a753_8f281cd77ab5, inspectable);

#[repr(C)]
pub struct RuntimeInfoStaticsVtbl {
    base: IInspectable_Vtbl,
    get_version: unsafe extern "system" fn(*mut c_void, *mut PackageVersion) -> HRESULT,
    get_as_string: unsafe extern "system" fn(*mut c_void, *mut HSTRING) -> HRESULT,
}

pub(crate) fn windows_app_runtime_version() -> Option<String> {
    let class = HSTRING::from("Microsoft.Windows.ApplicationModel.WindowsAppRuntime.RuntimeInfo");
    // SAFETY: Reactor initialized WinRT on this thread and registered the package in the process graph.
    let factory: IRuntimeInfoStatics = unsafe { RoGetActivationFactory(&class) }.ok()?;
    let mut version = HSTRING::new();
    // SAFETY: The queried IID identifies this vtable. The getter writes an owned HSTRING into the empty output.
    if unsafe { (factory.vtable().get_as_string)(factory.as_raw(), &mut version) }.is_err() {
        return None;
    }
    (!version.is_empty()).then(|| version.to_string_lossy())
}
