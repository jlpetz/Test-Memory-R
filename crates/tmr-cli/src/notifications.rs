use std::path::PathBuf;

use tmr::notification_settings::{EventSettings, NotificationSettings, SoundChoice};

const USAGE: &str = concat!(
    "Usage: tmr --notifications [on | off | reset | <first-error|end> [sound=off|built-in|<media path>] [command=off|<EXE/PS1 path>]]\n",
    "For end, pass-sound= and fail-sound= each accept inherit, off, built-in or an absolute audio path."
);

pub(super) fn run(args: &[String]) -> Result<String, String> {
    let profile = match args {
        [] => NotificationSettings::load()?,
        [switch] if matches!(switch.as_str(), "on" | "off") => NotificationSettings::update(|profile| profile.enabled = switch == "on")?,
        [reset] if reset == "reset" => {
            let quiet = NotificationSettings::default();
            quiet.save()?;
            quiet
        }
        [event, fields @ ..] if matches!(event.as_str(), "first-error" | "end") && !fields.is_empty() => {
            let end = event == "end";
            let edit = Edit::parse(fields, end)?;
            NotificationSettings::update(|profile| edit.apply(profile, end))?
        }
        _ => return Err(USAGE.into()),
    };
    let elevation = if tmr::home::elevated() { "Runs as Administrator" } else { "Ordinary account profile" };
    let path = NotificationSettings::path()?;
    let switch = if profile.enabled { "on" } else { "off" };
    Ok(format!(
        "{elevation}\n{}\nNotifications: {switch}\n{}\n{}  pass-sound={}  fail-sound={}\n",
        path.display(),
        describe("first-error", &profile.first_error),
        describe("end", &profile.end),
        sound_name(profile.pass_sound.as_ref()),
        sound_name(profile.fail_sound.as_ref()),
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
}

impl Edit {
    fn parse(fields: &[String], end: bool) -> Result<Self, String> {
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
                Some(("command", value)) if edit.command.is_none() => {
                    edit.command = Some((!value.eq_ignore_ascii_case("off")).then(|| PathBuf::from(value)));
                }
                _ => return Err(format!("Invalid or repeated notification setting '{field}'.\n{USAGE}")),
            }
        }
        Ok(edit)
    }

    fn apply(self, settings: &mut NotificationSettings, end: bool) {
        let event = if end { &mut settings.end } else { &mut settings.first_error };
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
            Edit::parse(&input.into_iter().map(String::from).collect::<Vec<_>>(), false).unwrap().apply(&mut profile, false);
            let event = &profile.first_error;
            assert_eq!((event.sound.clone(), event.command.clone()), expected);
        }
    }

    #[test]
    fn invalid_input_cannot_partially_edit_the_profile() {
        assert!(Edit::parse(&["sound=off".into(), "sound=built-in".into()], true).is_err());
        assert!(Edit::parse(&["command=".into()], true).is_err());
        assert!(Edit::parse(&["config=plan.json".into()], true).is_err());
        assert!(Edit::parse(&["pass-sound=off".into()], false).is_err());
        assert!(Edit::parse(&["fail-sound=inherit".into(), "fail-sound=off".into()], true).is_err());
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
