//! The window's settings (TODO 109): `window.json` in the `settings\` folder of TMR's home (beside tmr.exe, or `TMR_HOME`), beside
//! `tmr-cfg.json`, which is the engine's record of this machine and its calibrations (`tmr::settings_file`). What a user sets, and what
//! the window keeps of its last session:
//!
//! | key             | what it is                                                                     | default   |
//! |-----------------|--------------------------------------------------------------------------------|-----------|
//! | `chart`         | show the throughput chart below the progress bar; the rate in the bar toggles it | `true`    |
//! | `meters`        | CPU usage and free RAM shown as `"both"`, `"text"` or `"gauges"`                 | `both`    |
//! | `scroll_temperatures` | automatically scroll dashboard temperatures when the readings exceed the available width | `true` |
//! | `theme`         | `"system"`, `"light"` or `"dark"`                                              | `system`  |
//! | `vibrance`      | strength of the display adjustment for all skins, from 0 to 100                 | 0         |
//! | `bar_labels_outside`, `bar_edge_highlight` | optional display overrides for each skin's chart layout | follow skin |
//! | `start_on_open` | the run starts as the window opens, as `--start` does                          | `false`   |
//! | `priorities`    | worker and window thread defaults for a run | Above normal, window follows workers |
//! | `keep_serials`  | the DIMMs' serials, the system's UUID and fingerprints in the run's output, log | `false`   |
//! |                 | and results, as `--serials` keeps them                                         |           |
//! | `parameters`    | the parameters box's text when tmr.exe is given none: the last run's           | none      |
//! | `size`          | the window's size, `[width, height]`, as it last closed                         | 860 × 960 |
//! | `position`      | its frame's top-left, `[x, y]` in screen pixels, as it last closed             | Windows'  |
//! | `frame_size`    | restored outer size in physical pixels, to identify its monitor at mixed DPI  | none      |
//! | `maximized`     | it closed maximized and opens so, restoring to `size` and `position`           | `false`   |
//! | `colours`       | the palette over its defaults, a `"dark"` and a `"light"` object (`palette.rs`) | none      |
//! | `appearance`    | fonts, sizes, spacing and chart label placement from Settings → Appearance     | built-in  |
//! | `skin`          | selected preset or Custom slot. Custom 1 uses the top-level appearance and colours | `default` |
//! | `custom_slots`  | appearance and colour overrides for Custom 2 and 3                             | none      |
//!
//! `position` and `maximized` are put back only onto the screens there now: mostly off them, the window opens where Windows puts it
//! (`placement.rs`). The window writes `chart` as it changes, `parameters` at Start, `size`, `position` and `maximized` as it closes (and
//! with any other save), and its Settings dialog's on edit, on closing Settings, or once active testing finishes. It keeps untouched
//! settings and notes. `serials`, which windows before `keep_serials` wrote (on, their default), is dropped unread.
//! Keys starting with `_` are notes. A missing file is the defaults; a bad key or value goes in the errors list and keeps its default. A
//! save is written whole, then as the file's last good copy, `window.json.bak` (`tmr::settings_file::save`), so a PC that goes down
//! mid-save keeps the last one. A file there that can't be read or isn't JSON takes that copy when it reads, which the errors list says,
//! and is kept as `window.json.unreadable`; with no copy that reads, it is the defaults, and the window doesn't write over it (the user's
//! to fix). `crates/tmr-gui/window.example.json` has every key at its default, a test keeping it so: copy it into TMR's `settings\` as
//! `window.json` and edit it.

mod appearance;
#[cfg(test)]
mod chart_preferences_tests;
mod presets;
pub(crate) mod theme_file;

use std::path::{Path, PathBuf};

use serde_json::{Map, Value};
use tmr::frontend::{Integrations, Priorities};
use tmr::language::{Language, LanguagePreference};

pub use self::appearance::{Appearance, AppearanceNumber};
pub(crate) use self::presets::Skin;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MeterDisplay {
    #[default]
    Both,
    Text,
    Gauges,
}

impl MeterDisplay {
    pub const OPTIONS: [(Self, &str, &str); 3] =
        [(Self::Both, "both", "Gauges and text"), (Self::Text, "text", "Text only"), (Self::Gauges, "gauges", "Gauges only")];
    pub fn index(self) -> usize {
        Self::OPTIONS.iter().position(|&(value, _, _)| value == self).expect("each display mode has a label")
    }
}

/// The window's theme: Windows', or always light or dark
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Theme {
    System,
    Light,
    Dark,
}

impl Theme {
    const NAMES: [(&str, Theme); 3] = [("system", Theme::System), ("light", Theme::Light), ("dark", Theme::Dark)];

    /// Its place in the theme selector
    pub fn index(self) -> usize {
        Self::NAMES.iter().position(|(_, theme)| *theme == self).unwrap_or(0)
    }

    pub fn at(index: usize) -> Self {
        Self::NAMES.get(index).map_or(Theme::System, |(_, theme)| *theme)
    }

    fn name(self) -> &'static str {
        Self::NAMES.iter().find(|(_, theme)| *theme == self).map_or("system", |(name, _)| name)
    }

    fn parse(value: &Value) -> Option<Self> {
        Self::NAMES.iter().find(|(name, _)| value.as_str() == Some(name)).map(|&(_, theme)| theme)
    }
}

fn vibrance_percent(value: &Value) -> Option<u8> {
    value.as_u64().filter(|&n| n <= 100).map(|n| n as u8)
}

/// Resolve a custom slot in a saved window. Missing entries inherit the default appearance.
fn custom_slot_fields(file: &Map<String, Value>, skin: Skin) -> Result<Option<&Map<String, Value>>, String> {
    if skin == Skin::Custom {
        return Ok(Some(file));
    }
    let Some(slots) = file.get("custom_slots") else { return Ok(None) };
    let slots = slots.as_object().ok_or("custom_slots is not an object")?;
    slots.get(skin.id()).map(|slot| slot.as_object().ok_or_else(|| format!("custom_slots.{} is not an object", skin.id()))).transpose()
}

fn read_custom_slots(file: &Map<String, Value>, problems: &mut Vec<String>) -> [Appearance; Skin::CUSTOM_SLOTS.len()] {
    Skin::CUSTOM_SLOTS.map(|skin| match custom_slot_fields(file, skin) {
        Ok(Some(fields)) => {
            let first = problems.len();
            let appearance = Appearance::read(fields, problems);
            if skin != Skin::Custom {
                for message in &mut problems[first..] {
                    *message = format!("custom_slots.{}.{message}", skin.id());
                }
            }
            appearance
        }
        Ok(None) => Appearance::default(),
        Err(error) => {
            if !problems.contains(&error) {
                problems.push(error);
            }
            Appearance::default()
        }
    })
}

fn write_bar_preference(file: &mut Map<String, Value>, key: &str, setting: Option<bool>) {
    if let Some(value) = setting {
        file.insert(key.into(), Value::Bool(value));
    } else {
        file.remove(key);
    }
}

/// The settings, and the file they came from
#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    pub chart: bool,
    pub language: LanguagePreference,
    pub live_history: bool,
    pub live_keep: tmr::live_history::Retention,
    pub integrations: Integrations,
    pub priorities: Priorities,
    pub language_windows: Option<Language>,
    pub auto_update: bool,
    pub dismissed_run: Option<String>,
    pub meters: MeterDisplay,
    pub scroll_temperatures: bool,
    pub theme: Theme,
    pub vibrance: u8,
    pub bar_labels_outside: Option<bool>,
    pub bar_edge_highlight: Option<bool>,
    pub(crate) skin: Skin,
    /// Indexed by Skin::custom_index. Custom 1 uses the original on-disk location.
    custom_slots: [Appearance; Skin::CUSTOM_SLOTS.len()],
    pub start_on_open: bool,
    /// Display state of the protected per-account switch. Only its own toggle writes the switch.
    pub allow_admin: bool,
    /// Display state of the per-account switch that keeps `--allow-unprotected`, written only by its own toggle, as `allow_admin`
    pub allow_unprotected: bool,
    /// The run's output, log and results keep the DIMMs' serials, the system's UUID and the machine's fingerprints: the window runs with
    /// `--serials`. Off by default, as a run without `--serials` leaves them out (the owner, 2026-11-23)
    pub keep_serials: bool,
    pub sanitize_bundles: bool,
    pub parameters: Option<String>,
    pub size: Option<(f64, f64)>,
    /// Its frame's top-left in screen pixels, and whether it was maximized, as it last closed (`placement.rs`)
    pub position: Option<(i32, i32)>,
    pub frame_size: Option<(i32, i32)>,
    pub maximized: bool,
    /// Last loaded/saved file. Appearance edits are merged against this baseline on the next save.
    file: Map<String, Value>,
    /// A full-slot import or reset also replaces fields that have changed on disk since this window opened.
    replace_slots: [bool; Skin::CUSTOM_SLOTS.len()],
    /// An explicit restore clears the chart overrides and vibrance even when another window has changed them.
    reset_display_preferences: bool,
    /// The file can't be read or isn't JSON, and wasn't kept aside: the window doesn't write over it
    unreadable: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            chart: true,
            language: LanguagePreference::System,
            live_history: true,
            live_keep: tmr::live_history::Retention::Latest,
            integrations: Integrations::default(),
            priorities: Priorities::default(),
            language_windows: None,
            auto_update: true,
            dismissed_run: None,
            meters: MeterDisplay::Both,
            scroll_temperatures: true,
            theme: Theme::System,
            vibrance: 0,
            bar_labels_outside: None,
            bar_edge_highlight: None,
            skin: Skin::Default,
            custom_slots: Default::default(),
            start_on_open: false,
            allow_admin: false,
            allow_unprotected: false,
            keep_serials: false,
            sanitize_bundles: true,
            parameters: None,
            size: None,
            position: None,
            frame_size: None,
            maximized: false,
            file: Map::new(),
            replace_slots: Default::default(),
            reset_display_preferences: false,
            unreadable: false,
        }
    }
}

