//! A shared theme can be a standalone JSON document or the visual settings from another TMR window.

use std::fs::File;
use std::io::Read;
use std::path::Path;

use serde_json::{Map, Value};

use super::{Appearance, AppearanceNumber, Skin};
use crate::palette::{KEYS, format_colour};

const THEME_VERSION: u64 = 1;
const MAX_BYTES: usize = 256 * 1024;

/// Capture the selected skin's own layout and colour overrides. Unset colour roles still inherit on the recipient's machine.
pub(crate) fn export(path: &Path, appearance: &Appearance) -> Result<(), String> {
    let mut layout = Map::from_iter([
        ("ui_font".into(), Value::from(appearance.ui_font.as_str())),
        ("mono_font".into(), Value::from(appearance.mono_font.as_str())),
        ("bar_labels_outside".into(), Value::Bool(appearance.bar_labels_outside)),
        ("bar_edge_highlight".into(), Value::Bool(appearance.bar_edge_highlight)),
    ]);
    for field in AppearanceNumber::ALL {
        layout.insert(field.key().into(), Value::from(field.get(appearance)));
    }
    let mut colours = Map::new();
    for (scheme, dark) in [("light", false), ("dark", true)] {
        let palette = appearance.palettes.get(dark);
        let overrides: Map<String, Value> = KEYS
            .iter()
            .filter(|(key, _)| palette.is_overridden(key))
            .map(|&(key, _)| (key.to_owned(), Value::from(format_colour(palette.colour(key).expect("registered colour role")))))
            .collect();
        colours.insert(scheme.into(), Value::Object(overrides));
    }
    let document = serde_json::json!({"theme_version": THEME_VERSION, "appearance": layout, "colours": colours});
    let mut bytes = serde_json::to_vec_pretty(&document).map_err(|error| format!("Couldn't encode the theme: {error}"))?;
    bytes.push(b'\n');
    tmr::atomic_file::write_export_atomically(path, &bytes)
}

pub(crate) fn load(path: &Path) -> Result<Appearance, String> {
    let io_error = |e: std::io::Error| format!("{}: {e}", path.display());
    let file = File::open(path).map_err(io_error)?;
    let mut bytes = Vec::new();
    file.take(MAX_BYTES as u64 + 1).read_to_end(&mut bytes).map_err(io_error)?;
    if bytes.len() > MAX_BYTES {
        return Err("The theme exceeds the 256 KiB size limit.".into());
    }
    parse(&bytes)
}

