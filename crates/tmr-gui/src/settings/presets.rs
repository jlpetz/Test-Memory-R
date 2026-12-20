//! Built-in skins supply paired light/dark palettes. Sources are in `doc/todo/141-gui-appearance-settings.md`.

mod branded;

use std::sync::LazyLock;

use windows_reactor::Color;

use super::Appearance;

// Picker order, persistent IDs, display names and colours are defined together.
macro_rules! skins {
    ($( $variant:ident, $id:literal, $name:literal, $colours:path; )+) => {
        #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
        pub(crate) enum Skin {
            Custom,
            Custom2,
            Custom3,
            #[default]
            Default,
            DefaultNarrow,
            $( $variant, )+
        }

        impl Skin {
            pub(crate) const ALL: &'static [Self] = &[Self::Custom, Self::Custom2, Self::Custom3, Self::Default, Self::DefaultNarrow, $(Self::$variant,)+];

            pub(crate) fn id(self) -> &'static str {
                match self {
                    Self::Custom => "custom",
                    Self::Custom2 => "custom-2",
                    Self::Custom3 => "custom-3",
                    Self::Default => "default",
                    Self::DefaultNarrow => "default-narrow",
                    $(Self::$variant => $id,)+
                }
            }

            pub(crate) fn name(self) -> &'static str {
                match self {
                    Self::Custom => "Custom 1",
                    Self::Custom2 => "Custom 2",
                    Self::Custom3 => "Custom 3",
                    Self::Default => "TMR default (spaced)",
                    Self::DefaultNarrow => "TMR default (narrow)",
                    $(Self::$variant => $name,)+
                }
            }

            pub(crate) fn appearance(self) -> Option<&'static Appearance> {
                match self {
                    Self::Custom | Self::Custom2 | Self::Custom3 => None,
                    Self::Default => {
                        static DEFAULT: LazyLock<Appearance> = LazyLock::new(Appearance::default);
                        Some(&DEFAULT)
                    }
                    Self::DefaultNarrow => {
                        static NARROW: LazyLock<Appearance> = LazyLock::new(narrow);
                        Some(&NARROW)
                    }
                    $(Self::$variant => {
                        static APPEARANCE: LazyLock<Appearance> = LazyLock::new(|| themed($colours));
                        Some(&APPEARANCE)
                    },)+
                }
            }
        }
    };
}

