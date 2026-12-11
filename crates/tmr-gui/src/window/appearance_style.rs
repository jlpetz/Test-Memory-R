//! The shared appearance of TMR's views. WinUI still owns control templates, focus cues and disabled states.

use std::ops::Deref;

use windows_reactor::{Border, Button, ButtonStyle, Color, ResourceOverrides, TextBlock, TextBox, View};

use super::native_theme::Role;
use crate::palette::{Palette, brush};
use crate::settings::Appearance;

#[derive(Clone, Copy)]
pub(crate) struct Style<'a> {
    pub(crate) appearance: &'a Appearance,
    pub(crate) palette: &'a Palette,
    dark: bool,
}

impl Deref for Style<'_> {
    type Target = Palette;

    fn deref(&self) -> &Palette {
        self.palette
    }
}

impl<'a> Style<'a> {
    pub(crate) fn new(appearance: &'a Appearance, dark: bool) -> Self {
        Self { appearance, palette: appearance.palettes.get(dark), dark }
    }

    pub(super) fn caption_colours(self) -> Option<(Color, Color)> {
        if !self.is_overridden("window_background") && !self.is_overridden("text_primary") {
            return None;
        }
        // DWM takes opaque colours. Resolve alpha against the same neutral backdrop as the Appearance preview.
        let background = surface_over(self.window_background, preview_backdrop(self.dark));
        let text = if self.is_overridden("text_primary") { surface_over(self.text_primary, background) } else { contrasting(background) };
        Some((background, text))
    }

    pub(crate) fn text(self) -> TextBlock {
        self.text_at(14.)
    }

    /// Existing heading, caption and table sizes keep their proportions as the reader adjusts general text.
    pub(crate) fn text_at(self, base_size: f64) -> TextBlock {
        TextBlock::new()
            .font_family(self.appearance.ui_family())
            .font_size(base_size * self.appearance.ui_size / 14.)
            .foreground(brush(self.text_primary))
    }

    /// Contents of buttons and links inherit the foreground chosen by their native visual state.
    pub(super) fn label(self) -> TextBlock {
        TextBlock::new().font_family(self.appearance.ui_family()).font_size(self.appearance.ui_size)
    }

    pub(super) fn mono(self, block: TextBlock, size: f64) -> TextBlock {
        block.font_family(self.appearance.mono_family()).font_size(size)
    }

    /// Dialogs have their own host, outside the main window's painted background. Match the window/card layers behind their content.
    pub(super) fn surface(self, content: impl Into<View>) -> View {
        Border::new()
            .background(brush(self.window_background))
            .content(Border::new().background(brush(self.card_background)).content(content))
            .into()
    }

    /// Preserve the wrapper's layout while native controls share the surrounding skin and WinUI theme brushes.
    pub(super) fn native_surface(self, content: impl Into<View>) -> Border {
        Border::new().content(content)
    }

    pub(super) fn button(self, button: Button, label: impl AsRef<str>, style: ButtonStyle) -> Button {
        self.button_when(button, label, style, true)
    }

    pub(super) fn button_when(self, button: Button, label: impl AsRef<str>, style: ButtonStyle, enabled: bool) -> Button {
        let mut caption = self.label().text(label).text_wrapping(windows_reactor::TextWrapping::Wrap);
        if enabled && !crate::placement::high_contrast() {
            let colour = match style {
                ButtonStyle::Default | ButtonStyle::Subtle => Role::Text.colour(self.palette, self.dark),
                ButtonStyle::Accent => Role::OnAccent.colour(self.palette, self.dark),
                _ => None,
            };
            if let Some(colour) = colour {
                caption = caption.foreground(brush(colour));
            }
        }
        button.style(style).is_enabled(enabled).content(caption)
    }

    pub(super) fn stop_button(self, button: Button, label: impl AsRef<str>) -> Button {
        let text =
            if self.is_overridden("critical") && !self.is_overridden("on_status") { contrasting(self.critical) } else { self.on_status };
        let fill = self.critical;
        let shade = |n: u16| {
            let channel = |value| (u16::from(value) * n / 100) as u8;
            Color::argb(fill.a, channel(fill.r), channel(fill.g), channel(fill.b))
        };
        let resources = ResourceOverrides::new()
            .set("ButtonBackgroundPointerOver", shade(90))
            .set("ButtonBackgroundPressed", shade(80))
            .set("ButtonBorderBrush", fill)
            .set("ButtonBorderBrushPointerOver", fill)
            .set("ButtonBorderBrushPressed", fill);
        button.background(brush(fill)).resource_overrides(resources).content(self.label().text(label).foreground(brush(text)))
    }

    pub(super) fn field(self, mut input: TextBox) -> TextBox {
        // Native text, placeholder and selection brushes come from the same app theme as the other input controls.
        if self.is_overridden("card_stroke") {
            input = input.border_brush(brush(self.card_stroke));
        }
        input
    }
}

pub(super) fn preview_backdrop(dark: bool) -> Color {
    if dark { Color::rgb(32, 32, 32) } else { Color::rgb(243, 243, 243) }
}

/// Composite a translucent surface onto an opaque backdrop.
pub(super) fn surface_over(colour: Color, opaque: Color) -> Color {
    let alpha = u32::from(colour.a);
    let blend = |front: u8, back: u8| ((u32::from(front) * alpha + u32::from(back) * (255 - alpha) + 127) / 255) as u8;
    Color::rgb(blend(colour.r, opaque.r), blend(colour.g, opaque.g), blend(colour.b, opaque.b))
}

/// Choose the higher of the black and white WCAG contrast ratios using linearised sRGB.
pub(super) fn contrasting(colour: Color) -> Color {
    let linear = |byte: u8| {
        let value = f64::from(byte) / 255.;
        if value <= 0.04045 { value / 12.92 } else { ((value + 0.055) / 1.055).powf(2.4) }
    };
    let luminance = 0.2126 * linear(colour.r) + 0.7152 * linear(colour.g) + 0.0722 * linear(colour.b);
    if luminance > 0.179 { Color::rgb(0, 0, 0) } else { Color::rgb(255, 255, 255) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn caption_follows_the_active_skin_and_resolves_partial_overrides() {
        let mut appearance = Appearance::default();
        assert_eq!(Style::new(&appearance, false).caption_colours(), None);
        let black = Color::rgb(0, 0, 0);
        appearance.palettes.set_colour(false, "window_background", Some(black));
        assert_eq!(Style::new(&appearance, false).caption_colours(), Some((black, Color::rgb(255, 255, 255))));
        assert_eq!(Style::new(&appearance, true).caption_colours(), None);
        appearance.palettes.set_colour(false, "text_primary", Some(Color::argb(128, 222, 160, 80)));
        assert_eq!(Style::new(&appearance, false).caption_colours(), Some((black, Color::rgb(111, 80, 40))));
    }

    #[test]
    fn native_input_shows_its_parent_surface_through_its_transparent_wrapper() {
        let mut appearance = Appearance::default();
        let black = Color::rgb(0, 0, 0);
        appearance.palettes.set_colour(false, "window_background", Some(black));
        appearance.palettes.set_colour(false, "control_background", Some(black));
        let style = Style::new(&appearance, false);
        let expected = Border::new().content(TextBox::new());
        assert_eq!(style.native_surface(style.field(TextBox::new())), expected);
        assert_eq!(contrasting(surface_over(Color::argb(240, 0, 0, 0), Color::rgb(255, 255, 255))), Color::rgb(255, 255, 255));
        assert_eq!(contrasting(surface_over(Color::transparent(), Color::rgb(255, 255, 255))), black);
    }
}
