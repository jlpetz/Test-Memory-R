# TODO 140: Preview a saved flight recording in the window

The full-window flight recorder analyser opens from a completed test’s Results heading, a saved run reopened in Run,
each selected result in Compare, and the main menu. Closing it restores the originating page. It uses Reactor and the
active theme’s chart colours. The overview stays at the bottom at both minimum and maximised window size.

- The reader matches the JSONL, text log and result by run ID. It accepts recorder versions 1–3, a dated copy or
  the current `Live.jsonl`. A manual file selection for a saved run still requires its ID. The file line shows the
  matched transcript and final verdict when available. A torn final row or missing end marker leaves an incomplete
  timeline through the last complete row.
- The default chart shows one CPU temperature per CPU and feed, and DIMM temperatures. Prefer the recorded die or
  package sensor when available. The legend uses the recorded sensor labels and the inspector identifies the source.
  Temperature traces break at missing observations. Test starts, transitions, test/seal/WHEA faults and timestamped
  application errors share the elapsed-time axis. Ordinary log faults have a distinct colour and do not count as memory errors.
- Drag on the detailed plot to zoom, click to inspect, or move the selected interval in the overview. **First error**
  jumps to a test/seal/WHEA failure and shows the surrounding recorded temperature observations. A counter-only failure
  displays the interval in which its count was reported. Workers may publish errors at step completion. The check itself can be earlier.
  A timed check accounts for a matching increase only once, including when the next step has started. Setup failures are identified
  as occurring before the suite clock started.
- Read-only snapshot loading and file matching run on a background task. Closing or replacing the view cancels the read.
  The reader bounds points and markers, keeps extrema and visible gaps in long traces, and reads the original byte extent
  again when needed to retain the exact observations on either side of the first failure.

