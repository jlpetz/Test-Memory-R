//! Manufacturer and motorsport skins. Each colour role has a light value and a dark value.

use super::ColourPair;

// PC hardware

#[rustfmt::skip]
pub(super) const RADEON: &[ColourPair] = &[
    ("window_background",  0xF0EAEE, 0x0C0D10),
    ("card_background",    0xFFFBFF, 0x191B20),
    ("control_background", 0xEBDDE3, 0x24262C),
    ("text_primary",       0x30242D, 0xF5F3F6),
    ("text_secondary",     0x655362, 0xC1BDC7),
    ("accent",             0xB1193D, 0xFF3659),
    ("chart_seal",         0x7654A5, 0xBD8AFB),
    ("chart_grid",         0xD6D0D5, 0x363840),
    ("chart_series_1",     0xB1193D, 0xFF3659),
    ("chart_series_2",     0x7654A5, 0xBD8AFB),
    ("chart_series_3",     0x806215, 0xDFC26E),
    ("chart_series_4",     0x06776B, 0x67CEB7),
    ("card_stroke",        0xBE9AA6, 0x3E4048),
    ("stripe",             0xF7F2F6, 0x121418),
    ("progress_track",     0xEEEAEE, 0x33282F),
    ("progress_fill",      0xCE405E, 0xDA3754),
    ("progress_text",      0x000000, 0xFFFFFF),
];

#[rustfmt::skip]
pub(super) const MSI: &[ColourPair] = &[
    ("window_background",  0xE1E3E4, 0x292B2E),
    ("card_background",    0xF2F3F2, 0x36393D),
    ("control_background", 0xDFD9D7, 0x42454A),
    ("text_primary",       0x282A2B, 0xF3F2F0),
    ("text_secondary",     0x555B5D, 0xC7C8C9),
    ("accent",             0xAD3E32, 0xF36E62),
    ("chart_seal",         0x4B6068, 0xDADEDE),
    ("chart_grid",         0xCACBCA, 0x505357),
    ("chart_series_1",     0xAD3E32, 0xF36E62),
    ("chart_series_2",     0x4B6068, 0xDADEDE),
    ("chart_series_3",     0x806215, 0xDFC26E),
    ("chart_series_4",     0x2164A3, 0x81B8FB),
    ("card_stroke",        0xB49F9C, 0x5C6066),
    ("stripe",             0xE9EBEB, 0x2F3235),
    ("progress_track",     0xE2E3E2, 0x36383B),
    ("progress_fill",      0xBC5546, 0xC84F45),
    ("progress_text",      0x000000, 0xFFFFFF),
];

#[rustfmt::skip]
pub(super) const RYZEN: &[ColourPair] = &[
    ("window_background",  0xF2EBDD, 0x151617),
    ("card_background",    0xFFF9F0, 0x262624),
    ("control_background", 0xE9DFD2, 0x33322E),
    ("text_primary",       0x332D20, 0xF4F0E7),
    ("text_secondary",     0x605747, 0xC4BFB3),
    ("accent",             0x924506, 0xEBA052),
    ("chart_seal",         0x5A6518, 0xCCDA71),
    ("chart_grid",         0xD6D0C6, 0x46443E),
    ("chart_series_1",     0x924506, 0xEBA052),
    ("chart_series_2",     0x5A6518, 0xCCDA71),
    ("chart_series_3",     0x2164A3, 0x81B8FB),
    ("chart_series_4",     0x984673, 0xE89AC1),
    ("card_stroke",        0xB9A48F, 0x514D45),
    ("stripe",             0xF8F2E6, 0x1D1E1D),
    ("progress_track",     0xEFE9DF, 0x39352E),
    ("progress_fill",      0xAD611C, 0xA16B31),
    ("progress_text",      0x000000, 0xFFFFFF),
];

#[rustfmt::skip]
pub(super) const TAICHI: &[ColourPair] = &[
    ("window_background",  0xEDE9DE, 0x151718),
    ("card_background",    0xF9F7F0, 0x262828),
    ("control_background", 0xE3DFD3, 0x3E3A32),
    ("text_primary",       0x302E2A, 0xF3EEE1),
    ("text_secondary",     0x605C50, 0xC3BCAF),
    ("accent",             0x876014, 0xDDB96F),
    ("chart_seal",         0x7151A0, 0xB5A1F2),
    ("chart_grid",         0xD1CFC8, 0x48473E),
    ("chart_series_1",     0x876014, 0xDDB96F),
    ("chart_series_2",     0x7151A0, 0xB5A1F2),
    ("chart_series_3",     0x06776B, 0x67CEB7),
    ("chart_series_4",     0xA3423A, 0xEF9688),
    ("card_stroke",        0xB2A994, 0x746349),
    ("stripe",             0xF3F0E6, 0x1D1F20),
    ("progress_track",     0xE9E7E0, 0x39362F),
    ("progress_fill",      0xA47D35, 0x8D733E),
    ("progress_text",      0x000000, 0xFFFFFF),
];

