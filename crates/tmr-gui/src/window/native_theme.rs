//! WinUI's native templates share the named brushes in XamlControlsResources. Changing their colour in place also updates controls
//! already on screen, including the selected slider thumb under the pointer. The light and dark dictionaries have their own brushes.

use std::cell::{Cell, OnceCell, RefCell};
use std::collections::HashSet;
use std::ffi::c_void;
use std::time::{Duration, Instant};

use windows::Foundation::Collections::{IMap, IVector};
use windows::Foundation::IReference;
use windows::UI::Color as XamlColor;
use windows::UI::ViewManagement::{UIColorType, UISettings};
use windows::Win32::System::WinRT::RoGetActivationFactory;
use windows::core::{HRESULT, HSTRING, IInspectable, IInspectable_Vtbl, Interface, Result, RuntimeType, imp};
use windows_reactor::Color;

use super::appearance_style::{contrasting, preview_backdrop, surface_over};
use crate::palette::{Palette, Palettes, vibrant};

// The resource keys below supply the original brushes for Slider, SelectorBar, ToggleSwitch, RadioButton, TextBox and ComboBox.
// Work with the shared semantic keys once. Their template-specific StaticResource aliases reference the very same objects.
#[derive(Clone, Copy)]
pub(super) enum Role {
    Accent,
    OnAccent,
    Text,
    Muted,
    Surface,
    Card,
    Control,
    Hover,
    Pressed,
    Border,
}

impl Role {
    pub(super) fn colour(self, p: &Palette, dark: bool) -> Option<Color> {
        let window = surface_over(p.window_background, preview_backdrop(dark));
        let card = surface_over(p.card_background, window);
        let custom_surface = p.is_overridden("card_background") || p.is_overridden("window_background");
        let control = surface_over(p.control_background, card);
        let text = || {
            if p.is_overridden("text_primary") {
                Some(p.text_primary)
            } else if p.is_overridden("control_background") {
                Some(contrasting(control))
            } else {
                custom_surface.then(|| contrasting(card))
            }
        };
        let fill = || {
            if p.is_overridden("control_background") {
                Some(control)
            } else {
                (custom_surface || p.is_overridden("text_primary")).then(|| if custom_surface { card } else { contrasting(p.text_primary) })
            }
        };
        match self {
            Self::Accent => p.is_overridden("accent").then_some(p.accent),
            Self::OnAccent if p.is_overridden("on_status") => Some(p.on_status),
            Self::OnAccent => p.is_overridden("accent").then(|| contrasting(surface_over(p.accent, card))),
            Self::Text => text(),
            Self::Muted if p.is_overridden("text_secondary") => Some(p.text_secondary),
            Self::Muted => text(),
            Self::Surface => custom_surface.then_some(window),
            Self::Card => custom_surface.then_some(card),
            Self::Control => fill(),
            Self::Hover | Self::Pressed => fill().map(|fill| {
                let ink = text().unwrap_or_else(|| contrasting(fill));
                let opacity = if matches!(self, Self::Hover) { 18 } else { 32 };
                surface_over(Color::argb(opacity, ink.r, ink.g, ink.b), fill)
            }),
            Self::Border => p.is_overridden("card_stroke").then_some(p.card_stroke),
        }
    }
}

