//! Per-account real-run notifications. An absent primary starts quiet. Only the selected profile's primary can enable an action.

use std::fs::{File, OpenOptions};
use std::io;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;
use std::path::{Component, Path, PathBuf, Prefix};

use serde::{Deserialize, Serialize};
use windows::Win32::Foundation::{ERROR_INVALID_FUNCTION, ERROR_INVALID_PARAMETER, ERROR_NOT_SUPPORTED, HANDLE};
use windows::Win32::Storage::FileSystem::{
    BY_HANDLE_FILE_INFORMATION, FILE_SHARE_READ, GetFileInformationByHandle, SECURITY_IDENTIFICATION,
};

use crate::frontend::RunStatus;
use crate::power_actions::{PowerAction, UefiArm};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "StoredProfile")]
pub struct NotificationSettings {
    #[serde(rename = "_reset_id", skip_serializing_if = "Option::is_none")]
    reset_id: Option<String>,
    #[serde(flatten)]
    extra: serde_json::Map<String, serde_json::Value>,
    pub enabled: bool,
    pub app_start: EventSettings,
    pub test_start: EventSettings,
    pub app_uefi: UefiArm,
    pub test_uefi: UefiArm,
    pub first_error_power: PowerAction,
    pub pass_power: PowerAction,
    pub fail_power: PowerAction,
    pub first_error: EventSettings,
    pub end: EventSettings,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pass_sound: Option<SoundChoice>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fail_sound: Option<SoundChoice>,
}

impl Default for NotificationSettings {
    fn default() -> Self {
        let cue = EventSettings { sound: SoundChoice::BuiltIn, command: None };
        Self {
            reset_id: None,
            extra: Default::default(),
            enabled: false,
            app_start: EventSettings::default(),
            test_start: EventSettings::default(),
            app_uefi: UefiArm::Off,
            test_uefi: UefiArm::Off,
            first_error_power: PowerAction::Off,
            pass_power: PowerAction::Off,
            fail_power: PowerAction::Off,
            first_error: cue.clone(),
            end: cue,
            pass_sound: None,
            fail_sound: None,
        }
    }
}

#[derive(Deserialize)]
#[serde(untagged)]
enum StoredProfile {
    Current(Box<CurrentProfile>),
    Legacy(LegacyProfile),
}

#[derive(Deserialize)]
struct CurrentProfile {
    enabled: bool,
    #[serde(default)]
    app_start: EventSettings,
    #[serde(default)]
    test_start: EventSettings,
    #[serde(default)]
    app_uefi: UefiArm,
    #[serde(default)]
    test_uefi: UefiArm,
    #[serde(default)]
    first_error_power: PowerAction,
    #[serde(default)]
    pass_power: PowerAction,
    #[serde(default)]
    fail_power: PowerAction,
    first_error: EventSettings,
    end: EventSettings,
    pass_sound: Option<SoundChoice>,
    fail_sound: Option<SoundChoice>,
    #[serde(rename = "_reset_id")]
    reset_id: Option<String>,
    #[serde(flatten)]
    extra: serde_json::Map<String, serde_json::Value>,
}

/// Only the original two-event format implied consent. A misspelled master switch must never turn an action on.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LegacyProfile {
    first_error: EventSettings,
    end: EventSettings,
}