#[rustfmt::skip]
pub(super) const STEEL_LEGEND: &[ColourPair] = &[
    ("window_background",  0xE5EBED, 0x172328),
    ("card_background",    0xFAFCFC, 0x29363B),
    ("control_background", 0xE3E8EA, 0x3E4D53),
    ("text_primary",       0x1E2A30, 0xE9F2F4),
    ("text_secondary",     0x4F606B, 0xB2C4CA),
    ("accent",             0x30566E, 0x9BC3D9),
    ("chart_seal",         0x087661, 0x72CEAE),
    ("chart_grid",         0xCDD7DB, 0x4F5C60),
    ("chart_series_1",     0x30566E, 0x9BC3D9),
    ("chart_series_2",     0x9D550C, 0xF0AE65),
    ("chart_series_3",     0x6D4B9F, 0xB8A0E8),
    ("chart_series_4",     0x06776B, 0x67CEB7),
    ("card_stroke",        0xAFBCC3, 0x6E7F87),
    ("stripe",             0xEFF3F4, 0x1F2C31),
    ("progress_track",     0xD0DBDD, 0x38454A),
    ("progress_fill",      0x4E7A90, 0x587B8C),
    ("progress_text",      0x000000, 0xFFFFFF),
];

#[rustfmt::skip]
pub(super) const NOVA: &[ColourPair] = &[
    ("window_background",  0xE9E2F5, 0x191524),
    ("card_background",    0xF7F2FF, 0x302740),
    ("control_background", 0xE0D8EC, 0x3D324F),
    ("text_primary",       0x302842, 0xF1EBFC),
    ("text_secondary",     0x64556F, 0xC6B9D6),
    ("accent",             0x7442A9, 0xC497FF),
    ("chart_seal",         0x216978, 0xA1DDEB),
    ("chart_grid",         0xCFCAD9, 0x4D425E),
    ("chart_series_1",     0x7442A9, 0xC497FF),
    ("chart_series_2",     0x216978, 0xA1DDEB),
    ("chart_series_3",     0x806215, 0xDFC26E),
    ("chart_series_4",     0xA3423A, 0xEF9688),
    ("card_stroke",        0xAD9EC1, 0x59496F),
    ("stripe",             0xF0EAFA, 0x241D31),
    ("progress_track",     0xE7E2F0, 0x40334F),
    ("progress_fill",      0x9969C1, 0x8B66B5),
    ("progress_text",      0x000000, 0xFFFFFF),
];

#[rustfmt::skip]
pub(super) const RIPTIDE: &[ColourPair] = &[
    ("window_background",  0xE0EFEE, 0x101B22),
    ("card_background",    0xF2FBF8, 0x1C2B33),
    ("control_background", 0xD5E3E1, 0x273942),
    ("text_primary",       0x213436, 0xEEF5F7),
    ("text_secondary",     0x48605F, 0xB6C7CF),
    ("accent",             0x136C68, 0x56D5CF),
    ("chart_seal",         0x894472, 0xD794C7),
    ("chart_grid",         0xC8D3D1, 0x3A4D57),
    ("chart_series_1",     0x136C68, 0x56D5CF),
    ("chart_series_2",     0x894472, 0xD794C7),
    ("chart_series_3",     0x806215, 0xDFC26E),
    ("chart_series_4",     0x2164A3, 0x81B8FB),
    ("card_stroke",        0x93AFAD, 0x3F5762),
    ("stripe",             0xE8F5F3, 0x16232A),
    ("progress_track",     0xE1EBE8, 0x293D46),
    ("progress_fill",      0x32827C, 0x2D8280),
    ("progress_text",      0x000000, 0xFFFFFF),
];

#[rustfmt::skip]
pub(super) const CORSAIR: &[ColourPair] = &[
    ("window_background",  0xF1EBCB, 0x151614),
    ("card_background",    0xFFFCF1, 0x20211F),
    ("control_background", 0xE7E3D3, 0x282926),
    ("text_primary",       0x29271D, 0xF4F5EE),
    ("text_secondary",     0x615B42, 0xB6BAB0),
    ("accent",             0x756406, 0xF2E500),
    ("chart_seal",         0x485E73, 0xB7CBDE),
    ("chart_grid",         0xD4D1C7, 0x40433B),
    ("chart_series_1",     0x756406, 0xF2E500),
    ("chart_series_2",     0x485E73, 0xB7CBDE),
    ("chart_series_3",     0x984673, 0xE89AC1),
    ("chart_series_4",     0x06776B, 0x67CEB7),
    ("card_stroke",        0xB0AB8F, 0x393B36),
    ("stripe",             0xF8F3DD, 0x1A1B19),
    ("progress_track",     0xEEEBE0, 0x35372F),
    ("progress_fill",      0xC3AB1E, 0x807905),
    ("progress_text",      0x29271D, 0xFFFFFF),
];