const RESOURCES: &[(Role, &[&str])] = &[
    (Role::Accent, &[
        "AccentFillColorDefaultBrush",
        // These have separate WinUI brush opacities for hover (0.9) and pressed (0.8). Keep them when changing Color.
        "AccentFillColorSecondaryBrush",
        "AccentFillColorTertiaryBrush",
        "AccentFillColorSelectedTextBackgroundBrush",
        "AccentTextFillColorPrimaryBrush",
        "AccentTextFillColorSecondaryBrush",
        "AccentTextFillColorTertiaryBrush",
    ]),
    (Role::OnAccent, &["TextOnAccentFillColorPrimaryBrush"]),
    (Role::Text, &["TextFillColorPrimaryBrush"]),
    (Role::Muted, &[
        "TextFillColorSecondaryBrush", "TextFillColorTertiaryBrush", "ControlStrongFillColorDefaultBrush",
        "ControlStrongStrokeColorDefaultBrush",
    ]),
    (Role::Surface, &["SolidBackgroundFillColorBaseBrush"]),
    (Role::Card, &[
        "LayerFillColorAltBrush", "CardBackgroundFillColorDefaultBrush", "CardBackgroundFillColorSecondaryBrush",
        "ComboBoxDropDownBackground", "ExpanderHeaderBackground", "ExpanderContentBackground",
    ]),
    (Role::Control, &[
        "ControlFillColorDefaultBrush", "ControlFillColorInputActiveBrush", "ControlSolidFillColorDefaultBrush",
        "ControlAltFillColorSecondaryBrush",
    ]),
    (Role::Hover, &["ControlFillColorSecondaryBrush", "ControlAltFillColorTertiaryBrush", "SubtleFillColorSecondaryBrush"]),
    (Role::Pressed, &["ControlFillColorTertiaryBrush", "ControlAltFillColorQuarternaryBrush", "SubtleFillColorTertiaryBrush"]),
    (Role::Border, &[
        "ControlStrokeColorDefaultBrush", "CardStrokeColorDefaultBrush", "SurfaceStrokeColorDefaultBrush", "SurfaceStrokeColorFlyoutBrush",
    ]),
];

#[derive(Default)]
pub(super) struct NativeTheme {
    applied: Cell<Option<(Palettes, u8)>>,
    brushes: RefCell<Vec<ThemeBrush>>,
    windows: OnceCell<Option<UISettings>>,
    revision: Cell<u64>,
    retry_at: Cell<Option<Instant>>,
}

impl NativeTheme {
    pub(super) fn apply(&self, source: &Palettes, high_contrast: bool, vibrance: u8) {
        let input = if high_contrast { (Palettes::DEFAULT, 0) } else { (*source, vibrance) };
        // After an accent override, our solid brushes no longer have XAML's original ThemeResource expression.
        // Continue to follow Windows' current accent shades when the skin inherits them.
        let revision = crate::placement::theme_revision();
        let system_changed = self.revision.replace(revision) != revision;
        let retry_due = self.retry_at.get().is_some_and(|at| Instant::now() >= at);
        if !system_changed && !retry_due && self.applied.get() == Some(input) {
            return;
        }
        let (source, vibrance) = input;
        let palettes = source.with_vibrance(vibrance);
        let mut brushes = self.brushes.borrow_mut();
        if brushes.is_empty() && (vibrance != 0 || source != Palettes::DEFAULT) {
            match theme_brushes() {
                Ok(loaded) => *brushes = loaded,
                Err(error) => {
                    if self.retry_at.get().is_none() {
                        log::warn!("Could not read WinUI theme resources: {error}");
                    }
                    self.retry_at.set(Some(Instant::now() + Duration::from_secs(5)));
                    self.applied.set(Some(input));
                    return;
                }
            }
        }
        let windows = (!brushes.is_empty()).then(|| self.windows.get_or_init(|| UISettings::new().ok()).as_ref()).flatten();
        let mut failed = false;
        for brush in brushes.iter_mut() {
            let colour = if vibrance != 0 && matches!(brush.role, Role::Accent) && !source.get(brush.dark).is_overridden("accent") {
                // Inherited native controls keep the hue selected in Windows, including subsequent system accent changes.
                brush.stock_accent(windows).map(|c| xaml_colour(vibrant(Color::argb(c.A, c.R, c.G, c.B), vibrance)))
            } else {
                brush.role.colour(palettes.get(brush.dark), brush.dark).map(xaml_colour)
            };
            if brush.applied == Ok(colour) && !(system_changed && brush.follow_windows && colour.is_none()) {
                continue;
            }
            if let Err(error) = brush.update(colour, windows) {
                if self.retry_at.get().is_none() {
                    log::warn!("Could not apply WinUI colour {}: {error}", brush.name);
                }
                brush.applied = Err(());
                failed = true;
            }
        }
        self.retry_at.set(failed.then(|| Instant::now() + Duration::from_secs(5)));
        self.applied.set(Some(input));
    }
}

struct ThemeBrush {
    name: &'static str,
    dark: bool,
    role: Role,
    brush: NativeBrush,
    // Ok(None) is WinUI's original; an interrupted setter must retry even if the owner switches back to the previous skin.
    applied: std::result::Result<Option<XamlColor>, ()>,
    follow_windows: bool,
}

