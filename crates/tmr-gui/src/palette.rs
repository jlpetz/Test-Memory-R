//! The colour palette (TODO 7, the owner's note 1: colours are a setting): built-in defaults per light/dark, overridable from the
//! `colours` of the window's settings, `window.json` in TMR's settings folder (`settings.rs`, TODO 109), or from Settings → Appearance.
//! A missing file means the defaults, and a bad key or value goes in the errors list and that one colour keeps its default.
//!
//! `colours` holds a `"dark"` and/or a `"light"` object, each mapping a key below to a colour string, `"#RRGGBB"` or `"#AARRGGBB"` (alpha
//! first, as XAML writes it). Keys starting with `_` are ignored, so it can carry notes. Any key left out keeps its default.
//! `crates/tmr-gui/window.example.json` has every key at its default (a test keeps it so).
//!
//! | key               | used for                                                             |
//! |-------------------|----------------------------------------------------------------------|
//! | `window_background` | window surface and caption (transparent by default for Mica)       |
//! | `control_background` | fill for buttons and inputs                                        |
//! | `text_primary`    | most text (the title, table cells, error lines, card titles, CPU)    |
//! | `text_secondary`  | the info line, table headings, empty-state lines, chart axis labels, |
//! |                   | the chart's stage lines and their labels                             |
//! | `error`           | error bullets, a non-zero error count, the chart's error marks       |
//! | `critical`        | the "Failed" badge fill, the Stop button                             |
//! | `warning`         | the live feed missed its target cadence                              |
//! | `success`         | the "Passed" badge fill                                              |
//! | `neutral`         | the other badges' fill: Ready, Stopping, Interrupted, Not run        |
//! | `on_status`       | badge text, the Stop button's text                                   |
//! | `accent`          | the throughput line, selected tabs and active control values         |
//! | `chart_seal`      | the chart's line where the figures are the seal's work               |
//! | `chart_grid`      | the chart's gridlines, the header divider                            |
//! | `chart_series_1`  | current run in performance charts                                    |
//! | `chart_series_2`  | baseline run in performance charts                                   |
//! | `chart_series_3` through `chart_series_8` | six additional references                       |
//! | `card_background` | card fill                                                            |
//! | `card_stroke`     | card hairline border, the progress track's border                    |
//! | `stripe`          | alternate table rows                                                 |
//! | `progress_track`  | the progress bar's empty part                                        |
//! | `progress_fill`   | the progress bar's filled part                                       |
//! | `progress_text`   | the percentage drawn inside the progress bar                         |
//!
//! Defaults: text and cards are WinUI's Fluent values (TextFillColorPrimary etc.), so dark mode keeps WinUI's bright white primary text
//! (the owner's pick; egui's grey is `#8C8C8C` in dark, `#505050` in light, for anyone who wants it). `error` is egui 0.37's
//! `error_fg_color` (`#FF0000` in both schemes), the darker, richer red the owner chose over WinUI's critical red. The progress bar takes
//! egui's colours (track `extreme_bg_color`, fill `selection.bg_fill`, text `selection.stroke`).

use std::sync::LazyLock;

use windows_reactor::{Brush, Color};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Palette {
    pub window_background: Color,
    pub control_background: Color,
    pub text_primary: Color,
    pub text_secondary: Color,
    pub error: Color,
    pub critical: Color,
    pub warning: Color,
    pub success: Color,
    pub neutral: Color,
    pub on_status: Color,
    pub accent: Color,
    pub chart_seal: Color,
    pub chart_grid: Color,
    pub chart_transition: Color,
    pub chart_series_1: Color,
    pub chart_series_2: Color,
    pub chart_series_3: Color,
    pub chart_series_4: Color,
    pub chart_series_5: Color,
    pub chart_series_6: Color,
    pub chart_series_7: Color,
    pub chart_series_8: Color,
    pub card_background: Color,
    pub card_stroke: Color,
    pub stripe: Color,
    pub progress_track: Color,
    pub progress_fill: Color,
    pub progress_text: Color,
    /// A key explicitly set to its displayed default still overrides WinUI's system brush (including its accent).
    overrides: u32,
}

/// Picks one colour field out of a palette.
type Field = fn(&mut Palette) -> &mut Color;