#[rustfmt::skip]
pub(super) const NZXT: &[ColourPair] = &[
    ("window_background",  0xF3F1F8, 0x19161F),
    ("card_background",    0xFFFFFF, 0x282432),
    ("control_background", 0xF2F0F6, 0x403A4D),
    ("text_primary",       0x24202C, 0xF2ECF8),
    ("text_secondary",     0x625C70, 0xC4B6D0),
    ("accent",             0x6932C8, 0xBB91F8),
    ("chart_seal",         0x884A73, 0xDFA6C8),
    ("chart_grid",         0xDDD8E8, 0x504C5A),
    ("chart_series_1",     0x6932C8, 0xBB91F8),
    ("chart_series_2",     0x06776B, 0x67CEB7),
    ("chart_series_3",     0x806215, 0xDFC26E),
    ("chart_series_4",     0x984673, 0xE89AC1),
    ("card_stroke",        0xD6D0E2, 0x766A89),
    ("stripe",             0xF9F8FB, 0x201D28),
    ("progress_track",     0xDBD4E8, 0x383442),
    ("progress_fill",      0x8A5BD4, 0x8866B7),
    ("progress_text",      0x000000, 0xFFFFFF),
];

#[rustfmt::skip]
pub(super) const KINGSTON: &[ColourPair] = &[
    ("window_background",  0xE3E6F4, 0x1C1C20),
    ("card_background",    0xF2F4FF, 0x2D367E),
    ("control_background", 0xD8DBEB, 0x3A4489),
    ("text_primary",       0x25283D, 0xF3F4FF),
    ("text_secondary",     0x545B79, 0xCFD7FA),
    ("accent",             0x3D4CA3, 0xAEBEFF),
    ("chart_seal",         0x446079, 0xE4F3FF),
    ("chart_grid",         0xC9CBD8, 0x505B96),
    ("chart_series_1",     0x3D4CA3, 0xAEBEFF),
    ("chart_series_2",     0x9D550C, 0xF0AE65),
    ("chart_series_3",     0x06776B, 0x67CEB7),
    ("chart_series_4",     0x984673, 0xE89AC1),
    ("card_stroke",        0x9DA2BE, 0x5864A1),
    ("stripe",             0xEAEDF9, 0x24284C),
    ("progress_track",     0xE2E4EF, 0x343B56),
    ("progress_fill",      0x5E70BD, 0x5F71C6),
    ("progress_text",      0x000000, 0xFFFFFF),
];

#[rustfmt::skip]
pub(super) const ROYAL: &[ColourPair] = &[
    ("window_background",  0xF1E7CF, 0x25221D),
    ("card_background",    0xFFFCF4, 0x343127),
    ("control_background", 0xEDE6D6, 0x4D4839),
    ("text_primary",       0x302A20, 0xF7ECD5),
    ("text_secondary",     0x685B47, 0xCBBE9F),
    ("accent",             0x855C17, 0xDDBC76),
    ("chart_seal",         0x316A77, 0x9ACBD1),
    ("chart_grid",         0xDDD3BA, 0x5B564A),
    ("chart_series_1",     0x855C17, 0xDDBC76),
    ("chart_series_2",     0x316A77, 0x9ACBD1),
    ("chart_series_3",     0x6D4B9F, 0xB8A0E8),
    ("chart_series_4",     0xA3423A, 0xEF9688),
    ("card_stroke",        0xC4B692, 0x857A60),
    ("stripe",             0xF8F1E0, 0x2C2922),
    ("progress_track",     0xE2D5B8, 0x444035),
    ("progress_fill",      0x9C742B, 0x8C7349),
    ("progress_text",      0x000000, 0xFFFFFF),
];

#[rustfmt::skip]
pub(super) const NOCTUA: &[ColourPair] = &[
    ("window_background",  0xE3D5BA, 0x30241C),
    ("card_background",    0xF5ECDA, 0x403127),
    ("control_background", 0xE2D5C0, 0x574539),
    ("text_primary",       0x36271E, 0xF5E7CC),
    ("text_secondary",     0x695648, 0xCDBDA3),
    ("accent",             0x844831, 0xD9A47F),
    ("chart_seal",         0x52634D, 0xACC1A0),
    ("chart_grid",         0xD2C2A8, 0x645548),
    ("chart_series_1",     0x844831, 0xD9A47F),
    ("chart_series_2",     0x52634D, 0xACC1A0),
    ("chart_series_3",     0x2164A3, 0x81B8FB),
    ("chart_series_4",     0x984673, 0xE89AC1),
    ("card_stroke",        0xB7A386, 0x8A7360),
    ("stripe",             0xEBE0C9, 0x382A21),
    ("progress_track",     0xD6C5A9, 0x4E4034),
    ("progress_fill",      0x9C6851, 0x9D6B53),
    ("progress_text",      0x000000, 0xFFFFFF),
];