impl ThemeBrush {
    fn stock_accent(&self, windows: Option<&UISettings>) -> Option<XamlColor> {
        let shade = match self.name {
            "AccentFillColorSelectedTextBackgroundBrush" => UIColorType::Accent,
            "AccentTextFillColorPrimaryBrush" | "AccentTextFillColorSecondaryBrush" => {
                if self.dark {
                    UIColorType::AccentLight3
                } else {
                    UIColorType::AccentDark2
                }
            }
            _ => {
                if self.dark {
                    UIColorType::AccentLight2
                } else {
                    UIColorType::AccentDark1
                }
            }
        };
        windows?.GetColorValue(shade).ok()
    }

    fn update(&mut self, colour: Option<XamlColor>, windows: Option<&UISettings>) -> Result<()> {
        let stock_accent = if colour.is_none() && self.follow_windows { self.stock_accent(windows) } else { None };
        self.brush.set(colour.or(stock_accent))?;
        self.follow_windows |= matches!(self.role, Role::Accent);
        self.applied = Ok(colour);
        Ok(())
    }
}

fn xaml_colour(c: Color) -> XamlColor {
    XamlColor { A: c.a, R: c.r, G: c.g, B: c.b }
}

type BrushMap = IMap<IInspectable, IInspectable>;
type ObjectGetter = unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> HRESULT;
type GetColour = unsafe extern "system" fn(*mut c_void, *mut XamlColor) -> HRESULT;
type PutColour = unsafe extern "system" fn(*mut c_void, XamlColor) -> HRESULT;

// Small projection of Microsoft.UI.Xaml.winmd. Each vtable prefix follows the order in the Windows App SDK metadata.
imp::define_interface!(ApplicationStatics, ApplicationStaticsVtbl, 0x4e0d09f5_4358_512c_a987_503b52848e95, inspectable);
#[repr(C)]
pub struct ApplicationStaticsVtbl {
    base: IInspectable_Vtbl,
    current: ObjectGetter,
}
imp::define_interface!(Application, ApplicationVtbl, 0x06a8f4e7_1146_55af_820d_ebd55643b021, inspectable);
#[repr(C)]
pub struct ApplicationVtbl {
    base: IInspectable_Vtbl,
    resources: ObjectGetter,
}
imp::define_interface!(Dictionary, DictionaryVtbl, 0x1b690975_a710_5783_a6e1_15836f6186c2, inspectable);
#[repr(C)]
pub struct DictionaryVtbl {
    base: IInspectable_Vtbl,
    source: usize,
    set_source: usize,
    merged: ObjectGetter,
    themes: ObjectGetter,
}
// IVector takes the ResourceDictionary runtime class (whose default interface is IResourceDictionary).
impl RuntimeType for Dictionary {
    const SIGNATURE: imp::ConstBuffer =
        imp::ConstBuffer::from_slice(b"rc(Microsoft.UI.Xaml.ResourceDictionary;").push_guid(&Self::IID).push_slice(b")");
}
imp::define_interface!(SolidBrush, SolidBrushVtbl, 0xb3865c31_37c8_55c1_8a72_d41c67642e2a, inspectable);
#[repr(C)]
pub struct SolidBrushVtbl {
    base: IInspectable_Vtbl,
    colour: GetColour,
    set_colour: PutColour,
}
imp::define_interface!(AcrylicBrush, AcrylicBrushVtbl, 0x3a8c760a_941f_58bc_a6d4_aa7a0dd1d036, inspectable);
#[repr(C)]
pub struct AcrylicBrushVtbl {
    base: IInspectable_Vtbl,
    tint: GetColour,
    set_tint: PutColour,
}
imp::define_interface!(CompositionBrush, CompositionBrushVtbl, 0xfeaead28_5cd0_5e58_bcea_8670f832aca9, inspectable);
#[repr(C)]
pub struct CompositionBrushVtbl {
    base: IInspectable_Vtbl,
    fallback: GetColour,
    set_fallback: PutColour,
}

/// The caller must pair the projected getter with its COM owner and the return type declared by that getter.
unsafe fn object<T: Interface>(owner: &impl Interface, get: ObjectGetter) -> Result<T> {
    let mut raw = std::ptr::null_mut();
    // SAFETY: The caller supplies the matching owner, getter and result type. The out pointer lives through the call.
    // A successful getter transfers one interface reference to from_abi.
    unsafe {
        get(owner.as_raw(), &mut raw).ok()?;
        imp::from_abi(raw)
    }
}

