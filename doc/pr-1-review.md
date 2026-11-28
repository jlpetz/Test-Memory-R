# PrimeBuild-pc's first pull request

Review status on 2026-11-29. The numbers below follow the original commits and the 14-item checklist for commit 1.
The first batch is on GitHub `main` at `b30663c`. The later settings and reporting changes are on local `main` at `a201571`,
and the GUI adaptations are on the local `feat/native-gui-demo` branch at `923f21d`.
[Pull request](https://github.com/jlpetz/Test-Memory-R/pull/1) · [Commit 1 update to the contributor](https://github.com/jlpetz/Test-Memory-R/pull/1#issuecomment-7240708240)

## Completed review

| Commit | Scope settled | Outcome |
|---|---|---|
| 1 · `daa18c2` | Entire commit | All 14 items have a decision, recorded below. Two went to existing TODOs. |
| 2 · `4b89f94` | Entire commit | Keep or Replace for each stored cache or seal measurement landed. The optional results reading and timing comparison went to TODO 122. |
| 3 · `97a556e` | Entire commit | TODO 122 owns the decision on optional companion download and launch. |
| 4 · `bc679f9` | Entire commit | Merged upstream into the contributor's branch. Its conflict resolutions carry changes reviewed under their originating commits. |
| 5 · `35f6816` | Entire commit | TODO 122 owns companion installation validation and bounded sensor reads. Memory units were settled under commit 1. |
| 6 · `bc320fc` | Sensor polling, setup docs and preset labels | The external sensor polling and guide follow TODO 122. The GUI branch already distinguishes reserving a share of available RAM from targeting a share of total RAM. |

## Pending review

| Commit | Remaining scope |
|---|---|
| 6 · `bc320fc` | Items 1–4 await the owner’s A/B on `feat/gui-language-and-updates`. Items 5–8 have an implementation for that comparison. |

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

## Commit 6 checklist

These are proposed decisions on the contributor's changes relative to `35f6816`. The current GUI branch already has Run setup,
the CPU and Free gauges, and the Demo menu. [Original diff](https://github.com/jlpetz/Test-Memory-R/pull/1/commits/bc320fc1a3dcabfc3dc41812d9942c66e886edf1)

| Item | What the contributor changed | Recommendation for TMR |
|---|---|---|
| 1. Menu | Replaces the `•••` flyout with a hamburger that expands a three-column Files / Tools / App panel in the page. Opening it pushes the content below it down. | Try their grouping in the existing flyout first. Compare the panel at minimum window width, with errors visible and Demo available. |
| 2. Run header | Places the runtime immediately beside the status badge and live error count. | Compare it with our CPU and Free gauges present. Keep the error count and time readable at minimum width. |
| 3. Settings accessibility | Gives the switches explicit screen-reader names drawn from their visible labels. The larger Settings diff also wires in language and update controls. | Take the accessible labels independently. Preserve the existing meter preference and administrator-setting visibility. |
| 4. About | Centres the content, shrinks the logo, adds the package author's name and uses a light or dark GitHub button. Shows the version and build description. | Take the smaller layout if preferred. Keep selectable build information for bug reports and a clearly named repository link. |
| 5. Languages | Adds a saved English-default selector for Italian, Russian, Chinese, Japanese and Spanish. It covers much of the GUI. Some dialogs remain English, as do the engine output, logs and results. | Treat localisation as its own feature. Agree on coverage and who can validate translations, including our new controls. |
| 6. Check for updates | A manual Settings button asks GitHub for the latest release in a background task, compares numeric versions and offers to open the release page. | Prefer an “Open latest release” link unless the in-app version verdict is wanted. A built-in check would require updating the offline promise in the README. |
| 7. Save last progress | During a run or calibration the GUI periodically writes and flushes `logs/live.json`, recording time, position, errors, readings and an optional results path. One window per home owns it. | Useful for a reset mid-cycle, between the engine's existing saves. Before adopting, decide how `record=off` behaves and keep final writes and close operations off the UI thread. |
| 8. Show unfinished run | On next launch, displays an open journal and can open its results. Holding that note suppresses both Start on open and explicit `--start`. No test is resumed. | Offer the last observation and its results. Decide whether an old note should hold an explicit launch, and distinguish an intentional window close from an unexplained stop. |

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
Unfinished-session evidence comes from the existing transcript and any matching saved result. A clean close suppresses the notice,
`record=off` keeps no trace of the run, and the previous observation leaves an explicit `--start` free to proceed.
