//! An explicit reset of the selected home and account's preferences. The calibration file belongs to neither preference store.

use std::path::{Path, PathBuf};
use std::{fs, io};

use super::{FOLDER, RESET_ID, backup_of, lock, lock_sidecar, with_suffix};
use crate::atomic_file::write_atomically;
use crate::home;
use crate::notification_settings::NotificationSettings;

pub(crate) fn new_reset_id() -> Result<String, String> {
    windows::core::GUID::new().map(|id| format!("{id:?}")).map_err(|e| format!("Couldn't identify the settings reset: {e}"))
}

/// The exact paths both frontends show before confirming. Selecting them doesn't import or parse an old preferences file.
#[derive(Clone, Debug)]
pub struct PreferencesReset {
    window: PathBuf,
    notifications: PathBuf,
    admin_consent: Option<PathBuf>,
    unprotected_consent: Option<PathBuf>,
    legacy_window: Option<PathBuf>,
}

impl PreferencesReset {
    pub fn current() -> Result<Self, String> {
        home::initialize()?;
        let name = home::window_settings_name();
        Ok(Self {
            window: home::dir().join(FOLDER).join(&name),
            notifications: NotificationSettings::path()?,
            admin_consent: home::consent_path(),
            unprotected_consent: home::unprotected_consent_path(),
            legacy_window: (!home::elevated()).then(|| home::dir().join(name)),
        })
    }

    pub fn window(&self) -> &Path {
        &self.window
    }

    pub fn notifications(&self) -> &Path {
        &self.notifications
    }

    pub fn admin_consent(&self) -> Option<&Path> {
        self.admin_consent.as_deref()
    }

    /// The account's saved `--allow-unprotected`, which a reset turns off with the administrator switch
    pub fn unprotected_consent(&self) -> Option<&Path> {
        self.unprotected_consent.as_deref()
    }

    /// Keep exact recovery copies, including damaged JSON, then install defaults. Other TMR updates to these files use the same locks.
    pub fn restore(&self) -> Result<Vec<PathBuf>, String> {
        let _window = lock(&self.window)?;
        let _notifications = lock_sidecar(&self.notifications)?;
        let _consent = self.admin_consent().map(lock_sidecar).transpose()?;
        let _unprotected = self.unprotected_consent().map(lock_sidecar).transpose()?;
        let id = new_reset_id()?;
        // Open windows compare this marker under the save lock so a stale placement save cannot resurrect the old preferences.
        let defaults = serde_json::to_vec(&serde_json::json!({(RESET_ID): id})).map_err(|e| e.to_string())?;
        let quiet = serde_json::to_vec_pretty(&NotificationSettings::restored(&id)).map_err(|e| e.to_string())?;
        let mut files = vec![
            Change::read(backup_of(&self.window), Some(defaults.clone()))?,
            Change::read(self.window.clone(), Some(defaults))?,
            Change::read(self.notifications.clone(), Some(quiet))?,
        ];
        for consent in [&self.admin_consent, &self.unprotected_consent].into_iter().flatten() {
            files.push(Change::read(consent.clone(), None)?);
        }
        let mut copies = Vec::new();
        // The first reset of an ordinary legacy installation may happen before a window ever imported its settings.
        if files[0].old.is_none()
            && files[1].old.is_none()
            && let Some(legacy) = &self.legacy_window
            && let Some(bytes) = read_optional(legacy)?
        {
            copies.push(keep_copy(&self.window, &bytes, &id)?);
        }
        for change in &files {
            if let Some(bytes) = &change.old {
                copies.push(keep_copy(&change.path, bytes, &id)?);
            }
        }
        apply(&files).map_err(|mut error| {
            if !copies.is_empty() {
                let names: Vec<_> = copies.iter().map(|p| p.display().to_string()).collect();
                error.push_str(&format!("\nRecovery copies: {}", names.join(", ")));
            }
            error
        })?;
        if self.unprotected_consent.is_some() {
            home::unprotected_consent_cleared();
        }
        Ok(copies)
    }
}

fn apply(files: &[Change]) -> Result<(), String> {
    for (index, change) in files.iter().enumerate() {
        if let Err(mut error) = change.write(change.new.as_deref()) {
            for prior in files[..index].iter().rev() {
                if let Err(rollback) = prior.write(prior.old.as_deref()) {
                    error.push_str(&format!("\nCouldn't restore {}: {rollback}", prior.path.display()));
                }
            }
            return Err(error);
        }
    }
    Ok(())
}

fn keep_copy(path: &Path, bytes: &[u8], id: &str) -> Result<PathBuf, String> {
    let copy = with_suffix(path, &format!(".before-reset-{id}"));
    write_atomically(&copy, bytes)?;
    Ok(copy)
}

fn read_optional(path: &Path) -> Result<Option<Vec<u8>>, String> {
    match home::read_settings(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("Couldn't back up {} before resetting it: {e}", path.display())),
    }
}

/// Both the replacement and any rollback operate on complete, already-read bytes while the locks are held.
struct Change {
    path: PathBuf,
    old: Option<Vec<u8>>,
    new: Option<Vec<u8>>,
}

impl Change {
    fn read(path: PathBuf, new: Option<Vec<u8>>) -> Result<Self, String> {
        let old = read_optional(&path)?;
        Ok(Self { path, old, new })
    }