/// The serials' setting as windows before `keep_serials` wrote it, on by default
const RETIRED_SERIALS: &str = "serials";

/// `window.json`, in the `settings\` of TMR's home, one still in the old place taken into it first (`tmr::settings_file::path`)
fn path() -> PathBuf {
    tmr::settings_file::path(&tmr::home::window_settings_name())
}

/// `text` as window.json's object, or why it isn't one
fn object(text: &str) -> Result<Map<String, Value>, String> {
    match serde_json::from_str::<Value>(text) {
        Ok(Value::Object(file)) => Ok(file),
        Ok(_) => Err("not a JSON object".to_string()),
        Err(e) => Err(e.to_string()),
    }
}

/// The settings file at `path` as an object: none when it isn't there, or why it can't be read or isn't one
fn read(path: &Path) -> Result<Option<Map<String, Value>>, String> {
    match tmr::home::read_settings(path).and_then(|b| String::from_utf8(b).map_err(std::io::Error::other)) {
        Ok(text) => object(&text).map(Some),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

/// A screen coordinate: a whole number of pixels that fits Win32's
fn pixel(value: &Value) -> Option<i32> {
    value.as_i64().and_then(|value| i32::try_from(value).ok())
}

impl Settings {
    pub fn can_save(&self) -> bool {
        !self.unreadable
    }

    /// `window.json`'s settings and colours, over the defaults, and what it gets wrong, for the window's errors list: it opens before
    /// Start sets up its logger, and maybe with no console
    pub fn load() -> (Self, Vec<String>) {
        Self::load_from(&path())
    }

    /// The settings file at `path`'s, over the defaults, and what it gets wrong. One there that can't be read or isn't JSON takes its
    /// last good copy (`tmr::settings_file::backup_of`) when that reads, said first, and is kept aside, the window writing over it only
    /// once it is (`tmr::settings_file::keep_aside`); with no copy that reads, the defaults, and the window doesn't write over it.
    fn load_from(path: &Path) -> (Self, Vec<String>) {
        let mut problems = Vec::new();
        let why = match read(path) {
            Ok(Some(file)) => {
                let settings = Self::over_defaults(file, &mut problems);
                return (settings, problems);
            }
            Ok(None) => return (Self::default(), problems),
            Err(why) => why,
        };
        let named = |path: &Path| path.file_name().map_or_else(|| path.display().to_string(), |name| name.display().to_string());
        let backup = tmr::settings_file::backup_of(path);
        let copy = named(&backup);
        let file = match read(&backup) {
            Ok(Some(file)) => file,
            not_taken => {
                let no_good =
                    not_taken.err().map_or_else(String::new, |bad| format!("; its last good copy, {copy}, is no good either ({bad})"));
                problems.push(format!("{why}: the defaults, and the window won't write over it{no_good}"));
                return (Settings { unreadable: true, ..Self::default() }, problems);
            }
        };
        let kept = tmr::settings_file::keep_aside(path);
        problems.push(match &kept {
            Ok(kept) => format!("{why}: its last good copy, {copy}, is taken; it is kept as {}", named(kept)),
            Err(e) => {
                format!("{why}: its last good copy, {copy}, is taken; it couldn't be kept aside ({e}), so the window won't write over it")
            }
        });
        let settings = Self::over_defaults(file, &mut problems);
        (Settings { unreadable: kept.is_err(), ..settings }, problems)
    }

    /// `text`'s settings and colours over the defaults, what it gets wrong into `problems`; why when it isn't a JSON object
    #[cfg(test)]
    fn parse(text: &str, problems: &mut Vec<String>) -> Result<Self, String> {
        object(text).map(|file| Self::over_defaults(file, problems))
    }

    /// `file`'s settings and colours over the defaults; what it gets wrong into `problems`, each keeping its default
    fn over_defaults(mut file: Map<String, Value>, problems: &mut Vec<String>) -> Self {
        let mut settings =
            Self { skin: Self::saved_skin(&file, problems), custom_slots: read_custom_slots(&file, problems), ..Self::default() };
        // The setting before `keep_serials`, which every window.json has had (`true`, its default, as the window wrote it): not read, so a
        // file written then doesn't keep the serials, and gone from the next save
        file.remove(RETIRED_SERIALS);
        file.remove("live_size_kib"); // Removed when live history became one whole-run file.
        for (key, value) in &file {
            let wrong = |what: &str| format!("{key} = {value} is not {what}");
            match key.as_str() {
                key if key.starts_with('_') => {}
                "language" => match value.as_str().and_then(LanguagePreference::parse) {
                    Some(language) => settings.language = language,
                    None => problems.push(wrong("a supported language")),
                },
                "language_windows" => settings.language_windows = value.as_str().and_then(Language::parse),
                "integrations" => settings.integrations = Integrations::parse(value, problems),
                "priorities" => settings.priorities = Priorities::parse(value, problems),
                "live_keep" => match value.as_str().and_then(tmr::live_history::Retention::parse) {
                    Some(keep) => settings.live_keep = keep,
                    None => problems.push(wrong("latest or paired")),
                },
                "live_history" => match value.as_bool() {
                    Some(on) => settings.live_history = on,
                    None => problems.push(wrong("true or false")),
                },
                "check_updates_on_open" => match value.as_bool() {
                    Some(on) => settings.auto_update = on,
                    None => problems.push(wrong("true or false")),
                },
                "dismissed_run" => {
                    if let Some(id) = value.as_str() {
                        settings.dismissed_run = Some(id.to_owned());
                    }
                }
                "chart" => match value.as_bool() {
                    Some(chart) => settings.chart = chart,
                    None => problems.push(wrong("true or false")),
                },
                "meters" => match MeterDisplay::OPTIONS.iter().find(|(_, name, _)| value.as_str() == Some(name)) {
                    Some((mode, _, _)) => settings.meters = *mode,
                    None => problems.push(wrong("both, text or gauges")),
                },
                "scroll_temperatures" => match value.as_bool() {
                    Some(scroll) => settings.scroll_temperatures = scroll,
                    None => problems.push(wrong("true or false")),
                },
                "start_on_open" => match value.as_bool() {
                    Some(start) => settings.start_on_open = start,
                    None => problems.push(wrong("true or false")),
                },
                "keep_serials" => match value.as_bool() {
                    Some(keep) => settings.keep_serials = keep,
                    None => problems.push(wrong("true or false")),
                },
                "sanitize_bundles" => match value.as_bool() {
                    Some(enabled) => settings.sanitize_bundles = enabled,
                    None => problems.push(wrong("true or false")),
                },
                "theme" => match Theme::parse(value) {
                    Some(theme) => settings.theme = theme,
                    None => problems.push(wrong("\"system\", \"light\" or \"dark\"")),
                },
                "vibrance" => match vibrance_percent(value) {
                    Some(percent) => settings.vibrance = percent,
                    None => problems.push(wrong("a whole percentage from 0 to 100")),
                },
                "bar_labels_outside" | "bar_edge_highlight" => {
                    if !value.is_null() && !value.is_boolean() {
                        problems.push(wrong("true, false or null (follow skin)"));
                    } else if key == "bar_labels_outside" {
                        settings.bar_labels_outside = value.as_bool();
                    } else {
                        settings.bar_edge_highlight = value.as_bool();
                    }
                }
                "parameters" => match value {
                    Value::Null => settings.parameters = None,
                    Value::String(text) => settings.parameters = Some(text.clone()),
                    _ => problems.push(wrong("a string")),
                },
                "size" => match value.as_array().map(|size| size.iter().map(Value::as_f64).collect::<Vec<_>>()).as_deref() {
                    Some([Some(width), Some(height)]) if *width > 0.0 && *height > 0.0 => settings.size = Some((*width, *height)),
                    _ => problems.push(wrong("[width, height]")),
                },
                // Whole pixels, either side of the primary screen's top-left
                "position" => match value.as_array().map(|at| at.iter().map(pixel).collect::<Vec<_>>()).as_deref() {
                    Some([Some(x), Some(y)]) => settings.position = Some((*x, *y)),
                    _ => problems.push(wrong("[x, y], in whole pixels")),
                },
                "frame_size" => match value.as_array().map(|at| at.iter().map(pixel).collect::<Vec<_>>()).as_deref() {
                    Some([Some(w), Some(h)]) if *w > 0 && *h > 0 => settings.frame_size = Some((*w, *h)),
                    _ => problems.push(wrong("[width, height], in positive whole pixels")),
                },
                "maximized" => match value.as_bool() {
                    Some(maximized) => settings.maximized = maximized,
                    None => problems.push(wrong("true or false")),
                },
                "skin" | "appearance" | "colours" | "custom_slots" => {}
                key => problems.push(format!("{key} is not a setting")),
            }
        }
        Settings { file, ..settings }
    }

    /// The settings this window can write, over the JSON it read, including any unknown keys.
    fn values(&self) -> Map<String, Value> {
        let mut file = self.file.clone();
        file.insert("language".into(), Value::from(self.language.code()));
        file.insert("live_history".into(), Value::from(self.live_history));
        file.insert("live_keep".into(), serde_json::json!(self.live_keep));
        let mut integrations = file.remove("integrations").and_then(|v| v.as_object().cloned()).unwrap_or_default();
        integrations.extend(serde_json::json!(self.integrations).as_object().expect("integrations object").clone());
        file.insert("integrations".into(), Value::Object(integrations));
        let mut priorities = file.remove("priorities").and_then(|v| v.as_object().cloned()).unwrap_or_default();
        priorities.extend(serde_json::json!(self.priorities).as_object().expect("priorities object").clone());
        file.insert("priorities".into(), Value::Object(priorities));
        if let Some(seen) = self.language_windows {
            file.insert("language_windows".into(), Value::from(seen.code()));
        } else {
            file.remove("language_windows");
        }
        file.insert("check_updates_on_open".into(), Value::Bool(self.auto_update));
        if let Some(id) = &self.dismissed_run {
            file.insert("dismissed_run".into(), Value::from(id.clone()));
        }
        file.insert("chart".to_string(), Value::Bool(self.chart));
        file.insert("meters".into(), Value::from(MeterDisplay::OPTIONS[self.meters.index()].1));
        file.insert("scroll_temperatures".into(), Value::Bool(self.scroll_temperatures));
        file.insert("theme".to_string(), Value::String(self.theme.name().to_string()));
        file.insert("vibrance".into(), Value::from(self.vibrance));
        write_bar_preference(&mut file, "bar_labels_outside", self.bar_labels_outside);
        write_bar_preference(&mut file, "bar_edge_highlight", self.bar_edge_highlight);
        file.insert("start_on_open".to_string(), Value::Bool(self.start_on_open));
        file.insert("keep_serials".to_string(), Value::Bool(self.keep_serials));
        file.insert("sanitize_bundles".into(), Value::Bool(self.sanitize_bundles));
        file.insert("parameters".to_string(), self.parameters.clone().map_or(Value::Null, Value::String));
        if let Some((width, height)) = self.size {
            file.insert("size".to_string(), serde_json::json!([width, height]));
        }
        if let Some((x, y)) = self.position {
            file.insert("position".to_string(), serde_json::json!([x, y]));
        }
        if let Some((width, height)) = self.frame_size {
            file.insert("frame_size".into(), serde_json::json!([width, height]));
        }
        file.insert("maximized".to_string(), Value::Bool(self.maximized));
        file
    }

    fn file_text(file: &Map<String, Value>) -> String {
        let mut text = serde_json::to_string_pretty(file).expect("a JSON object");
        text.push('\n');
        text
    }

    fn text(&self) -> String {
        Self::file_text(&self.values())
    }

    /// Writes `window.json`, whole, then its last good copy (`tmr::settings_file::save`: in place where `settings\` takes no new file),
    /// unless the file there couldn't be read or isn't JSON and wasn't kept aside (the user's to fix); why it couldn't, otherwise
    pub fn save(&mut self) -> Result<(), String> {
        self.save_to(&path())
    }

    /// Closing Settings or the main window during a run may save the skin while run preferences and placement still wait.
    pub fn save_appearance(&mut self) -> Result<(), String> {
        self.save_appearance_to(&path())
    }

    pub(crate) fn active_appearance(&self) -> &Appearance {
        self.skin.appearance().unwrap_or_else(|| &self.custom_slots[self.skin.custom_index().expect("custom skin")])
    }

    pub(crate) fn select_skin(&mut self, skin: Skin) {
        self.skin = skin;
    }

    /// Called after an edit differs from the displayed value. Editing a preset first copies the displayed look into Custom 1.
    pub(crate) fn edit_custom(&mut self) -> &mut Appearance {
        if let Some(preset) = self.skin.appearance() {
            self.replace_custom(preset.clone());
        }
        &mut self.custom_slots[self.skin.custom_index().expect("editing a custom skin")]
    }

    pub(crate) fn replace_custom(&mut self, appearance: Appearance) {
        let slot = self.skin.custom_index().unwrap_or(0);
        self.custom_slots[slot] = appearance;
        self.skin = Skin::CUSTOM_SLOTS[slot];
        self.replace_slots[slot] = true;
    }

    pub fn reset_appearance(&mut self) {
        self.custom_slots = Default::default();
        self.skin = Skin::Default;
        self.replace_slots.fill(true);
        self.vibrance = 0;
        self.bar_labels_outside = None;
        self.bar_edge_highlight = None;
        self.reset_display_preferences = true;
    }

    /// Both recorder controls persist just this preference. Another window's later placement save must preserve it.
    pub fn set_live_history(&mut self, on: bool) -> Result<(), String> {
        if self.live_history != on {
            let path = path();
            let _held = tmr::settings_file::lock(&path)?;
            let mut stored = Self::writable_copy(&path)?;
            stored.live_history = on;
            tmr::settings_file::save(&path, stored.text().as_bytes())?;
            self.live_history = on;
        }
        Ok(())
    }

    /// Reload under the settings lock so two windows editing different integration switches keep both choices.
    pub fn save_integrations(&mut self, next: Integrations) -> Result<(), String> {
        let path = path();
        let _held = tmr::settings_file::lock(&path)?;
        let mut stored = Self::writable_copy(&path)?;
        let previous = serde_json::json!(self.integrations);
        let mut merged = serde_json::json!(stored.integrations);
        for (key, value) in serde_json::json!(next).as_object().expect("integrations object") {
            if previous[key] != *value {
                merged[key] = value.clone();
            }
        }
        stored.integrations = Integrations::parse(&merged, &mut Vec::new());
        tmr::settings_file::save(&path, stored.text().as_bytes())?;
        self.integrations = stored.integrations;
        Ok(())
    }

    fn writable_copy(path: &Path) -> Result<Self, String> {
        let (stored, problems) = Self::load_from(path);
        if stored.unreadable { Err(problems.join("\n")) } else { Ok(stored) }
    }

    /// Load under the caller's settings lock. Both save paths check the reset generation before applying any local edit.
    fn latest_file(&self, path: &Path) -> Result<Map<String, Value>, String> {
        let present = match read(path) {
            Ok(present) => present,
            Err(why) => Some(read(&tmr::settings_file::backup_of(path))?.ok_or(why)?),
        };
        if present.as_ref().and_then(|file| file.get(tmr::settings_file::RESET_ID)) != self.file.get(tmr::settings_file::RESET_ID) {
            return Err("This window's settings were reset in another process. Reopen TMR to use the restored defaults.".into());
        }
        // Recreate a missing file from the loaded settings. A new window's baseline here is simply an empty map.
        Ok(present.unwrap_or_else(|| self.file.clone()))
    }

    /// Before the picker existed, appearance and colour overrides always applied directly to the displayed window.
    fn saved_skin(file: &Map<String, Value>, problems: &mut Vec<String>) -> Skin {
        if let Some(value) = file.get("skin") {
            if let Some(skin) = value.as_str().and_then(Skin::from_id) {
                return skin;
            }
            problems.push(format!("skin = {value} is not a recognised skin"));
        }
        if file.contains_key("appearance") || file.contains_key("colours") { Skin::Custom } else { Skin::Default }
    }

    fn merge_appearance(&self, merged: &mut Map<String, Value>, before: &Self) {
        for (index, skin) in Skin::CUSTOM_SLOTS.into_iter().enumerate() {
            let current = &self.custom_slots[index];
            let old = &before.custom_slots[index];
            let replace = self.replace_slots[index];
            if !replace && current == old {
                continue;
            }
            if skin == Skin::Custom {
                current.merge_into(merged, old, replace);
            } else {
                let mut fields = custom_slot_fields(merged, skin).ok().flatten().cloned().unwrap_or_default();
                current.merge_into(&mut fields, old, replace);
                let value = (!fields.is_empty()).then_some(Value::Object(fields));
                appearance::write_key(merged, &["custom_slots", skin.id()], value);
            }
        }
        if self.replace_slots.contains(&true) || self.skin != before.skin {
            merged.insert("skin".into(), Value::from(self.skin.id()));
        } else if before.skin == Skin::Custom
            && self.custom_slots[0] != before.custom_slots[0]
            && !["skin", "appearance", "colours"].iter().any(|key| merged.contains_key(*key))
        {
            // An edit can remove a legacy file's last override. Keep its selected Custom slot across the next restart.
            merged.insert("skin".into(), Value::from(Skin::Custom.id()));
        }
        if self.theme != before.theme {
            merged.insert("theme".into(), Value::from(self.theme.name()));
        }
        if self.reset_display_preferences || self.vibrance != before.vibrance {
            merged.insert("vibrance".into(), Value::from(self.vibrance));
        }
        for (key, current, old) in [
            ("bar_labels_outside", self.bar_labels_outside, before.bar_labels_outside),
            ("bar_edge_highlight", self.bar_edge_highlight, before.bar_edge_highlight),
        ] {
            if self.reset_display_preferences || current != old {
                write_bar_preference(merged, key, current);
            }
        }
    }

    fn save_appearance_to(&mut self, path: &Path) -> Result<(), String> {
        if self.unreadable {
            return Ok(());
        }
        let before = Self::over_defaults(self.file.clone(), &mut Vec::new());
        if !self.replace_slots.contains(&true)
            && self.skin == before.skin
            && self.custom_slots == before.custom_slots
            && self.theme == before.theme
            && self.vibrance == before.vibrance
            && self.bar_labels_outside == before.bar_labels_outside
            && self.bar_edge_highlight == before.bar_edge_highlight
        {
            return Ok(());
        }
        let _held = tmr::settings_file::lock(path)?;
        let mut merged = self.latest_file(path)?;
        self.merge_appearance(&mut merged, &before);
        tmr::settings_file::save(path, Self::file_text(&merged).as_bytes())?;
        self.saved_appearance(merged);
        Ok(())
    }

    /// Adopt the merged skin after a successful write. Other pending local preferences keep their existing baseline.
    fn saved_appearance(&mut self, mut merged: Map<String, Value>) {
        self.custom_slots = read_custom_slots(&merged, &mut Vec::new());
        self.skin = Self::saved_skin(&merged, &mut Vec::new());
        self.theme = merged.get("theme").and_then(Theme::parse).unwrap_or(Theme::System);
        self.vibrance = merged.get("vibrance").and_then(vibrance_percent).unwrap_or_default();
        self.bar_labels_outside = merged.get("bar_labels_outside").and_then(Value::as_bool);
        self.bar_edge_highlight = merged.get("bar_edge_highlight").and_then(Value::as_bool);
        for key in ["skin", "appearance", "colours", "custom_slots", "theme", "vibrance", "bar_labels_outside", "bar_edge_highlight"] {
            if let Some(section) = merged.remove(key) {
                self.file.insert(key.into(), section);
            } else {
                self.file.remove(key);
            }
        }
        self.replace_slots.fill(false);
        self.reset_display_preferences = false;
    }

    /// `save`, to the settings file at `path`
    fn save_to(&mut self, path: &Path) -> Result<(), String> {
        if self.unreadable {
            return Ok(());
        }
        let _held = tmr::settings_file::lock(path)?;
        let file = self.latest_file(path)?;
        let has_recorder_switch = file.get("live_history").is_some_and(Value::is_boolean);
        let mut merged = Self::over_defaults(file, &mut Vec::new()).values();
        let before = Self::over_defaults(self.file.clone(), &mut Vec::new());
        let previous = before.values();
        let local = self.values();
        // A save from another window can change the other thread priority independently.
        for key in ["worker", "window"] {
            if local["priorities"][key] != previous["priorities"][key] {
                merged.get_mut("priorities").expect("priorities object")[key] = local["priorities"][key].clone();
            }
        }
        // A window's position, size, and restored state describe one observation. Mixing them across windows can select the wrong monitor.
        let placement = ["size", "position", "frame_size", "maximized"];
        if placement.iter().any(|key| local.get(*key) != previous.get(*key)) {
            for key in placement {
                match local.get(key) {
                    Some(value) => {
                        merged.insert(key.into(), value.clone());
                    }
                    None => {
                        merged.remove(key);
                    }
                }
            }
        }
        // A settings or placement save should not revert changes made in another window. The recorder and integration switches use
        // their dedicated writers; their latest saved value wins even when the local window still displays the preceding state.
        for (key, value) in &local {
            if !(matches!(key.as_str(), "priorities" | "integrations") || key == "live_history" && has_recorder_switch)
                && previous.get(key) != Some(value)
            {
                merged.insert(key.clone(), value.clone());
            }
        }
        for key in previous.keys().filter(|key| !local.contains_key(*key)) {
            merged.remove(key);
        }
        self.merge_appearance(&mut merged, &before);
        tmr::settings_file::save(path, Self::file_text(&merged).as_bytes())?;
        self.file = local;
        self.priorities = Priorities::parse(&merged["priorities"], &mut Vec::new());
        self.file.insert("priorities".into(), merged["priorities"].clone());
        self.saved_appearance(merged);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Mutex, MutexGuard};

    use super::*;
    use crate::palette::{KEYS, Palettes, format_colour};

    /// These cross-frontend fixtures exercise the real settings path. `cargo test` shares one temporary home among its threads.
    fn shared_window_file() -> (MutexGuard<'static, ()>, PathBuf) {
        static FILE: Mutex<()> = Mutex::new(());
        let guard = FILE.lock().unwrap_or_else(|e| e.into_inner());
        tmr::test_support::test_home();
        let file = path();
        for stale in [&file, &tmr::settings_file::backup_of(&file)] {
            match std::fs::remove_file(stale) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => panic!("{}: {e}", stale.display()),
            }
        }
        (guard, file)
    }

    #[test]
    fn a_window_open_before_reset_cannot_restore_old_preferences_on_close() {
        let path = tmr::test_support::test_home().join("gui-reset").join("window.json");
        tmr::settings_file::save(&path, b"{}").unwrap();
        let mut old = Settings { start_on_open: true, live_keep: tmr::live_history::Retention::Paired, ..Default::default() };
        old.save_to(&path).unwrap();
        let defaults = serde_json::json!({(tmr::settings_file::RESET_ID): "new generation"}).to_string();
        tmr::settings_file::save(&path, defaults.as_bytes()).unwrap();
        assert!(old.save_to(&path).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), defaults.as_bytes());
        let (mut restored, _) = Settings::load_from(&path);
        assert!(!restored.start_on_open);
        restored.save_to(&path).unwrap();
        assert_eq!(read(&path).unwrap().unwrap()[tmr::settings_file::RESET_ID], "new generation");
    }

    /// The example file: every setting at its default, and the colours' every key at its default, with what each is
    fn example_text() -> String {
        let colours = crate::palette::example_colours();
        format!(
            "{{\n  \"_about\": [\n    \
             \"Copy this file into the settings folder in TMR's home (beside tmr.exe, or TMR_HOME) as window.json and edit it.\",\n    \
             \"It is read when the window opens. Keys starting with _ are notes.\",\n    \
             \"chart: the throughput chart shows. theme: system, light or dark.\",\n    \
             \"scroll_temperatures: automatically scroll dashboard temperatures when the readings exceed the available width.\",\n    \
             \"vibrance: display adjustment from 0 to 100. Zero shows the skin's original colours.\",\n    \
             \"start_on_open: the run starts as the window opens, as --start does.\",\n    \
             \"keep_serials: the DIMMs' serials, the system's UUID and fingerprints in the run's output, log and results, as --serials \
             keeps them; false, the default, leaves them out.\",\n    \
             \"parameters: the parameters box's text when tmr.exe is given none; the window keeps the last run's.\",\n    \
             \"size: [width, height], as it last closed.\",\n    \
             \"position: [x, y], its top-left in screen pixels, as it last closed; off the screens now, Windows places it.\",\n    \
             \"maximized: it closed maximized, and opens so; size and position are what it restores to.\",\n    \
             \"skin: default and default-narrow select the spaced and narrow presets. custom, custom-2 and custom-3 select editable slots.\",\n    \
             \"custom_slots: Custom 2 and Custom 3 have their own appearance and colours. Custom 1 uses the top-level appearance and colours.\",\n    \
             \"appearance: font families (empty uses the default), font sizes and spacing in DIPs. Edit these in Settings > Appearance.\",\n    \
             \"bar_labels_outside and bar_edge_highlight: null or omitted follows the skin, true or false overrides every skin.\",\n    \
             \"Inside appearance, the same keys are the Custom skin's own settings for label placement and the bottom edge.\",\n    \
             \"colours: #RRGGBB or #AARRGGBB (alpha first). Leave a key out to inherit its theme or Windows brush.\"\n  ],\n  \
             \"language\": \"system\",\n  \"live_history\": true,\n  \"live_keep\": \"latest\",\n  \
             \"priorities\": {{\n    \"worker\": \"above-normal\",\n    \"window\": null\n  }},\n  \
             \"integrations\": {{\n    \"auto_detect\": true,\n    \"zen_timings\": true,\n    \"zen_sensors\": true,\n    \
             \"libre_sensors\": true,\n    \"sensor_scope\": \"light\",\n    \"zen_transport\": \"file\",\n    \"lhm_transport\": \"http\",\n    \"zen_file\": null,\n    \"sample_seconds\": 2,\n    \"zen_expected_seconds\": null,\n    \
             \"zen_start\": false,\n    \"lhm_start\": false,\n    \"zen_close_on_exit\": true,\n    \"lhm_close_on_exit\": true,\n    \
             \"zen_priority\": \"tmr+1\",\n    \"lhm_priority\": \"tmr+1\",\n    \"zen_interval_ms\": null,\n    \"lhm_interval_ms\": null,\n    \
             \"wait_for_feeds\": false,\n    \"wait_seconds\": 30,\n    \"fail_on_timeout\": false\n  }},\n  \
             \"check_updates_on_open\": true,\n  \"chart\": true,\n  \"meters\": \"both\",\n  \"scroll_temperatures\": true,\n  \
             \"theme\": \"system\",\n  \
             \"vibrance\": 0,\n  \"bar_labels_outside\": null,\n  \"bar_edge_highlight\": null,\n  \"skin\": \"default\",\n  \"custom_slots\": {{}},\n  \
             \"start_on_open\": false,\n  \"keep_serials\": false,\n  \"sanitize_bundles\": true,\n  \
             \"parameters\": null,\n  \
             \"maximized\": false,\n  \"appearance\": {{\n    \"ui_font\": \"\",\n    \"mono_font\": \"\",\n    \
             \"ui_size\": 14,\n    \"mono_size\": 12,\n    \"timer_size\": 20,\n    \
             \"outer_margin\": 8,\n    \"group_spacing\": 8,\n    \"item_spacing\": 6,\n    \
             \"bar_labels_outside\": false,\n    \"bar_edge_highlight\": false\n  }},\n  \"colours\": {colours}\n}}\n"
        )
    }

    /// `window.example.json` is every key at its default; `TMR_BLESS=1 cargo test -p test-memory-r-gui` rewrites it, as it does the
    /// console's goldens
    #[test]
    fn the_example_file_has_every_key_at_its_default() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("window.example.json");
        let text = example_text();
        if std::env::var_os("TMR_BLESS").is_some_and(|v| v == "1") {
            std::fs::write(&path, &text).expect("the example file");
        }
        let saved = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}; `TMR_BLESS=1` writes it", path.display()));
        assert_eq!(
            saved.replace("\r\n", "\n"),
            text,
            "{} is stale: `TMR_BLESS=1 cargo test -p test-memory-r-gui` rewrites it",
            path.display()
        );
        let mut problems = Vec::new();
        let settings = Settings::parse(&text, &mut problems).expect("an object");
        let example: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(example["integrations"], serde_json::json!(Integrations::default()));
        assert_eq!((settings.chart, settings.theme, settings.start_on_open, settings.parameters), (true, Theme::System, false, None));
        assert_eq!(settings.skin, Skin::Default);
        assert_eq!(settings.vibrance, 0);
        assert_eq!((settings.position, settings.maximized), (None, false));
        for dark in [false, true] {
            for &(key, _) in KEYS {
                let palette = settings.custom_slots[0].palettes.get(dark);
                assert_eq!(palette.colour(key), Palettes::DEFAULT.get(dark).colour(key));
                assert!(palette.is_overridden(key));
            }
        }
        assert_eq!(Appearance { palettes: Palettes::DEFAULT, ..settings.custom_slots[0].clone() }, Appearance::default());
        assert!(problems.is_empty(), "{problems:?}");
    }

    #[test]
    fn dashboard_temperature_scrolling_survives_restart_and_other_window_saves() {
        let path = tmr::test_support::test_home().join("temperature-scroll").join("window.json");
        tmr::settings_file::save(&path, br#"{"chart":true}"#).unwrap();
        let (mut first, problems) = Settings::load_from(&path);
        assert!(problems.is_empty(), "{problems:?}");
        assert!(first.scroll_temperatures, "older settings default to scrolling");
        let mut other = first.clone();
        first.scroll_temperatures = false;
        first.save_to(&path).unwrap();
        other.chart = false;
        other.save_to(&path).unwrap();
        let (mut reopened, problems) = Settings::load_from(&path);
        assert!(problems.is_empty(), "{problems:?}");
        assert!(!reopened.scroll_temperatures);
        reopened.scroll_temperatures = true;
        reopened.save_to(&path).unwrap();
        assert!(Settings::load_from(&path).0.scroll_temperatures);
    }

    #[test]
    fn a_saved_language_and_opt_out_survive_a_round_trip() {
        let mut problems = Vec::new();
        let settings = Settings::parse(r#"{"language":"ja","check_updates_on_open":false}"#, &mut problems).unwrap();
        assert_eq!((settings.language, settings.auto_update), (LanguagePreference::Fixed(Language::Japanese), false));
        let reloaded = Settings::parse(&settings.text(), &mut problems).unwrap();
        assert_eq!((reloaded.language, reloaded.auto_update), (LanguagePreference::Fixed(Language::Japanese), false));
        assert!(problems.is_empty());
    }

    #[test]
    fn appearance_reads_valid_fields_and_defaults_bad_values_individually() {
        let mut problems = Vec::new();
        let text = r#"{"appearance":{"ui_font":"Segoe UI","mono_font":"file://path#family","ui_size":"14","mono_size":10.5,
                     "outer_margin":0,"item_spacing":-1,"group_spacing":1000,"_note":"my colours"}}"#;
        let [a, _, _] = Settings::parse(text, &mut problems).unwrap().custom_slots;
        assert_eq!(a.ui_font, "Segoe UI");
        assert_eq!(a.mono_family(), "Cascadia Mono, Consolas");
        assert_eq!((a.ui_size, a.mono_size, a.outer_margin, a.item_spacing, a.group_spacing), (14., 10.5, 0., 6., 8.));
        assert_eq!(problems.len(), 4, "{problems:?}");
        for field in AppearanceNumber::ALL {
            let (min, max) = field.bounds();
            let mut chosen = Appearance::default();
            field.set(&mut chosen, min - 1.);
            assert_eq!(field.get(&chosen), min);
            field.set(&mut chosen, max + 1.);
            field.set(&mut chosen, f64::NAN);
            assert_eq!(field.get(&chosen), max);
        }
    }

    #[test]
    fn appearance_edits_merge_across_windows_and_restore_only_owned_settings() {
        let file = tmr::test_support::test_home().join("appearance").join("window.json");
        let original = r##"{"theme":"dark","live_history":false,"start_on_open":true,"future_top":9,"appearance":{"future":"keep"},
                           "colours":{"light":{"future":"keep"},"dark":{"_note":1,"chart_grid":"#123456"},"future":{"foo":1}}}"##;
        tmr::settings_file::save(&file, original.as_bytes()).unwrap();
        let (mut first, _) = Settings::load_from(&file);
        let mut second = first.clone();
        first.custom_slots[0].mono_font = "Other Mono".into();
        first.custom_slots[0].bar_labels_outside = true;
        let accent = first.custom_slots[0].palettes.dark.accent;
        first.custom_slots[0].palettes.set_colour(true, "accent", Some(accent));
        first.save_to(&file).unwrap();
        second.custom_slots[0].outer_margin = 4.;
        second.custom_slots[0].bar_edge_highlight = true;
        second.custom_slots[0].palettes.set_colour(false, "error", Some(accent));
        second.save_to(&file).unwrap();
        first.chart = false;
        first.save_to(&file).unwrap();
        let (loaded, _) = Settings::load_from(&file);
        assert_eq!(loaded.custom_slots[0].outer_margin, 4.);
        assert!(loaded.custom_slots[0].bar_labels_outside);
        assert!(loaded.custom_slots[0].bar_edge_highlight);
        assert_eq!(loaded.custom_slots[0].mono_family(), "Other Mono, Cascadia Mono, Consolas");
        assert!(loaded.custom_slots[0].palettes.dark.is_overridden("accent"), "an explicit default can override a Windows brush");
        assert_eq!(loaded.custom_slots[0].palettes.light.error, accent);

        second.custom_slots[0].palettes.set_colour(true, "accent", None);
        second.save_to(&file).unwrap();
        let data = read(&file).unwrap().unwrap();
        assert_eq!(data["colours"]["dark"].get("accent"), None);
        assert_eq!(data["colours"]["dark"]["chart_grid"], "#123456");
        assert_eq!(data["colours"]["light"]["error"], format_colour(accent));

        first.reset_appearance();
        first.save_to(&file).unwrap();
        let data = read(&file).unwrap().unwrap();
        assert_eq!(data["appearance"], serde_json::json!({"future":"keep"}));
        assert_eq!(data["colours"], serde_json::json!({"light":{"future":"keep"},"dark":{"_note":1},"future":{"foo":1}}));
        assert_eq!(data["theme"], "dark");
        assert_eq!(data["live_history"], false);
        assert_eq!(data["start_on_open"], true);
        assert_eq!(data["chart"], false);
        assert_eq!(data["future_top"], 9);
        assert_eq!(Settings::load_from(&file).0.custom_slots[0], Appearance::default());
    }

    #[test]
    fn appearance_save_retries_after_a_bad_file_and_recreates_a_missing_file() {
        let file = tmr::test_support::test_home().join("appearance-retry").join("window.json");
        let original = br##"{"appearance":{"outer_margin":1},"colours":{"dark":{"error":"#654321"}},"chart":false,"_note":"keep"}"##;
        tmr::settings_file::save(&file, original).unwrap();
        let (mut settings, _) = Settings::load_from(&file);
        settings.custom_slots[0].outer_margin = 4.;
        std::fs::write(&file, b"{broken").unwrap();
        std::fs::write(tmr::settings_file::backup_of(&file), b"[]").unwrap();
        assert!(settings.save_to(&file).is_err());
        assert_eq!(std::fs::read(&file).unwrap(), b"{broken");
        std::fs::remove_file(&file).unwrap();
        settings.save_to(&file).unwrap();
        let (reloaded, problems) = Settings::load_from(&file);
        assert_eq!(reloaded.custom_slots[0].outer_margin, 4.);
        assert!(reloaded.custom_slots[0].palettes.dark.is_overridden("error"));
        assert_eq!(reloaded.file["_note"], "keep");
        assert!(!reloaded.chart);
        assert!(problems.is_empty());
    }

    #[test]
    fn appearance_only_save_leaves_deferred_run_and_window_settings_for_later() {
        let file = tmr::test_support::test_home().join("appearance-only").join("window.json");
        let original = serde_json::json!({"chart":true,"integrations":{"auto_detect":false},"_note":"keep"});
        tmr::settings_file::save(&file, original.to_string().as_bytes()).unwrap();
        let (mut settings, _) = Settings::load_from(&file);
        settings.chart = false;
        settings.live_keep = tmr::live_history::Retention::Paired;
        settings.custom_slots[0].outer_margin = 3.;
        settings.save_appearance_to(&file).unwrap();
        let mut just_skin = original;
        just_skin["appearance"] = serde_json::json!({"outer_margin":3.0});
        assert_eq!(Value::Object(read(&file).unwrap().unwrap()), just_skin);

        // A second close with no skin changes does not touch another writer's edits. The next complete save keeps both.
        just_skin["appearance"]["group_spacing"] = Value::from(2);
        tmr::settings_file::save(&file, just_skin.to_string().as_bytes()).unwrap();
        settings.save_appearance_to(&file).unwrap();
        assert_eq!(std::fs::read(&file).unwrap(), just_skin.to_string().as_bytes());
        settings.save_to(&file).unwrap();
        let (saved, _) = Settings::load_from(&file);
        assert_eq!(saved.custom_slots[0].group_spacing, 2.);
        assert_eq!(saved.custom_slots[0].outer_margin, 3.);
        assert!(!saved.chart);
        assert_eq!(saved.live_keep, tmr::live_history::Retention::Paired);
        assert!(!saved.integrations.auto_detect);
    }

    #[test]
    fn skin_selection_survives_restart_and_keeps_the_latest_custom_edits() {
        let file = tmr::test_support::test_home().join("skin-selection").join("window.json");
        let (mut fresh, problems) = Settings::load_from(&file);
        assert!(problems.is_empty());
        assert_eq!(fresh.skin, Skin::Default);
        fresh.vibrance = 20;
        fresh.save_appearance_to(&file).unwrap();
        assert_eq!(fresh.skin, Skin::Default);
        assert_eq!(Settings::load_from(&file).0.skin, Skin::Default);

        let original = serde_json::json!({"appearance":{"ui_size":17}, "live_history":false, "theme":"dark"});
        tmr::settings_file::save(&file, original.to_string().as_bytes()).unwrap();
        let (mut window, problems) = Settings::load_from(&file);
        assert!(problems.is_empty());
        assert_eq!(window.skin, Skin::Custom);
        let mut second = window.clone();
        window.select_skin(Skin::DefaultNarrow);
        window.save_appearance_to(&file).unwrap();
        let mut expected = original;
        expected["skin"] = Value::from(Skin::DefaultNarrow.id());
        assert_eq!(Value::Object(read(&file).unwrap().unwrap()), expected);

        // The other window's pending Custom edit merges without reselecting Custom.
        second.edit_custom().mono_size = 15.;
        second.save_to(&file).unwrap();
        let (mut reopened, problems) = Settings::load_from(&file);
        assert!(problems.is_empty());
        assert_eq!(reopened.skin, Skin::DefaultNarrow);
        assert_eq!(reopened.active_appearance(), Skin::DefaultNarrow.appearance().unwrap());
        reopened.select_skin(Skin::Custom);
        assert_eq!(reopened.active_appearance().ui_size, 17.);
        assert_eq!(reopened.active_appearance().mono_size, 15.);
        reopened.save_to(&file).unwrap();
        let (reopened, _) = Settings::load_from(&file);
        assert_eq!(reopened.skin, Skin::Custom);
        assert!(!reopened.live_history);
        assert_eq!(reopened.theme, Theme::Dark);

        // Clearing the only override in a pre-picker file keeps Custom selected.
        tmr::settings_file::save(&file, br#"{"appearance":{"outer_margin":3}}"#).unwrap();
        let (mut legacy, _) = Settings::load_from(&file);
        legacy.edit_custom().outer_margin = Appearance::default().outer_margin;
        legacy.save_appearance_to(&file).unwrap();
        assert_eq!(read(&file).unwrap().unwrap(), object(r#"{"skin":"custom"}"#).unwrap());
    }

    #[test]
    fn vibrance_and_display_mode_save_during_a_run_without_overwriting_custom_or_each_other() {
        let file = tmr::test_support::test_home().join("vibrance").join("window.json");
        let original = serde_json::json!({"skin":"mint","appearance":{"mono_size":15},"theme":"system"});
        tmr::settings_file::save(&file, original.to_string().as_bytes()).unwrap();
        let (mut first, _) = Settings::load_from(&file);
        let mut second = first.clone();
        let mut stale = first.clone();
        first.vibrance = 100;
        first.live_keep = tmr::live_history::Retention::Paired;
        first.save_appearance_to(&file).unwrap();
        second.theme = Theme::Light;
        second.save_appearance_to(&file).unwrap();
        assert_eq!(second.vibrance, 100);
        assert_eq!(second.skin, Skin::Mint);
        assert_eq!(read(&file).unwrap().unwrap().get("live_keep"), None);
        first.select_skin(Skin::Black);
        first.save_to(&file).unwrap();
        let (mut loaded, _) = Settings::load_from(&file);
        assert_eq!((loaded.theme, loaded.vibrance, loaded.custom_slots[0].mono_size), (Theme::Light, 100, 15.));
        loaded.reset_appearance();
        loaded.save_appearance_to(&file).unwrap();
        let restored = Settings::load_from(&file).0;
        assert_eq!((restored.theme, restored.vibrance, restored.skin), (Theme::Light, 0, Skin::Default));

        loaded.vibrance = 80;
        loaded.save_appearance_to(&file).unwrap();
        stale.reset_appearance();
        stale.save_appearance_to(&file).unwrap();
        assert_eq!(Settings::load_from(&file).0.vibrance, 0);

        for invalid in ["-1", "101", "0.5", "\"90\""] {
            let mut problems = Vec::new();
            let parsed = Settings::parse(&format!(r#"{{"vibrance":{invalid}}}"#), &mut problems).unwrap();
            assert_eq!(parsed.vibrance, 0);
            assert_eq!(problems.len(), 1);
        }
    }

    #[test]
    fn replacing_custom_from_a_preset_or_file_writes_the_whole_choice() {
        let file = tmr::test_support::test_home().join("skin-replacement").join("window.json");
        let original = r#"{"skin":"mint","appearance":{"outer_margin":32,"future":42},"theme":"light"}"#;
        tmr::settings_file::save(&file, original.as_bytes()).unwrap();
        let (mut window, _) = Settings::load_from(&file);
        let mut stale = window.clone();
        let mut fork = window.active_appearance().clone();
        fork.outer_margin = 3.;
        window.edit_custom().outer_margin = 3.;
        window.save_appearance_to(&file).unwrap();
        let (saved, _) = Settings::load_from(&file);
        assert_eq!(saved.skin, Skin::Custom);
        assert_eq!(saved.custom_slots[0], fork);

        // This window's old Custom matches its imported theme on some fields that the other window just changed.
        let imported = Appearance { outer_margin: 32., ..Appearance::default() };
        stale.replace_custom(imported.clone());
        stale.save_to(&file).unwrap();
        let (saved, _) = Settings::load_from(&file);
        assert_eq!(saved.active_appearance(), &imported);
        assert_eq!(saved.skin, Skin::Custom);
        assert_eq!(saved.file["appearance"]["future"], 42);
        assert_eq!(saved.theme, Theme::Light);

        stale.select_skin(Skin::Mint);
        stale.save_to(&file).unwrap();
        stale.reset_appearance();
        stale.save_appearance_to(&file).unwrap();
        let (saved, _) = Settings::load_from(&file);
        assert_eq!(saved.skin, Skin::Default);
        assert_eq!(saved.active_appearance(), &Appearance::default());
        assert_eq!(saved.file["appearance"]["future"], 42);
    }

    #[test]
    fn three_custom_slots_keep_edits_imports_and_selection_across_windows_and_restart() {
        let file = tmr::test_support::test_home().join("custom-slots").join("window.json");
        let original = br#"{"appearance":{"outer_margin":3},"custom_slots":{"custom-2":{"appearance":{"_note":1}},"future":{"data":27}}}"#;
        tmr::settings_file::save(&file, original).unwrap();
        let (mut first, problems) = Settings::load_from(&file);
        assert!(problems.is_empty());
        let mut second = first.clone();
        let mut reset = first.clone();
        assert_eq!(first.skin, Skin::Custom);
        first.select_skin(Skin::Custom2);
        first.replace_custom(Skin::Mint.appearance().unwrap().clone());
        first.edit_custom().outer_margin = 22.;
        first.save_appearance_to(&file).unwrap();

        second.select_skin(Skin::Custom3);
        second.edit_custom().outer_margin = 30.;
        second.save_to(&file).unwrap();
        first.edit_custom().ui_size = 21.;
        first.save_appearance_to(&file).unwrap();
        let (mut loaded, problems) = Settings::load_from(&file);
        assert!(problems.is_empty(), "{problems:?}");
        assert_eq!(loaded.skin, Skin::Custom3);
        assert_eq!(loaded.active_appearance().outer_margin, 30.);
        loaded.select_skin(Skin::Custom2);
        let mint = Appearance { outer_margin: 22., ui_size: 21., ..Skin::Mint.appearance().unwrap().clone() };
        assert_eq!(loaded.active_appearance(), &mint);
        loaded.select_skin(Skin::Custom);
        assert_eq!(loaded.active_appearance().outer_margin, 3.);

        loaded.select_skin(Skin::Ember);
        loaded.edit_custom().outer_margin = 15.;
        assert_eq!(loaded.skin, Skin::Custom);
        loaded.select_skin(Skin::Custom3);
        loaded.replace_custom(Appearance { mono_size: 18., ..Appearance::default() });
        loaded.save_appearance_to(&file).unwrap();
        assert_eq!(loaded.skin, Skin::Custom3);
        assert_eq!(loaded.custom_slots[0].outer_margin, 15.);
        assert_eq!(loaded.custom_slots[1], mint);
        assert_eq!(loaded.active_appearance().mono_size, 18.);

        reset.reset_appearance();
        reset.save_to(&file).unwrap();
        let (loaded, problems) = Settings::load_from(&file);
        assert!(problems.is_empty(), "{problems:?}");
        assert_eq!(loaded.skin, Skin::Default);
        assert!(loaded.custom_slots.iter().all(|slot| *slot == Appearance::default()));
        assert_eq!(loaded.file["custom_slots"], serde_json::json!({"custom-2":{"appearance":{"_note":1}},"future":{"data":27}}));
    }

    #[test]
    fn console_reads_the_window_choice_and_its_backup_without_writing() {
        use Language::{Japanese, Spanish};
        let (_guard, file) = shared_window_file();
        assert_eq!(LanguagePreference::saved(), LanguagePreference::System);
        assert!(!file.exists());
        let mut settings =
            Settings { language: LanguagePreference::Fixed(Japanese), language_windows: Some(Spanish), ..Settings::default() };
        settings.live_history = false;
        settings.live_keep = tmr::live_history::Retention::Paired;
        settings.save().unwrap();
        assert_eq!(LanguagePreference::saved(), LanguagePreference::Fixed(Japanese));
        assert_eq!(tmr::live_history::saved_preferences(), (false, tmr::live_history::Retention::Paired));
        assert!(!Settings::load().0.live_history);
        assert_eq!(Settings::load().0.language_windows, Some(Spanish));
        tmr::atomic_file::write(&file, b"{broken").unwrap();
        assert_eq!(LanguagePreference::saved(), LanguagePreference::Fixed(Japanese));
        assert_eq!(tmr::live_history::saved_preferences(), (false, tmr::live_history::Retention::Paired));
        assert_eq!(std::fs::read(&file).unwrap(), b"{broken");
        settings.language = LanguagePreference::System;
        settings.language_windows = None;
        settings.save().unwrap();
        assert_eq!(LanguagePreference::saved(), LanguagePreference::System);
        assert_eq!(Settings::load().0.language_windows, None);
    }

    #[test]
    fn independent_priority_edits_round_trip_through_current_and_backup_account_settings() {
        use tmr::frontend::ThreadPriority::{AboveNormal, High, Normal};
        let (_guard, file) = shared_window_file();
        tmr::settings_file::save(&file, br#"{"integrations":{"auto_detect":false}}"#).unwrap();
        assert_eq!(Priorities::saved(), Priorities::default(), "an older settings file has no priority choices");
        tmr::settings_file::save(&file, br#"{"_note":"keep","priorities":{"future":42}}"#).unwrap();
        let (mut first, problems) = Settings::load();
        assert!(problems.is_empty());
        assert_eq!(first.priorities, Priorities { worker: AboveNormal, window: None });
        let mut second = first.clone();
        first.priorities.worker = High;
        first.save().unwrap();
        second.priorities.window = Some(Normal);
        second.save().unwrap();
        assert_eq!(second.priorities, Priorities { worker: High, window: Some(Normal) });
        assert_eq!(Priorities::saved(), second.priorities);
        let stored = read(&file).unwrap().unwrap();
        assert_eq!(stored["_note"], "keep");
        assert_eq!(stored["priorities"]["future"], 42);
        tmr::atomic_file::write(&file, b"{broken").unwrap();
        assert_eq!(Priorities::saved(), second.priorities, "the run also reads the last good settings");
        second.priorities.window = None;
        second.save().unwrap();
        assert_eq!(Priorities::saved(), Priorities { worker: High, window: None });
        assert!(read(&file).unwrap().unwrap()["priorities"]["window"].is_null());
    }

    #[test]
    fn independent_windows_and_the_cli_keep_the_same_integration_choices() {
        let (_guard, file) = shared_window_file();
        let initial = br#"{"_note":"keep","integrations":{"future":42,"sample_seconds":0,"zen_sensors":false}}"#;
        tmr::settings_file::save(&file, initial).unwrap();
        let (mut first, problems) = Settings::load();
        assert_eq!(problems, ["integrations.sample_seconds must be 1, 2, 5 or 10"]);
        assert_eq!(first.integrations.sample_seconds, 2);
        assert!(!first.integrations.zen_sensors);
        assert_eq!(first.integrations.sensor_scope, tmr::frontend::SensorScope::Light);
        let mut second = first.clone();
        second.set_live_history(false).unwrap();
        first
            .save_integrations(Integrations {
                zen_timings: false,
                sensor_scope: tmr::frontend::SensorScope::Full,
                zen_expected_seconds: Some(4),
                zen_transport: tmr::frontend::ZenTransport::NamedPipe,
                lhm_transport: tmr::frontend::LhmTransport::NamedPipe,
                zen_start: true,
                zen_interval_ms: Some(1500),
                lhm_close_on_exit: false,
                wait_for_feeds: true,
                wait_seconds: 75,
                ..first.integrations.clone()
            })
            .unwrap();
        second
            .save_integrations(Integrations {
                sample_seconds: 5,
                auto_detect: false,
                fail_on_timeout: true,
                lhm_start: true,
                lhm_priority: tmr::frontend::CompanionPriority::AboveNormal,
                lhm_interval_ms: Some(500),
                ..second.integrations.clone()
            })
            .unwrap();
        first.chart = false;
        first.save().unwrap();
        let both = Integrations {
            auto_detect: false,
            zen_timings: false,
            zen_sensors: false,
            sensor_scope: tmr::frontend::SensorScope::Full,
            sample_seconds: 5,
            zen_expected_seconds: Some(4),
            zen_transport: tmr::frontend::ZenTransport::NamedPipe,
            lhm_transport: tmr::frontend::LhmTransport::NamedPipe,
            wait_for_feeds: true,
            wait_seconds: 75,
            fail_on_timeout: true,
            zen_start: true,
            zen_interval_ms: Some(1500),
            lhm_start: true,
            lhm_close_on_exit: false,
            lhm_priority: tmr::frontend::CompanionPriority::AboveNormal,
            lhm_interval_ms: Some(500),
            ..Default::default()
        };
        assert_eq!(Integrations::saved(), both);
        assert_eq!(Settings::load().0.integrations, both);
        let saved: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        assert_eq!(saved["integrations"]["future"], 42);
        assert_eq!(saved["_note"], "keep");
        assert_eq!(saved["chart"], false);
        assert!(!tmr::live_history::saved_preferences().0, "a placement or chart save in another window preserves the recorder switch");
        tmr::atomic_file::write(&file, b"{bad").unwrap();
        assert_eq!(Integrations::saved(), both, "the runner reads the same last good settings");
        assert_eq!(std::fs::read(file).unwrap(), b"{bad");
    }

    /// The file's settings over the defaults, a bad one keeping its default and saying so; a save keeps what it doesn't own, the colours
    /// and the notes; a file that isn't a JSON object says why
    #[test]
    fn a_settings_file_over_the_defaults_and_saved_with_what_it_had() {
        let mut problems = Vec::new();
        let text = r##"{"_note": "mine", "chart": false, "theme": "dark", "start_on_open": "yes", "size": [1600, 1000.4],
                        "parameters": "memory=50%", "colours": {"dark": {"accent": "#FF0000"}}, "zoom": 2}"##;
        let mut settings = Settings::parse(text, &mut problems).expect("an object");
        assert_eq!(settings.skin, Skin::Custom, "colour-only files predate the skin picker");
        assert_eq!((settings.chart, settings.theme, settings.start_on_open), (false, Theme::Dark, false));
        assert_eq!((settings.size, settings.parameters.as_deref()), (Some((1600.0, 1000.4)), Some("memory=50%")));
        assert_eq!(settings.custom_slots[0].palettes.dark.accent, windows_reactor::Color::rgb(0xFF, 0, 0));
        assert_eq!(problems, ["start_on_open = \"yes\" is not true or false", "zoom is not a setting"]);

        settings.chart = true;
        let saved: Value = serde_json::from_str(&settings.text()).expect("JSON");
        assert_eq!(
            (&saved["_note"], &saved["chart"], &saved["size"], &saved["colours"]["dark"]["accent"]),
            (&Value::from("mine"), &Value::from(true), &serde_json::json!([1600.0, 1000.4]), &Value::from("#FF0000"))
        );

        assert_eq!(Settings::parse("{", &mut Vec::new()).map(drop), Err("EOF while parsing an object at line 1 column 1".to_string()));
        assert_eq!(Settings::parse("[]", &mut Vec::new()).map(drop), Err("not a JSON object".to_string()));
    }

    /// A window.json damaged (a crash while it was written in place, an edit gone wrong) takes its last good copy, the version the last
    /// save wrote, which the errors list says first, and is kept aside, so the window writes over it, and the copy with it. One not there
    /// is the defaults, the copy left alone; with no copy that reads, the defaults, said, and the window doesn't write over it.
    #[test]
    fn a_damaged_settings_file_takes_its_last_good_copy() {
        let dir = tmr::test_support::test_home().join("gui-last-good");
        let path = dir.join(tmr::settings_file::FOLDER).join("window.json");
        let (copy, kept) = (tmr::settings_file::backup_of(&path), path.with_file_name("window.json.unreadable"));
        let mut saved =
            Settings { chart: false, theme: Theme::Dark, parameters: Some("plan=stability".to_string()), ..Settings::default() };
        saved.save_to(&path).expect("saved, settings\\ made");
        assert_eq!(std::fs::read(&copy).expect("the copy"), std::fs::read(&path).expect("the file"), "the version just written");

        std::fs::write(&path, b"{\n  \"chart\": fal").expect("damaged");
        let (restored, problems) = Settings::load_from(&path);
        assert_eq!((restored.chart, restored.theme, restored.parameters.as_deref()), (false, Theme::Dark, Some("plan=stability")));
        assert_eq!(problems, [
            "EOF while parsing a value at line 2 column 14: its last good copy, window.json.bak, is taken; it is kept as \
             window.json.unreadable"
        ]);
        assert_eq!(std::fs::read(&kept).expect("kept aside"), b"{\n  \"chart\": fal");
        Settings { chart: true, ..restored }.save_to(&path).expect("written over, as it is kept");
        let (again, problems) = Settings::load_from(&path);
        assert!(again.chart && problems.is_empty(), "{problems:?}");
        assert_eq!(std::fs::read(&copy).expect("the copy"), std::fs::read(&path).expect("the file"));

        std::fs::remove_file(&path).expect("deleted");
        let (fresh, problems) = Settings::load_from(&path);
        assert!(fresh == Settings::default() && problems.is_empty() && copy.exists(), "not there: the defaults, the copy left alone");

        std::fs::write(&path, b"[]").expect("not an object");
        std::fs::write(&copy, b"{").expect("nor the copy");
        let (mut neither, problems) = Settings::load_from(&path);
        assert!(neither.unreadable && neither.chart, "the defaults");
        assert_eq!(problems, [
            "not a JSON object: the defaults, and the window won't write over it; its last good copy, window.json.bak, is no good \
             either (EOF while parsing an object at line 1 column 1)"
        ]);
        neither.save_to(&path).expect("nothing to write");
        assert_eq!(std::fs::read(&path).expect("the file"), b"[]", "not written over");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Where the window closed: its position in whole pixels, either side of the primary screen's top-left, and maximized or not; a bad
    /// one keeps the default, Windows' place, and a save writes both, the position only once there is one
    #[test]
    fn where_the_window_closed_read_and_written() {
        let mut problems = Vec::new();
        let mut settings =
            Settings::parse(r#"{"position": [-1500, 40], "maximized": true, "chart": false}"#, &mut problems).expect("an object");
        assert_eq!((settings.position, settings.maximized, problems.len()), (Some((-1500, 40)), true, 0), "{problems:?}");
        assert_eq!(settings.frame_size, None, "legacy files have only client DIPs and position");
        settings.frame_size = Some((1225, 1139));
        settings.position = Some((2600, -8));
        let saved: Value = serde_json::from_str(&settings.text()).expect("JSON");
        assert_eq!(Settings::parse(&saved.to_string(), &mut problems).unwrap().frame_size, settings.frame_size);
        assert!(problems.is_empty());
        assert_eq!(
            (&saved["position"], &saved["maximized"], &saved["chart"]),
            (&serde_json::json!([2600, -8]), &Value::from(true), &Value::from(false))
        );

        for bad in
            [r#"{"position": [10.5, 20]}"#, r#"{"position": [10]}"#, r#"{"position": [1, 2, 3]}"#, r#"{"position": [4294967296, 0]}"#]
        {
            let mut problems = Vec::new();
            let settings = Settings::parse(bad, &mut problems).expect("an object");
            assert_eq!(settings.position, None, "{bad}");
            assert!(problems.len() == 1 && problems[0].ends_with("is not [x, y], in whole pixels"), "{bad}: {problems:?}");
        }
        let mut problems = Vec::new();
        let settings = Settings::parse(r#"{"maximized": "yes"}"#, &mut problems).expect("an object");
        assert_eq!((settings.maximized, &problems[..]), (false, &["maximized = \"yes\" is not true or false".to_string()][..]));

        let saved: Value = serde_json::from_str(&Settings::default().text()).expect("JSON");
        assert_eq!((saved.get("position"), &saved["maximized"]), (None, &Value::from(false)));
    }

    #[test]
    fn two_windows_keep_each_observed_placement_together() {
        let path = tmr::test_support::test_home().join("placement-merge").join("window.json");
        let original = br#"{"position":[10,20],"size":[800,720],"frame_size":[816,759],"maximized":false}"#;
        tmr::settings_file::save(&path, original).unwrap();
        let (mut moved, _) = Settings::load_from(&path);
        let mut resized = moved.clone();
        resized.size = Some((901., 750.));
        resized.frame_size = Some((917, 789));
        resized.save_to(&path).unwrap();
        moved.position = Some((30, 40));
        moved.maximized = true;
        moved.save_to(&path).unwrap();
        resized.chart = false;
        resized.save_to(&path).unwrap();
        let (result, problems) = Settings::load_from(&path);
        assert!(problems.is_empty());
        assert_eq!(
            (result.position, result.size, result.frame_size, result.maximized),
            (moved.position, moved.size, moved.frame_size, true)
        );
        assert!(!result.chart);
    }

    /// The serials are left out unless `keep_serials` (the owner, 2026-11-23). `serials`, which a window before it wrote to every
    /// window.json as `true`, its default then, isn't read, so such a file doesn't keep them, and the next save drops it; it is no problem
    /// to show
    #[test]
    fn the_serials_are_kept_only_when_asked_and_the_old_key_is_dropped() {
        let mut problems = Vec::new();
        let settings = Settings::parse(r#"{"serials": true, "chart": false}"#, &mut problems).expect("an object");
        assert_eq!((settings.keep_serials, settings.chart, problems.len()), (false, false, 0), "{problems:?}");
        let saved: Value = serde_json::from_str(&settings.text()).expect("JSON");
        assert_eq!((saved.get("serials"), &saved["keep_serials"]), (None, &Value::from(false)));
        let settings = Settings::parse(r#"{"keep_serials": true}"#, &mut problems).expect("an object");
        assert!(settings.keep_serials && problems.is_empty(), "{problems:?}");
        assert!(!Settings::default().keep_serials);
    }
}
