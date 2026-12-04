# TODO 140: Preview a saved flight recording in the window

Proposed for 0.1.4 on 2026-12-04. The first question to answer is “What was the test doing, and how warm were the DIMMs when the
first error occurred?” A recording from a machine without sensor companions should still show the test and its progress.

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
