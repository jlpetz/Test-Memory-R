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
  displays its sampling interval. Setup failures are identified as occurring before the suite clock started.
- Read-only snapshot loading and file matching run on a background task. Closing or replacing the view cancels the read.
  The reader bounds points and markers, keeps extrema and visible gaps in long traces, and reads the original byte extent
  again when needed to retain the exact observations on either side of the first failure.

The 18 December Ryzen capture archive contains 53 v3 recordings with 4,260 complete samples, including two interrupted
captures. The Petz007 stability recording has two 18 s sensor gaps during continuous test progress.
The dedicated Windows desktop fixture opened a recording from Compare and from a reopened Run, jumped to the first
error, maximised the analyser, dragged across the detailed plot to zoom and dragged the selected interval in the overview.
The focused tests cover exact log faults, counter intervals, simultaneous workers, a missing transcript, schema versions,
absent or returning sensors, a torn final line and zoom/overview navigation. The archived captures contained no timestamped
error entries. Keep the first real paired hardware-failure capture for a field check.
[Recorder design and hardware captures](122-timings-and-temperatures.md#hardware-captures-before-the-preview) ·
[User guide](../../dist/docs/guide.md#inspect-a-flight-recording)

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
