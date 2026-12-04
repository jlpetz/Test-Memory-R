# TODO 139: Restore default settings from the GUI and CLI

Proposed for 0.1.4 on 2026-12-04. A user should be able to recover from a bad setting or an unreadable preferences file even when
the window cannot start normally.

Put **Restore defaults…** at the bottom of **Settings → General**. The confirmation should name the preferences being reset and
offer **Restore defaults** and **Cancel**. A single recovery action fits on the existing General page. In the CLI, propose
`tmr --reset-settings` with the same scope and a confirmation. `--yes` can serve scripts, as it already does for calibration saves.
Handle the command before loading start-on-open preferences or starting a memory test.

Reset the active home's application preferences, including recorder, integration and notification settings. Keep a recoverable
copy before replacing them, including an unreadable original. Use the existing file lock, atomic save and last-good-copy handling
so a later launch cannot resurrect an old preference. A normal and an elevated launch can have different homes, and elevated GUI
preferences can be account-specific. Identify the affected settings in the confirmation. Keep saved test profiles, logs, results,
recordings and measured calibrations. If users need to clear calibrations too, expose that as a separately named choice.

Check both entry points with valid preferences, a corrupt file and backup, and a migrated home. Confirm that cancel leaves the
files intact, the CLI exits without launching a run, and the next ordinary launch uses defaults.
