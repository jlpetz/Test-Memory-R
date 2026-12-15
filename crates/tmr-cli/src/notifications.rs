use std::path::PathBuf;

use tmr::notification_settings::{EventSettings, NotificationSettings, SoundChoice};
use tmr::power_actions::{PowerAction, UefiArm, availability, firmware_availability};

const USAGE: &str = concat!(
    "Usage: tmr --notifications [on | off | reset | capabilities | <app-start|test-start|first-error|end> <settings>]\n",
    "All events accept sound=off|built-in|PATH and command=off|PATH. Start events accept uefi=off|scoped|keep.\n",
    "First-error accepts power=. End accepts pass-power=, fail-power=, pass-sound= and fail-sound=.\n",
    "Power choices: off, shutdown, restart, sleep, hibernate, restart-uefi. End sounds also accept inherit."
);

#[derive(Clone, Copy, PartialEq, Eq)]
enum Event {
    AppStart,
    TestStart,
    FirstError,
    End,
}

impl Event {
    fn parse(name: &str) -> Result<Self, String> {
        match name {
            "app-start" => Ok(Self::AppStart),
            "test-start" => Ok(Self::TestStart),
            "first-error" => Ok(Self::FirstError),
            "end" => Ok(Self::End),
            _ => Err(USAGE.into()),
        }
    }
}

pub(super) fn run(args: &[String]) -> Result<String, String> {
    let profile = match args {
        [] => NotificationSettings::load()?,
        [show] if show == "capabilities" => {
            let mut lines = Vec::new();
            for action in PowerAction::ALL.into_iter().filter(|action| *action != PowerAction::Off) {
                let status = availability(action).err().unwrap_or_else(|| "available".to_string());
                lines.push(format!("{}: {status}", action.name()));
            }
            let arm = firmware_availability().err().unwrap_or_else(|| "available".to_string());
            lines.push(format!("arm next boot to UEFI: {arm}"));
            return Ok(format!("{}\n", lines.join("\n")));
        }
        [switch] if matches!(switch.as_str(), "on" | "off") => NotificationSettings::update(|profile| profile.enabled = switch == "on")?,
        [reset] if reset == "reset" => {
            let quiet = NotificationSettings::default();
            quiet.save()?;
            quiet
        }
        [event, fields @ ..] if !fields.is_empty() => {
            let event = Event::parse(event)?;
            let edit = Edit::parse(fields, event)?;
            NotificationSettings::update(|profile| edit.apply(profile, event))?
        }
        _ => return Err(USAGE.into()),
    };
    let elevation = if tmr::home::elevated() { "Runs as Administrator" } else { "Ordinary account profile" };
    let path = NotificationSettings::path()?;
    let switch = if profile.enabled { "on" } else { "off" };
    Ok(format!(
        "{elevation}\n{}\nNotifications: {switch}\n{}  uefi={}\n{}  uefi={}\n{}  power={}\n{}  pass-sound={}  fail-sound={}  pass-power={}  fail-power={}\n",
        path.display(),
        describe("app-start", &profile.app_start),
        profile.app_uefi.name(),
        describe("test-start", &profile.test_start),
        profile.test_uefi.name(),
        describe("first-error", &profile.first_error),
        profile.first_error_power.name(),
        describe("end", &profile.end),
        sound_name(profile.pass_sound.as_ref()),
        sound_name(profile.fail_sound.as_ref()),
        profile.pass_power.name(),
        profile.fail_power.name(),
    ))
}

fn sound_name(choice: Option<&SoundChoice>) -> String {
    match choice {
        None => "inherit".into(),
        Some(SoundChoice::Off) => "off".into(),
        Some(SoundChoice::BuiltIn) => "built-in".into(),
        Some(SoundChoice::File(path)) => path.display().to_string(),
    }
}