#[rustfmt::skip]
skins! {
    Mint,    "mint",    "Mint",    MINT_COLOURS;
    Ember,   "ember",   "Ember",   EMBER_COLOURS;
    Retro,   "retro",   "Retro",   RETRO_COLOURS;
    Dracula, "dracula", "Dracula", DRACULA_COLOURS;
    Black,   "black",   "Black",   BLACK_COLOURS;
    NeonTerminal, "neon-terminal", "Neon Terminal", NEON_TERMINAL_COLOURS;
    Afterglow,    "afterglow",     "Afterglow",     AFTERGLOW_COLOURS;
    SignalStudio, "signal-studio", "Signal Studio", SIGNAL_STUDIO_COLOURS;

    AsusRog,     "asus-rog",        "PC · ASUS ROG",                        ASUS_ROG_COLOURS;
    Radeon,      "pc-radeon",       "PC · AMD Radeon · Adrenalin",          branded::RADEON;
    Msi,         "pc-msi",          "PC · MSI · Dragon Center",             branded::MSI;
    Ryzen,       "pc-ryzen",        "PC · AMD · Ryzen Master",              branded::RYZEN;
    Taichi,      "pc-taichi",       "PC · ASRock · Taichi",                 branded::TAICHI;
    SteelLegend, "pc-steel-legend", "PC · ASRock · Steel Legend",           branded::STEEL_LEGEND;
    Nova,        "pc-nova",         "PC · ASRock · Phantom Gaming Nova",    branded::NOVA;
    Riptide,     "pc-riptide",      "PC · ASRock · Phantom Gaming Riptide", branded::RIPTIDE;
    Corsair,     "pc-corsair",      "PC · Corsair · iCUE",                  branded::CORSAIR;
    Nzxt,        "pc-nzxt",         "PC · NZXT · CAM",                      branded::NZXT;
    Kingston,    "pc-kingston",     "PC · Kingston · FURY CTRL",            branded::KINGSTON;
    Royal,       "pc-royal",        "PC · G.SKILL · Trident Z5 Royal",      branded::ROYAL;
    Noctua,      "pc-noctua",       "PC · Noctua · NF-A12x25",              branded::NOCTUA;
    Aorus,       "pc-aorus",        "PC · Gigabyte · AORUS",                branded::AORUS;
    Nvidia,      "pc-nvidia",       "PC · NVIDIA App",                      branded::NVIDIA;
    Razer,       "pc-razer",        "PC · Razer · Synapse",                 branded::RAZER;
    Intel,       "pc-intel",        "PC · Intel · Extreme Tuning Utility",  branded::INTEL;

    F1Ferrari,  "f1-ferrari",  "F1 · Ferrari · SF-26",        branded::F1_FERRARI;
    F1Mclaren,  "f1-mclaren",  "F1 · McLaren · MCL40",        branded::F1_MCLAREN;
    F1Aston,    "f1-aston",    "F1 · Aston Martin · AMR26",   branded::F1_ASTON;
    F1Mercedes, "f1-mercedes", "F1 · Mercedes · W17",         branded::F1_MERCEDES;
    F1Alpine,   "f1-alpine",   "F1 · Alpine · A526",          branded::F1_ALPINE;
    F1Audi,     "f1-audi",     "F1 · Audi · R26",             branded::F1_AUDI;
    F1Cadillac, "f1-cadillac", "F1 · Cadillac · 2026 livery", branded::F1_CADILLAC;

    MotoDucati,   "moto-ducati",   "Moto · Ducati · Panigale V4 Tricolore", branded::MOTO_DUCATI;
    MotoKawasaki, "moto-kawasaki", "Moto · Kawasaki · Ninja ZX-10R",        branded::MOTO_KAWASAKI;
    MotoYamaha,   "moto-yamaha",   "Moto · Yamaha · YZF-R1",                branded::MOTO_YAMAHA;
    MotoSuzuki,   "moto-suzuki",   "Moto · Suzuki · RM-Z450",               branded::MOTO_SUZUKI;
    MotoKtm,      "moto-ktm",      "Moto · KTM · 990 RC R",                 branded::MOTO_KTM;

    CarFord,    "car-ford",    "Car · Ford · GT Gulf Heritage",       branded::CAR_FORD;
    CarPorsche, "car-porsche", "Car · Porsche · 911 Pearl Pink",      branded::CAR_PORSCHE;
    CarMazda,   "car-mazda",   "Car · Mazda · MX-5 35th Anniversary", branded::CAR_MAZDA;
}

impl Skin {
    pub(crate) const CUSTOM_SLOTS: [Self; 3] = [Self::Custom, Self::Custom2, Self::Custom3];

    pub(crate) fn custom_index(self) -> Option<usize> {
        Self::CUSTOM_SLOTS.iter().position(|slot| *slot == self)
    }

    pub(crate) fn from_id(id: &str) -> Option<Self> {
        Self::ALL.iter().copied().find(|skin| skin.id() == id)
    }
}