#[rustfmt::skip]
pub(super) const AORUS: &[ColourPair] = &[
    ("window_background",  0xE7E7E5, 0x1B1D20),
    ("card_background",    0xF8F8F6, 0x292C30),
    ("control_background", 0xE3DED8, 0x33363B),
    ("text_primary",       0x2A2B2B, 0xF2F1ED),
    ("text_secondary",     0x595D61, 0xB9BFC4),
    ("accent",             0xA04408, 0xFF914C),
    ("chart_seal",         0x4B6678, 0xA5BBCD),
    ("chart_grid",         0xCFCFCD, 0x474A4F),
    ("chart_series_1",     0xA04408, 0xFF914C),
    ("chart_series_2",     0x4B6678, 0xA5BBCD),
    ("chart_series_3",     0x6D4B9F, 0xB8A0E8),
    ("chart_series_4",     0x5A6E29, 0xB0CE7D),
    ("card_stroke",        0xB5A396, 0x484C52),
    ("stripe",             0xEFEFED, 0x222428),
    ("progress_track",     0xE8E8E6, 0x393D41),
    ("progress_fill",      0xBD5915, 0xB0632B),
    ("progress_text",      0x000000, 0xFFFFFF),
];

#[rustfmt::skip]
pub(super) const NVIDIA: &[ColourPair] = &[
    ("window_background",  0xE7ECDF, 0x141613),
    ("card_background",    0xF8FAF4, 0x212320),
    ("control_background", 0xDDE2D6, 0x2B2D29),
    ("text_primary",       0x25301E, 0xF2F4EE),
    ("text_secondary",     0x515F49, 0xB8BEB3),
    ("accent",             0x476C0B, 0x85C81A),
    ("chart_seal",         0x526575, 0xC8D4DF),
    ("chart_grid",         0xCED2C9, 0x3F443B),
    ("chart_series_1",     0x476C0B, 0x85C81A),
    ("chart_series_2",     0x526575, 0xC8D4DF),
    ("chart_series_3",     0x984673, 0xE89AC1),
    ("chart_series_4",     0x9D550C, 0xF0AE65),
    ("card_stroke",        0xA2AD92, 0x40443C),
    ("stripe",             0xEFF3E9, 0x1A1C19),
    ("progress_track",     0xE7EAE3, 0x34392F),
    ("progress_fill",      0x70930F, 0x548300),
    ("progress_text",      0x000000, 0xFFFFFF),
];

#[rustfmt::skip]
pub(super) const RAZER: &[ColourPair] = &[
    ("window_background",  0xE1EDE2, 0x080A09),
    ("card_background",    0xF4FAF5, 0x131815),
    ("control_background", 0xD7E2D8, 0x1D2620),
    ("text_primary",       0x1C2B23, 0xF1F6F2),
    ("text_secondary",     0x475B4F, 0xB8C5BD),
    ("accent",             0x1D7023, 0x44D62C),
    ("chart_seal",         0x086778, 0x66DEED),
    ("chart_grid",         0xC9D1CB, 0x324138),
    ("chart_series_1",     0x1D7023, 0x44D62C),
    ("chart_series_2",     0x086778, 0x66DEED),
    ("chart_series_3",     0x984673, 0xE89AC1),
    ("chart_series_4",     0x806215, 0xDFC26E),
    ("card_stroke",        0x95AD99, 0x34443A),
    ("stripe",             0xEAF3EB, 0x0D110F),
    ("progress_track",     0xE3E9E4, 0x27332A),
    ("progress_fill",      0x388E37, 0x2D8823),
    ("progress_text",      0x000000, 0xFFFFFF),
];