fn describe(event: &str, settings: &EventSettings) -> String {
    let sound = sound_name(Some(&settings.sound));
    let command = settings.command.as_deref().map_or_else(|| "off".into(), |path| path.display().to_string());
    format!("{event}  sound={sound}  command={command}")
}

#[derive(Default)]
struct Edit {
    sound: Option<SoundChoice>,
    command: Option<Option<PathBuf>>,
    pass_sound: Option<Option<SoundChoice>>,
    fail_sound: Option<Option<SoundChoice>>,
    uefi: Option<UefiArm>,
    first_error_power: Option<PowerAction>,
    pass_power: Option<PowerAction>,
    fail_power: Option<PowerAction>,
}

impl Edit {
    fn parse(fields: &[String], event: Event) -> Result<Self, String> {
        let end = event == Event::End;
        let parse_sound = |value: &str| {
            if value.eq_ignore_ascii_case("off") {
                SoundChoice::Off
            } else if value.eq_ignore_ascii_case("built-in") {
                SoundChoice::BuiltIn
            } else {
                SoundChoice::File(PathBuf::from(value))
            }
        };
        let override_sound = |value: &str| (!value.eq_ignore_ascii_case("inherit")).then(|| parse_sound(value));
        let mut edit = Self::default();
        for field in fields {
            match field.split_once('=').filter(|(_, value)| !value.is_empty()) {
                Some(("sound", value)) if edit.sound.is_none() && !value.eq_ignore_ascii_case("inherit") => {
                    edit.sound = Some(parse_sound(value));
                }
                Some(("pass-sound", value)) if end && edit.pass_sound.is_none() => edit.pass_sound = Some(override_sound(value)),
                Some(("fail-sound", value)) if end && edit.fail_sound.is_none() => edit.fail_sound = Some(override_sound(value)),
                Some(("uefi", value)) if matches!(event, Event::AppStart | Event::TestStart) && edit.uefi.is_none() => {
                    edit.uefi = Some(value.parse()?)
                }
                Some(("power", value)) if event == Event::FirstError && edit.first_error_power.is_none() => {
                    edit.first_error_power = Some(value.parse()?)
                }
                Some(("pass-power", value)) if end && edit.pass_power.is_none() => edit.pass_power = Some(value.parse()?),
                Some(("fail-power", value)) if end && edit.fail_power.is_none() => edit.fail_power = Some(value.parse()?),
                Some(("command", value)) if edit.command.is_none() => {
                    edit.command = Some((!value.eq_ignore_ascii_case("off")).then(|| PathBuf::from(value)));
                }
                _ => return Err(format!("Invalid or repeated notification setting '{field}'.\n{USAGE}")),
            }
        }
        Ok(edit)
    }

