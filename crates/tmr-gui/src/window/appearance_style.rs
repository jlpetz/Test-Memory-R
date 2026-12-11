//! The shared appearance of TMR's views. WinUI still owns control templates, focus cues and disabled states.

use std::ops::Deref;

use windows_reactor::{Border, Button, ButtonStyle, Color, ResourceOverrides, TextBlock, TextBox, ThemeBrush, View};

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

    /// A WinUI control with native foregrounds can be transparent over its parent. Keep its own theme behind it on a custom surface.
    /// Keep the wrapper even at defaults so changing a palette doesn't replace the control under the keyboard or pointer.
    pub(super) fn native_surface(self, content: impl Into<View>) -> Border {
        let surface = Border::new().content(content);
        if self.is_overridden("window_background") || self.is_overridden("card_background") {
            surface.background(ThemeBrush::SolidBackground)
        } else {
            surface
        }
    }

    pub(super) fn button(self, button: Button, label: impl AsRef<str>, style: ButtonStyle) -> Button {
        self.button_when(button, label, style, true)
    }

    /// Brush dictionaries affect a WinUI template when it is instantiated. Also set the enabled TextBlock foreground so an already
    /// mounted caption repaints while a colour is edited. Disabled captions inherit WinUI's disabled text colour.
    pub(super) fn button_when(self, button: Button, label: impl AsRef<str>, style: ButtonStyle, enabled: bool) -> Button {
        let (button, foreground) = self.styled_button(button, style);
        let text = self.label().text(label);
        let text = match foreground {
            Some(colour) if enabled => text.foreground(brush(colour)),
            _ => text,
        };
        button.is_enabled(enabled).content(text.text_wrapping(windows_reactor::TextWrapping::Wrap))
    }

    pub(super) fn button_base(self, button: Button, style: ButtonStyle) -> Button {
        self.styled_button(button, style).0
    }

    fn styled_button(self, button: Button, style: ButtonStyle) -> (Button, Option<Color>) {
        let button = button.style(style);
        let (prefix, mut fill, mut foreground) = match style {
            ButtonStyle::Default => (
                "Button",
                self.is_overridden("control_background").then_some(self.control_background),
                self.is_overridden("text_primary").then_some(self.text_primary),
            ),
            ButtonStyle::Accent => (
                "AccentButton",
                self.is_overridden("accent").then_some(self.accent),
                self.is_overridden("on_status").then_some(self.on_status),
            ),
            ButtonStyle::Subtle => ("SubtleButton", None, self.is_overridden("text_primary").then_some(self.text_primary)),
            _ => return (button, None),
        };
        if style != ButtonStyle::Subtle {
            // Changing just one side mustn't leave the user with, for example, black writing on their new black buttons.
            match (fill, foreground) {
                (Some(colour), None) => {
                    let backdrop = surface_over(self.card_background, surface_over(self.window_background, preview_backdrop(self.dark)));
                    foreground = Some(contrasting(surface_over(colour, backdrop)));
                }
                (None, Some(colour)) => fill = Some(contrasting(colour)),
                _ => {}
            }
        }
        let border = (style != ButtonStyle::Subtle && self.is_overridden("card_stroke")).then_some(self.card_stroke);
        (button_colours(button, prefix, fill, foreground, border), foreground)
    }

    pub(super) fn stop_button(self, button: Button, label: impl AsRef<str>) -> Button {
        let text =
            if self.is_overridden("critical") && !self.is_overridden("on_status") { contrasting(self.critical) } else { self.on_status };
        button_colours(button, "Button", Some(self.critical), Some(text), Some(self.critical))
            .content(self.label().text(label).foreground(brush(text)))
    }

    pub(super) fn field(self, mut input: TextBox) -> TextBox {
        // Reactor exposes the input background but not its matching text, placeholder or selection foregrounds.
        // Place this control on native_surface and retain WinUI's matching input brushes in every interaction state.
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
fn contrasting(colour: Color) -> Color {
    let linear = |byte: u8| {
        let value = f64::from(byte) / 255.;
        if value <= 0.04045 { value / 12.92 } else { ((value + 0.055) / 1.055).powf(2.4) }
    };
    let luminance = 0.2126 * linear(colour.r) + 0.7152 * linear(colour.g) + 0.0722 * linear(colour.b);
    if luminance > 0.179 { Color::rgb(0, 0, 0) } else { Color::rgb(255, 255, 255) }
}

fn button_colours(mut button: Button, prefix: &str, fill: Option<Color>, foreground: Option<Color>, border: Option<Color>) -> Button {
    if fill.is_none() && foreground.is_none() && border.is_none() {
        return button;
    }
    let mut resources = ResourceOverrides::new();
    if let Some(colour) = fill {
        // A local Background also repaints already-mounted controls. Pointer and pressed states draw their own template brushes.
        button = button.background(brush(colour));
        let shade = |n: u16| {
            let channel = |value: u8| (u16::from(value) * n / 100) as u8;
            Color::argb(colour.a, channel(colour.r), channel(colour.g), channel(colour.b))
        };
        resources = resources
            .set(format!("{prefix}Background"), colour)
            .set(format!("{prefix}BackgroundPointerOver"), shade(90))
            .set(format!("{prefix}BackgroundPressed"), shade(80));
    }
    if let Some(colour) = foreground {
        for suffix in ["Foreground", "ForegroundPointerOver", "ForegroundPressed"] {
            resources = resources.set(format!("{prefix}{suffix}"), colour);
        }
    }
    if let Some(colour) = border {
        for suffix in ["BorderBrush", "BorderBrushPointerOver", "BorderBrushPressed"] {
            resources = resources.set(format!("{prefix}{suffix}"), colour);
        }
    }
    button.resource_overrides(resources)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn appearance_preserves_native_input_text_and_background_as_a_pair() {
        let mut appearance = Appearance::default();
        let black = Color::rgb(0, 0, 0);
        appearance.palettes.set_colour(false, "window_background", Some(black));
        appearance.palettes.set_colour(false, "control_background", Some(black));
        let style = Style::new(&appearance, false);
        let expected = Border::new().content(TextBox::new()).background(ThemeBrush::SolidBackground);
        assert_eq!(style.native_surface(style.field(TextBox::new())), expected);
        assert_eq!(contrasting(surface_over(Color::argb(240, 0, 0, 0), Color::rgb(255, 255, 255))), Color::rgb(255, 255, 255));
        assert_eq!(contrasting(surface_over(Color::transparent(), Color::rgb(255, 255, 255))), black);
    }
}
