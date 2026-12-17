//! Fonts, spacing and per-theme palette choices edited by the Appearance page.

use std::borrow::Cow;

use serde_json::{Map, Value};

use crate::palette::{KEYS, Palettes, format_colour};

/// Appearance sizes are DIPs, like the WinUI controls they configure. An empty family uses the built-in font stack.
#[derive(Clone, Debug, PartialEq)]
pub struct Appearance {
    pub ui_font: String,
    pub mono_font: String,
    pub ui_size: f64,
    pub mono_size: f64,
    pub timer_size: f64,
    pub outer_margin: f64,
    pub group_spacing: f64,
    pub item_spacing: f64,
    pub bar_labels_outside: bool,
    pub bar_edge_highlight: bool,
    pub palettes: Palettes,
}

impl Default for Appearance {
    fn default() -> Self {
        Self {
            ui_font: String::new(),
            mono_font: String::new(),
            ui_size: 14.,
            mono_size: 12.,
            timer_size: 20.,
            outer_margin: 8.,
            group_spacing: 8.,
            item_spacing: 6.,
            bar_labels_outside: false,
            bar_edge_highlight: false,
            palettes: Palettes::DEFAULT,
        }
    }
}

/// One definition of each setting's units and range for both the sliders and hand-edited window.json.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AppearanceNumber {
    UiSize,
    MonoSize,
    TimerSize,
    OuterMargin,
    GroupSpacing,
    ItemSpacing,
}

impl AppearanceNumber {
    pub const ALL: [Self; 6] = [Self::UiSize, Self::MonoSize, Self::TimerSize, Self::OuterMargin, Self::GroupSpacing, Self::ItemSpacing];

    pub fn key(self) -> &'static str {
        match self {
            Self::UiSize => "ui_size",
            Self::MonoSize => "mono_size",
            Self::TimerSize => "timer_size",
            Self::OuterMargin => "outer_margin",
            Self::GroupSpacing => "group_spacing",
            Self::ItemSpacing => "item_spacing",
        }
    }

    pub fn bounds(self) -> (f64, f64) {
        match self {
            Self::UiSize => (10., 22.),
            Self::MonoSize => (9., 22.),
            Self::TimerSize => (12., 40.),
            Self::OuterMargin => (0., 32.),
            Self::GroupSpacing => (0., 24.),
            Self::ItemSpacing => (0., 16.),
        }
    }

    pub fn get(self, appearance: &Appearance) -> f64 {
        match self {
            Self::UiSize => appearance.ui_size,
            Self::MonoSize => appearance.mono_size,
            Self::TimerSize => appearance.timer_size,
            Self::OuterMargin => appearance.outer_margin,
            Self::GroupSpacing => appearance.group_spacing,
            Self::ItemSpacing => appearance.item_spacing,
        }
    }

    pub fn set(self, appearance: &mut Appearance, value: f64) {
        let (min, max) = self.bounds();
        if !value.is_finite() {
            return;
        }
        let field = match self {
            Self::UiSize => &mut appearance.ui_size,
            Self::MonoSize => &mut appearance.mono_size,
            Self::TimerSize => &mut appearance.timer_size,
            Self::OuterMargin => &mut appearance.outer_margin,
            Self::GroupSpacing => &mut appearance.group_spacing,
            Self::ItemSpacing => &mut appearance.item_spacing,
        };
        *field = value.clamp(min, max);
    }
}

