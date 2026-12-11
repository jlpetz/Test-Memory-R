//! DirectWrite's installed font families and its fixed-width classification for the Log, reports and timer.

use windows::Win32::Graphics::DirectWrite::{
    DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT_NORMAL, DWriteCreateFactory,
    IDWriteFactory, IDWriteFont1, IDWriteFontFamily,
};
use windows::core::{Interface, w};

#[derive(Default)]
pub(crate) struct Fonts {
    pub(super) all: Vec<String>,
    pub(super) mono: Vec<String>,
}

impl Fonts {
    pub(super) fn installed() -> Result<Self, String> {
        // SAFETY: DirectWrite returns an owned factory interface.
        let factory: IDWriteFactory = unsafe { DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED) }.map_err(|e| e.to_string())?;
        let mut collection = None;
        // SAFETY: the out parameter lives until the factory has written the owned collection.
        unsafe { factory.GetSystemFontCollection(&mut collection, false) }.map_err(|e| e.to_string())?;
        let collection = collection.ok_or("DirectWrite returned no system font collection")?;
        let mut fonts = Self::default();
        // SAFETY: the collection owns these family entries and the count comes from that same collection snapshot.
        for index in 0..unsafe { collection.GetFontFamilyCount() } {
            // SAFETY: index is inside the collection's reported range.
            let Ok(family) = (unsafe { collection.GetFontFamily(index) }) else { continue };
            let Some(name) = family_name(&family) else { continue };
            // SAFETY: the chosen regular face and IDWriteFont1 are owned references from this family.
            let regular =
                unsafe { family.GetFirstMatchingFont(DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL) };
            if let Ok(font) = regular.and_then(|f| f.cast::<IDWriteFont1>())
                // SAFETY: the queried IDWriteFont1 owns the regular font through this call.
                && unsafe { font.IsMonospacedFont() }.as_bool()
            {
                fonts.mono.push(name.clone());
            }
            fonts.all.push(name);
        }
        for names in [&mut fonts.all, &mut fonts.mono] {
            names.sort_by_cached_key(|name| name.to_lowercase());
            names.dedup();
        }
        Ok(fonts)
    }
}

fn family_name(family: &IDWriteFontFamily) -> Option<String> {
    // Use the same family identifier across UI languages. For fonts without an English name, the first name is the native one.
    // SAFETY: the strings interface is owned and GetString writes to a buffer sized from that same name, including its terminator.
    unsafe {
        let names = family.GetFamilyNames().ok()?;
        let mut index = 0;
        let mut exists = Default::default();
        names.FindLocaleName(w!("en-US"), &mut index, &mut exists).ok()?;
        let index = if exists.as_bool() { index } else { 0 };
        let length = names.GetStringLength(index).ok()? as usize;
        let mut buffer = vec![0; length + 1];
        names.GetString(index, &mut buffer).ok()?;
        String::from_utf16(&buffer[..length]).ok().filter(|s| !s.is_empty())
    }
}
