# TODO 130 — a command and a sound when a run finds an error or ends

The owner requested a command at the end of a run on 2026-11-21, for example to message a phone, and added first-error and end
sounds on 2026-11-22. On 2026-11-29 the owner chose quiet defaults, an on/off comparison in the native Demo, and command settings
belonging to the Windows account running TMR, including when elevated.

## What PR 1 contributes

PrimeBuild-pc added an opt-in `notify` preference to the window. The GUI plays a Windows error sound when its error badge first
leaves zero. On completion it plays the error sound for a positive count or the success sound for zero. We can reuse the system
sounds and the idea of one alert on the transition. The GUI badge can receive its first error in `SuiteEnded` before the transition
check runs. A zero-count stop sounds like a pass, and calibration takes the same completion path. The CLI and external commands
have no part in this implementation. [Contributor's sound patch](https://github.com/jlpetz/Test-Memory-R/pull/1/commits/daa18c2865164727b2a7f4b7823515665a46b295)

The first demo used the same `MessageBeep` call. On 2026-11-29 the owner compared four calls in a standalone Reactor window
over Remote Desktop on Server 2025. `MessageBeep` returned success and the client heard silence. `PlaySoundW` playing the same
Critical Stop chime in the application's audio session was audible, as was WinUI 3's `Invoke` sound. The separate `Beep`
reference tone returned “The system cannot find the file specified.” Microsoft documents the Remote Desktop limitation of
`MessageBeep`. [MessageBeep](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-messagebeep)

The updated demo uses `PlaySoundW` and logs a failure if Windows rejects playback. For real runs, use the same call on the
shared GUI and CLI notification worker. It honors the user's Windows sound scheme and TMR's mixer output, and the CLI can
play it without loading WinUI. WinUI's `Invoke` cue represents a user activating a control. [PlaySound](https://learn.microsoft.com/en-us/previous-versions/dd743680%28v%3Dvs.85%29) · [WinUI control sounds](https://learn.microsoft.com/en-us/windows/apps/develop/ui/sound)

## Real-run event contract

- Give GUI and CLI the same two events, `first_error` and `end`. Independently enable a sound or a command for either.
  Start with the master off, built-in chimes selected and commands unset. The native Demo replays the same sample run
  with notifications off and on. Its preview is local to the demo and only plays system sounds.
- For `first_error`, observe the existing `ErrorCounts::total()` on the 500 ms monitor tick. It includes test mismatches, seal
  failures and every WHEA hardware event TMR counts during the run, including corrected events. A jump from zero to thousands
  raises one event. Latch it until the next run. Check the final counters after the last WHEA drain as well, emitting a late
  `first_error` before `end` if necessary. Leave the worker loops untouched.
- Emit one `end` for each real run attempt after finalization has attempted to save the results and flush the log. Use the same
  verdict as the saved `overall_stats.status` and the CLI exit code. Include the separate `overall_stats.outcome` reason when
  known. A failed setup for an attempted run counts. Calibration, Demo, viewing results, a plan-only preview and the pre-run
  choice to sign out have no real-run events.

| End verdict | Exit | When it applies | Recommended system cue |
| --- | --- | --- | --- |
| `passed` | 0 | The run finished cleanly, including at its configured time limit. | Success |
| `failed` | 1 | Any counted error or halt takes precedence, even before a step completes. A later user stop still carries the `interrupted` reason. A lost worker can cause a zero-count halt with only an end event. | Error |
| `not_run` | 2 | The engine recorded no step and there was no counted error or halt, including a clean early stop or an allocation/setup failure. | Neutral stop |
| `interrupted` | 3 | The user stopped a clean run and the engine recorded at least one step. A step cut short by Stop can count. | Neutral stop |

- Pass `TMR_EVENT`, `TMR_ERRORS` and `TMR_RUNTIME_SECS` in the child's environment. At `end`, also pass `TMR_OUTCOME` (the verdict),
  `TMR_EXIT_CODE`, and `TMR_END_REASON` when known (`completed`, `time_limit`, `halted`, `interrupted`). Provide `TMR_LOG` only
  if this run opened its log and `TMR_RESULTS` only on a confirmed final save (`Run::ResultsSaved`). A failed final save may
  leave an earlier checkpoint at the same path. A first-error script must work before results exist.
  A PowerShell notification script can read `$env:TMR_EVENT` directly. A CLI wrapper can already act on `$LASTEXITCODE` at exit.
- The monitor and finalizer publish small event snapshots without waiting. Play cues in event order off those threads so an
  immediately following end cannot cancel a first-error cue. The end command and sound can start while the first-error child
  is running. Give each child and its descendants a Windows job with a 60-second deadline and terminate that job on timeout. Record launch failures,
  timeouts and exit codes in diagnostics. CLI shutdown has a bounded drain. Notification failures never change the run verdict.

## Per-account app settings

Both frontends read the same notification settings for the actual Windows account and elevation. The GUI Settings dialog
edits the active profile. A shared TM5 `.cfg`, run `.json` or saved run-parameter string cannot supply a command.

| Process | Location | Why |
| --- | --- | --- |
| Ordinary | `%LOCALAPPDATA%\TMR\notifications.json`, resolved through Windows' local app-data known folder | The all-users install grants Users Modify on the ordinary `settings\` directory. Portable homes can also be shared. The account's private directory gives its commands a per-user home. |
| Elevated | `<verified admin home>\settings\notifications-<SID>.json` | Reuse the protected home selected by `src/home.rs` (normally `%ProgramFiles%\TMR Admin`), its account SID, directory and permission checks, and its checked-handle settings reader. |

Each profile starts quiet and enables its own commands explicitly. Reuse atomic saves. A missing, invalid or unreadable primary
leaves commands disabled. Never import or recover an enabled command from a different settings file or a backup.
Show “Runs as Administrator” in elevated Settings. The existing administrator consent controls launching TMR's workload.

Launch the selected absolute executable directly. The PowerShell script option uses the system
interpreter with `-NoProfile -NonInteractive -File` and the chosen path. In the elevated profile verify that the executable,
the selected script and their containing paths are administrator-controlled before launch, and use a protected working directory.
An administrator who configures a command also controls the helpers, files and startup code it loads.
Protecting the setting alone would still let an ordinary process replace a script stored in Downloads.

## Delivery

Real runs snapshot the active account's profile after preflight and administrator consent. Invalid arguments, a declined
workload and a choice to sign out leave actions idle. Once authorized, setup failures produce an end notification as well.
The runner publishes the first counted error from the monitor or the last WHEA drain. It publishes the end after attempting the
results save and writing the final engine log records. Both frontends take the same path. Each command has its own kill-on-close
Windows job from the moment of process creation. A hung descendant counts toward the same 60-second deadline even if its parent exited.

**Menu → Settings → Run notifications** and `tmr --notifications` edit the same two independent sound and command choices.
A local recording that Windows can decode can replace either built-in sound. A custom end sound is shared by all verdicts
unless the profile sets a separate sound for a pass or failure. The end command still runs once for any verdict.
Custom clips have a 60-second cap. Closing TMR allows up to 65 seconds total for outstanding actions. Preview in Settings plays
only sound. Demo uses its own off/on state and built-in cues. A hard freeze or power loss prevents TMR from publishing
an end event. The settings, CLI examples, script environment and profile rules are in the [user guide](../../dist/docs/guide.md#run-notifications).

For custom audio both frontends use Windows `MediaPlayer`, with a local file source, an application playback session and no
change to the system volume. On Server 2025 the Windows media source opened a synthetic PCM WAV (9 ms) and MP3 (313 ms).
The automated session had no audio endpoint. Both files produced a player failure callback there. Listening over Remote
Desktop was verified for the built-in Critical Stop cue. [Windows audio formats](https://learn.microsoft.com/en-us/windows/apps/develop/media-authoring-processing/supported-codecs)

On 2026-11-30 the owner asked for a master switch beside the CPU and free-memory gauges and at the top of notification
Settings. Both operate on the active run immediately. During testing or calibration the choice stays in memory until the
work finishes. An orderly Stop saves the final choice. A crash or forced exit leaves the previous on-disk choice intact. In Demo both controls
operate on the demo's own state, which starts off. Existing profiles keep their prior behavior when upgraded.

The sound picker offers **Select audio file**. On Server 2025 Windows opened a temporary synthetic tone through
`MediaSource.CreateFromStream`. Its media transcoder decoded 250 ms of FLAC (`tone.flac`) and 255 ms of AAC in M4A
(`tone.m4a`) to non-silent PCM. A separate stream/track check transcoded `%WINDIR%\Media\Alarm01.wav` to each format.
These checks used the media pipeline without an audio endpoint.

The reference pack contains an original nine-second synthesized failure siren (FLAC) and 3.8 seconds of qubodup’s
CC0 hackathon applause (AAC/M4A). Both are opt-in, and the same recordings and notices ship in the installer and
the optional portable ZIP. See the [sample credits](../../dist/sounds/README.txt). Select the applause as the
passed end sound to reserve it for a pass. A clean stop uses the common end sound and a stop after errors uses the failed sound.