impl Appearance {
    /// The selected family comes first, with a fallback on machines where a font has since been removed.
    pub fn ui_family(&self) -> Cow<'_, str> {
        font_stack(&self.ui_font, "Segoe UI Variable, Segoe UI")
    }

    pub fn mono_family(&self) -> Cow<'_, str> {
        font_stack(&self.mono_font, "Cascadia Mono, Consolas")
    }

    pub(super) fn read(file: &Map<String, Value>, problems: &mut Vec<String>) -> Self {
        let mut appearance = Self::default();
        if let Some(colours) = file.get("colours") {
            appearance.palettes = Palettes::parse(colours, problems);
        }
        let Some(section) = file.get("appearance") else { return appearance };
        let Some(entries) = section.as_object() else {
            problems.push("appearance is not an object".into());
            return appearance;
        };
        for (key, value) in entries {
            if key.starts_with('_') {
                continue;
            }
            let flag = match key.as_str() {
                "bar_labels_outside" => Some(&mut appearance.bar_labels_outside),
                "bar_edge_highlight" => Some(&mut appearance.bar_edge_highlight),
                _ => None,
            };
            if let Some(flag) = flag {
                if let Some(enabled) = value.as_bool() {
                    *flag = enabled;
                } else {
                    problems.push(format!("appearance.{key} = {value} must be true or false"));
                }
                continue;
            }
            if let Some(field) = AppearanceNumber::ALL.into_iter().find(|field| field.key() == key) {
                let (min, max) = field.bounds();
                if let Some(number) = value.as_f64().filter(|n| (min..=max).contains(n)) {
                    field.set(&mut appearance, number);
                } else {
                    problems.push(format!("appearance.{key} = {value} is outside {min}–{max} DIPs"));
                }
                continue;
            }
            let font = match key.as_str() {
                "ui_font" => &mut appearance.ui_font,
                "mono_font" => &mut appearance.mono_font,
                _ => {
                    problems.push(format!("appearance.{key} is not a setting"));
                    continue;
                }
            };
            if let Some(name) = value.as_str().map(str::trim).filter(|name| {
                name.chars().count() <= 128 && !name.contains(['/', '\\', ':', '#', ',']) && !name.contains(char::is_control)
            }) {
                *font = name.into();
            } else {
                problems.push(format!("appearance.{key} is not a font family name"));
            }
        }
        appearance
    }

    /// Write only this window's edits into the file re-read under the settings lock. The explicit reset clears every known override in
    /// both themes, including hand-edited invalid values, while retaining other preferences and unknown JSON entries.
    pub(super) fn merge_into(&self, latest: &mut Map<String, Value>, before: &Self, reset: bool) {
        let defaults = Self::default();
        for (key, value, old) in [
            ("bar_labels_outside", self.bar_labels_outside, before.bar_labels_outside),
            ("bar_edge_highlight", self.bar_edge_highlight, before.bar_edge_highlight),
        ] {
            if reset || value != old {
                write_key(latest, &["appearance", key], value.then_some(Value::Bool(true)));
            }
        }
        for (key, value, old) in [("ui_font", &self.ui_font, &before.ui_font), ("mono_font", &self.mono_font, &before.mono_font)] {
            if reset || value != old {
                write_key(latest, &["appearance", key], (!value.is_empty()).then(|| Value::from(value.clone())));
            }
        }
        for field in AppearanceNumber::ALL {
            let value = field.get(self);
            if reset || value != field.get(before) {
                write_key(latest, &["appearance", field.key()], (value != field.get(&defaults)).then(|| Value::from(value)));
            }
        }
        for (scheme, dark) in [("light", false), ("dark", true)] {
            let palette = self.palettes.get(dark);
            let old = before.palettes.get(dark);
            for &(key, _) in KEYS {
                if reset || old.is_overridden(key) != palette.is_overridden(key) || old.colour(key) != palette.colour(key) {
                    let value = palette.colour(key).filter(|_| palette.is_overridden(key)).map(|c| Value::from(format_colour(c)));
                    write_key(latest, &["colours", scheme, key], value);
                }
            }
        }
    }
}

fn font_stack<'a>(family: &'a str, fallback: &'static str) -> Cow<'a, str> {
    if family.is_empty() || fallback.split(", ").next() == Some(family) { fallback.into() } else { format!("{family}, {fallback}").into() }
}

/// Insert or remove a single owned leaf, keeping sibling keys and notes. Empty containers left by removing an override can disappear.
pub(super) fn write_key(file: &mut Map<String, Value>, path: &[&str], value: Option<Value>) {
    let Some((&key, tail)) = path.split_first() else { return };
    if tail.is_empty() {
        if let Some(value) = value {
            file.insert(key.into(), value);
        } else {
            file.remove(key);
        }
        return;
    }
    if !file.get(key).is_some_and(Value::is_object) {
        if value.is_none() {
            file.remove(key);
            return;
        }
        file.insert(key.into(), Value::Object(Map::new()));
    }
    let section = file.get_mut(key).and_then(Value::as_object_mut).expect("object inserted above");
    write_key(section, tail, value);
    if section.is_empty() {
        file.remove(key);
    }
}