#[rustfmt::skip]
pub(super) const INTEL: &[ColourPair] = &[
    ("window_background",  0xE4EDF5, 0x101C2D),
    ("card_background",    0xF5FAFF, 0x182B42),
    ("control_background", 0xD6E2EA, 0x22364F),
    ("text_primary",       0x1E2D3F, 0xEDF6FF),
    ("text_secondary",     0x4B5C71, 0xB2C3D6),
    ("accent",             0x05658A, 0x3FD1FF),
    ("chart_seal",         0x545E9D, 0xB6BEF2),
    ("chart_grid",         0xCAD1D9, 0x364B62),
    ("chart_series_1",     0x05658A, 0x3FD1FF),
    ("chart_series_2",     0x9D550C, 0xF0AE65),
    ("chart_series_3",     0x6D4B9F, 0xB8A0E8),
    ("chart_series_4",     0x06776B, 0x67CEB7),
    ("card_stroke",        0x92ABBA, 0x38506B),
    ("stripe",             0xECF3FA, 0x142337),
    ("progress_track",     0xE4EAF0, 0x263F58),
    ("progress_fill",      0x1880AC, 0x1180A4),
    ("progress_text",      0x000000, 0xFFFFFF),
];

// Formula 1

#[rustfmt::skip]
pub(super) const F1_FERRARI: &[ColourPair] = &[
    ("window_background",  0xF1E9E7, 0x271416),
    ("card_background",    0xFFFFFF, 0x391D21),
    ("control_background", 0xEECCCD, 0x533135),
    ("text_primary",       0x211E20, 0xF7EEEE),
    ("text_secondary",     0x655754, 0xD4BCBD),
    ("accent",             0xBE182A, 0xFF6974),
    ("chart_seal",         0x414249, 0xC9CBCD),
    ("chart_grid",         0xDFD1CF, 0x5F474A),
    ("chart_series_1",     0xBE182A, 0xFF6974),
    ("chart_series_2",     0x414249, 0xC9CBCD),
    ("chart_series_3",     0x806215, 0xDFC26E),
    ("chart_series_4",     0x2164A3, 0x81B8FB),
    ("card_stroke",        0xC7595D, 0x8E5E63),
    ("stripe",             0xF8F3F2, 0x2F181B),
    ("progress_track",     0xEAD6D5, 0x482E31),
    ("progress_fill",      0xD43B45, 0xD53F4D),
    ("progress_text",      0x000000, 0xFFFFFF),
];

#[rustfmt::skip]
pub(super) const F1_MCLAREN: &[ColourPair] = &[
    ("window_background",  0xF7E5D3, 0x191917),
    ("card_background",    0xFFF8F0, 0x292825),
    ("control_background", 0xEADED3, 0x37352F),
    ("text_primary",       0x362B25, 0xFFF5E9),
    ("text_secondary",     0x67564A, 0xCDC0AD),
    ("accent",             0xA14B11, 0xFFA044),
    ("chart_seal",         0x176C69, 0x69D6CE),
    ("chart_grid",         0xD7CFC7, 0x49473F),
    ("chart_series_1",     0xA14B11, 0xFFA044),
    ("chart_series_2",     0x176C69, 0x69D6CE),
    ("chart_series_3",     0x6D4B9F, 0xB8A0E8),
    ("chart_series_4",     0x984673, 0xE89AC1),
    ("card_stroke",        0xBCA493, 0x575346),
    ("stripe",             0xFBEEE1, 0x21201E),
    ("progress_track",     0xEFE8E0, 0x3B352E),
    ("progress_fill",      0xD97319, 0xAE641F),
    ("progress_text",      0x000000, 0xFFFFFF),
];

#[rustfmt::skip]
pub(super) const F1_ASTON: &[ColourPair] = &[
    ("window_background",  0xD9EBDF, 0x092522),
    ("card_background",    0xF0F7ED, 0x103A33),
    ("control_background", 0xD6E0D1, 0x1B463E),
    ("text_primary",       0x1D352B, 0xF1F6EE),
    ("text_secondary",     0x435F50, 0xB6CFC2),
    ("accent",             0x4F6810, 0xCDDE55),
    ("chart_seal",         0x4C6866, 0xCEE1DE),
    ("chart_grid",         0xC6D0C6, 0x31564D),
    ("chart_series_1",     0x4F6810, 0xCDDE55),
    ("chart_series_2",     0x4C6866, 0xCEE1DE),
    ("chart_series_3",     0x6D4B9F, 0xB8A0E8),
    ("chart_series_4",     0xA3423A, 0xEF9688),
    ("card_stroke",        0x9DAC92, 0x356057),
    ("stripe",             0xE4F1E6, 0x0C2F2A),
    ("progress_track",     0xDFE7DD, 0x253D31),
    ("progress_fill",      0x879C33, 0x6C7E2A),
    ("progress_text",      0x000000, 0xFFFFFF),
];