/// Every key, in file order, with the field it sets.
pub const KEYS: &[(&str, Field)] = &[
    ("window_background", |p| &mut p.window_background),
    ("control_background", |p| &mut p.control_background),
    ("text_primary", |p| &mut p.text_primary),
    ("text_secondary", |p| &mut p.text_secondary),
    ("error", |p| &mut p.error),
    ("critical", |p| &mut p.critical),
    ("warning", |p| &mut p.warning),
    ("success", |p| &mut p.success),
    ("neutral", |p| &mut p.neutral),
    ("on_status", |p| &mut p.on_status),
    ("accent", |p| &mut p.accent),
    ("chart_seal", |p| &mut p.chart_seal),
    ("chart_grid", |p| &mut p.chart_grid),
    ("chart_transition", |p| &mut p.chart_transition),
    ("chart_series_1", |p| &mut p.chart_series_1),
    ("chart_series_2", |p| &mut p.chart_series_2),
    ("chart_series_3", |p| &mut p.chart_series_3),
    ("chart_series_4", |p| &mut p.chart_series_4),
    ("chart_series_5", |p| &mut p.chart_series_5),
    ("chart_series_6", |p| &mut p.chart_series_6),
    ("chart_series_7", |p| &mut p.chart_series_7),
    ("chart_series_8", |p| &mut p.chart_series_8),
    ("card_background", |p| &mut p.card_background),
    ("card_stroke", |p| &mut p.card_stroke),
    ("stripe", |p| &mut p.stripe),
    ("progress_track", |p| &mut p.progress_track),
    ("progress_fill", |p| &mut p.progress_fill),
    ("progress_text", |p| &mut p.progress_text),
];

const fn rgb(r: u8, g: u8, b: u8) -> Color {
    Color::rgb(r, g, b)
}

const fn argb(a: u8, r: u8, g: u8, b: u8) -> Color {
    Color::argb(a, r, g, b)
}

impl Palette {
    pub const DARK: Self = Self {
        window_background: argb(0, 0, 0, 0),
        control_background: argb(0x0F, 0xFF, 0xFF, 0xFF), // ControlFillColorDefault
        text_primary: rgb(0xFF, 0xFF, 0xFF),              // TextFillColorPrimary
        text_secondary: argb(0xC5, 0xFF, 0xFF, 0xFF),     // TextFillColorSecondary
        error: rgb(0xFF, 0x00, 0x00),                     // egui error_fg_color
        critical: rgb(0xFF, 0x99, 0xA4),                  // SystemFillColorCritical
        warning: rgb(0xFF, 0xB9, 0x00),
        success: rgb(0x6C, 0xCB, 0x5F), // SystemFillColorSuccess
        neutral: rgb(0x9D, 0x9D, 0x9D),
        on_status: rgb(0x00, 0x00, 0x00), // TextOnAccentFillColorPrimary
        accent: rgb(0x39, 0x87, 0xE5),
        // A violet, apart from the throughput's blue and the errors' red
        chart_seal: rgb(0xB1, 0x96, 0xE6),
        chart_grid: rgb(0x3D, 0x3D, 0x3D),
        chart_transition: rgb(0xDE, 0xAE, 0x73),
        chart_series_1: rgb(0x65, 0xB8, 0xF1),
        chart_series_2: rgb(0xF3, 0xAC, 0x63),
        chart_series_3: rgb(0x65, 0xC9, 0xAC),
        chart_series_4: rgb(0xBC, 0x9A, 0xE4),
        chart_series_5: rgb(0xFF, 0x63, 0x74),
        chart_series_6: rgb(0xAC, 0xDC, 0x5F),
        chart_series_7: rgb(0xB1, 0xB8, 0xC5),
        chart_series_8: rgb(0xFC, 0x8A, 0xCC),
        card_background: argb(0x0D, 0xFF, 0xFF, 0xFF), // CardBackgroundFillColorDefault
        card_stroke: argb(0x19, 0x00, 0x00, 0x00),     // CardStrokeColorDefault
        stripe: argb(0x0F, 0xFF, 0xFF, 0xFF),          // SubtleFillColorSecondary
        progress_track: rgb(0x0A, 0x0A, 0x0A),         // egui extreme_bg_color
        progress_fill: rgb(0x00, 0x5C, 0x80),          // egui selection.bg_fill
        progress_text: rgb(0xC0, 0xDE, 0xFF),          // egui selection.stroke
        overrides: 0,
    };