    fn apply(self, settings: &mut NotificationSettings, target: Event) {
        let event = match target {
            Event::AppStart => &mut settings.app_start,
            Event::TestStart => &mut settings.test_start,
            Event::FirstError => &mut settings.first_error,
            Event::End => &mut settings.end,
        };
        if let Some(sound) = self.sound {
            event.sound = sound;
        }
        if let Some(command) = self.command {
            event.command = command;
        }
        if let Some(choice) = self.pass_sound {
            settings.pass_sound = choice;
        }
        if let Some(choice) = self.fail_sound {
            settings.fail_sound = choice;
        }
        if let Some(arm) = self.uefi {
            if target == Event::AppStart {
                settings.app_uefi = arm;
            } else {
                settings.test_uefi = arm;
            }
        }
        if let Some(power) = self.first_error_power {
            settings.first_error_power = power;
        }
        if let Some(power) = self.pass_power {
            settings.pass_power = power;
        }
        if let Some(power) = self.fail_power {
            settings.fail_power = power;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edit_actions_independently_including_off() {
        let mut profile = NotificationSettings::default();
        for (input, expected) in [
            (
                vec![r"sound=C:\two words\siren.mp3", r"command=C:\two words\notify.ps1"],
                (SoundChoice::File(r"C:\two words\siren.mp3".into()), Some(r"C:\two words\notify.ps1".into())),
            ),
            (vec!["sound=off"], (SoundChoice::Off, Some(r"C:\two words\notify.ps1".into()))),
            (vec!["sound=built-in", "command=off"], (SoundChoice::BuiltIn, None)),
        ] {
            Edit::parse(&input.into_iter().map(String::from).collect::<Vec<_>>(), Event::FirstError)
                .unwrap()
                .apply(&mut profile, Event::FirstError);
            let event = &profile.first_error;
            assert_eq!((event.sound.clone(), event.command.clone()), expected);
        }
    }

    #[test]
    fn invalid_input_cannot_partially_edit_the_profile() {
        assert!(Edit::parse(&["sound=off".into(), "sound=built-in".into()], Event::End).is_err());
        assert!(Edit::parse(&["command=".into()], Event::End).is_err());
        assert!(Edit::parse(&["config=plan.json".into()], Event::End).is_err());
        assert!(Edit::parse(&["pass-sound=off".into()], Event::FirstError).is_err());
        assert!(Edit::parse(&["fail-sound=inherit".into(), "fail-sound=off".into()], Event::End).is_err());
        assert!(Edit::parse(&["power=shutdown".into()], Event::AppStart).is_err());
        assert!(Edit::parse(&["uefi=keep".into()], Event::End).is_err());
        assert!(Edit::parse(&["uefi=restart".into()], Event::TestStart).is_err());
    }

    #[test]
    fn each_start_and_power_action_has_its_own_slot() {
        let mut p = NotificationSettings::default();
        for (target, fields) in [
            (Event::AppStart, vec!["sound=built-in", "uefi=scoped"]),
            (Event::TestStart, vec!["uefi=keep"]),
            (Event::FirstError, vec!["power=restart-uefi"]),
            (Event::End, vec!["pass-power=shutdown", "fail-power=hibernate"]),
        ] {
            Edit::parse(&fields.into_iter().map(str::to_owned).collect::<Vec<_>>(), target).unwrap().apply(&mut p, target);
        }
        assert_eq!(p.app_start.sound, SoundChoice::BuiltIn);
        assert_eq!(p.test_start.sound, SoundChoice::Off);
        assert_eq!((p.app_uefi, p.test_uefi), (UefiArm::Scoped, UefiArm::Keep));
        assert_eq!(
            (p.first_error_power, p.pass_power, p.fail_power),
            (PowerAction::Firmware, PowerAction::Shutdown, PowerAction::Hibernate)
        );
        assert!(!p.enabled);
    }

    #[test]
    fn the_cli_switch_preserves_event_actions_and_prints_its_effective_state() {
        tmr::test_support::test_home();
        let command = |args: &[&str]| run(&args.iter().map(|s| s.to_string()).collect::<Vec<_>>()).unwrap();
        let reset = command(&["reset"]);
        assert!(reset.contains("Notifications: off\n") && reset.contains("first-error  sound=built-in  command=off"));
        let muted = command(&["end", "sound=off"]);
        assert!(muted.contains("Notifications: off\n") && muted.contains("end  sound=off  command=off"));
        let on = command(&["on"]);
        assert!(on.contains("Notifications: on\n") && on.contains("end  sound=off  command=off"));
        let off = command(&["off"]);
        assert_eq!(off, muted);
        assert_eq!(command(&[]), muted);
        let overrides = command(&["end", "pass-sound=off", "fail-sound=built-in"]);
        assert!(overrides.contains("end  sound=off  command=off  pass-sound=off  fail-sound=built-in"));
        assert!(command(&["end", "pass-sound=inherit"]).contains("pass-sound=inherit  fail-sound=built-in"));
        assert_eq!(command(&["end", "fail-sound=inherit"]), muted);
        assert_eq!(command(&["reset"]), reset);
    }
}