#[rustfmt::skip]
pub(super) const F1_MERCEDES: &[ColourPair] = &[
    ("window_background",  0xDCE8E8, 0x101517),
    ("card_background",    0xF2F7F6, 0x20282B),
    ("control_background", 0xD8DFDE, 0x303A3D),
    ("text_primary",       0x273536, 0xF0F4F4),
    ("text_secondary",     0x4C6061, 0xBBC9CA),
    ("accent",             0x415A60, 0xCCD8DA),
    ("chart_seal",         0x006E67, 0x44E0D1),
    ("chart_grid",         0xC9D0D0, 0x3F4B4E),
    ("chart_series_1",     0x415A60, 0xCCD8DA),
    ("chart_series_2",     0x007459, 0x44E0C1),
    ("chart_series_3",     0x9D550C, 0xF0AE65),
    ("chart_series_4",     0x984673, 0xE89AC1),
    ("card_stroke",        0x9EA9AA, 0x536165),
    ("stripe",             0xE6EFEF, 0x181E20),
    ("progress_track",     0xE2E7E7, 0x243D3C),
    ("progress_fill",      0x1A9085, 0x10857B),
    ("progress_text",      0x000000, 0xFFFFFF),
];

#[rustfmt::skip]
pub(super) const F1_ALPINE: &[ColourPair] = &[
    ("window_background",  0xE1E7FB, 0x111D39),
    ("card_background",    0xF1F4FF, 0x1F3672),
    ("control_background", 0xDCDAE9, 0x2F457E),
    ("text_primary",       0x242D4D, 0xF7F4FF),
    ("text_secondary",     0x505A7B, 0xCAD3EF),
    ("accent",             0x97376E, 0xFFA4D3),
    ("chart_seal",         0x17648E, 0x81DEFF),
    ("chart_grid",         0xC8CCDB, 0x40568B),
    ("chart_series_1",     0x97376E, 0xFFA4D3),
    ("chart_series_2",     0x17648E, 0x81DEFF),
    ("chart_series_3",     0x806215, 0xDFC26E),
    ("chart_series_4",     0x006F5E, 0x5DC6A5),
    ("card_stroke",        0xAE9FB7, 0x526698),
    ("stripe",             0xE9EDFD, 0x182954),
    ("progress_track",     0xE1E4F1, 0x3B3A5D),
    ("progress_fill",      0xC1669B, 0xA85F86),
    ("progress_text",      0x000000, 0xFFFFFF),
];

#[rustfmt::skip]
pub(super) const F1_AUDI: &[ColourPair] = &[
    ("window_background",  0xD9D9D7, 0x1F2022),
    ("card_background",    0xECEDEB, 0x303233),
    ("control_background", 0xD3D4D2, 0x494B4B),
    ("text_primary",       0x202120, 0xF3F4F2),
    ("text_secondary",     0x525652, 0xC1C4C2),
    ("accent",             0x313539, 0xDFDFD9),
    ("chart_seal",         0xAE301D, 0xFF8168),
    ("chart_grid",         0xC8CBC7, 0x575959),
    ("chart_series_1",     0x313539, 0xDFDFD9),
    ("chart_series_2",     0xAE301D, 0xFF8168),
    ("chart_series_3",     0x06776B, 0x67CEB7),
    ("chart_series_4",     0x6D4B9F, 0xB8A0E8),
    ("card_stroke",        0x9A9D9B, 0x828382),
    ("stripe",             0xE2E2E0, 0x27282A),
    ("progress_track",     0xCED0CC, 0x404242),
    ("progress_fill",      0xC1513E, 0xC15443),
    ("progress_text",      0x000000, 0xFFFFFF),
];

#[rustfmt::skip]
pub(super) const F1_CADILLAC: &[ColourPair] = &[
    ("window_background",  0xE6E5E2, 0x0B0C0D),
    ("card_background",    0xF9F8F4, 0x202124),
    ("control_background", 0xDDDCD9, 0x36373A),
    ("text_primary",       0x242527, 0xF7F6F0),
    ("text_secondary",     0x5C5D61, 0xBCBDBB),
    ("accent",             0x303036, 0xF3F1E9),
    ("chart_seal",         0x606571, 0xA7ABB6),
    ("chart_grid",         0xCECECB, 0x434448),
    ("chart_series_1",     0x303036, 0xF3F1E9),
    ("chart_series_2",     0x606571, 0xA7ABB6),
    ("chart_series_3",     0x806215, 0xDFC26E),
    ("chart_series_4",     0x06776B, 0x67CEB7),
    ("card_stroke",        0x9E9D9D, 0x68696A),
    ("stripe",             0xEFEEEA, 0x151618),
    ("progress_track",     0xE8E7E4, 0x38393B),
    ("progress_fill",      0x747478, 0x777673),
    ("progress_text",      0x000000, 0xFFFFFF),
];

// Motorcycles