fn parse(bytes: &[u8]) -> Result<Appearance, String> {
    let bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);
    let mut document: Map<String, Value> = serde_json::from_slice(bytes).map_err(|e| format!("Invalid theme JSON: {e}"))?;
    if let Some(version) = document.get("theme_version") {
        let version = version.as_u64().ok_or("theme_version must be an integer.")?;
        if version != THEME_VERSION {
            return Err(format!("Unsupported theme_version {version}. This TMR supports theme version {THEME_VERSION}."));
        }
    } else if !["appearance", "colours", "skin"].iter().any(|key| document.contains_key(*key)) {
        // An older TMR writes these window preferences even when the user has never customised its appearance.
        let window_preferences = matches!(document.get("theme").and_then(Value::as_str), Some("system" | "light" | "dark"))
            && ["chart", "start_on_open"].iter().all(|key| document.get(*key).is_some_and(Value::is_boolean));
        if !window_preferences && !document.get("custom_slots").is_some_and(Value::is_object) {
            return Err("The file contains no TMR appearance settings.".into());
        }
    }
    let skin = match document.get("skin") {
        None => Skin::Custom,
        Some(id) => id.as_str().and_then(Skin::from_id).ok_or("The skin ID is unrecognised by this version of TMR.")?,
    };
    // A shared window file contributes just the look selected by its sender. An unused slot inherits the default appearance.
    if matches!(skin, Skin::Custom2 | Skin::Custom3) {
        document = super::custom_slot_fields(&document, skin)?.cloned().unwrap_or_default();
    }

    // Local settings flag unrecognised spellings. Portable themes admit additions within the same format version.
    // Filter only unknown entries so malformed known sections and fields still pass through the shared validation.
    if let Some(appearance) = document.get_mut("appearance").and_then(Value::as_object_mut) {
        appearance.retain(|key, _| {
            matches!(key.as_str(), "ui_font" | "mono_font" | "bar_labels_outside" | "bar_edge_highlight")
                || AppearanceNumber::ALL.iter().any(|field| field.key() == key)
        });
    }
    if let Some(palettes) = document.get_mut("colours").and_then(Value::as_object_mut) {
        palettes.retain(|key, _| matches!(key.as_str(), "light" | "dark"));
        for colours in palettes.values_mut().filter_map(Value::as_object_mut) {
            colours.retain(|key, _| KEYS.iter().any(|(name, _)| name == key));
        }
    }
    let mut problems = Vec::new();
    let custom = Appearance::read(&document, &mut problems);
    if let Some(problem) = problems.into_iter().next() {
        // The settings validator includes the invalid JSON value. Keep an arbitrarily long value out of the Settings panel.
        if problem.len() > 256
            && let Some((field, _)) = problem.split_once(" = ")
        {
            return Err(format!("Invalid value for {field}."));
        }
        return Err(problem);
    }
    Ok(skin.appearance().cloned().unwrap_or(custom))
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::windows::fs::OpenOptionsExt as _;

    use windows_reactor::Color;

    use super::*;

    #[test]
    fn exporting_and_replacing_a_portable_theme_round_trips_the_skin_without_window_settings() {
        let folder = tmr::test_support::test_home().join("portable-theme-export");
        fs::create_dir_all(&folder).unwrap();
        let path = folder.join("My skin.json");
        let existing = folder.join("My skin.json.tmp");
        fs::write(&existing, b"unrelated").unwrap();
        let initial = Appearance::default();
        export(&path, &initial).unwrap();
        assert_eq!(load(&path).unwrap(), initial);
        let mut custom = Appearance {
            ui_font: "Segoe UI".into(),
            mono_font: "Consolas".into(),
            timer_size: 29.,
            group_spacing: 2.,
            bar_labels_outside: true,
            bar_edge_highlight: true,
            ..initial
        };
        // Explicitly choosing today's default has different native behaviour to an inherited role.
        let default_light_accent = custom.palettes.light.accent;
        custom.palettes.set_colour(false, "accent", Some(default_light_accent));
        custom.palettes.set_colour(true, "card_background", Some(Color::argb(0x70, 0x22, 0x33, 0x44)));
        for appearance in [Skin::NeonTerminal.appearance().unwrap(), &custom] {
            export(&path, appearance).unwrap();
            let document: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
            assert_eq!(document.as_object().unwrap().len(), 3);
            assert_eq!(document["theme_version"], THEME_VERSION);
            assert_eq!(document["appearance"]["bar_labels_outside"], appearance.bar_labels_outside);
            assert_eq!(document["appearance"]["bar_edge_highlight"], appearance.bar_edge_highlight);
            for (name, dark) in [("light", false), ("dark", true)] {
                let colours = document["colours"][name].as_object().unwrap();
                for &(key, _) in KEYS {
                    assert_eq!(colours.contains_key(key), appearance.palettes.get(dark).is_overridden(key));
                }
            }
            assert_eq!(load(&path).unwrap(), *appearance);
        }
        assert_eq!(fs::read(existing).unwrap(), b"unrelated");
        assert_eq!(fs::read_dir(&folder).unwrap().count(), 2);
    }

    #[test]
    fn export_leaves_a_locked_destination_intact() {
        let folder = tmr::test_support::test_home().join("locked-theme-export");
        fs::create_dir_all(&folder).unwrap();
        let path = folder.join("My skin.json");
        fs::write(&path, b"previous contents").unwrap();
        let held = fs::OpenOptions::new().read(true).share_mode(0).open(&path).unwrap();
        assert!(export(&path, &Appearance::default()).is_err());
        drop(held);
        assert_eq!(fs::read(&path).unwrap(), b"previous contents");
        assert_eq!(fs::read_dir(&folder).unwrap().count(), 1);
    }

    #[test]
    fn shared_theme_uses_supported_fields_and_defaults_everything_else() {
        let loaded = parse(
            br##"{
            "theme_version":1,"app_version":"99.0","start_on_open":true,"integrations":"ignored",
            "appearance":{"outer_margin":4,"ui_font":"Missing Test Font","bar_labels_outside":true,"bar_edge_highlight":true,"future_size":{"v":2}},
            "colours":{"dark":{"accent":"#8022BBDD","future":"ignore"},"future":false}
        }"##,
        )
        .unwrap();
        let mut expected = Appearance {
            ui_font: "Missing Test Font".into(),
            outer_margin: 4.,
            bar_labels_outside: true,
            bar_edge_highlight: true,
            ..Appearance::default()
        };
        expected.palettes.set_colour(true, "accent", Some(Color::argb(0x80, 0x22, 0xBB, 0xDD)));
        assert_eq!(loaded, expected);
        assert_eq!(loaded.ui_family(), "Missing Test Font, Segoe UI Variable, Segoe UI");
        assert_eq!(parse(br#"{"theme_version":1}"#).unwrap(), Appearance::default());
        let example = parse(include_bytes!("../../../../dist/docs/example.theme.json")).unwrap();
        assert_eq!(example.outer_margin, 4.);
        assert_eq!(example.palettes.dark.accent, Color::rgb(0x5D, 0xD9, 0xBE));
    }

    #[test]
    fn comparison_colours_inherit_individually_in_older_or_partial_skins() {
        let old = parse(
            br##"{"theme_version":1,"colours":{"dark":{
            "chart_series_1":"#113355","chart_series_2":"#F08D54","chart_series_3":"#778899","chart_series_4":"#112266"
        }}}"##,
        )
        .unwrap();
        let partial = parse(br##"{"theme_version":1,"colours":{"dark":{"chart_series_8":"#F08D54"}}}"##).unwrap();
        let defaults = Appearance::default().palettes;
        let old_series = old.palettes.dark.chart_series();
        assert_eq!(old_series[..4], [
            Color::rgb(0x11, 0x33, 0x55),
            Color::rgb(0xF0, 0x8D, 0x54),
            Color::rgb(0x77, 0x88, 0x99),
            Color::rgb(0x11, 0x22, 0x66)
        ]);
        assert_eq!(old_series[4..], defaults.dark.chart_series()[4..]);
        let mut expected = defaults.dark.chart_series();
        expected[7] = Color::rgb(0xF0, 0x8D, 0x54);
        assert_eq!(partial.palettes.dark.chart_series(), expected);
        assert_eq!(partial.palettes.light.chart_series(), defaults.light.chart_series());
    }

    #[test]
    fn shared_theme_accepts_existing_window_files_and_resolves_their_selected_skin() {
        let legacy =
            parse(b"\xEF\xBB\xBF{\"theme\":\"light\",\"colours\":{},\"appearance\":{\"timer_size\":27},\"keep_serials\":true}").unwrap();
        assert_eq!(legacy, Appearance { timer_size: 27., ..Appearance::default() });
        let preset = Skin::from_id("mint").unwrap().appearance().unwrap();
        let uncustomised = br#"{"theme":"dark","chart":true,"start_on_open":false,"live_history":false}"#;
        assert_eq!(parse(uncustomised).unwrap(), Appearance::default());
        let loaded = parse(br#"{"skin":"mint","appearance":{"timer_size":27},"keep_serials":true}"#).unwrap();
        assert_eq!(&loaded, preset);
        assert_eq!(parse(br#"{"skin":"mint"}"#).unwrap(), *preset);
        assert_eq!(parse(br#"{"skin":"custom"}"#).unwrap(), Appearance::default());
        assert_eq!(parse(br#"{"appearance":{}}"#).unwrap(), Appearance::default());
    }

    #[test]
    fn importing_window_settings_reads_only_the_selected_custom_slot() {
        let mut file = serde_json::json!({
            "appearance": {"outer_margin":12},
            "custom_slots": {
                "custom-2": {"appearance":{"outer_margin":3, "future_font_style":{}}},
                "custom-3": {"colours":{"dark":{"accent":"#123456"}}}
            }
        });
        for (slot, margin, dark_accent) in [(Skin::Custom, 12., None), (Skin::Custom2, 3., None), (Skin::Custom3, 8., Some(0x12))] {
            file["skin"] = slot.id().into();
            let loaded = parse(&serde_json::to_vec(&file).unwrap()).unwrap();
            assert_eq!(loaded.outer_margin, margin);
            let dark = loaded.palettes.dark;
            assert_eq!(dark.is_overridden("accent").then_some(dark.accent.r), dark_accent);
        }
        assert_eq!(parse(br#"{"skin":"custom-2","appearance":{"ui_size":19}}"#).unwrap(), Appearance::default());
        for malformed in [br#"{"skin":"custom-3","custom_slots":[]}"#.as_slice(), br#"{"skin":"custom-2","custom_slots":{"custom-2":4}}"#] {
            assert!(parse(malformed).is_err());
        }
    }

    #[test]
    fn shared_theme_rejects_bad_versions_fields_and_unrelated_documents() {
        for (json, expected) in [
            (r#"{"theme_version":2,"appearance":{}}"#, "Unsupported theme_version 2"),
            (r#"{"theme_version":"1"}"#, "theme_version must be an integer"),
            (r#"{"skin":"missing","appearance":{}}"#, "skin ID"),
            (r#"{"appearance":false}"#, "appearance is not an object"),
            (r#"{"colours":[]}"#, "colours is not an object"),
            (r#"{"colours":{"dark":12}}"#, "colours.dark is not an object"),
            (r#"{"appearance":{"ui_size":9000}}"#, "appearance.ui_size"),
            (r#"{"appearance":{"bar_labels_outside":"yes"}}"#, "appearance.bar_labels_outside"),
            (r#"{"appearance":{"bar_edge_highlight":1}}"#, "appearance.bar_edge_highlight"),
            (r#"{"appearance":{"mono_font":"file:///share/font.ttf#Family"}}"#, "appearance.mono_font"),
            (r#"{"appearance":{"outer_margin":2},"colours":{"light":{"error":"red"}}}"#, "colours.light.error"),
            (r#"{"start_on_open":true}"#, "no TMR appearance settings"),
            (r#"{"custom_slots":false}"#, "no TMR appearance settings"),
            (r#"[]"#, "Invalid theme JSON"),
            (r#"{"appearance":{"ui_size":12}"#, "Invalid theme JSON"),
        ] {
            assert!(parse(json.as_bytes()).unwrap_err().contains(expected), "{json}");
        }
    }

    #[test]
    fn shared_theme_file_accepts_the_size_limit_and_rejects_an_extra_byte() {
        let path = tmr::test_support::test_home().join("size-limit-theme.json");
        let mut theme = br#"{"colours":{}}"#.to_vec();
        theme.resize(MAX_BYTES, b' ');
        std::fs::write(&path, &theme).unwrap();
        assert_eq!(load(&path).unwrap(), Appearance::default());
        theme.push(b' ');
        std::fs::write(&path, theme).unwrap();
        assert!(load(&path).unwrap_err().contains("256 KiB"));
    }
}