    pub const LIGHT: Self = Self {
        window_background: argb(0, 0, 0, 0),
        control_background: argb(0xB3, 0xFF, 0xFF, 0xFF),
        text_primary: argb(0xE4, 0x00, 0x00, 0x00),
        text_secondary: argb(0x9E, 0x00, 0x00, 0x00),
        error: rgb(0xFF, 0x00, 0x00),
        critical: rgb(0xC4, 0x2B, 0x1C),
        warning: rgb(0x9D, 0x5D, 0x00),
        success: rgb(0x0F, 0x7B, 0x0F),
        neutral: rgb(0x6E, 0x6E, 0x6E),
        on_status: rgb(0xFF, 0xFF, 0xFF),
        accent: rgb(0x2A, 0x78, 0xD6),
        chart_seal: rgb(0x6B, 0x4F, 0xBB),
        chart_grid: rgb(0xE3, 0xE3, 0xE3),
        chart_transition: rgb(0x85, 0x52, 0x16),
        chart_series_1: rgb(0x09, 0x68, 0xAA),
        chart_series_2: rgb(0xA9, 0x54, 0x0C),
        chart_series_3: rgb(0x02, 0x75, 0x5B),
        chart_series_4: rgb(0x76, 0x50, 0xAA),
        chart_series_5: rgb(0xA6, 0x2B, 0x3E),
        chart_series_6: rgb(0x44, 0x72, 0x0A),
        chart_series_7: rgb(0x41, 0x46, 0x53),
        chart_series_8: rgb(0x9E, 0x29, 0x74),
        card_background: argb(0xB3, 0xFF, 0xFF, 0xFF),
        card_stroke: argb(0x0F, 0x00, 0x00, 0x00),
        stripe: argb(0x09, 0x00, 0x00, 0x00),
        progress_track: rgb(0xFF, 0xFF, 0xFF),
        progress_fill: rgb(0x90, 0xD1, 0xFF),
        progress_text: rgb(0x00, 0x53, 0x7D),
        overrides: 0,
    };

    /// Stable order across reports, Compare and Appearance: current, baseline, then the six additional references.
    pub fn chart_series(&self) -> [Color; 8] {
        [
            self.chart_series_1, self.chart_series_2, self.chart_series_3, self.chart_series_4, self.chart_series_5, self.chart_series_6,
            self.chart_series_7, self.chart_series_8,
        ]
    }

    pub fn colour(&self, key: &str) -> Option<Color> {
        let (_, field) = KEYS.iter().find(|(name, _)| *name == key)?;
        let mut palette = *self;
        Some(*field(&mut palette))
    }

    pub fn is_overridden(&self, key: &str) -> bool {
        KEYS.iter().position(|(name, _)| *name == key).is_some_and(|index| self.overrides & (1 << index) != 0)
    }

    pub(crate) fn with_vibrance(mut self, level: u8) -> Self {
        if level != 0 {
            for colour in [
                &mut self.accent, &mut self.chart_seal, &mut self.chart_transition, &mut self.progress_fill, &mut self.chart_series_1,
                &mut self.chart_series_2, &mut self.chart_series_3, &mut self.chart_series_4, &mut self.chart_series_5,
                &mut self.chart_series_6, &mut self.chart_series_7, &mut self.chart_series_8,
            ] {
                *colour = vibrant(*colour, level);
            }
        }
        self
    }
}

/// Decode sRGB once. These 256 entries also give us the nearest representable channel when increasing saturation.
static LINEAR: LazyLock<[f64; 256]> = LazyLock::new(|| {
    std::array::from_fn(|i| {
        let value = i as f64 / 255.;
        if value <= 0.04045 { value / 12.92 } else { ((value + 0.055) / 1.055).powf(2.4) }
    })
});

pub(crate) fn luminance(colour: Color) -> f64 {
    0.2126 * LINEAR[usize::from(colour.r)] + 0.7152 * LINEAR[usize::from(colour.g)] + 0.0722 * LINEAR[usize::from(colour.b)]
}

/// Expand RGB away from its neutral at the same relative luminance. One common scale keeps channel proportions inside the sRGB gamut.
/// This preserves the skin's contrast on accent buttons, progress percentages and chart lines, up to 8-bit rounding.
pub(crate) fn vibrant(colour: Color, level: u8) -> Color {
    if level == 0 {
        return colour;
    }
    let [red, green, blue] = [colour.r, colour.g, colour.b].map(|v| LINEAR[usize::from(v)]);
    let neutral = luminance(colour);
    let min = red.min(green).min(blue);
    let max = red.max(green).max(blue);
    if min == max {
        return colour;
    }
    let scale = (1. + 1.5 * f64::from(level.min(100)) / 100.).min(neutral / (neutral - min)).min((1. - neutral) / (max - neutral));
    let encode = |channel| {
        let value = neutral + (channel - neutral) * scale;
        let upper = LINEAR.partition_point(|&x| x < value).clamp(1, 255);
        if value - LINEAR[upper - 1] < LINEAR[upper] - value { (upper - 1) as u8 } else { upper as u8 }
    };
    Color::argb(colour.a, encode(red), encode(green), encode(blue))
}