impl From<StoredProfile> for NotificationSettings {
    fn from(stored: StoredProfile) -> Self {
        match stored {
            StoredProfile::Current(current) => {
                let CurrentProfile {
                    reset_id,
                    extra,
                    enabled,
                    first_error,
                    end,
                    pass_sound,
                    fail_sound,
                    app_start,
                    test_start,
                    app_uefi,
                    test_uefi,
                    first_error_power,
                    pass_power,
                    fail_power,
                } = *current;
                Self {
                    reset_id,
                    extra,
                    enabled,
                    first_error,
                    end,
                    pass_sound,
                    fail_sound,
                    app_start,
                    test_start,
                    app_uefi,
                    test_uefi,
                    first_error_power,
                    pass_power,
                    fail_power,
                }
            }
            StoredProfile::Legacy(LegacyProfile { first_error, end }) => {
                let mut profile = Self { first_error, end, ..Default::default() };
                profile.enabled = profile.has_actions();
                profile
            }
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EventSettings {
    pub sound: SoundChoice,
    pub command: Option<PathBuf>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SoundChoice {
    #[default]
    Off,
    BuiltIn,
    File(PathBuf),
}

impl NotificationSettings {
    pub fn generation(&self) -> Option<&str> {
        self.reset_id.as_deref()
    }

    pub(crate) fn restored(id: &str) -> Self {
        Self { reset_id: Some(id.to_owned()), ..Default::default() }
    }

    /// The final engine verdict selects the sound, including a failure after the user requested Stop.
    pub fn end_sound(&self, status: RunStatus) -> &SoundChoice {
        match status {
            RunStatus::Passed => self.pass_sound.as_ref(),
            RunStatus::Failed => self.fail_sound.as_ref(),
            RunStatus::NotRun | RunStatus::Interrupted => None,
        }
        .unwrap_or(&self.end.sound)
    }

    fn events(&self) -> [&EventSettings; 4] {
        [&self.app_start, &self.test_start, &self.first_error, &self.end]
    }

    fn sounds(&self) -> impl Iterator<Item = Option<&SoundChoice>> {
        self.events().into_iter().map(|event| Some(&event.sound)).chain([self.pass_sound.as_ref(), self.fail_sound.as_ref()])
    }

    pub(crate) fn has_sounds(&self) -> bool {
        self.sounds().flatten().any(|sound| *sound != SoundChoice::Off)
    }

    pub fn has_actions(&self) -> bool {
        self.has_sounds()
            || self.events().iter().any(|event| event.command.is_some())
            || self.app_uefi != UefiArm::Off
            || self.test_uefi != UefiArm::Off
            || [self.first_error_power, self.pass_power, self.fail_power].iter().any(|action| *action != PowerAction::Off)
    }

    /// The current account's location, including its elevation boundary.
    pub fn path() -> Result<PathBuf, String> {
        crate::home::notification_settings_path()
    }

    pub fn load() -> Result<Self, String> {
        Self::read(&Self::path()?)
    }

    fn read(path: &Path) -> Result<Self, String> {
        let bytes = match crate::home::read_settings(path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Self::default()),
            result => result.map_err(|e| format!("Couldn't read {}: {e}", path.display()))?,
        };
        let parse = || -> Result<Self, String> {
            let settings: Self = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
            for choice in settings.sounds().flatten() {
                if let SoundChoice::File(sound) = choice {
                    sound_path(sound)?;
                }
            }
            for command in settings.events().iter().filter_map(|event| event.command.as_ref()) {
                command_path(command)?;
            }
            Ok(settings)
        };
        parse().map_err(|e| format!("Invalid notification settings in {}: {e}", path.display()))
    }

    /// Replace the whole profile, including an explicit reset of damaged JSON. Never preserve insecure permissions on elevated saves.
    pub fn save(&self) -> Result<(), String> {
        let path = Self::path()?;
        let _held = crate::settings_file::lock_sidecar(&path)?;
        if crate::home::protected_setting(&path) {
            match crate::home::read_settings(&path) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(format!("Cannot replace {}: {e}", path.display())),
                _ => {}
            }
        }
        let mut replacement = self.clone();
        replacement.reset_id = Some(crate::settings_file::new_reset_id()?);
        replacement.write(&path, &Self::default())
    }

    /// Edit the latest profile under its file lock. Concurrent CLI/window edits to different properties both survive.
    pub fn update(change: impl FnOnce(&mut Self)) -> Result<Self, String> {
        Self::update_at(&Self::path()?, change)
    }

    fn update_at(path: &Path, change: impl FnOnce(&mut Self)) -> Result<Self, String> {
        Self::update_if(path, |_| true, change)
    }

    /// A switch edited during a test may wait until the run ends. A reset in the meantime supersedes that edit.
    pub fn set_enabled_if_current(generation: Option<&str>, enabled: bool) -> Result<Self, String> {
        Self::update_if(&Self::path()?, |p| p.generation() == generation, |p| p.enabled = enabled)
    }

    fn update_if(path: &Path, matches: impl FnOnce(&Self) -> bool, change: impl FnOnce(&mut Self)) -> Result<Self, String> {
        let _held = crate::settings_file::lock_sidecar(path)?;
        let before = Self::read(path)?;
        if !matches(&before) {
            return Ok(before);
        }
        let mut after = before.clone();
        change(&mut after);
        after.write(path, &before)?;
        Ok(after)
    }

    /// Verify newly selected targets at save. A missing older target must not prevent disabling or changing the other action.
    fn write(&self, path: &Path, before: &Self) -> Result<(), String> {
        for (old, new) in before.sounds().zip(self.sounds()) {
            if old != new
                && let Some(SoundChoice::File(sound)) = new
            {
                check_sound(sound)?;
            }
        }
        for (old, new) in before.events().into_iter().zip(self.events()) {
            if old.command != new.command
                && let Some(command) = &new.command
            {
                check_command(command)?;
            }
        }
        let bytes = serde_json::to_vec_pretty(self).map_err(|e| format!("Couldn't encode notification settings: {e}"))?;
        crate::atomic_file::write_atomically(path, &bytes)
    }
}

fn target_path(path: &Path, kind: &str) -> Result<(), String> {
    let valid_component = |component| match component {
        Component::ParentDir => false,
        Component::Normal(name) => {
            let name = name.to_string_lossy();
            !name.ends_with([' ', '.']) && !name.contains([':', '"', '*', '?', '<', '>', '|']) && !name.chars().any(char::is_control)
        }
        _ => true,
    };
    if !path.is_absolute()
        || !matches!(path.components().next(), Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::Disk(_)))
        || !path.components().all(valid_component)
        || path.file_name().is_none()
    {
        return Err(format!("Choose an absolute drive path to a {kind}: {}", path.display()));
    }
    Ok(())
}

fn command_path(path: &Path) -> Result<(), String> {
    target_path(path, "Windows executable (.exe) or PowerShell script (.ps1)")?;
    if !path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("exe") || ext.eq_ignore_ascii_case("ps1")) {
        return Err(format!("Choose a Windows executable (.exe) or PowerShell script (.ps1): {}", path.display()));
    }
    Ok(())
}

