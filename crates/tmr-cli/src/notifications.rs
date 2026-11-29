use std::path::PathBuf;

use tmr::notification_settings::{EventSettings, NotificationSettings, SoundChoice};

const USAGE: &str =
    "Usage: tmr --notifications [on | off | reset | <first-error|end> [sound=off|built-in|<media path>] [command=off|<EXE/PS1 path>]]";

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
            let edit = Edit::parse(fields)?;
            NotificationSettings::update(|profile| {
                edit.apply(if event == "first-error" { &mut profile.first_error } else { &mut profile.end });
            })?
        }
        _ => return Err(USAGE.into()),
    };
    let elevation = if tmr::home::elevated() { "Runs as Administrator" } else { "Ordinary account profile" };
    let path = NotificationSettings::path()?;
    let switch = if profile.enabled { "on" } else { "off" };
    Ok(format!(
        "{elevation}\n{}\nNotifications: {switch}\n{}\n{}\n",
        path.display(),
        describe("first-error", &profile.first_error),
        describe("end", &profile.end)
    ))
}

fn describe(event: &str, settings: &EventSettings) -> String {
    let sound = match &settings.sound {
        SoundChoice::Off => "off".into(),
        SoundChoice::BuiltIn => "built-in".into(),
        SoundChoice::File(path) => path.display().to_string(),
    };
    let command = settings.command.as_deref().map_or_else(|| "off".into(), |path| path.display().to_string());
    format!("{event}  sound={sound}  command={command}")
}

#[derive(Default)]
struct Edit {
    sound: Option<SoundChoice>,
    command: Option<Option<PathBuf>>,
}

impl Edit {
    fn parse(fields: &[String]) -> Result<Self, String> {
        let mut edit = Self::default();
        for field in fields {
            match field.split_once('=') {
                Some(("sound", value)) if edit.sound.is_none() && !value.is_empty() => {
                    edit.sound = Some(if value.eq_ignore_ascii_case("off") {
                        SoundChoice::Off
                    } else if value.eq_ignore_ascii_case("built-in") {
                        SoundChoice::BuiltIn
                    } else {
                        SoundChoice::File(PathBuf::from(value))
                    });
                }
                Some(("command", value)) if edit.command.is_none() && !value.is_empty() => {
                    edit.command = Some((!value.eq_ignore_ascii_case("off")).then(|| PathBuf::from(value)));
                }
                _ => return Err(format!("Invalid or repeated notification setting '{field}'.\n{USAGE}")),
            }
        }
        Ok(edit)
    }

    fn apply(self, event: &mut EventSettings) {
        if let Some(sound) = self.sound {
            event.sound = sound;
        }
        if let Some(command) = self.command {
            event.command = command;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edit_actions_independently_including_off() {
        let mut event = EventSettings::default();
        for (input, expected) in [
            (
                vec![r"sound=C:\two words\siren.mp3", r"command=C:\two words\notify.ps1"],
                (SoundChoice::File(r"C:\two words\siren.mp3".into()), Some(r"C:\two words\notify.ps1".into())),
            ),
            (vec!["sound=off"], (SoundChoice::Off, Some(r"C:\two words\notify.ps1".into()))),
            (vec!["sound=built-in", "command=off"], (SoundChoice::BuiltIn, None)),
        ] {
            Edit::parse(&input.into_iter().map(String::from).collect::<Vec<_>>()).unwrap().apply(&mut event);
            assert_eq!((event.sound.clone(), event.command.clone()), expected);
        }
    }

    #[test]
    fn invalid_input_cannot_partially_edit_the_profile() {
        assert!(Edit::parse(&["sound=off".into(), "sound=built-in".into()]).is_err());
        assert!(Edit::parse(&["command=".into()]).is_err());
        assert!(Edit::parse(&["config=plan.json".into()]).is_err());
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
    }
}