/// Each row is (role, light RGB, dark RGB). Keep run verdicts recognisable across skins.
type ColourPair = (&'static str, u32, u32);

#[rustfmt::skip]
const STATUS: &[ColourPair] = &[
    ("error",     0xA62037, 0xFF8995),
    ("critical",  0xA33241, 0xF5979E),
    ("warning",   0x905500, 0xF4BD60),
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
    ("chart_series_1",     0x216844, 0x7CCAA2),
    ("chart_series_2",     0x5945A5, 0xADAAF7),
    ("chart_series_3",     0x9D550C, 0xF0AE65),
    ("chart_series_4",     0xCA340D, 0xF17C7B),
    ("chart_series_5",     0x9E2974, 0xFC8ACC),
    ("chart_series_6",     0x5C6670, 0xDCE0DD),
    ("chart_series_7",     0x1465A0, 0x69B4F4),
    ("chart_series_8",     0x995664, 0xE6A4B1),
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
    ("chart_series_1",     0x994438, 0xD98B7C),
    ("chart_series_2",     0x21696F, 0x73CCC2),
    ("chart_series_3",     0x806215, 0xDFC26E),
    ("chart_series_4",     0x6D4B9F, 0xB8A0E8),
    ("chart_series_5",     0x9E2974, 0xFC8ACC),
    ("chart_series_6",     0x44720A, 0xACDC5F),
    ("chart_series_7",     0x304BB5, 0x7798FF),
    ("chart_series_8",     0x414653, 0xB1B8C5),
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
    ("chart_series_1",     0x913965, 0xEA85AC),
    ("chart_series_2",     0x305CA7, 0x90B7FF),
    ("chart_series_3",     0x06776B, 0x67CEB7),
    ("chart_series_4",     0x806215, 0xDFC26E),
    ("chart_series_5",     0xA63B0B, 0xFF7B44),
    ("chart_series_6",     0x44720A, 0xACDC5F),
    ("chart_series_7",     0x414653, 0xB1B8C5),
    ("chart_series_8",     0x6136AF, 0xB694FF),
    ("card_stroke",        0xAD8BB8, 0x825D89),
    ("stripe",             0xF5EAF5, 0x322448),
    ("progress_track",     0xF7EFF8, 0x231431),
    ("progress_fill",      0xE8B6D5, 0x643866),
    ("progress_text",      0x3F2447, 0xF6E5FF),
];

#[rustfmt::skip]
const ASUS_ROG_COLOURS: &[ColourPair] = &[
    ("window_background",  0xEEE9E9, 0x0F0D0E),
    ("card_background",    0xFFFAFA, 0x1B1113),
    ("control_background", 0xEDDDDD, 0x331A1E),
    ("text_primary",       0x292325, 0xD4D2D2),
    ("text_secondary",     0x604C50, 0xB6A8AB),
    ("accent",             0xB32022, 0xFF555A),
    ("chart_seal",         0x365A7B, 0xAEC5D6),
    ("chart_grid",         0xD7C3C4, 0x50252B),
    ("chart_series_1",     0xB32022, 0xFF555A),
    ("chart_series_2",     0x365A7B, 0xAEC5D6),
    ("chart_series_3",     0x806215, 0xDFC26E),
    ("chart_series_4",     0x06776B, 0x67CEB7),
    ("chart_series_5",     0x792B83, 0xD875DB),
    ("chart_series_6",     0x304BB5, 0x7798FF),
    ("chart_series_7",     0x995664, 0xE6A4B1),
    ("chart_series_8",     0x44720A, 0xACDC5F),
    ("card_stroke",        0xA97F83, 0x8A1E1E),
    ("stripe",             0xF3E7E8, 0x261619),
    ("progress_track",     0xF6EBEC, 0x190E11),
    ("progress_fill",      0xE6ADAF, 0x8A1E1E),
    ("progress_text",      0x3C181F, 0xFFF3F3),
];

#[rustfmt::skip]
const DRACULA_COLOURS: &[ColourPair] = &[
    ("window_background",  0xEFEDF7, 0x282A36),
    ("card_background",    0xFBFAFF, 0x333541),
    ("control_background", 0xE7E0F4, 0x44475A),
    ("text_primary",       0x422D66, 0xD9C7FF),
    ("text_secondary",     0x60477E, 0xBD93F9),
    ("accent",             0xA12775, 0xFF79C6),
    ("chart_seal",         0x006375, 0x8BE9FD),
    ("chart_grid",         0xCBC3DD, 0x535369),
    ("chart_series_1",     0xA12775, 0xFF79C6),
    ("chart_series_2",     0x006375, 0x8BE9FD),
    ("chart_series_3",     0x6D4B9F, 0xB8A0E8),
    ("chart_series_4",     0x806215, 0xDFC26E),
    ("chart_series_5",     0xB44239, 0xFF8A82),
    ("chart_series_6",     0x216A36, 0x62BD79),
    ("chart_series_7",     0x304BB5, 0x7798FF),
    ("chart_series_8",     0x414653, 0xB1B8C5),
    ("card_stroke",        0xA89BBF, 0x75678B),
    ("stripe",             0xEDE9F6, 0x383847),
    ("progress_track",     0xF3EFF9, 0x262631),
    ("progress_fill",      0xDFC1EB, 0x664162),
    ("progress_text",      0x3D235A, 0xF5EAFF),
];

#[rustfmt::skip]
const BLACK_COLOURS: &[ColourPair] = &[
    ("window_background",  0xE9ECEF, 0x000000),
    ("card_background",    0xFBFCFD, 0x141414),
    ("control_background", 0xDDE3E8, 0x232528),
    ("text_primary",       0x262D35, 0xC9CDD2),
    ("text_secondary",     0x4E5964, 0x9A9FA7),
    ("accent",             0x445F79, 0xAFC6DD),
    ("chart_seal",         0x71542F, 0xD5B48B),
    ("chart_grid",         0xC4CDD5, 0x44494F),
    ("chart_series_1",     0x445F79, 0xAFC6DD),
    ("chart_series_2",     0x71542F, 0xD5B48B),
    ("chart_series_3",     0x984673, 0xE89AC1),
    ("chart_series_4",     0x06776B, 0x67CEB7),
    ("chart_series_5",     0x6136AF, 0xB694FF),
    ("chart_series_6",     0x44720A, 0xACDC5F),
    ("chart_series_7",     0xA63B0B, 0xFF7B44),
    ("chart_series_8",     0x792B83, 0xD875DB),
    ("card_stroke",        0x97A2AE, 0x5F636B),
    ("stripe",             0xE7EBEF, 0x1B1C1F),
    ("progress_track",     0xF0F2F5, 0x16181B),
    ("progress_fill",      0xBACAD8, 0x435364),
    ("progress_text",      0x26303B, 0xF1F5FA),
];

#[rustfmt::skip]
const NEON_TERMINAL_COLOURS: &[ColourPair] = &[
    ("window_background",  0xEFF7F3, 0x030605),
    ("card_background",    0xFAFFFC, 0x0C100F),
    ("control_background", 0xDEE9E2, 0x171E1B),
    ("text_primary",       0x16251E, 0xF4FFF8),
    ("text_secondary",     0x40574B, 0xBDCEC5),
    ("accent",             0x006F71, 0x68FDFE),
    ("chart_seal",         0xA91585, 0xFF45D7),
    ("chart_grid",         0xC6D8CE, 0x304138),
    ("chart_series_1",     0xA91585, 0xFF45D7),
    ("chart_series_2",     0x006F71, 0x68FDFE),
    ("chart_series_3",     0x6D7700, 0xDFFF30),
    ("chart_series_4",     0x6134AB, 0x9E84FF),
    ("chart_series_5",     0xA0410B, 0xFF8751),
    ("chart_series_6",     0x11713C, 0x53F895),
    ("chart_series_7",     0x145EB1, 0x5CA7FF),
    ("chart_series_8",     0xB62749, 0xFF677D),
    ("card_stroke",        0xB6C9BE, 0x384B40),
    ("stripe",             0xEBF4EF, 0x111916),
    ("progress_track",     0xE7F1EC, 0x101814),
    ("progress_fill",      0x40D9C6, 0x00797A),
    ("progress_text",      0x10251E, 0xF4FFF8),
];

#[rustfmt::skip]
const AFTERGLOW_COLOURS: &[ColourPair] = &[
    ("window_background",  0xF3EAF7, 0x171520),
    ("card_background",    0xFFF9FF, 0x262335),
    ("control_background", 0xE9DFED, 0x373045),
    ("text_primary",       0x2D1733, 0xFFF6FF),
    ("text_secondary",     0x604968, 0xD6C7DE),
    ("accent",             0x9B267D, 0xFF7EDB),
    ("chart_seal",         0x006E79, 0x03EDF9),
    ("chart_grid",         0xD7C5DC, 0x493E59),
    ("chart_series_1",     0x9B267D, 0xFF7EDB),
    ("chart_series_2",     0x805B00, 0xFEDE5D),
    ("chart_series_3",     0x006E79, 0x03EDF9),
    ("chart_series_4",     0x6636A9, 0xA991FF),
    ("chart_series_5",     0xA04819, 0xFF905D),
    ("chart_series_6",     0x0C7046, 0x72F1B8),
    ("chart_series_7",     0x295BB7, 0x6DA9FF),
    ("chart_series_8",     0xAB3044, 0xFF6374),
    ("card_stroke",        0xC4A8CE, 0x665173),
    ("stripe",             0xF5ECF7, 0x2C273B),
    ("progress_track",     0xF3E8F2, 0x201B2C),
    ("progress_fill",      0xEC7DC3, 0x9D277E),
    ("progress_text",      0x2D1733, 0xFFF6FF),
];

#[rustfmt::skip]
const SIGNAL_STUDIO_COLOURS: &[ColourPair] = &[
    ("window_background",  0xE7EAEE, 0x080B10),
    ("card_background",    0xF7F8FA, 0x11151C),
    ("control_background", 0xE6EAEE, 0x171C24),
    ("text_primary",       0x17202D, 0xF4F7FA),
    ("text_secondary",     0x2C3948, 0xDDE5EE),
    ("accent",             0xA84705, 0xFF9146),
    ("chart_seal",         0x006F80, 0x23DEF2),
    ("chart_grid",         0xCFD4DA, 0x35404E),
    ("chart_series_1",     0xA84705, 0xFF9146),
    ("chart_series_2",     0x006F80, 0x23DEF2),
    ("chart_series_3",     0x6B30A9, 0xBC78FF),
    ("chart_series_4",     0x597900, 0xB8F039),
    ("chart_series_5",     0xAB2469, 0xFF68B9),
    ("chart_series_6",     0x006E4B, 0x22CB8A),
    ("chart_series_7",     0x896500, 0xFFD34F),
    ("chart_series_8",     0x215ECC, 0x437CFF),
    ("card_stroke",        0xBFC6CF, 0x445263),
    ("stripe",             0xEDF0F3, 0x171E26),
    ("progress_track",     0xEDEFF2, 0x171B22),
    ("progress_fill",      0xFF9A54, 0xAB4905),
    ("progress_text",      0x17202D, 0xF4F7FA),
];

fn narrow() -> Appearance {
    Appearance { group_spacing: 6., item_spacing: 4., ..Appearance::default() }
}

fn themed(colours: &[ColourPair]) -> Appearance {
    let mut appearance = narrow();
    for &(role, light, dark) in STATUS.iter().chain(colours) {
        for (is_dark, value) in [(false, light), (true, dark)] {
            let [_, red, green, blue] = value.to_be_bytes();
            appearance.palettes.set_colour(is_dark, role, Some(Color::rgb(red, green, blue)));
        }
    }
    for dark in [false, true] {
        let marker = appearance.palettes.get(dark).chart_series_8;
        appearance.palettes.set_colour(dark, "chart_transition", Some(marker));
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
        for (index, slot) in Skin::CUSTOM_SLOTS.into_iter().enumerate() {
            assert_eq!(slot.custom_index(), Some(index));
            assert!(slot.appearance().is_none());
        }
        let spaced = Skin::from_id("default").unwrap().appearance().unwrap();
        assert_eq!(spaced, &Appearance::default());
        assert_eq!((spaced.outer_margin, spaced.group_spacing, spaced.item_spacing), (8., 8., 6.));
        let expected_narrow = Appearance { group_spacing: 6., item_spacing: 4., ..spaced.clone() };
        assert_eq!(Skin::from_id("default-narrow").unwrap().appearance(), Some(&expected_narrow));
        assert_eq!(Skin::from_id("asus-rog"), Some(Skin::AsusRog));
        for &skin in Skin::ALL {
            assert_eq!(Skin::from_id(skin.id()), Some(skin));
        }
        for &skin in Skin::ALL.iter().filter(|skin| skin.custom_index().is_none() && !matches!(skin, Skin::Default | Skin::DefaultNarrow)) {
            for dark in [false, true] {
                let palette = skin.appearance().unwrap().palettes.get(dark);
                assert!(KEYS.iter().all(|(role, _)| palette.is_overridden(role)));
                let check_contrast = |text: Color, background: Color, minimum: f64| {
                    let (a, b) = (luminance(text), luminance(background));
                    assert!((a.max(b) + 0.05) / (a.min(b) + 0.05) >= minimum, "{skin:?} dark={dark}: {text:?} on {background:?}");
                };
                let readable = |text, background| check_contrast(text, background, 4.5);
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
                for trace in [palette.accent, palette.chart_seal] {
                    check_contrast(trace, palette.card_background, 3.0);
                }
                let series = palette.chart_series();
                for (i, &colour) in series.iter().enumerate() {
                    assert!(!series[..i].contains(&colour), "{skin:?} dark={dark} repeats a chart series colour");
                    check_contrast(colour, palette.card_background, 3.0);
                }
            }
        }
    }
}