/// A convenience filter for the Windows picker. Its All files option also accepts media for other installed Windows decoders.
pub const AUDIO_PICKER_PATTERN: &str = concat!(
    "*.wav;*.mp3;*.flac;*.aac;*.adts;*.m4a;*.m4b;*.mp4;*.m4v;*.mov;*.wma;*.wmv;*.asf;",
    "*.mkv;*.mka;*.webm;*.ogg;*.oga;*.opus;*.aiff;*.aif;*.ac3;*.eac3;*.amr;*.caf;*.avi"
);

fn sound_path(path: &Path) -> Result<(), String> {
    target_path(path, "local media file")?;
    let excluded = [
        "exe", "com", "dll", "bat", "cmd", "ps1", "js", "vbs", "hta", "scr", "lnk", "url", "website", "m3u", "m3u8", "pls", "wpl", "asx",
        "wax", "wvx", "wmx", "xspf", "mpd", "ism", "ismc", "sdp", "ram",
    ];
    if path.extension().is_some_and(|ext| excluded.iter().any(|e| ext.eq_ignore_ascii_case(e))) {
        return Err(format!("Choose a local media file for the sound: {}", path.display()));
    }
    Ok(())
}

/// Check again immediately before launch, including the interpreter for a script.
pub fn check_command(path: &Path) -> Result<(), String> {
    command_path(path)?;
    crate::home::check_notification_command(path)
}

pub fn check_sound(path: &Path) -> Result<(), String> {
    open_sound(path).map(drop)
}

/// Hold a local file read-only until the decoder stream opens and its own handle passes `check_sound_handle`.
pub(crate) fn open_sound(path: &Path) -> Result<File, String> {
    sound_path(path)?;
    let file = OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ.0)
        .security_qos_flags(SECURITY_IDENTIFICATION.0)
        .open(path)
        .map_err(|e| format!("Couldn't open sound file {}: {e}", path.display()))?;
    if !crate::atomic_file::on_local_disk(&file) || !file.metadata().is_ok_and(|m| m.is_file()) {
        return Err(format!("Notification sounds require a file on a local volume: {}", path.display()));
    }
    Ok(file)
}