#[rustfmt::skip]
pub(super) const MOTO_DUCATI: &[ColourPair] = &[
    ("window_background",  0xE4EAE1, 0x17261D),
    ("card_background",    0xFFFFF8, 0x27392D),
    ("control_background", 0xE3E9DF, 0x3C5042),
    ("text_primary",       0x202923, 0xF2F4EA),
    ("text_secondary",     0x546456, 0xC1CCB9),
    ("accent",             0x12623C, 0x8AD2A1),
    ("chart_seal",         0xB32632, 0xFF8584),
    ("chart_grid",         0xCBD6CA, 0x505E53),
    ("chart_series_1",     0x12623C, 0x8AD2A1),
    ("chart_series_2",     0xB32632, 0xFF8584),
    ("chart_series_3",     0x806215, 0xDFC26E),
    ("chart_series_4",     0x2164A3, 0x81B8FB),
    ("card_stroke",        0xA6B7A7, 0x6B8471),
    ("stripe",             0xF1F4EC, 0x1F2F25),
    ("progress_track",     0xD9DCD1, 0x37483C),
    ("progress_fill",      0xC34D57, 0xC25352),
    ("progress_text",      0x000000, 0xFFFFFF),
];

#[rustfmt::skip]
pub(super) const MOTO_KAWASAKI: &[ColourPair] = &[
    ("window_background",  0xE4EFD6, 0x112318),
    ("card_background",    0xF7FAEC, 0x1F3227),
    ("control_background", 0xDDE2D0, 0x2B4233),
    ("text_primary",       0x233021, 0xF4F8EB),
    ("text_secondary",     0x4D6048, 0xC1CDBB),
    ("accent",             0x4F711E, 0xA1EC45),
    ("chart_seal",         0x395C9F, 0x83AFFF),
    ("chart_grid",         0xCDD2C3, 0x3D5242),
    ("chart_series_1",     0x4F711E, 0xA1EC45),
    ("chart_series_2",     0x395C9F, 0x83AFFF),
    ("chart_series_3",     0x9D550C, 0xF0AE65),
    ("chart_series_4",     0x984673, 0xE89AC1),
    ("card_stroke",        0xA3AE92, 0x47644F),
    ("stripe",             0xEDF4E0, 0x182A1F),
    ("progress_track",     0xE6EADC, 0x32432C),
    ("progress_fill",      0x719C2B, 0x538325),
    ("progress_text",      0x000000, 0xFFFFFF),
];

#[rustfmt::skip]
pub(super) const MOTO_YAMAHA: &[ColourPair] = &[
    ("window_background",  0xDDE4F7, 0x101927),
    ("card_background",    0xF3F6FF, 0x253878),
    ("control_background", 0xD9DDE9, 0x314481),
    ("text_primary",       0x202C4B, 0xF1F3FA),
    ("text_secondary",     0x4D5B7D, 0xC7D0E9),
    ("accent",             0x445373, 0xD0D7E5),
    ("chart_seal",         0x156881, 0x78D5F1),
    ("chart_grid",         0xC9CEDB, 0x445487),
    ("chart_series_1",     0x445373, 0xD0D7E5),
    ("chart_series_2",     0x007D99, 0x48D8F9),
    ("chart_series_3",     0x806215, 0xDFC26E),
    ("chart_series_4",     0x984673, 0xE89AC1),
    ("card_stroke",        0x9EA5B8, 0x4D6096),
    ("stripe",             0xE7ECFB, 0x1A284D),
    ("progress_track",     0xE2E6F1, 0x2D3752),
    ("progress_fill",      0x5073BA, 0x5876B0),
    ("progress_text",      0x000000, 0xFFFFFF),
];

#[rustfmt::skip]
pub(super) const MOTO_SUZUKI: &[ColourPair] = &[
    ("window_background",  0xF1D34F, 0x202535),
    ("card_background",    0xFFF5BE, 0x2C3241),
    ("control_background", 0xE7DA9C, 0x484B4E),
    ("text_primary",       0x242821, 0xF8F5DC),
    ("text_secondary",     0x57573F, 0xCCCCB3),
    ("accent",             0x183C74, 0xF6DC5D),
    ("chart_seal",         0x474B42, 0x8FB4FA),
    ("chart_grid",         0xD6CC92, 0x555960),
    ("chart_series_1",     0x183C74, 0xF6DC5D),
    ("chart_series_2",     0x474B42, 0x8FB4FA),
    ("chart_series_3",     0x06776B, 0x67CEB7),
    ("chart_series_4",     0x984673, 0xE89AC1),
    ("card_stroke",        0xB39F51, 0x85836C),
    ("stripe",             0xF8E383, 0x262B3B),
    ("progress_track",     0xDDCE91, 0x3C424D),
    ("progress_fill",      0x5476A4, 0x87762E),
    ("progress_text",      0x000000, 0xFFFFFF),
];

