# PrimeBuild-pc's first pull request

Review status on 2026-11-29. The numbers below follow the original commits and the 14-item checklist for commit 1.
The first batch landed at `b30663c`. The settings and reporting changes followed through `a201571`,
the Run setup and Demo adaptations through `923f21d`, and the final menu and About changes through `0110b99`.
[Pull request](https://github.com/jlpetz/Test-Memory-R/pull/1) · [Commit 1 update to the contributor](https://github.com/jlpetz/Test-Memory-R/pull/1#issuecomment-7240708240)

## Completed review

| Commit | Scope settled | Outcome |
|---|---|---|
| 1 · `daa18c2` | Entire commit | All 14 items have a decision, recorded below. Two went to existing TODOs. |
| 2 · `4b89f94` | Entire commit | Keep or Replace for each stored cache or seal measurement landed. The optional results reading and timing comparison went to TODO 122. |
| 3 · `97a556e` | Entire commit | TODO 122 owns the decision on optional companion download and launch. |
| 4 · `bc679f9` | Entire commit | Merged upstream into the contributor's branch. Its conflict resolutions carry changes reviewed under their originating commits. |
| 5 · `35f6816` | Entire commit | TODO 122 owns companion installation validation and bounded sensor reads. Memory units were settled under commit 1. |
| 6 · `bc320fc` | Entire commit | The final GUI, language, update and recovery decisions are below. External sensor polling and setup documentation follow TODO 122. |

## Deferred work

All six commits have been reviewed. Two contributor features have follow-up work.

1. [TODO 122](todo/122-timings-and-temperatures.md) covers temperatures, memory timings, recording and comparison, and the decision on companion tools.
2. [TODO 130](todo/130-on-end-command.md) records the sound review, the Demo preview and the proposed GUI and CLI notifications.

## Commit 1 checklist

### Completed review

| Item | Change | Decision |
|---|---|---|
| 1 | Memory units and help | Bare `2048MB` keeps its historical 2 GiB reserve, explicit `MB` is decimal, and results record the exact request. |
| 2 | CPU-stride overflow | Landed on GitHub `main`. |
| 3 | Consistent total and corrected WHEA counts | Landed on GitHub `main`. |
| 4 | `errors=halt:N` | `main` already handled thresholds. The contributor's `halt:0` CLI regression check landed. |
| 5 | Damaged calibration settings | Existing backup and recovery cover it. |
| 6 | Unknown calibration settings | Saves preserve nested custom fields. Settings and native plans share a read-only checker. |
| 7 | Live error count and status colours | Landed. All tabs show the count. Green means a completed pass. |
| 8 | Stop calibration | Landed, including stopping between seal measurements and reporting an interruption. |
| 9 | Calibration failures in the Errors list | Added to the Errors tab. |
| 10 | Parameter presets | Collapsible Run setup edits the same command line as manual input. |
| 11 | Warning and available RAM | CPU and available RAM are visible before and during a run. The save-your-work reminder stays in the docs. |
| 12 | Failing-bit display | All 64 positions fit beside Errors. Brightness shows repeat failures. Clicking reveals exact counts and rescan directions. |
| 13 | Optional first-error and completion sounds | Reviewed for [TODO 130](todo/130-on-end-command.md). Reuse the opt-in Windows sounds. Real runs need a first-error latch and the shared end verdict for the GUI and CLI. |
| 14 | Read-only timings and temperatures | Deferred to [TODO 122](todo/122-timings-and-temperatures.md). Start with the contributor's reader, then follow its later revisions. |

### Pending review

None for the commit 1 checklist. Item 14's implementation review is tracked in TODO 122.

## Commit 6 checklist

The owner compared the alternatives in the native Demo. [Original diff](https://github.com/jlpetz/Test-Memory-R/pull/1/commits/bc320fc1a3dcabfc3dc41812d9942c66e886edf1)

| Item | What the contributor proposed | Final decision |
|---|---|---|
| 1. Menu | A hamburger opens grouped Files / Tools / App commands. | Kept the hamburger and short labels in a single-level flyout. |
| 2. Run header | Runtime beside status and errors. | Kept runtime beside the badge and placed errors above the CPU and Free gauges. |
| 3. Settings accessibility | Screen-reader names for switches. | Kept accessible labels, including those on the new controls. |
| 4. About | Revised description, smaller logo, author name and build details. | Kept the description and project link, the original logo size, and added whole-block selection and one-click copying of build details. |
| 5. Languages | A saved choice among six GUI languages. | Six shared GUI/CLI catalogues, automatic Windows display language, and saved or per-launch overrides. Further translation is TMR's TODO 138. |
| 6. Updates | A manual release check. | Optional automatic startup check, manual check and release link, documented in the privacy section. |
| 7. Save last progress | Periodically rewrite and flush `logs/live.json`. | CLI and GUI append to one JSONL file per run. Recovery reads the last complete sample. |
| 8. Show unfinished run | Reopen the last observation and matching results. | The next GUI shows the last complete observation from an interrupted GUI run. A notice holds automatic startup, and explicit `--start` still works. |

The fork's translated Compare labels and preset labels, themed icons and guide edits belong with their respective items. Its external
sensor refresh and setup instructions are tracked in [TODO 122](todo/122-timings-and-temperatures.md).

### Owner’s A/B build

The owner chose B's hamburger with a single-level menu and short labels, and the error count above the CPU and Free gauges.
About keeps the 128-pixel logo, the revised description and the accessible project link. Both builds show the same selectable
build fields: version, build profile, commit with a local-changes indicator, and Rust compiler. In B, one selection can span
the entire block. Right-click **Copy** takes the selection. **Copy version/build info** takes the whole report.
The owner approved Fluent for the shared GUI and CLI translations.

Try both at minimum width, with the demo showing a failed step. B places the runtime beside the badge and shortens the window's
heading to “TMR” on narrow windows. In Settings, tab to a switch with Narrator on to hear its visible label.
In B, Menu → Settings can follow the Windows display
language or pin one of six translations for both frontends. Test a single-launch override with `--language=es`.
The language expansion is [TODO 138](todo/138-languages.md).

Startup and manual release checks use GitHub’s redirect headers with a bounded wait. Settings also opens the release page.
The contributor's `live.json` inspired a shared flight recorder for both frontends. It keeps one append-only JSONL file for the
whole run and requests a disk sync at orderly shutdown. By default the next recorded run reuses `logs\Live.jsonl`.
`live-keep=paired` keeps the dated file for each run. GUI recovery pairs the newest complete matching sample with the
transcript and any matching result. `live=off` keeps just the ordinary log and results. `record=off live=on` keeps just the history.
A clean close suppresses the notice. See the [user guide](../dist/docs/guide.md#release-checks-and-interrupted-runs) for the settings.
Temperature capture remains with TODO 122.