/// A directory or link could have changed between the two opens. Compare handles while the WinRT stream still owns its lock.
pub(crate) fn check_sound_handle(expected: &File, actual: HANDLE) -> io::Result<()> {
    let expected = HANDLE(expected.as_raw_handle());
    let unsupported = |e: &io::Error| {
        [ERROR_INVALID_FUNCTION, ERROR_INVALID_PARAMETER, ERROR_NOT_SUPPORTED].iter().any(|code| e.raw_os_error() == Some(code.0 as i32))
    };
    let same = match (crate::atomic_file::file_id(expected), crate::atomic_file::file_id(actual)) {
        (Ok(a), Ok(b)) => a == b,
        (Err(a), Err(b)) if unsupported(&a) && unsupported(&b) => {
            let id = |file| -> io::Result<_> {
                let mut info = BY_HANDLE_FILE_INFORMATION::default();
                // SAFETY: the caller owns both open handles, and info is writable for the duration of the call.
                unsafe { GetFileInformationByHandle(file, &mut info) }.map_err(crate::atomic_file::os_error)?;
                Ok((info.dwVolumeSerialNumber, info.nFileIndexHigh, info.nFileIndexLow))
            };
            id(expected)? == id(actual)?
        }
        (Err(error), _) | (_, Err(error)) => return Err(error),
    };
    if same { Ok(()) } else { Err(io::Error::other("The selected notification sound changed while Windows was opening it")) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::results::TempDir;

    #[test]
    fn only_a_valid_primary_can_enable_an_action() {
        let dir = TempDir::new("notify-primary");
        let path = PathBuf::from(dir.file("notifications.json"));
        let enabled = NotificationSettings {
            enabled: true,
            end: EventSettings { sound: SoundChoice::BuiltIn, command: Some(r"C:\chosen.exe".into()) },
            ..Default::default()
        };
        let bytes = serde_json::to_vec(&enabled).unwrap();
        std::fs::write(crate::settings_file::backup_of(&path), &bytes).unwrap();
        assert_eq!(NotificationSettings::read(&path).unwrap(), NotificationSettings::default());
        std::fs::write(&path, &bytes).unwrap();
        assert_eq!(NotificationSettings::read(&path).unwrap(), enabled);
        for bad in [b"invalid".as_slice(), br#"{"end":{"command":"C:\\chosen.exe","sound":"off"}}"#] {
            std::fs::write(&path, bad).unwrap();
            assert!(NotificationSettings::read(&path).is_err());
            assert!(NotificationSettings::update_at(&path, |p| p.end.command = None).is_err());
            assert_eq!(std::fs::read(&path).unwrap(), bad);
        }
    }

    #[test]
    fn legacy_actions_retain_their_intent_and_an_explicit_switch_wins() {
        let off = r#"{"sound":"off","command":null}"#;
        let command = r#"{"sound":"off","command":"C:\\notify.exe"}"#;
        let legacy = |end| format!(r#"{{"first_error":{off},"end":{end}}}"#);
        for (end, originally_on) in [(off, false), (command, true)] {
            let profile: NotificationSettings = serde_json::from_str(&legacy(end)).unwrap();
            assert_eq!(profile.enabled, originally_on);
            assert_eq!(profile.has_actions(), originally_on);
            assert_eq!(profile.first_error.sound, SoundChoice::Off);
            assert!(profile.pass_sound.is_none() && profile.fail_sound.is_none());
            let toggled = NotificationSettings { enabled: !originally_on, ..profile };
            let saved = serde_json::to_string(&toggled).unwrap();
            assert_eq!(serde_json::from_str::<NotificationSettings>(&saved).unwrap(), toggled);
            assert!(
                serde_json::from_str::<NotificationSettings>(&format!(r#"{{"enabled":null,"first_error":{off},"end":{end}}}"#)).is_err()
            );
        }
        let fresh = NotificationSettings::default();
        assert!(!fresh.enabled);
        assert!(fresh.has_actions());
        assert_eq!((fresh.first_error.sound, fresh.end.sound), (SoundChoice::BuiltIn, SoundChoice::BuiltIn));
    }

    #[test]
    fn edits_preserve_unknown_profile_fields_and_reset_replaces_them() {
        crate::test_support::test_home();
        let path = NotificationSettings::path().unwrap();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mut doc = serde_json::json!(NotificationSettings::default());
        doc["future"] = serde_json::json!({"version": 2});
        doc["enabled"] = true.into();
        std::fs::write(&path, doc.to_string()).unwrap();
        assert!(NotificationSettings::load().unwrap().enabled);
        NotificationSettings::update(|p| p.enabled = false).unwrap();
        let edited: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(edited["future"], doc["future"]);

        let fields = doc.as_object_mut().unwrap();
        fields.remove("future");
        let enabled = fields.remove("enabled").unwrap();
        fields.insert("enabeld".into(), enabled);
        std::fs::write(&path, doc.to_string()).unwrap();
        assert!(NotificationSettings::load().is_err());
        crate::settings_file::PreferencesReset::current().unwrap().restore().unwrap();
        let reset: serde_json::Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        assert!(reset.get("enabeld").is_none());
        assert!(reset["_reset_id"].is_string());
        assert_eq!(reset["enabled"], false);
    }

    #[test]
    fn earlier_enabled_profiles_leave_new_actions_off_and_malformed_modes_fail_closed() {
        let older = serde_json::json!({
            "enabled": true, "first_error": {"sound":"off"}, "end": {"sound":"off"}
        });
        let p: NotificationSettings = serde_json::from_value(older.clone()).unwrap();
        assert!(p.enabled && !p.has_actions());
        for (field, invalid) in [("pass_power", "reboot-now"), ("app_uefi", "yes")] {
            let mut bad = older.clone();
            bad[field] = invalid.into();
            assert!(serde_json::from_value::<NotificationSettings>(bad).is_err());
        }
        let mut newer = older;
        newer["test_uefi"] = "scoped".into();
        assert!(serde_json::from_value::<NotificationSettings>(newer).unwrap().has_actions());
    }

    #[test]
    fn verdict_sounds_only_apply_to_the_matching_final_status() {
        let cheer = SoundChoice::File(r"C:\Audio\applause.m4a".into());
        let siren = SoundChoice::File(r"C:\Audio\siren.flac".into());
        let mut profile = NotificationSettings {
            first_error: EventSettings::default(),
            end: EventSettings::default(),
            pass_sound: Some(cheer.clone()),
            ..Default::default()
        };
        assert!(!profile.enabled);
        assert!(profile.has_sounds() && profile.has_actions());
        assert_eq!(profile.end_sound(RunStatus::Passed), &cheer);
        for status in [RunStatus::Failed, RunStatus::Interrupted, RunStatus::NotRun] {
            assert_eq!(profile.end_sound(status), &SoundChoice::Off);
        }
        profile.fail_sound = Some(siren.clone());
        profile.end.sound = SoundChoice::BuiltIn;
        assert_eq!(profile.end_sound(RunStatus::Failed), &siren);
        assert_eq!(profile.end_sound(RunStatus::Interrupted), &SoundChoice::BuiltIn);
        assert_eq!(profile.end_sound(RunStatus::NotRun), &SoundChoice::BuiltIn);
        profile.pass_sound = Some(SoundChoice::Off);
        assert_eq!(profile.end_sound(RunStatus::Passed), &SoundChoice::Off);
        profile.pass_sound = None;
        assert_eq!(profile.end_sound(RunStatus::Passed), &SoundChoice::BuiltIn);
    }

    #[test]
    fn overrides_validate_new_files_and_allow_disabling_a_missing_recording() {
        let dir = TempDir::new("verdict-sound");
        let profile = PathBuf::from(dir.file("notifications.json"));
        let media = PathBuf::from(dir.file("cheer.m4a"));
        let mut prefs = NotificationSettings { pass_sound: Some(SoundChoice::File(media.clone())), ..Default::default() };
        assert!(prefs.write(&profile, &NotificationSettings::default()).is_err());
        std::fs::write(&media, b"fixture").unwrap();
        prefs.write(&profile, &NotificationSettings::default()).unwrap();
        assert_eq!(NotificationSettings::read(&profile).unwrap(), prefs);
        std::fs::remove_file(&media).unwrap();
        NotificationSettings::update_at(&profile, |p| p.pass_sound = None).unwrap();
        prefs.fail_sound = Some(SoundChoice::File(PathBuf::from("relative.flac")));
        std::fs::write(&profile, serde_json::to_vec(&prefs).unwrap()).unwrap();
        assert!(NotificationSettings::read(&profile).is_err());
    }

    #[test]
    fn parallel_edits_to_different_events_both_survive() {
        let dir = TempDir::new("notify-concurrent");
        let path = PathBuf::from(dir.file("notifications.json"));
        std::thread::scope(|s| {
            s.spawn(|| NotificationSettings::update_at(&path, |p| p.first_error.sound = SoundChoice::Off).unwrap());
            NotificationSettings::update_at(&path, |p| p.end.sound = SoundChoice::Off).unwrap();
        });
        let loaded = NotificationSettings::read(&path).unwrap();
        assert_eq!((loaded.first_error.sound, loaded.end.sound), (SoundChoice::Off, SoundChoice::Off));
        assert!(!loaded.enabled);
        assert!(loaded.first_error.command.is_none() && loaded.end.command.is_none());
        assert!(!crate::settings_file::backup_of(&path).exists());
    }

    #[test]
    fn an_account_folder_that_is_also_the_portable_home_can_create_its_first_profile() {
        let path = crate::test_support::test_home().join("notify-account-is-home.json");
        assert!(!path.exists());
        let updated = NotificationSettings::update_at(&path, |p| p.end.sound = SoundChoice::BuiltIn).unwrap();
        assert_eq!(NotificationSettings::read(&path).unwrap(), updated);
    }

    #[test]
    fn reject_shell_text_relative_paths_devices_and_streams() {
        for bad in [
            r"run.exe", r"C:run.exe", r"C:\a\..\run.exe", r"\\server\share\run.exe", r"\\.\pipe\run.exe", r"C:\a:b.exe", r"C:\test.cmd",
            r"C:\space. \go.exe", r#"C:\run.exe" -arg"#, r"C:\weird*.exe",
        ] {
            assert!(command_path(Path::new(bad)).is_err(), "{bad}");
        }
        assert!(command_path(Path::new(r"C:\two words\report.PS1")).is_ok());
        assert!(sound_path(Path::new(r"C:\two words\siren.MP3")).is_ok());
        assert!(sound_path(Path::new(r"C:\run.exe")).is_err());
    }

    #[test]
    fn local_media_files_include_containers_and_other_decoder_extensions() {
        let temp = TempDir::new("local-media");
        for name in ["play.FLAC", "sound.aac", "clip.MP4", "clip.webm", "audio.opus", "sound.m4a", "another.ext"] {
            let path = PathBuf::from(temp.file(name));
            std::fs::write(&path, b"fixture").unwrap();
            let file = open_sound(&path).unwrap();
            assert_eq!(file.metadata().unwrap().len(), 7);
        }
        for name in ["bad.m3u8", "bad.url", "bad.wpl", "bad.lnk", "bad.asx", "bad.ps1", "bad.exe"] {
            assert!(sound_path(Path::new(&temp.file(name))).is_err());
        }
        for path in [r"https://test/audio.mp3", r"\\network\share\test.wav", r"\\.\pipe\test.wav", r"C:\clip.mp3:stream"] {
            assert!(sound_path(Path::new(path)).is_err());
        }
    }

    #[test]
    fn the_player_stream_must_reference_the_verified_local_file() {
        let temp = TempDir::new("stream-identity");
        let original = PathBuf::from(temp.file("first.wav"));
        let other = PathBuf::from(temp.file("another.wav"));
        for file in [&original, &other] {
            std::fs::write(file, b"fixture").unwrap();
        }
        let expected = open_sound(&original).unwrap();
        let actual = File::open(&original).unwrap();
        let wrong = File::open(&other).unwrap();
        check_sound_handle(&expected, HANDLE(actual.as_raw_handle())).unwrap();
        assert!(check_sound_handle(&expected, HANDLE(wrong.as_raw_handle())).is_err());
    }
}
