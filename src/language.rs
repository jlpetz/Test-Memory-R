//! Presentation strings shared by the window and console. Machine-readable names and the diagnostic transcript stay stable.
use std::collections::HashMap;
use std::sync::OnceLock;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Language {
    #[default]
    English,
    Italian,
    Russian,
    Chinese,
    Japanese,
    Spanish,
}

/// Stable settings/CLI identifiers. Numeric aliases are one-based and append-only.
pub const LANGUAGES: [(Language, &str, &str, &str); 6] = [
    (Language::English, "en", "English", "English"),
    (Language::Italian, "it", "Italian", "Italiano"),
    (Language::Russian, "ru", "Russian", "Русский"),
    (Language::Chinese, "zh", "Chinese", "中文"),
    (Language::Japanese, "ja", "Japanese", "日本語"),
    (Language::Spanish, "es", "Spanish", "Español"),
];

pub(crate) fn supported_list() -> String {
    LANGUAGES.iter().enumerate().map(|(i, (_, code, _, native))| format!("{} {code} {native}", i + 1)).collect::<Vec<_>>().join(", ")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Deserialize)]
pub enum Phrase {
    Start,
    Stop,
    Stopping,
    Finishing,
    RunAgain,
    LoadConfig,
    LoadConfigTitle,
    MenuButton,
    MenuFiles,
    MenuTools,
    MenuApp,
    Choose,
    ThisRun,
    ChooseBoth,
    Swap,
    CompareBaseline,
    CompareOther,
    CompareBothTitle,
    Baseline,
    Compared,
    Plan,
    Memory,
    Cycles,
    Errors,
    OpenLog,
    OpenLogs,
    OpenResults,
    OpenResultsFolder,
    Sanitize,
    SanitizeSingle,
    Calibrate,
    Settings,
    About,
    Close,
    Replace,
    Keep,
    OpenTheResults,
    NoErrors,
    NoSteps,
    LogHint,
    Parameters,
    Theme,
    LanguageLabel,
    StartOnOpen,
    Serials,
    CheckUpdates,
    OpenRelease,
    AsWindows,
    Light,
    Dark,
    Ready,
    Running,
    StoppingBadge,
    Passed,
    Failed,
    Interrupted,
    NotRun,
    Calibrating,
    TabRun,
    TabLog,
    TabPlan,
    TabSystem,
    TabThreads,
    TabMemory,
    TabCompare,
    RuntimeTip,
    AutoUpdate,
    Checking,
    Current,
    Outdated,
    Offline,
    Meters,
    Both,
    TextOnly,
    Gauges,
    AdminSwitch,
    PreferenceSave,
    RunSetup,
    Demo,
    ExitDemo,
    Project,
    Description,
    Runtime,
    Cycle,
    Test,
    Remaining,
    FinishingCycle,
    Pending,
    NoData,
    Usage,
    GuiHelp,
    DemoHelp,
    QuickHelp,
    ConfigHelp,
    MemoryHelp,
    ResultsHelp,
    Reference,
    Previous,
    NoEnd,
    Dismiss,
    Yes,
    No,
    AdminQuestion,
    Available,
    Workers,
    SkipCores,
    SkipId,
    WordBits,
    FailedBits,
    FailedChecks,
    Words,
    Throughput,
    Results,
    Steps,
    DemoSpeed,
    Simulated,
    AdminTitle,
    CliArgs,
    NextRun,
    LastRun,
    NoSelection,
    StopHint,
}

type Catalogue = HashMap<Phrase, String>;
static CATALOGUES: [OnceLock<Catalogue>; LANGUAGES.len()] = [const { OnceLock::new() }; LANGUAGES.len()];
const SOURCES: [&str; LANGUAGES.len()] = [
    include_str!("language/en.json"),
    include_str!("language/it.json"),
    include_str!("language/ru.json"),
    include_str!("language/zh.json"),
    include_str!("language/ja.json"),
    include_str!("language/es.json"),
];

impl Language {
    pub fn index(self) -> usize {
        self as usize
    }
    pub fn code(self) -> &'static str {
        LANGUAGES[self.index()].1
    }
    pub fn parse(input: &str) -> Option<Self> {
        LANGUAGES
            .iter()
            .enumerate()
            .find(|(i, (_, code, name, native))| {
                input.parse::<usize>().ok() == Some(i + 1)
                    || code.eq_ignore_ascii_case(input)
                    || name.eq_ignore_ascii_case(input)
                    || native.to_lowercase() == input.to_lowercase()
            })
            .map(|(_, entry)| entry.0)
    }
    fn catalogue(self) -> &'static Catalogue {
        let i = self.index();
        CATALOGUES[i].get_or_init(|| serde_json::from_str(SOURCES[i]).expect("embedded translation catalogue"))
    }
    pub fn text(self, key: Phrase) -> &'static str {
        self.catalogue().get(&key).or_else(|| Self::English.catalogue().get(&key)).expect("English translation").as_str()
    }
    /// Remove presentation options before command recognition, including for a bare help invocation.
    pub fn take(args: &mut Vec<String>) -> Result<Option<Self>, String> {
        let mut selected = None;
        for arg in args.iter().skip(1) {
            if let Some(value) = arg.strip_prefix("--language=") {
                selected =
                    Some(Self::parse(value).ok_or_else(|| format!("Unknown language '{value}'. Choose from {}.", supported_list()))?);
            } else if arg == "--language" {
                return Err("Choose a language, for example --language=english or --language=1.".into());
            }
        }
        args.retain(|a| !a.starts_with("--language="));
        Ok(selected)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn every_language_has_the_english_keys_and_stable_aliases() {
        let reference = Language::English.catalogue();
        for (i, (language, code, name, native)) in LANGUAGES.iter().enumerate() {
            let entries = language.catalogue();
            assert_eq!(entries.len(), reference.len());
            assert!(reference.keys().all(|k| entries.get(k).is_some_and(|s| !s.trim().is_empty())));
            for alias in [code.to_uppercase(), name.to_string(), native.to_string(), (i + 1).to_string()] {
                assert_eq!(Language::parse(&alias), Some(*language));
            }
            assert_eq!(language.index(), i);
        }
        let mut args = vec!["tmr".into(), "--language=6".into(), "--help".into()];
        assert_eq!(Language::take(&mut args), Ok(Some(Language::Spanish)));
        assert_eq!(args, ["tmr", "--help"]);
        assert!(Language::take(&mut vec!["tmr".into(), "--language=0".into()]).is_err());
    }
}
