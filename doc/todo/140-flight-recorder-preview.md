# TODO 140: Preview a saved flight recording in the window

Planned for 0.1.4. The first question to answer is “What was the test doing, and how warm were the DIMMs when the
first error occurred?” A recording from a machine without sensor companions should still show the test and its progress.

On 2026-12-17 the owner put preview implementation on hold to try the shipped recorder on hardware first. Review paired
recordings with startup timings and live readings alongside the existing recorder-only run. Use the observed discovery,
sensor cadence and gaps to decide what the first preview should show. [Capture plan and findings](122-timings-and-temperatures.md#hardware-captures-before-the-preview)

The private 2026-12-18 flight-recorder baseline has a `VISUALISER.md` index in the host directory. It links eleven
verified ZenTimings recordings to their logs and results, including two 18 s gaps with continuous test progress,
a controlled read failure with recovery on the next poll, and matched runs with different export frequencies.
It also links the earlier sensor-free recording. All eleven runs passed, so a first-error marker still needs a separate case.

Offer **Open recording…** and a shortcut to the current `logs\Live.jsonl`. Read a snapshot of the latest file or a dated, paired
recording. Show elapsed time, step, cumulative errors and the last complete sample. In v3, `ended: true` means the recorder wrote
its final sample. Use a result with the same run ID for the exact verdict when available. A recording that ends mid-line or lacks
a final sample should open as incomplete.

**First error** jumps to the failure time and shows the last observation before it and the first after it. Include the error class,
CPU and DIMM labels, units, feed age and missing readings where available. A small temperature timeline can mark the event and
leave gaps where the source stopped reporting. When only a sample's counter identifies the first error, show the sampling interval
that contains it. A clean run should open at its summary.

Use the versioned header and sensor IDs already in the file. Read off the UI thread, keep memory bounded on long files, and avoid
opening the file for write. Check the reader against a clean run, an error between ticks, a returning or absent sensor, and a
crash-truncated final row. The existing first-error reader and its v2/v3 cases provide expectations. Evaluate DuckDB or Polars
against a real long recording before proposing an analytics dependency. [Recorder design](122-timings-and-temperatures.md) and
[first-error reader](../../tools/first_error_readings.py).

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
