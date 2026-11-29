//! Per-account real-run notifications. An absent primary starts quiet. Only the selected profile's primary can enable an action.

use std::path::{Component, Path, PathBuf, Prefix};

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NotificationSettings {
    pub first_error: EventSettings,
    pub end: EventSettings,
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
            for event in [&settings.first_error, &settings.end] {
                if let SoundChoice::File(sound) = &event.sound {
                    sound_path(sound)?;
                }
                if let Some(command) = &event.command {
                    command_path(command)?;
                }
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
        self.write(&path, &Self::default())
    }

    /// Edit the latest profile under its file lock. Concurrent CLI/window edits to different properties both survive.
    pub fn update(change: impl FnOnce(&mut Self)) -> Result<Self, String> {
        Self::update_at(&Self::path()?, change)
    }

    fn update_at(path: &Path, change: impl FnOnce(&mut Self)) -> Result<Self, String> {
        let _held = crate::settings_file::lock_sidecar(path)?;
        let before = Self::read(path)?;
        let mut after = before.clone();
        change(&mut after);
        after.write(path, &before)?;
        Ok(after)
    }

    /// Verify newly selected targets at save. A missing older target must not prevent disabling or changing the other action.
    fn write(&self, path: &Path, before: &Self) -> Result<(), String> {
        for (old, new) in [(&before.first_error, &self.first_error), (&before.end, &self.end)] {
            if old.sound != new.sound
                && let SoundChoice::File(sound) = &new.sound
            {
                check_sound(sound)?;
            }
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

fn target_path(path: &Path, extensions: &[&str], kind: &str) -> Result<(), String> {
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
        || !path.extension().and_then(|ext| ext.to_str()).is_some_and(|ext| extensions.iter().any(|s| ext.eq_ignore_ascii_case(s)))
    {
        return Err(format!("Choose an absolute drive path to a {kind}: {}", path.display()));
    }
    Ok(())
}

fn command_path(path: &Path) -> Result<(), String> {
    target_path(path, &["exe", "ps1"], "Windows executable (.exe) or PowerShell script (.ps1)")
}

fn sound_path(path: &Path) -> Result<(), String> {
    target_path(path, &["wav", "mp3"], "WAV or MP3 file")
}

/// Check again immediately before launch, including the interpreter for a script.
pub fn check_command(path: &Path) -> Result<(), String> {
    command_path(path)?;
    crate::home::check_notification_command(path)
}

pub fn check_sound(path: &Path) -> Result<(), String> {
    sound_path(path)?;
    if !path.is_file() {
        return Err(format!("Sound file not found: {}", path.display()));
    }
    Ok(())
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
    fn parallel_edits_to_different_events_both_survive() {
        let dir = TempDir::new("notify-concurrent");
        let path = PathBuf::from(dir.file("notifications.json"));
        std::thread::scope(|s| {
            s.spawn(|| NotificationSettings::update_at(&path, |p| p.first_error.sound = SoundChoice::BuiltIn).unwrap());
            NotificationSettings::update_at(&path, |p| p.end.sound = SoundChoice::BuiltIn).unwrap();
        });
        let loaded = NotificationSettings::read(&path).unwrap();
        assert_eq!((loaded.first_error.sound, loaded.end.sound), (SoundChoice::BuiltIn, SoundChoice::BuiltIn));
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
}
