//! Built-in skins use paired light/dark palettes so that General's Windows theme choice still applies.
//! The colour inspiration for Mint, Ember and Retro is ZenTimings' DarkMint, BurntOrange and RetroWave respectively.

use std::sync::LazyLock;

use windows_reactor::Color;

use super::Appearance;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Skin {
    #[default]
    Custom,
    Default,
    Mint,
    Ember,
    Retro,
}

impl Skin {
    pub(crate) const ALL: [Self; 5] = [Self::Custom, Self::Default, Self::Mint, Self::Ember, Self::Retro];

    pub(crate) fn id(self) -> &'static str {
        match self {
            Self::Custom => "custom",
            Self::Default => "default",
            Self::Mint => "mint",
            Self::Ember => "ember",
            Self::Retro => "retro",
        }
    }

    pub(crate) fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|skin| skin.id() == id)
    }

    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Custom => "Custom",
            Self::Default => "TMR Default",
            Self::Mint => "Mint",
            Self::Ember => "Ember",
            Self::Retro => "Retro",
        }
    }

    pub(crate) fn appearance(self) -> Option<&'static Appearance> {
        static DEFAULT: LazyLock<Appearance> = LazyLock::new(Appearance::default);
        static MINT: LazyLock<Appearance> = LazyLock::new(|| themed(MINT_COLOURS));
        static EMBER: LazyLock<Appearance> = LazyLock::new(|| themed(EMBER_COLOURS));
        static RETRO: LazyLock<Appearance> = LazyLock::new(|| themed(RETRO_COLOURS));
        match self {
            Self::Custom => None,
            Self::Default => Some(&DEFAULT),
            Self::Mint => Some(&MINT),
            Self::Ember => Some(&EMBER),
            Self::Retro => Some(&RETRO),
        }
    }
}

/// Each row is (role, light RGB, dark RGB). Keep run verdicts recognisable across all three skins.
type ColourPair = (&'static str, u32, u32);

#[rustfmt::skip]
const STATUS: &[ColourPair] = &[
    ("error",     0xA62037, 0xFF8995),
    ("critical",  0xA33241, 0xF5979E),
    ("success",   0x19663D, 0x73CE91),
    ("neutral",   0x515C69, 0xA9ACBA),
    ("on_status", 0xFFFFFF, 0x17141C),
];

#[rustfmt::skip]
const MINT_COLOURS: &[ColourPair] = &[
    ("window_background",  0xE8F1EC, 0x1F2029),
    ("card_background",    0xF5FAF7, 0x2A2B37),
    ("control_background", 0xD8E8DF, 0x353C43),
    ("text_primary",       0x193A30, 0xD1D4C9),
    ("text_secondary",     0x3B5B50, 0xACC3B4),
    ("accent",             0x216844, 0x7CCAA2),
    ("chart_seal",         0x5945A5, 0xADAAF7),
    ("chart_grid",         0xB3C9BD, 0x49545A),
    ("card_stroke",        0x91B1A2, 0x55635F),
    ("stripe",             0xE4F0E9, 0x2F333C),
    ("progress_track",     0xF0F7F3, 0x1B2325),
    ("progress_fill",      0xA5CCB5, 0x35644F),
    ("progress_text",      0x17372B, 0xEEFBF3),
];

#[rustfmt::skip]
const EMBER_COLOURS: &[ColourPair] = &[
    ("window_background",  0xF5EBE3, 0x25171E),
    ("card_background",    0xFFF8F1, 0x33232B),
    ("control_background", 0xF2E1D2, 0x49313B),
    ("text_primary",       0x442A24, 0xF0C6AC),
    ("text_secondary",     0x69483B, 0xD3A892),
    ("accent",             0x994438, 0xD98B7C),
    ("chart_seal",         0x21696F, 0x73CCC2),
    ("chart_grid",         0xD4BBAD, 0x59414B),
    ("card_stroke",        0xB4998A, 0x745564),
    ("stripe",             0xF6E9DD, 0x3A2932),
    ("progress_track",     0xF9F0E8, 0x2F1C24),
    ("progress_fill",      0xE7B7A3, 0x704144),
    ("progress_text",      0x44241F, 0xFCE6D9),
];

#[rustfmt::skip]
const RETRO_COLOURS: &[ColourPair] = &[
    ("window_background",  0xF5EDF7, 0x200D3A),
    ("card_background",    0xFFF8FB, 0x292148),
    ("control_background", 0xEADDEE, 0x412957),
    ("text_primary",       0x412545, 0xF6CCBB),
    ("text_secondary",     0x695269, 0xECA089),
    ("accent",             0x913965, 0xEA85AC),
    ("chart_seal",         0x305CA7, 0x90B7FF),
    ("chart_grid",         0xD4BED8, 0x61466F),
    ("card_stroke",        0xAD8BB8, 0x825D89),
    ("stripe",             0xF5EAF5, 0x322448),
    ("progress_track",     0xF7EFF8, 0x231431),
    ("progress_fill",      0xE8B6D5, 0x643866),
    ("progress_text",      0x3F2447, 0xF6E5FF),
];

fn themed(colours: &[ColourPair]) -> Appearance {
    let mut appearance = Appearance { group_spacing: 6., item_spacing: 4., ..Appearance::default() };
    for &(role, light, dark) in STATUS.iter().chain(colours) {
        for (is_dark, value) in [(false, light), (true, dark)] {
            let [_, red, green, blue] = value.to_be_bytes();
            appearance.palettes.set_colour(is_dark, role, Some(Color::rgb(red, green, blue)));
        }
    }
    appearance
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::palette::KEYS;

    fn luminance(colour: Color) -> f64 {
        let linear = |channel: u8| {
            let value = f64::from(channel) / 255.;
            if value <= 0.04045 { value / 12.92 } else { ((value + 0.055) / 1.055).powf(2.4) }
        };
        0.2126 * linear(colour.r) + 0.7152 * linear(colour.g) + 0.0722 * linear(colour.b)
    }

    #[test]
    fn skin_ids_cover_the_picker_and_each_coloured_preset_keeps_text_readable() {
        assert!(Skin::Custom.appearance().is_none());
        assert_eq!(Skin::Default.appearance(), Some(&Appearance::default()));
        for skin in Skin::ALL {
            assert_eq!(Skin::from_id(skin.id()), Some(skin));
        }
        for skin in [Skin::Mint, Skin::Ember, Skin::Retro] {
            for dark in [false, true] {
                let palette = skin.appearance().unwrap().palettes.get(dark);
                assert!(KEYS.iter().all(|(role, _)| palette.is_overridden(role)));
                let readable = |text: Color, background: Color| {
                    let (a, b) = (luminance(text), luminance(background));
                    assert!((a.max(b) + 0.05) / (a.min(b) + 0.05) >= 4.5, "{skin:?} dark={dark}: {text:?} on {background:?}");
                };
                for surface in [palette.window_background, palette.card_background, palette.stripe] {
                    for text in [palette.text_primary, palette.text_secondary, palette.error, palette.success] {
                        readable(text, surface);
                    }
                }
                readable(palette.text_primary, palette.control_background);
                for badge in [palette.accent, palette.critical, palette.success, palette.neutral] {
                    readable(palette.on_status, badge);
                }
                readable(palette.progress_text, palette.progress_track);
                readable(palette.progress_text, palette.progress_fill);
            }
        }
    }
}