#[rustfmt::skip]
pub(super) const MOTO_KTM: &[ColourPair] = &[
    ("window_background",  0xFFC994, 0x241D18),
    ("card_background",    0xFFF1E4, 0x342B23),
    ("control_background", 0xE6C9B4, 0x4F4235),
    ("text_primary",       0x29231D, 0xFAEEE1),
    ("text_secondary",     0x614B3F, 0xD2BEA7),
    ("accent",             0x383D40, 0xFFAC67),
    ("chart_seal",         0xA04115, 0xB6C5CC),
    ("chart_grid",         0xDDC8B5, 0x5C5249),
    ("chart_series_1",     0x383D40, 0xFFAC67),
    ("chart_series_2",     0xA04115, 0xB6C5CC),
    ("chart_series_3",     0x06776B, 0x67CEB7),
    ("chart_series_4",     0x6D4B9F, 0xB8A0E8),
    ("card_stroke",        0xAE714A, 0x8C745E),
    ("stripe",             0xFFDCBA, 0x2C241D),
    ("progress_track",     0xDBC1AB, 0x443B32),
    ("progress_fill",      0xB45C35, 0xAB6538),
    ("progress_text",      0x000000, 0xFFFFFF),
];

// Road cars

#[rustfmt::skip]
pub(super) const CAR_FORD: &[ColourPair] = &[
    ("window_background",  0xB5DCE7, 0x16282F),
    ("card_background",    0xDFF1F4, 0x203840),
    ("control_background", 0xC3DDE3, 0x3D4D50),
    ("text_primary",       0x172F38, 0xEBFAFC),
    ("text_secondary",     0x405C64, 0xBACED2),
    ("accent",             0xA04311, 0xF7A05C),
    ("chart_seal",         0x245874, 0x98D6EB),
    ("chart_grid",         0xB9D4D8, 0x495F66),
    ("chart_series_1",     0xA04311, 0xF7A05C),
    ("chart_series_2",     0x245874, 0x98D6EB),
    ("chart_series_3",     0x6D4B9F, 0xB8A0E8),
    ("chart_series_4",     0x5A6E29, 0xB0CE7D),
    ("card_stroke",        0x86B1BC, 0x7C7B72),
    ("stripe",             0xC9E6ED, 0x1B3037),
    ("progress_track",     0xC1D8D8, 0x30484F),
    ("progress_fill",      0xBB581F, 0xAA6634),
    ("progress_text",      0x000000, 0xFFFFFF),
];

#[rustfmt::skip]
pub(super) const CAR_PORSCHE: &[ColourPair] = &[
    ("window_background",  0xECD1D6, 0x2C2028),
    ("card_background",    0xFBEEEF, 0x3A2C34),
    ("control_background", 0xE8D5D8, 0x52424A),
    ("text_primary",       0x362D31, 0xF9EBED),
    ("text_secondary",     0x69565D, 0xD1B7C1),
    ("accent",             0x675057, 0xE0ADB9),
    ("chart_seal",         0x416655, 0x9EBDA6),
    ("chart_grid",         0xDFCBD0, 0x605259),
    ("chart_series_1",     0x675057, 0xE0ADB9),
    ("chart_series_2",     0x147056, 0x88D4A4),
    ("chart_series_3",     0x806215, 0xDFC26E),
    ("chart_series_4",     0x2164A3, 0x81B8FB),
    ("card_stroke",        0xBF9DA4, 0x89737B),
    ("stripe",             0xF3DFE2, 0x33262E),
    ("progress_track",     0xDECAD0, 0x493B43),
    ("progress_fill",      0x8C6C76, 0x936C79),
    ("progress_text",      0x000000, 0xFFFFFF),
];

#[rustfmt::skip]
pub(super) const CAR_MAZDA: &[ColourPair] = &[
    ("window_background",  0xEFDECF, 0x2D151C),
    ("card_background",    0xFBF2E8, 0x40202B),
    ("control_background", 0xE5D8CE, 0x512F3A),
    ("text_primary",       0x38282C, 0xFAEDE2),
    ("text_secondary",     0x64545A, 0xD9BBAD),
    ("accent",             0x85461E, 0xE8A86C),
    ("chart_seal",         0x72502D, 0xE4D8BB),
    ("chart_grid",         0xD4CAC2, 0x5B3943),
    ("chart_series_1",     0x85461E, 0xE8A86C),
    ("chart_series_2",     0x196F84, 0x77C8DA),
    ("chart_series_3",     0x655195, 0xBBA3E4),
    ("chart_series_4",     0x984673, 0xE89AC1),
    ("card_stroke",        0xB59F93, 0x77505A),
    ("stripe",             0xF5E7DB, 0x361A23),
    ("progress_track",     0xEBE2D9, 0x503039),
    ("progress_fill",      0xA26640, 0x996D48),
    ("progress_text",      0x000000, 0xFFFFFF),
];
