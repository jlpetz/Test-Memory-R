# TODO 139: Restore default settings from the GUI and CLI

**Settings → General → Restore defaults…** and `tmr --reset-settings` use the same reset for the active home and account.
The confirmation lists the affected files. The CLI handles this command before loading saved preferences and accepts `--yes`
for scripts. Enter, EOF and Cancel leave the preferences in place.

The reset covers window and run preferences, recorder and integration choices, notification sounds and commands, and the
elevated account’s remembered permission to run tests. Profiles, measurements in `tmr-cfg.json`, logs, results and
recordings are kept. An ordinary account’s notification profile applies across its ordinary homes.

Under the settings locks, TMR copies the original bytes, including malformed JSON and a distinct last-good copy, to files named
`<filename>.before-reset-<id>` alongside the preferences. It then writes defaults to both the active window file and its
`.bak`. The next launch sees those defaults even when an older `window.json` still exists beside the executable.

An open window checks `_reset_id` in its window settings before saving. A Notify toggle queued during a run checks
the account’s separate `<notification-profile>.reset` file before saving. This keeps a reset from being undone when
another window closes and preserves the notification JSON format used by TMR 0.1.3.