/// Composite a translucent colour over an opaque backdrop.
pub(crate) fn surface_over(colour: Color, opaque: Color) -> Color {
    let alpha = u32::from(colour.a);
    let blend = |front: u8, back: u8| ((u32::from(front) * alpha + u32::from(back) * (255 - alpha) + 127) / 255) as u8;
    Color::rgb(blend(colour.r, opaque.r), blend(colour.g, opaque.g), blend(colour.b, opaque.b))
}

/// Choose the higher of the black and white WCAG contrast ratios using linearised sRGB.
pub(crate) fn contrasting(colour: Color) -> Color {
    if luminance(colour) > 0.179 { Color::rgb(0, 0, 0) } else { Color::rgb(255, 255, 255) }
}

/// Shorthand for a solid brush from a palette colour.
pub fn brush(color: Color) -> Brush {
    Brush::Solid(color)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Palettes {
    pub light: Palette,
    pub dark: Palette,
}

impl Palettes {
    pub fn get(&self, dark: bool) -> &Palette {
        if dark { &self.dark } else { &self.light }
    }

    pub(crate) fn with_vibrance(self, level: u8) -> Self {
        Self { light: self.light.with_vibrance(level), dark: self.dark.with_vibrance(level) }
    }

    pub const DEFAULT: Self = Self { light: Palette::LIGHT, dark: Palette::DARK };

    /// `None` restores inheritance, including the native WinUI brush for roles that have one.
    pub fn set_colour(&mut self, dark: bool, key: &str, value: Option<Color>) {
        let Some((index, (_, field))) = KEYS.iter().enumerate().find(|(_, (name, _))| *name == key) else { return };
        let palette = if dark { &mut self.dark } else { &mut self.light };
        match value {
            Some(colour) => {
                palette.overrides |= 1 << index;
                *field(palette) = colour;
            }
            None => {
                palette.overrides &= !(1 << index);
                let mut default = *Self::DEFAULT.get(dark);
                *field(palette) = *field(&mut default);
            }
        }
    }

    /// The settings' `colours` over the defaults; what they get wrong into `problems`, each keeping its default
    pub fn parse(colours: &serde_json::Value, problems: &mut Vec<String>) -> Self {
        let mut palettes = Self::DEFAULT;
        let Some(root) = colours.as_object() else {
            problems.push("colours is not an object: the default colours".to_string());
            return palettes;
        };
        for (scheme, value) in root {
            let dark = match scheme.as_str() {
                "dark" => true,
                "light" => false,
                s if s.starts_with('_') => continue,
                s => {
                    problems.push(format!("colours.{s} is not a scheme (dark or light)"));
                    continue;
                }
            };
            let Some(entries) = value.as_object() else {
                problems.push(format!("colours.{scheme} is not an object"));
                continue;
            };
            for (key, value) in entries {
                if key.starts_with('_') {
                    continue;
                }
                if !KEYS.iter().any(|(k, _)| k == key) {
                    problems.push(format!("colours.{scheme}.{key} is not a colour key"));
                    continue;
                }
                match value.as_str().and_then(parse_colour) {
                    Some(colour) => palettes.set_colour(dark, key, Some(colour)),
                    None => problems.push(format!("colours.{scheme}.{key} = {value} is not #RRGGBB or #AARRGGBB")),
                }
            }
        }
        palettes
    }
}

/// `#RRGGBB` (opaque) or `#AARRGGBB`.
pub fn parse_colour(text: &str) -> Option<Color> {
    let hex = text.trim().strip_prefix('#')?;
    if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let byte = |i: usize| u8::from_str_radix(&hex[i..i + 2], 16).ok();
    match hex.len() {
        6 => Some(Color::rgb(byte(0)?, byte(2)?, byte(4)?)),
        8 => Some(Color::argb(byte(0)?, byte(2)?, byte(4)?, byte(6)?)),
        _ => None,
    }
}

/// What each key colours, for the example file (same order as `KEYS`).
#[cfg(test)]
const ABOUT: [&str; 28] = [
    "window and title bar background, transparent for the Windows backdrop",
    "button and input background",
    "most text: title, table cells, error lines, card titles, CPU name",
    "info line, table headings, empty-state lines, chart axis labels, the chart's stage lines and labels",
    "error bullets, a non-zero error count, the chart's error marks",
    "the 'Failed' badge fill, the Stop button",
    "a usable live feed with slower than expected updates",
    "the 'Passed' badge fill",
    "the other badges' fill: 'Ready', 'Stopping', 'Interrupted', 'Not run'",
    "badge text, the Stop button's text",
    "the throughput line, selected tabs, slider range and selected controls",
    "the chart's line where the figures are the seal's work",
    "the chart's gridlines, the header divider",
    "flight recorder test boundaries and their labels",
    "current run in performance charts",
    "baseline run in performance charts",
    "first additional chart reference",
    "second additional chart reference",
    "third additional chart reference",
    "fourth additional chart reference",
    "fifth additional chart reference",
    "sixth additional chart reference",
    "card fill",
    "card border, progress track border",
    "alternate table rows",
    "progress bar, empty part",
    "progress bar, filled part",
    "the percentage inside the progress bar",
];

pub fn format_colour(c: Color) -> String {
    if c.a == 0xFF { format!("#{:02X}{:02X}{:02X}", c.r, c.g, c.b) } else { format!("#{:02X}{:02X}{:02X}{:02X}", c.a, c.r, c.g, c.b) }
}

/// The example file's `colours`, as `window.example.json` nests it (`settings.rs`): every key at its default, and what it colours
#[cfg(test)]
pub(crate) fn example_colours() -> String {
    let mut out = String::from("{\n");
    out.push_str("    \"_note\": \"egui's grey text instead of WinUI's white: dark.text_primary #8C8C8C, light.text_primary #505050.\",\n");
    out.push_str("    \"_keys\": {\n");
    for (i, ((key, _), about)) in KEYS.iter().zip(ABOUT).enumerate() {
        let comma = if i + 1 < KEYS.len() { "," } else { "" };
        out.push_str(&format!("      \"{key}\": \"{about}\"{comma}\n"));
    }
    out.push_str("    },\n");
    for (name, palette, last) in [("dark", Palette::DARK, false), ("light", Palette::LIGHT, true)] {
        let mut palette = palette;
        out.push_str(&format!("    \"{name}\": {{\n"));
        for (i, (key, field)) in KEYS.iter().enumerate() {
            let comma = if i + 1 < KEYS.len() { "," } else { "" };
            let value = format_colour(*field(&mut palette));
            out.push_str(&format!("      \"{key}\": \"{value}\"{comma}\n"));
        }
        out.push_str(if last { "    }\n" } else { "    },\n" });
    }
    out.push_str("  }");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vibrance_preserves_alpha_luminance_and_semantic_colours() {
        let muted = Color::argb(128, 180, 155, 135);
        let boosted = vibrant(muted, 100);
        assert_eq!(vibrant(muted, 0), muted);
        assert_eq!(boosted.a, muted.a);
        assert!(boosted.r - boosted.b > muted.r - muted.b);
        assert!((luminance(muted) - luminance(boosted)).abs() < 0.003);
        let grey = Color::argb(36, 92, 92, 92);
        assert_eq!(vibrant(grey, 100), grey);
        assert_eq!(Palettes::DEFAULT.with_vibrance(0), Palettes::DEFAULT);
        for base in [Palette::LIGHT, Palette::DARK] {
            let effective = base.with_vibrance(100);
            assert_ne!(effective.accent, base.accent);
            assert_eq!(effective.overrides, base.overrides);
            assert_eq!(
                (effective.success, effective.critical, effective.error, effective.on_status),
                (base.success, base.critical, base.error, base.on_status)
            );
        }
    }

    /// The settings' colours replace the defaults key by key; a bad one keeps its default and is reported
    #[test]
    fn colours_override_key_by_key() {
        let mut problems = Vec::new();
        let colours = serde_json::json!({
            "_note": 1,
            "dark": {"text_primary": "#8C8C8C", "error": "#80FF0000", "accent": "blue", "nope": "#000000"},
            "dim": {}
        });
        let parsed = Palettes::parse(&colours, &mut problems);
        assert_eq!(parsed.dark.text_primary, Color::rgb(0x8C, 0x8C, 0x8C));
        assert_eq!(parsed.dark.error, Color::argb(0x80, 0xFF, 0, 0));
        assert_eq!((parsed.dark.accent, parsed.light), (Palette::DARK.accent, Palette::LIGHT));
        assert_eq!(problems, [
            "colours.dark.accent = \"blue\" is not #RRGGBB or #AARRGGBB",
            "colours.dark.nope is not a colour key",
            "colours.dim is not a scheme (dark or light)"
        ]);
        let mut problems = Vec::new();
        assert_eq!(Palettes::parse(&serde_json::json!([]), &mut problems).dark, Palette::DARK);
        assert_eq!(problems.len(), 1);
    }
}