    fn write(&self, bytes: Option<&[u8]>) -> Result<(), String> {
        if let Some(bytes) = bytes {
            return write_atomically(&self.path, bytes);
        }
        match fs::remove_file(&self.path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(format!("Couldn't remove {}: {e}", self.path.display())),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::os::windows::fs::OpenOptionsExt;

    use super::*;
    use crate::results::TempDir;

    fn ordinary(dir: &TempDir) -> PreferencesReset {
        let home = PathBuf::from(dir.file(""));
        fs::create_dir(home.join(FOLDER)).unwrap();
        PreferencesReset {
            window: home.join(FOLDER).join("window.json"),
            notifications: home.join("notifications.json"),
            admin_consent: None,
            unprotected_consent: None,
            legacy_window: Some(home.join("window.json")),
        }
    }

    #[test]
    fn reset_recovers_damaged_preferences_and_their_distinct_backup() {
        let dir = TempDir::new("settings-reset");
        let mut plan = ordinary(&dir);
        let consent = PathBuf::from(dir.file("allow-window-test.consent"));
        fs::write(&consent, b"old consent").unwrap();
        plan.admin_consent = Some(consent.clone());
        let unprotected = PathBuf::from(dir.file("allow-unprotected-test.consent"));
        fs::write(&unprotected, b"old unprotected switch").unwrap();
        plan.unprotected_consent = Some(unprotected.clone());
        let calibration = plan.window.with_file_name("tmr-cfg.json");
        fs::write(&calibration, b"calibration bytes").unwrap();
        fs::write(&plan.window, [0xff, 0xfe]).unwrap();
        let backup = backup_of(&plan.window);
        fs::write(&backup, br#"{"start_on_open":true}"#).unwrap();
        fs::write(&plan.notifications, b"damaged notification profile").unwrap();

        let copies = plan.restore().unwrap();
        assert_eq!(copies.len(), 5);
        let originals: Vec<_> = copies.iter().map(|p| fs::read(p).unwrap()).collect();
        for bytes in [
            b"old consent".as_slice(),
            b"old unprotected switch",
            &[0xff, 0xfe],
            br#"{"start_on_open":true}"#,
            b"damaged notification profile",
        ] {
            assert!(originals.iter().any(|v| v == bytes));
        }
        let new = fs::read(&plan.window).unwrap();
        let window: serde_json::Value = serde_json::from_slice(&new).unwrap();
        assert_eq!(window.as_object().unwrap().len(), 1);
        assert!(window[RESET_ID].is_string());
        assert_eq!(fs::read(&backup).unwrap(), new);
        let profile: NotificationSettings = serde_json::from_slice(&fs::read(&plan.notifications).unwrap()).unwrap();
        assert_eq!(profile, NotificationSettings::restored(window[RESET_ID].as_str().unwrap()));
        assert_eq!(fs::read(&calibration).unwrap(), b"calibration bytes");
        assert!(!consent.exists() && !unprotected.exists());

        plan.restore().unwrap();
        assert_ne!(fs::read(&plan.window).unwrap(), new);
        for (path, bytes) in copies.iter().zip(originals) {
            assert_eq!(fs::read(path).unwrap(), bytes, "retry keeps the first recovery set");
        }
    }

    #[test]
    fn reset_before_the_first_legacy_import_keeps_the_original_and_uses_defaults() {
        let dir = TempDir::new("settings-reset-legacy");
        let plan = ordinary(&dir);
        let legacy = plan.legacy_window.as_ref().unwrap();
        let old = br#"{"keep_serials":true,"live_history":false}"#;
        fs::write(legacy, old).unwrap();
        let copies = plan.restore().unwrap();
        assert_eq!(copies.len(), 1);
        assert_eq!(fs::read(&copies[0]).unwrap(), old);
        assert_eq!(fs::read(legacy).unwrap(), old);
        let current = super::super::in_home(legacy.parent().unwrap(), "window.json", false);
        assert_eq!(current, plan.window);
        assert_eq!(fs::read(&current).unwrap(), fs::read(backup_of(&current)).unwrap());
        assert_ne!(fs::read(&current).unwrap(), old);
    }

    #[test]
    fn a_deferred_notification_toggle_cannot_undo_a_later_reset() {
        crate::test_support::test_home();
        let plan = PreferencesReset::current().unwrap();
        let original = NotificationSettings::load().unwrap();
        plan.restore().unwrap();
        let quiet = NotificationSettings::set_enabled_if_current(original.generation(), true).unwrap();
        assert!(!quiet.enabled);
        let updated = NotificationSettings::update(|p| p.end.sound = crate::notification_settings::SoundChoice::Off).unwrap();
        assert_eq!(quiet.generation(), updated.generation());
        assert!(NotificationSettings::set_enabled_if_current(quiet.generation(), true).unwrap().enabled);
        plan.restore().unwrap();
        assert!(!NotificationSettings::set_enabled_if_current(quiet.generation(), true).unwrap().enabled);
        assert!(!NotificationSettings::load().unwrap().enabled);
    }

    #[test]
    fn reset_rolls_back_window_and_backup_if_the_notification_profile_cannot_be_replaced() {
        use windows::Win32::Storage::FileSystem::FILE_SHARE_READ;

        let dir = TempDir::new("settings-reset-rollback");
        let plan = ordinary(&dir);
        let backup = backup_of(&plan.window);
        fs::write(&plan.window, b"old primary").unwrap();
        fs::write(&backup, b"old last-good").unwrap();
        fs::write(&plan.notifications, b"old notifications").unwrap();
        let _reader = fs::OpenOptions::new().read(true).share_mode(FILE_SHARE_READ.0).open(&plan.notifications).unwrap();
        let error = plan.restore().unwrap_err();
        assert!(error.contains("Recovery copies"), "{error}");
        assert_eq!(fs::read(&plan.window).unwrap(), b"old primary");
        assert_eq!(fs::read(&backup).unwrap(), b"old last-good");
        assert_eq!(fs::read(&plan.notifications).unwrap(), b"old notifications");
    }
}
