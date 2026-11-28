use windows::Win32::Foundation::ERROR_INSUFFICIENT_BUFFER;
use windows::Win32::Globalization::{GetUserPreferredUILanguages, MUI_LANGUAGE_NAME};
use windows::core::PWSTR;

use super::{LANGUAGES, Language, LanguageIdentifier, supported_list};

impl Language {
    /// Prefer an exact locale, then another region using the same language and script.
    /// CLDR supplies implicit scripts, e.g. Traditional for zh-TW and Simplified for zh-SG.
    pub(super) fn from_tag(tag: &str) -> Option<Self> {
        let mut wanted: LanguageIdentifier = tag.parse().ok()?;
        let mut regional_fallback = None;
        let exact = wanted.clone();
        wanted.maximize();
        for &(language, ..) in LANGUAGES {
            let mut available: LanguageIdentifier = language.locale().parse().expect("registered language tag");
            if available == exact {
                return Some(language);
            }
            available.maximize();
            if available.language == wanted.language && available.script == wanted.script {
                regional_fallback.get_or_insert(language);
            }
        }
        regional_fallback
    }
}

fn preferred<'a>(tags: impl IntoIterator<Item = &'a str>) -> Language {
    tags.into_iter().find_map(Language::from_tag).unwrap_or_default()
}

/// Read Windows' ordered display-language list for the current user. Failure is distinct from an unsupported language:
/// a failed query must not trigger a recommendation to change a saved choice. Called at startup and when opening Settings.
pub fn system_language() -> Option<Language> {
    let (mut count, mut size) = (0, 0);
    for _ in 0..2 {
        // SAFETY: The null output buffer requests its length in UTF-16 units. Both numeric outputs live through the call.
        unsafe { GetUserPreferredUILanguages(MUI_LANGUAGE_NAME, &mut count, None, &mut size) }.ok()?;
        if size < 2 {
            return None;
        }
        let mut buffer = vec![0u16; size as usize];
        // SAFETY: `size` is the capacity Windows was just given. The buffer stays alive across the call and subsequent decoding.
        match unsafe { GetUserPreferredUILanguages(MUI_LANGUAGE_NAME, &mut count, Some(PWSTR(buffer.as_mut_ptr())), &mut size) } {
            Ok(()) => {
                let tags: Vec<_> = buffer
                    .get(..size as usize)?
                    .split(|c| *c == 0)
                    .take_while(|tag| !tag.is_empty())
                    .map(String::from_utf16_lossy)
                    .collect();
                return (!tags.is_empty()).then(|| preferred(tags.iter().map(String::as_str)));
            }
            Err(e) if e.code() == ERROR_INSUFFICIENT_BUFFER.to_hresult() => size = 0,
            Err(_) => break,
        }
    }
    None
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LanguagePreference {
    #[default]
    System,
    Fixed(Language),
}

impl LanguagePreference {
    pub fn parse(value: &str) -> Option<Self> {
        if value.eq_ignore_ascii_case("system") || value.eq_ignore_ascii_case("auto") {
            Some(Self::System)
        } else {
            Language::parse(value).map(Self::Fixed)
        }
    }

    pub fn code(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Fixed(lang) => lang.code(),
        }
    }

    pub fn resolve(self, windows: Option<Language>) -> Language {
        match self {
            Self::System => windows.unwrap_or_default(),
            Self::Fixed(lang) => lang,
        }
    }

    pub fn offer_windows(self, acknowledged: Option<Language>, current: Option<Language>) -> Option<Language> {
        let current = current?;
        (matches!(self, Self::Fixed(_)) && acknowledged.is_some_and(|previous| previous != current)).then_some(current)
    }

    /// A command-line choice applies only to this launch. Strip it before interpreting the test plan.
    pub fn take(args: &mut Vec<String>) -> Result<Option<Self>, String> {
        let mut selected = None;
        for arg in args.iter().skip(1) {
            if let Some(value) = arg.strip_prefix("--language=") {
                selected =
                    Some(Self::parse(value).ok_or_else(|| format!("Unknown language '{value}'. Choose system or {}.", supported_list()))?);
            } else if arg == "--language" {
                return Err("Choose a language, for example --language=system or --language=1.".into());
            }
        }
        args.retain(|a| !a.starts_with("--language="));
        Ok(selected)
    }

    /// CLI takes the same saved preference as the window. Help and installer probes may run with a missing or read-only home.
    pub fn saved() -> Self {
        crate::home::existing_window_settings().and_then(|file| file.get("language")?.as_str().and_then(Self::parse)).unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_order_regions_scripts_and_fallback() {
        use Language::*;
        assert_eq!(preferred(["de-DE", "es-MX", "ja-JP"]), Spanish);
        assert_eq!(preferred(["zh-TW", "it-CH"]), Italian);
        assert_eq!(preferred(["zh-Hans-TW"]), Chinese);
        assert_eq!(preferred(["zh-HK", "zh-Hant-CN", "ru-Cyrl-RU"]), Russian);
        assert_eq!(preferred(["ru-Latn", "zh-MO", "fr-CA"]), English);
        assert_eq!(preferred(["zh-SG"]), Chinese);
    }

    #[test]
    fn only_an_acknowledged_choice_can_trigger_a_change_offer() {
        use Language::*;
        let pinned = LanguagePreference::Fixed(Italian);
        assert_eq!(pinned.offer_windows(None, Some(Spanish)), None);
        assert_eq!(pinned.offer_windows(Some(Spanish), None), None);
        assert_eq!(pinned.offer_windows(Some(Spanish), Some(Spanish)), None);
        assert_eq!(pinned.offer_windows(Some(Spanish), Some(Italian)), Some(Italian));
        assert_eq!(LanguagePreference::System.offer_windows(Some(Spanish), Some(Japanese)), None);
    }
}
