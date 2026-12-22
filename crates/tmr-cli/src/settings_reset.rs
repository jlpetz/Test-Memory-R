//! One-shot preference recovery, available even when the saved preferences cannot be loaded.

use std::io::{BufRead, Write};

use tmr::frontend::RunStatus;
use tmr::settings_file::PreferencesReset;

pub(super) fn run(args: &[String], input: &mut dyn BufRead, out: &mut dyn Write) -> crate::Result<RunStatus> {
    let yes = match args {
        [command] if command == "--reset-settings" => false,
        [command, yes] if command == "--reset-settings" && yes == "--yes" => true,
        _ => return Err("Usage: tmr --reset-settings [--yes]".into()),
    };
    let plan = PreferencesReset::current()?;
    writeln!(out, "Restore defaults for these settings:")?;
    writeln!(out, "  Window, run preferences, recorder and integrations: {}", plan.window().display())?;
    writeln!(out, "  Last good window settings: {}", tmr::settings_file::backup_of(plan.window()).display())?;
    writeln!(out, "  This account's notification sounds and commands: {}", plan.notifications().display())?;
    if let Some(path) = plan.admin_consent() {
        writeln!(out, "  This account's permission to run tests as administrator without asking: {}", path.display())?;
    }
    if let Some(path) = plan.unprotected_consent() {
        writeln!(out, "  This account's permission to use unprotected locations as administrator: {}", path.display())?;
    }
    writeln!(out, "Saved test profiles, calibrations, logs, results and recordings are kept.")?;
    if !yes && !crate::prompts::explicit_yes(input, out, "Restore defaults?", &|| {}) {
        writeln!(out, "Settings reset cancelled.")?;
        return Ok(RunStatus::NotRun);
    }
    for path in plan.restore()? {
        writeln!(out, "Previous settings saved to {}", path.display())?;
    }
    writeln!(out, "Default settings restored.")?;
    Ok(RunStatus::Passed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reset_requires_confirmation_and_accepts_only_its_own_arguments() {
        tmr::test_support::test_home();
        let reset = |args: &[&str], mut answer: &[u8]| {
            let mut output = Vec::new();
            let status = run(&args.iter().map(|arg| arg.to_string()).collect::<Vec<_>>(), &mut answer, &mut output);
            (status, String::from_utf8(output).unwrap())
        };
        let plan = PreferencesReset::current().unwrap();
        let damaged = b"{\"start_on_open\":true,";
        std::fs::create_dir_all(plan.window().parent().unwrap()).unwrap();
        std::fs::write(plan.window(), damaged).unwrap();
        for answer in [b"".as_slice(), b"\n", b"no\n"] {
            let (status, output) = reset(&["--reset-settings"], answer);
            assert_eq!(status.unwrap(), RunStatus::NotRun);
            assert!(output.contains("Restore defaults? [y/N] ") && output.contains("cancelled"));
            assert_eq!(std::fs::read(plan.window()).unwrap(), damaged);
        }
        for args in [&["--yes", "--reset-settings"][..], &["--reset-settings", "cycles=1"], &["--reset-settings", "--yes", "--yes"]] {
            let (status, output) = reset(args, b"yes\n");
            assert!(status.is_err() && output.is_empty());
        }
        let (status, output) = reset(&["--reset-settings", "--yes"], b"");
        assert_eq!(status.unwrap(), RunStatus::Passed);
        assert!(output.contains("Default settings restored.") && !output.contains("[y/N]"));
    }
}