The 18 December Ryzen capture archive contains 53 v3 recordings with 4,260 complete samples, including two interrupted
captures. The Petz007 stability recording has two 18 s sensor gaps during continuous test progress.
The dedicated Windows desktop fixture opened a recording from Compare and from a reopened Run, jumped to the first
error, maximised the analyser, dragged across the detailed plot to zoom and dragged the selected interval in the overview.
The focused tests cover exact log faults, counter intervals, simultaneous workers, a missing transcript, schema versions,
absent or returning sensors, a torn final line and zoom/overview navigation. The 18 December archived captures contained
no timestamped error entries.
[Recorder design and hardware captures](122-timings-and-temperatures.md#hardware-captures-before-the-preview) ·
[User guide](../../dist/docs/guide.md#inspect-a-flight-recording)

The [21 December Daddy-Petz capture](../../../baselines/2026-12-21-dual-release-shakedown/daddy-petz/dual-20261221-135104/TMR_2026-12-21_13-51-09.live.jsonl)
contains seven timed test failures in cycle 3. Step 12 recorded five on worker 4 starting at 00:53:02.205. Steps 20 and 28
each recorded one, on workers 7 and 5. The sampled counts increased to 5, 6 and 7 during steps 13, 21 and 29.
The recorder reconciles those delayed updates by error category and contributing step. The field test checks all seven markers
against the verified transcript.

## Petz007 first error, 21 December 2026

The headless GUI analyser opened the [recovered Petz007 recording](../../../baselines/2026-12-21-dual-release-shakedown/petz007/dual-20261221-135104/recovery/analyser-check.md)
as incomplete with 384 samples, 21 sensor series and 29 errors. The last sample was at 769.038 s, cycle 2, step 13.
The earlier off-machine copy had 363 samples. The recovered recording, transcript and result match by run ID.
An independent scan found 26 test and three seal checks, matching the last counters, with zero WHEA. Cycle 1, step 1
had 24 test and two seal checks, step 3 had one test check and step 4 had one of each.

Worker 0 recorded the first test error at **2.384 s from run start**, cycle 1, step 1, `Mem-SimpleV2-512_A` (Absolut).
Neighbouring samples place the step start about 0.207 s into the run. Worker 3 recorded the first seal error at 3.661 s.
The [first-error reader](../../tools/first_error_readings.py) bracketed the first test error with Zen polls at 2.007 and 4.019 s
(#0 43.50 → 43.50 °C, #2 44.50 → 44.75 °C) and LHM polls at 2.011 and 4.027 s (#0 43.50 → 43.50 °C, #2 44.75 → 44.75 °C).
The archive check exercised the production reader headlessly. The remaining desktop check is to open the recovered triplet,
select **First error** and compare the displayed worker and bracketing temperatures with the recorded observations.

## Recorder channels, navigation and run sharing

The workspace crate `test-memory-r-recorder` owns the JSONL format, bounded line reader and local writer. TMR supplies the
run metadata and provider samples. Existing recordings open directly. Keep collection local for this release. A separate collector
CLI or network receiver can reuse the crate if a second consumer emerges. The viewer reads a snapshot on a background thread and
retains bounded sensor traces with real extrema, counts and means. Reconsider a query engine when measured capture sizes or queries justify it.

Line with observation markers is the initial trace style. Points, plain lines, width and a min–max band with a sample-weighted
mean are viewer controls. The shaded interval and mean come from real readings. Partially visible retained intervals use their
available observations. An inspector shows the contributing count or the nearest observation. The charts separate temperature,
voltage and fan speed onto synchronized panels. Fan speed is available when present in the input. The default selection shows
representative CPU and DIMM temperatures. All channels retain their source identity. Test boundaries use a dashed, editable
theme colour. The overview supports new selections, panning and dragging either edge. Right-click restores the previous view.

From 0.1.7, Full captures can also show panels for the other recorded units. CPU and DIMM temperatures remain the opening view.
The alphabetical sensor checkboxes keep their state when a chart or feed is hidden. Select a shown group to browse its sensors,
then select it again to hide the chart. Expand one chart to use its scale in the overview. Restore returns to the shared time
range and previous chart height. In a multi-chart view the height slider ranges from fitting the plots together to giving each
the height of a single chart.

In the Petz007 08-35-46 capture, 138 recorder ticks produced 63 measurements on each of two DIMM temperature channels and eight
voltage rails. The repeated successful polls connect adjacent measurements. The 18.090 s and 18.065 s gaps remain visible.

`Share run…` bundles a saved result, matching transcript, flight recording and primary calibration when available, with sanitizing
enabled by default. Compare opens the ZIP after validating archive entries, digests and run/calibration IDs. Temporary extraction is
scoped to the selected or reopened run. Keep recovery of a recorder-only interrupted run below as a separate task. A future network
receiver would need independent stream identity, an opt-in host identifier, buffering and a retention policy. The current local header
and run-ID matching suffice for TMR.

A synthetic 24-hour, 16-channel capture at two-second intervals produced 43,200 rows (12.8 MiB). On the development Xeon VM,
the debug viewer reader opened and checked it in 1.19 s, including process startup, with a measured peak process working set of
14.4 MiB. The input was generated immediately before the read. This check covers parsing and retention. Rendering time and
disk performance on a cold cache are separate measurements.

The desktop fixture used **Share run…** to export a sanitized ZIP and reopened it in Compare. With the recording open, it
verified wheel zoom, drag selection, overview pan and edge resize, right-click history, and a second sensor panel after reopening
the result in Run. The eight-file Compare fixture also exercised the compact badges at minimum width and copied a selected folder.

The hosted archive round-trip test took 66.242 s on the 21 December retry. Loading the compression assembly with
`Add-Type -AssemblyName System.IO.Compression` took 29.500 s for export, 17.475 s for import and 17.648 s for the
invalid-member check, each in a fresh Windows PowerShell process. The same three calls totalled 0.464 s locally.
The timings isolate the hosted delay to that call. Time spent inside PowerShell and the assembly loader remains
unmeasured. [Hosted CI timings](https://github.com/jlpetz/Test-Memory-R/actions/runs/50737637131/job/156574489869)

## Recovery after an unexpected shutdown

Use **Previous run ended unexpectedly** when a session started and its process disappeared without recording a known shutdown.
A crash, forced process termination or power loss can leave the same evidence. Skip sessions with an active writer. Match the
run ID across the recording, transcript and any final result. A missing final JSONL row alone only establishes that the
recording is incomplete. It can still be opened through **Open recording…**.

GUI **Stop**, normal window closure and CLI **Ctrl+C** are user-controlled exits. Suppress recovery for each, including the
second Ctrl+C that explicitly exits immediately. Preserve evidence of that deliberate exit for the run even when the CLI skips
the final report. A saved `interrupted` verdict can describe a user stop. A completed failure, a configured error halt or a
time limit also has a known outcome. [GUI recovery markers](../../crates/tmr-gui/src/recovery.rs) · [CLI Ctrl+C handling](../../crates/tmr-cli/src/lib.rs)

For an unexpected shutdown, show the last recorded step and error counts, then up to three complete sample rows from that run
in time order. Include elapsed time, CPU and individual DIMM temperatures, and feed age where known. Keep missing readings
blank and show the startup timings once. Skip a torn final row. Cover both Ctrl+C paths, GUI Stop with and without errors,
normal close, an active writer and an unexpectedly terminated recording with fewer than three complete samples.
