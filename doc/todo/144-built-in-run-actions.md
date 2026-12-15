# TODO 144. Built-in actions on first error and at run end

For an overnight stability test, let the user choose **Shut down on pass** and **Restart on first error** without writing a script.
RunMemTestPro offers shutdown or restart when a coverage or time target is reached. It also offers a screenshot when errors cross
a threshold. [RunMemTestPro settings](https://github.com/rictirse/RunMemtestStartup/blob/138cb8cd57096b3ab9130157218891d8ade010d8/README.md#settings)

## Power actions

Start with **Restart** and **Shut down**. Offer a separate choice for **First error**, **End of run · Passed** and
**End of run · Failed** in Run notifications and `tmr --notifications`. Keep all three choices off by default, including for
existing profiles that already play sounds or run commands. Use the same account, elevation and Notify switch as those actions.
Shared test plans cannot select a power action. [Current run notifications](../../dist/docs/guide.md#run-notifications)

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

Consider **Sleep** and **Hibernate** where Windows supports them. **Restart to UEFI setup** is a separate candidate for the
overclocker who wants to change timings immediately after a failure. Offer it only on machines that can enter firmware setup.

## Other actions worth considering

| Action | When it helps |
| --- | --- |
| Show a Windows notification | While working in another application, see the first error or final verdict and elapsed time. Open that run's log or saved result when available. |
| Save a first-error report | Keep the failing step, time, test/seal/WHEA counts and nearby sensor readings together for the next BIOS change. Use the recorder samples when available. [First-error readings tool](../../tools/first_error_readings.py) |
| Send a phone alert | An overnight rig in another room can send the verdict or first error to a user-configured webhook. A short message with the run name, elapsed time and error count is enough. |

## Checks for the first implementation

Use a fake power action in GUI/CLI session tests. Cover a clean pass, a failed end, first error followed by failed end,
a clean Stop, setup failure, cancellation and Run again during the countdown. With recording enabled, verify that TMR attempts
the final save before dispatch. With `record=off`, exercise the same actions without a result path. Demo, preview and
standalone calibration must never dispatch a power action.
The existing event order and verdict cases are in [TODO 130](130-on-end-command.md).