enum NativeBrush {
    Solid(SolidBrush, XamlColor),
    Acrylic { brush: AcrylicBrush, tint: XamlColor, base: CompositionBrush, fallback: XamlColor },
}

impl NativeBrush {
    fn read(value: &IInspectable) -> Result<Self> {
        let mut original = XamlColor::default();
        if let Ok(brush) = value.cast::<SolidBrush>() {
            // SAFETY: WinRT returned the solid brush's interface. The getter writes one Windows.UI.Color.
            unsafe { (brush.vtable().colour)(brush.as_raw(), &mut original).ok()? };
            return Ok(Self::Solid(brush, original));
        }
        let brush = value.cast::<AcrylicBrush>()?;
        let base = value.cast::<CompositionBrush>()?;
        let mut fallback = XamlColor::default();
        // SAFETY: both queried interfaces are held for these synchronous property reads.
        unsafe {
            (brush.vtable().tint)(brush.as_raw(), &mut original).ok()?;
            (base.vtable().fallback)(base.as_raw(), &mut fallback).ok()?;
        }
        Ok(Self::Acrylic { brush, tint: original, base, fallback })
    }

    fn set(&self, colour: Option<XamlColor>) -> Result<()> {
        // SAFETY: each setter belongs to its retained, UI-thread-owned brush interface. Colours are passed by value.
        unsafe {
            match self {
                Self::Solid(brush, original) => (brush.vtable().set_colour)(brush.as_raw(), colour.unwrap_or(*original)).ok(),
                Self::Acrylic { brush, tint, base, fallback } => {
                    (brush.vtable().set_tint)(brush.as_raw(), colour.unwrap_or(*tint)).ok()?;
                    (base.vtable().set_fallback)(base.as_raw(), colour.unwrap_or(*fallback)).ok()
                }
            }
        }
    }
}

fn theme_brushes() -> Result<Vec<ThemeBrush>> {
    let class = HSTRING::from("Microsoft.UI.Xaml.Application");
    // SAFETY: Reactor has initialized the current XAML application and its merged dictionaries on this UI thread.
    let factory: ApplicationStatics = unsafe { RoGetActivationFactory(&class)? };
    // SAFETY: IApplicationStatics::Current returns the default IApplication interface on this thread.
    let app: Application = unsafe { object(&factory, factory.vtable().current)? };
    // SAFETY: IApplication::Resources returns the application's IResourceDictionary.
    let resources: Dictionary = unsafe { object(&app, app.vtable().resources)? };
    // SAFETY: IResourceDictionary::MergedDictionaries returns an IVector of ResourceDictionary runtime objects.
    let merged: IVector<Dictionary> = unsafe { object(&resources, resources.vtable().merged)? };
    let mut result = Vec::new();
    for index in 0..merged.Size()? {
        let dict = merged.GetAt(index)?;
        // SAFETY: IResourceDictionary::ThemeDictionaries returns an IMap<IInspectable, IInspectable>.
        let themes: BrushMap = unsafe { object(&dict, dict.vtable().themes)? };
        for (dark, name) in [(false, "Light"), (true, "Default")] {
            let key = IReference::from(name);
            if !themes.HasKey(&key)? {
                continue;
            }
            let map = themes.Lookup(&key)?.cast::<BrushMap>()?;
            let mut seen = HashSet::new();
            for &(role, keys) in RESOURCES {
                for &name in keys {
                    let key = IReference::from(name);
                    if !map.HasKey(&key)? {
                        continue;
                    }
                    let value = map.Lookup(&key)?;
                    if !seen.insert(value.cast::<windows::core::IUnknown>()?.as_raw()) {
                        continue;
                    }
                    match NativeBrush::read(&value) {
                        Ok(brush) => result.push(ThemeBrush { name, dark, role, brush, applied: Ok(None), follow_windows: false }),
                        Err(error) => log::debug!("Skipping unsupported WinUI theme brush {name}: {error}"),
                    }
                }
            }
        }
    }
    if result.is_empty() {
        return Err(windows::Win32::Foundation::E_BOUNDS.into());
    }
    Ok(result)
}
