# TODO 144. Actions on TMR start, test start, first error and finish

For an overnight stability test, let the user choose **Shut down on pass** and **Restart on first error** without writing a script.
RunMemTestPro offers shutdown or restart when a coverage or time target is reached. It also offers a screenshot when errors cross
a threshold. [RunMemTestPro settings](https://github.com/rictirse/RunMemtestStartup/blob/138cb8cd57096b3ab9130157218891d8ade010d8/README.md#settings)

## Power actions

Offer **Shut down**, **Restart**, **Sleep**, **Hibernate** and **Restart to UEFI setup (BIOS)**. Let the user choose one or
leave it off for each of **First error**, **End of run · Passed** and **End of run · Failed** in Run notifications and
`tmr --notifications`. Check which sleep states are available in the current Windows configuration, including whether
hibernation is enabled. Show the reason when a state is unavailable. [Windows sleep states](https://learn.microsoft.com/en-us/windows-hardware/design/device-experiences/powercfg-command-line-options#option_availablesleepstates)

Keep power actions off by default, including for existing profiles that already play sounds or run commands. Use the same
account, elevation and Notify switch as those actions. Shared test plans cannot select a power action.
[Current run notifications](../../dist/docs/guide.md#run-notifications)

- **First error.** Use the existing once-per-run trigger for test, seal and WHEA errors, including corrected WHEA events.
  A selected power action requests an orderly stop. Let the final WHEA check, configured result save and log flush finish
  before the machine changes state. Give selected sounds and commands their existing delivery deadlines. A user who just
  wants the workload to stop already has `errors=halt`.
- **End of run.** Use the recorded verdict. A clean time limit qualifies as a pass. A clean manual stop or a run that could
  not start leaves the machine available. If first error and failed end both match, honor the first-error choice once, even
  when the first error arrives during the final WHEA check.
- **Cancellation.** Show the pending action and a short countdown in the GUI or CLI. Let it expire unattended. Cancel or mute
  clears it for that run, including a matching end event. **Run again** cancels the old run's pending action before starting
  the next workload. Log a rejected Windows request and preserve the stability verdict.

## Restart to UEFI setup (BIOS)

Use `GetFirmwareType` to identify a legacy BIOS boot. On a UEFI boot, use `GetFirmwareEnvironmentVariableExW` to read the
64-bit `OsIndicationsSupported` variable in the EFI global namespace. Bit 0 (`EFI_OS_INDICATIONS_BOOT_TO_FW_UI`) means
the firmware advertises entry to its setup UI. A missing capability variable or a clear bit means the feature is unadvertised.
Windows requires `SeSystemEnvironmentPrivilege` to read firmware variables. Report access failures or malformed values as
support unknown. Detection only reads the capability. [GetFirmwareType](https://learn.microsoft.com/en-us/windows/win32/api/winbase/nf-winbase-getfirmwaretype)
· [Windows firmware variable reads](https://learn.microsoft.com/en-us/windows/win32/api/winbase/nf-winbase-getfirmwareenvironmentvariableexw)
· [UEFI OS indications](https://uefi.org/specs/UEFI/2.11/08_Services_Runtime_Services.html#exchanging-information-between-the-os-and-firmware)

For an orderly end action, finish the cancellable TMR countdown before asking Windows to restart into setup. Windows
documents `shutdown.exe /r /fw /t 0` for this purpose. Keep the countdown in TMR because a positive Windows timeout
implies forced application closure. Report a rejected request without falling back to an ordinary restart.
[Windows shutdown options](https://learn.microsoft.com/en-us/windows-server/administration/windows-commands/shutdown#parameters)

### Enter setup if the PC resets while TMR is open or testing

The app-start and test-start events each have their own UEFI choice. At the selected event, before the workload,
read `OsIndications` on a machine that advertises support. If that request variable is confirmed absent, start with zero.
Preserve the other bits and set the firmware-UI bit with `SetFirmwareEnvironmentVariableExW` using the specified nonvolatile,
boot-service and runtime attributes. The call requires the firmware-environment privilege. Read it back before displaying
**Next boot to UEFI armed**. If the write succeeds but verification fails, report that the machine may be armed and track
the change for cleanup. Windows keeps running. The request survives resets and power cycles. On the next boot, firmware
should enter setup and consume the request.
[UEFI global variables](https://uefi.org/specs/UEFI/2.11/03_Boot_Manager.html#globally-defined-variables)
· [Windows firmware variable writes](https://learn.microsoft.com/en-us/windows/win32/api/winbase/nf-winbase-setfirmwareenvironmentvariableexw)

Any reboot while armed qualifies, including a Windows crash followed by automatic restart or a manual reset after a freeze.
A frozen machine still needs a reset, and the board must get through POST far enough to enter setup. If only TMR crashes,
Windows keeps running with the request pending. Firmware has one machine-wide bit and cannot tell why the PC rebooted.

For crash recovery, the test scope disarms on an orderly finish, Stop, cancellation or setup failure after arming. Do this
before dispatching an ordinary end action such as Restart. Keep the request for an explicitly selected UEFI restart and
clean it up if that restart is cancelled or rejected. For the unconditional case, offer **Leave next boot set to UEFI**
as a deliberate choice that survives an orderly finish.

Show any pre-existing request and leave it in place. Coordinate overlapping TMR sessions. On cleanup re-read the current
value and clear only the bit this run set. Another program setting the same bit carries no distinguishable owner ID. Surface
a cleanup failure so the user knows the next boot may still enter setup.

## Other actions worth considering

| Action | When it helps |
| --- | --- |
| Show a Windows notification | While working in another application, see the first error or final verdict and elapsed time. Open that run's log or saved result when available. |
| Save a first-error report | Keep the failing step, time, test/seal/WHEA counts and nearby sensor readings together for the next BIOS change. Use the recorder samples when available. [First-error readings tool](../../tools/first_error_readings.py) |
| Send a phone alert | An overnight rig in another room can send the verdict or first error to a user-configured webhook. A short message with the run name, elapsed time and error count is enough. |

## App start, plan start and Windows sign-in

The normal GUI fires **When TMR starts** once, including an idle window. A CLI test fires the app event for an authorized
test invocation. **When a test plan starts** fires for each accepted plan before allocation and in-run calibration.
An automatic start can fire both. **Run again** fires only the plan event. Each start event can play a sound, run a
command and arm the next firmware boot. Fresh and migrated profiles leave all new actions off. Utility invocations,
standalone calibration and Demo do not fire the plan event. The CLI options and script event names are in the
[user guide](../../dist/docs/guide.md#run-notifications).

**Settings → General** opens with **Add TMR to Windows Startup apps**, off by default. Enabling it writes a per-user
`Run` entry for this copy of `tmr.exe --gui`. **Task Manager → Startup apps** lists **TMR** and lets the user disable
or re-enable launch at sign-in. The switch in TMR shows whether the entry exists for this copy and removes it when turned off.
**Start on open** separately controls whether the window starts a plan.
The crash-recovery notice can hold an automatic start while the user inspects the previous run.

## Checks for the first implementation

Use a fake power action in GUI/CLI session tests. Cover a clean pass, a failed end, first error followed by failed end,
a clean Stop, setup failure, cancellation and Run again during the countdown. With recording enabled, verify that TMR attempts
the final save before dispatch. With `record=off`, exercise the same actions without a result path. Demo, preview and
standalone calibration must never dispatch a power action.
The existing event order and verdict cases are in [TODO 130](130-on-end-command.md).

Use a fake firmware store for legacy boot, advertised and missing support, denied access, an absent request variable,
a failed write or read-back, a rejected restart, a pre-existing request, unrelated flags and two TMR sessions. Simulate a
crash by skipping cleanup and reading the pending bit on the next boot. Check both the run-scoped and leave-armed choices on
an orderly exit. Confirm actual setup entry later on an owner-run machine with a normal restart and a manual reset after
arming. Record the board and firmware version.

The workspace suite passed on 2026-12-15 (855 passed, 11 skipped). The tests cover startup event order, profile migration,
sign-in command construction, power cancellation and the firmware request's lifetime using a fake store. Workspace
Clippy passed with warnings denied. The installer script compiled with Inno Setup 7 and output disabled. The Windows
desktop UI test confirms that the startup switch and its label appear above Language without scrolling at the minimum
window size.

The closure review on 2026-12-16 reran 36 focused tests for event settings and order, CLI configuration, firmware
requests, power dispatch and cancellation, sign-in registration, and result and log recording. All 36 passed.
The tests exercise saving and power dispatch separately. A real Windows sign-in, physical power transitions, and
entry to firmware setup after an orderly restart and after an armed manual reset have no recorded hardware results.
