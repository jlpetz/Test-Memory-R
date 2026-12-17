//! The shared appearance of TMR's views. WinUI still owns control templates, focus cues and disabled states.

use std::ops::Deref;

use windows_reactor::{Border, Button, ButtonStyle, Color, ResourceOverrides, TextBlock, TextBox, View};

use super::native_theme::Role;
use crate::palette::{Palette, brush};
pub(super) use crate::palette::{contrasting, surface_over};
use crate::settings::Appearance;

#[derive(Clone, Copy)]
pub(crate) struct Style<'a> {
    pub(crate) appearance: &'a Appearance,
    pub(crate) palette: Palette,
    pub(crate) vibrance: u8,
    pub(crate) bar_labels_outside: bool,
    pub(crate) bar_edge_highlight: bool,
    dark: bool,
}

impl Deref for Style<'_> {
    type Target = Palette;

    fn deref(&self) -> &Palette {
        &self.palette
    }
}

impl<'a> Style<'a> {
    #[cfg(test)]
    pub(crate) fn new(appearance: &'a Appearance, dark: bool) -> Self {
        Self::with_vibrance(appearance, dark, 0)
    }

    pub(crate) fn with_vibrance(appearance: &'a Appearance, dark: bool, vibrance: u8) -> Self {
        let vibrance = vibrance.min(100);
        Self {
            appearance,
            palette: appearance.palettes.get(dark).with_vibrance(vibrance),
            vibrance,
            bar_labels_outside: appearance.bar_labels_outside,
            bar_edge_highlight: appearance.bar_edge_highlight,
            dark,
        }
    }

    pub(crate) fn with_bar_options(mut self, outside: Option<bool>, edge: Option<bool>) -> Self {
        self.bar_labels_outside = outside.unwrap_or(self.appearance.bar_labels_outside);
        self.bar_edge_highlight = edge.unwrap_or(self.appearance.bar_edge_highlight);
        self
    }

    pub(crate) fn bar_surface(self) -> Color {
        let window = surface_over(self.window_background, preview_backdrop(self.dark));
        let card = surface_over(self.card_background, window);
        surface_over(self.control_background, card)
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
                ButtonStyle::Default | ButtonStyle::Subtle => Role::Text.colour(&self.palette, self.dark),
                ButtonStyle::Accent => Role::OnAccent.colour(&self.palette, self.dark),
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bar_options_override_the_skin_independently() {
        let options = [None, Some(false), Some(true)];
        for (labels, highlight) in [(false, false), (false, true), (true, false), (true, true)] {
            let appearance = Appearance { bar_labels_outside: labels, bar_edge_highlight: highlight, ..Default::default() };
            let base = Style::new(&appearance, false);
            assert_eq!((base.bar_labels_outside, base.bar_edge_highlight), (labels, highlight));
            for outside in options {
                for edge in options {
                    let resolved = base.with_bar_options(outside, edge);
                    assert_eq!(
                        (resolved.bar_labels_outside, resolved.bar_edge_highlight),
                        (outside.unwrap_or(labels), edge.unwrap_or(highlight))
                    );
                    let inherited = resolved.with_bar_options(None, None);
                    assert_eq!((inherited.bar_labels_outside, inherited.bar_edge_highlight), (labels, highlight));
                }
            }
        }
    }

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
