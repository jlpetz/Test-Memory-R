# PrimeBuild-pc's first pull request

Review status on 2026-11-29. The numbers below follow the original commits and the 14-item checklist for commit 1.
The first batch is on GitHub `main` at `b30663c`. The later settings and reporting changes are on local `main` at `a201571`,
and the GUI adaptations are on the local `feat/native-gui-demo` branch at `923f21d`.
[Pull request](https://github.com/jlpetz/Test-Memory-R/pull/1) · [Commit 1 update to the contributor](https://github.com/jlpetz/Test-Memory-R/pull/1#issuecomment-7240708240)

## Completed review

| Commit | Scope settled | Outcome |
|---|---|---|
| 1 · `daa18c2` | Entire commit | All 14 items have a decision, recorded below. Two went to existing TODOs. |
| 2 · `4b89f94` | Calibration | Keep or Replace for each stored cache or seal measurement landed. Dismissal keeps the stored value. |
| 4 · `bc679f9` | Entire commit | Merged upstream into the contributor's branch. Its conflict resolutions carry changes reviewed under their originating commits. |
| 5 · `35f6816` | Memory units | Its parser cleanup assumes explicit MB is binary. Keep explicit MB decimal and MiB binary, as agreed with the contributor under item 1. |

## Pending review

| Commit | Remaining scope |
|---|---|
| 2 · `4b89f94` | Saving an optional external reading in results and comparing primary memory timings across runs. Review under TODO 122. |
| 3 · `97a556e` | Optional download and launch of ZenTimings and LibreHardwareMonitor. Decide separately from consuming readings. |
| 5 · `35f6816` | Review bounded sensor reads under TODO 122. Review companion installation validation alongside commit 3. |
| 6 · `bc320fc` | Menu, Settings and About changes, five additional GUI languages, manual update checks, and showing the last saved run details after an interruption. |

## Commit 1 checklist

### Completed review

| Item | Change | Decision |
|---|---|---|
| 1 | Memory units and help | Adapted on local `main`. Bare `2048MB` keeps its historical 2 GiB reserve, explicit `MB` is decimal, and results record the exact request. |
| 2 | CPU-stride overflow | Landed on GitHub `main`. |
| 3 | Consistent total and corrected WHEA counts | Landed on GitHub `main`. |
| 4 | `errors=halt:N` | `main` already handled thresholds. The contributor's `halt:0` CLI regression check landed. |
| 5 | Damaged calibration settings | Existing backup and recovery cover it. |
| 6 | Unknown calibration settings | Adapted on local `main`. Saves preserve nested custom fields. Settings and native plans share a read-only checker. |
| 7 | Live error count and status colours | Landed. All tabs show the count. Green means a completed pass. |
| 8 | Stop calibration | Landed, including stopping between seal measurements and reporting an interruption. |
| 9 | Calibration failures in the Errors list | Added on local `main`. |
| 10 | Parameter presets | Adapted in the GUI branch. Collapsible Run setup edits the same command line as manual input. |
| 11 | Warning and available RAM | Adapted in the GUI branch. CPU and available RAM are visible before and during a run. The save-your-work reminder stays in the docs. |
| 12 | Failing-bit display | Adapted in the GUI branch. All 64 positions fit beside Errors. Brightness shows repeat failures. Clicking reveals exact counts and rescan directions. |
| 13 | Optional first-error and completion sounds | Deferred to [TODO 130](todo/130-on-end-command.md). Review the contributor's sound code before implementing the feature. |
| 14 | Read-only timings and temperatures | Deferred to [TODO 122](todo/122-timings-and-temperatures.md). Start with the contributor's reader, then follow its later revisions. |

### Pending review

None for commit 1. Items 13 and 14 return to their respective TODOs for implementation review.
