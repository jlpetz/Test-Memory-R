# TODO 143. Performance and Compare charts, working-set sweeps and random bandwidth

**0.1.4 scope.** Performance charts, eight-run Compare, the memory estimate, saved calibration curves, mixed plans and working-set sweeps
are implemented. The 5700X and 8600G validated matched sequential and shuffled Read, Write and Copy bandwidth. These six indexed
methods remain opt-in given the measured spread near cache boundaries. Performance already reports ns per fenced 64-byte write.

Give an overclocker two ways to read a Performance run. “How fast was each tier?” calls for
bars at the working sets actually tested. “At what size did performance change?” calls for a
line through measurements taken as the working set grows. Compare should answer both questions
for two runs and show which captured memory timings changed.

## Follow-up after 0.1.4

1. **Implemented locally — filter recorded sweeps.** Run and Compare offer All / Read / Write / Copy when the report contains
   bandwidth sweeps. Both access orders stay visible for the chosen operation, and chart Copy follows the selection. Individual
   line switches can wait for feedback on this control.
2. **Implemented locally — show measured tier points as bars.** **Bandwidth by tier** and **Latency by tier** show tagged probes
   at the payload actually tested per worker. Index bytes are separate. Cache and DRAM use independent scales. Skipped tiers
   do not create bars. A missing comparison measurement stays visible beside a recorded one. Existing by-size manifest panels
   keep their curves. New plans can request either tier panel independently.
3. **Validate copy time and turnaround in one controlled lab session.** Measure memory profile A, change one timing for B, then
   restore A. Keep the worker, copy instruction, payload, buffer footprint and fence placement fixed. Take independent launches
   at each setting. Promote a precisely labelled fixed-size copy time only if B clears the repeat spread and restoring A reproduces
   the baseline. In the same session run TMR's production turnaround test at matched MiB/s to check the earlier standalone
   `tRDWR` observation. [Write and copy evidence](#which-measurements-are-ready) · [Earlier turnaround check](119-summary-grid.md)

The proposed overall performance index awaits agreement on weights. The online comparison catalogue has its own [TODO 145](145-community-performance-references.md).

### First timing baseline after 0.1.4

Three independent launches on the 5700X used the published v0.1.4 turnaround test and the archived copy probe.
A current-boot ZenTimings capture verified DDR4-3600 CL14, tWR 12, tRDWR 8 and PHYRDL 26 on both channels,
with MCLK, UCLK and FCLK all at 1,800 MHz. The table gives the median and range of the three launch results.

| Measurement | Median | Range |
| --- | ---: | ---: |
| Rotating 256-byte Windows CRT copy, drain once per batch | 13.02 ns/copy | 12.94–13.17 |
| Same copy, MFENCE after every copy | 96.79 ns/copy | 95.35–97.06 |
| Production turnaround at 6,775 MiB/s offered | +2.90 ns | +2.75–3.05 |
| Production turnaround at 13,551 MiB/s offered | +7.44 ns | +7.37–7.71 |
| Production turnaround at 20,326 MiB/s offered | +15.81 ns | +15.53–16.15 |

The copy probe ran on logical CPU 0 with separate 32 MiB source and destination buffers. Turnaround used logical CPU 2
to measure, seven load generators and 8 GiB on 2 MiB pages. All nine achieved read/write rate pairs met the production
test's matching criterion. The captures and actual MiB/s for each pair are in the workspace at
`baselines/5700x-profile-aba-01/`. Reuse `performance-trials/profile-aba/` on a later day to measure tRDWR 12, then
restore 8 and repeat. Compare the middle traffic rate first. Today's repeat range is from one boot.

## Implemented for 0.1.4

Open **Final summary → As chart** at run end or choose one to eight files in **Compare**.
Shared Reactor controls draw horizontal bars for cache and DRAM, and XY lines for turnaround. The eight-colour Appearance
preview uses the same bar control and series palette. Performance owns grouping, measurement compatibility and clipboard text.
The chart adapter takes a list of series and an explicit baseline. A future community reference can use another series.
Size sweeps supply measured points for working-set curves. [Shared bars](../../crates/tmr-gui/src/chart/bars.rs) ·
[Shared XY plot](../../crates/tmr-gui/src/chart/lines.rs) ·
[Performance charts](../../crates/tmr-gui/src/perf_chart.rs) · [Saved measurement extraction](../../src/reporting/perf/charts.rs)

All skins have separate current, baseline and six reference colours in both schemes. Missing colours in an imported skin inherit the
corresponding defaults. Run setup previews the allocation after worker rounding, current usage, and remaining headroom or shortfall.
One slider sets the reserve or target as a percentage or in GiB; the selected amount is printed beside it. Absolute-size sliders
span zero to installed RAM in 0.25 GiB steps. A command-line value keeps its exact size, including values outside the slider range.
The estimate flags remaining headroom below 2% of Windows-usable RAM or reports how far the rounded allocation exceeds current
availability. Both are advisory. A zero allocation leaves no memory to test.
Version 0.1.4 showed RAM used. For the next release, the GUI header and CLI ticker show the available amount and percentage
again, so users can read the remaining headroom directly. An empty gauge means zero free RAM.

The saved 8600G result from November 13 reconstructs DRAM Small read/write/copy at 59.5/59.5/73.5 GiB/s from its steps.
The two December 15 Xeon files show L1 copy at 1,350.5 and 1,684.8 GiB/s. Their 75% targets are 25,539 and 26,107 MiB/s.
The native 720 × 680 window fixture opens both original JSON files, switches all three metrics, copies the comparison, returns to the
table and opens the Ember chart preview. A second pass used the archived 8600G file and verified readable A/B rows with Ember in both
light and dark mode at minimum size. Both the report reader and Compare now accept the original saved decimal turnaround figures.

Run and Compare open their chart at **All** with one scroll through the recorded bandwidth, latency and turnaround.
The header holds the optional metric filter. Compare offers **Choose files…** directly to replace the selection.
**Files (N/8)** shows the selected count and limit and starts collapsed. Each expanded row offers **Choose…**, **Open in Run**,
**Flight recorder**, **Share run…** and **×**. **Make A** exchanges any selected B–H file with A. Hovering over the letter shows its
source path and run details. Its menu offers **This run** and copy commands for the file name, folder and full path.
The first usable comparison opens the compact live header. **Dashboard** and **Expand results** switch layouts on Compare.
The choice lasts through tab changes and file edits until the selection is empty. Removing a file retains the active chart metric
when another run supplies it. The scrollable legend keeps one entry per run; wrapping remains an open visual choice.
Each tab remembers its report mode and filter. Run setup exits the
chart and opens the controls. **Expand results** gives live results the same space as a reopened run. Its compact
header retains the status, elapsed time, errors and run action. Expanding the list transfers keyboard focus to the
result rows so the arrow keys continue browsing. A saved run uses the same header for its own verdict, elapsed
time and errors, with the source file in the tooltip. Opening a live chart also selects this layout.
**Dashboard** restores the gauges. The results list uses compact chronological rows and keeps the final summary
after the last step. It follows new steps while at the bottom and lets the reader pause by scrolling back.

The dashboard progress bar holds the recent throughput and the toggle for its 60-second history at the left. The
percentage stays centred over the full track. The ticker gives the current step average. Run reports and final-summary
charts share a step-list toggle. The chart opens full width, and its metric selection survives a visit to a step.
The toggle fits in the title’s text line so opening or closing a step keeps the column headings and rows in place.
It handles step navigation while the list is hidden, and showing the list returns focus to the selected row.

Turnaround uses one line per run, a signed ns axis, a zero reference and whiskers from the recorded matched pairs.
One percentage sweep uses its own lower peak. A/B uses the resolved offered MiB/s. An unknown target or unmatched
measurement breaks the trace. The 8600G result above verified −0.93, −4.33 and −16.55 ns at 25%, 50% and 75%.
The native 720 × 680 window also displayed that run and the December 16 Xeon result together on the shared traffic axis.

Reopened steps use the live step formatter for the verdict, work, config, cycles, worker deviations and latency tables.
Full results now persist the per-worker sample counts and percentile cells used in the live table. Earlier full results
can recover that table from the matching run log. The JSON remains usable by itself. Missing cells stay identifiable
and compact results keep their original worker selection.

## What TMR can report today

| View | Existing evidence | Work for 0.1.4 |
| --- | --- | --- |
| Read latency by tier | The Performance steps record dependent-read P50 in ns. The summary distinguishes configured and clean measurements when available. | Horizontal bars at the actual per-thread extents, with the measurement method and thread count. |
| Read latency by size | Cache calibration already measures a coarse sweep and finer probes around the cache boundaries. The saved calibration profile retains the selected tier results. | Save the measured probes with the calibration that produced them. A new run-specific sweep can use the same size schedule as bandwidth. |
| Bandwidth by tier | The sequential speed tests report aggregate Read, Write and Copy in MiB/s. Individual steps distinguish DRAM Small and DRAM Full. | Horizontal bars in GiB/s. Add random measurements once the matched methods are validated. |
| Bandwidth by size | The standard plan measures selected footprints. | Run a sequence of explicit sizes for the requested operations and access orders. |
| Memory writes and turnaround | The Performance plan records a fenced 64-byte store measurement in DRAM. `Lat-Turnaround-DRAM` records a read's latency under matched read and write traffic and the paired signed difference. | Give the fenced store its own label and unit. Plot turnaround against load and show the actual traffic rates. |

The existing [summary](../../src/reporting/perf.rs), [step results](../../dist/docs/tests/bandwidth.md),
[calibration data types](../../src/calibration.rs) and [Compare](../../src/results.rs) supply the starting data.
[TODO 119](119-summary-grid.md) retains the outstanding hardware checks for the shipped summary.

### Xeon 6975P-C reference comparison, 2026-12-15

The owner's 14:06:35 AEDT run and its JSON result used TMR 0.1.3 release build `33aa4074`, four pinned physical cores,
512-bit speed tests and 24 GiB of 2 MiB pages in a VM. OCCT Personal 18.0.1 finished its separate test that afternoon.
OCCT's log says it paused monitoring. The screenshot identifies AIDA64 Extreme 8.50.8600. These are reported values
from three different tests on the same machine. TMR's Memory row uses 1.875 GiB per thread.

| Tier | TMR read / write / copy (GiB/s) | OCCT read / write (GiB/s) | TMR P50 / OCCT latency (ns) | AIDA64 visible read / write / copy | AIDA64 latency (ns) |
| --- | --- | --- | --- | --- | --- |
| L1 | 1,530.4 / 907.8 / 1,684.8 | 1,207.05 / 925.41 | 1.30 / 4.16 | — / 965.66 / 1,911.4 GB/s | 1.3 |
| L2 | 693.8 / 226.2 / 355.3 | 595.10 / 230.41 | 3.99 / 27.65 | 681.85 / 240.02 / 404.63 GB/s | — |
| L3 | 78.3 / 77.8 / 81.5 | 68.81 / 48.15 | 29.18 / 176.89 | 76,224 / 60,145 / 75,343 MB/s | — |
| Memory | 56.9 / 87.5 / 67.9 | 63.21 / 94.00 | 140.69 / 196.47 | 53,096 MB/s / — / — | 135.5 |

A dash is a field hidden in the AIDA64 trial. Preserve AIDA's printed units until its scale and traffic accounting
are confirmed. TMR counts source and destination bytes for Copy. External captures give insufficient method details
to attribute the L3 discrepancies. TMR used 9.66 MiB per thread at L3, with an estimated 19% served by L2. Its
two-thread clean L3 read was 31.87 ns and its one-thread clean memory read was 145.94 ns. Neighbouring VMs can change how
much shared L3 a guest can use between calibration and testing. Neither capture establishes what else was using the host.
Show VM status, the footprint actually tested and the number of active threads alongside the L3 figure. A repeated size
sweep can show where latency rises towards DRAM. TMR's optional [calibration recheck](../../src/calibration.rs) already
probes the stored L3 sizes and larger ones to see whether the edge has moved.

Use the 13:17:58 run as a same-build, same-plan repeat in Compare. L1 copy rose from 1,350.5 to 1,684.8 GiB/s (+24.8%)
while the primary DRAM read P50 went from 142.19 to 140.69 ns (−1.1%). Show the run conditions, signed change and
available within-run percentiles. More independent launches are needed to quantify run-to-run uncertainty. For another
person's TMR results, open their saved JSON locally and show both machine descriptions and footprints. Keep a method
or unit mismatch visible and compute a numeric difference only for compatible measurements.

## Implementation order

1. **Draw the saved run in the GUI.** Add a Chart view alongside the existing performance table, text and Copy actions.
   Use the current [Reactor canvas](../../crates/tmr-gui/src/chart.rs) and skin colours for bars, axes, lines and labels.
   Discuss a plotting library with the owner only if a specific interaction proves impractical in Reactor.
   Put cache and DRAM in separate, explicitly scaled panels, with horizontal tier bars from zero and printed values.
   Label the actual per-thread extent, thread count and operation. Keep DRAM Small and Full distinct when both ran.
   In the turnaround view, draw a zero reference and plot the recorded paired difference in ns. A negative value means
   the measured read took longer under competing reads. Show the traffic in MiB/s and keep unmatched or unreached levels
   as gaps. Use the stored summary or its existing reconstruction path for older results.
   **Check** against a saved 8600G Performance run. All three DRAM rates must be readable at minimum window width and
   agree with the table. A stopped run must retain its partial/missing states.

2. **Reuse those views in Compare.** Pair baseline and current as adjacent horizontal bars for each operation, or as
   distinguishable lines for a sweep. Both runs share one scale in each panel. Show actual values, units and differences.
   Compare lists per-channel ZenTimings changes as selectable text above the plots and includes them in chart Copy.
   If only one file captured timings, Compare reports the capture status for each. Identical captures and two missing
   captures both leave the chart free of timing rows. Show material differences in thread count, page size, footprint
   or method beside the comparison. For turnaround, compare at the same traffic rate when reporting a delta.
   Independently chosen 75% targets can represent different MiB/s. Keep their original points visible.
   Support eight local files in 0.1.4. Take the first eight paths returned by the picker in their original order.
   Show how many paths were retained on overflow. Pass the renderer labelled series with stable identities and an
   explicit baseline, so a later [community reference catalogue](145-community-performance-references.md) can supply
   additional series without changing saved run files. Resolve series colours through the [skin palette](../../crates/tmr-gui/src/palette.rs).
   Offer all eight colours in Appearance with light/dark defaults for older skins. Keep A–H labels and
   distinguish sweep lines by style as well as colour. Preserve the existing error, pass and seal colour meanings.
   **Check** identical runs, changed settings, unequal load targets, an older result with a missing series, and an imported
   skin that omits the comparison colours. Both series must remain identifiable in monochrome. In [TODO 122's desktop
   checks](122-timings-and-temperatures.md), verify the changed channel, timing and before/after values against both
   saved captures in the A/B chart and its copied text.

3. **Show what the memory slider will allocate.** Keep Performance and Stability as the entry points. Add a single line
   beside or below the existing reserve/target control showing estimated test GiB, currently used GiB and GiB left for Windows.
   Use the allocator's existing basis and per-thread rounding. If the request exceeds current availability, show the shortfall.
   **Check** reserve-from-available and target-from-total on the same memory snapshot, including a target above available RAM.

4. **Retain the latency calibration curve.** Save the actual working-set bytes, median ns, existing spread and sweep phase
   for each probe in a versioned result associated with its calibration ID, timestamp, page size and thread placement.
   Preserve the distinction between a one-thread sweep and measurements with other threads sharing the cache. Plot size
   on a log₂ axis, draw measured points, and label any nominal cache-capacity guides separately. When only tier results
   exist, offer the tier bars. Record partial sweeps on a controlled stop when samples exist.
   Give both standalone and automatic cache calibrations a result and ID even with Rec off. When the optional
   [calibration recording](122-timings-and-temperatures.md) exists, use that same ID to link them. Probes arrive at
   measurement boundaries. The flight recorder keeps its fixed-cadence sensor columns and [TODO 140](140-flight-recorder-preview.md)
   owns its time-based preview.
   **Check** that a curve opens after restart with the original ID and that a later Performance run identifies the
   calibration it used. A later BIOS configuration must never inherit a curve labeled as a fresh measurement.

5. **Add an opt-in working-set sweep under Performance.** Share its settings and result format between GUI and CLI.
   Set minimum size, maximum size, points per doubling, sample duration and repeats. Snap the minimum up and the maximum
   down to whole 4 KiB granules and show the effective range. Flag a range containing no supported size. For density d,
   generate points from min × 2^(i/d), align them, remove duplicates and include both effective endpoints. One point per
   doubling yields 32, 64, 128 KiB. Four gives about 32, 38, 45, 54, 64 KiB before alignment.
   Show the number of sizes and estimated duration before Start. Reuse the [explicit per-step extent](../../src/config.rs),
   dependent-read and sequential bandwidth tests. Use short, warmed and repeated samples; retain sample count, median and
   spread. Record actual per-thread and aggregate footprints, page size, workers, SIMD width and store policy.
   Include the actual tier-test extents as measured points when they fall inside the range. Tier bars select only tier
   measurements. Lines use the sampled sizes in order. Report rendering and result writing stay outside the timed loops.
   Keep the store policy fixed for a line, or show separate labeled series. The ordinary tier plan uses cached stores in
   cache and non-temporal stores for DRAM writes and copies.
   **Check** an aligned and a non-aligned range, a short sweep, a cancelled sweep and two runs with different size grids.
   A comparison delta needs matching measured sizes and methods. Once stage 6 supplies both access orders, overlay
   matched sequential and random bandwidth for the same operation on the same working-set and GiB/s axes. Decide how
   much control to expose for choosing Read, Write or Copy and showing or hiding individual lines.

6. **Measure matched sequential and random bandwidth.** Cover Read, Write and Copy for both access orders at each
   selected tier or sweep size. Define the transfer unit and the source/destination ordering for Copy. Give each order
   the same footprints, bytes visited, transfer width, worker count, store policy and opportunity for independent
   requests in flight. Prepare the randomized traversal outside the timed window and record its seed for reproducible runs.
   If random uses an index table, run the matched sequential control with the same table in order. Exclude index loads
   from useful bytes and record the table footprint that competes for cache. Keep the existing direct-stream speed
   result available separately. Copy counts bytes read plus bytes written, consistently with the existing speed tests.
   Use the existing pointer chase for dependent-read latency and `Mem-Random` for correctness.
   **Check** counts and coverage on a small known buffer for all six combinations. Then measure repeatability and added
   run time on the 5700X and 8600G. Decide with the owner whether random *tier* tests earn a place in default Performance.
   The dense sweep remains opt-in.

## Calibration display and saved mixed plan design (stages 4–5)

On the broad curve, label the working sets calibration actually selected for L1, L2, L3, DRAM and FullDRAM.
Place a cache marker at its measured refinement coordinates even when it falls between broad probes. Give nominal
cache capacity a separate guide. The 8600G capture chose L3 at 12.0 MiB and 9.3 ns on a part with 16 MiB nominal L3.
Make every measured point inspectable by pointer, touch and keyboard. Show size per worker, median ns, phase and
available spread. Keep tier labels visible before inspection and check them at minimum window width.

For new captures, retain P5 and P95 alongside P50 for each probe repeat. The one-thread calibration already
calculates these percentiles over timed batches of dependent reads. It currently keeps the median and P95/P5 ratio.
Show the measured P5–P95 latency range on selection. Where a refinement combines several repeats, identify the
individual repeat ranges and the range of repeat medians separately. Existing logs can supply the printed spread
and, for refinement, the printed repeat medians. Draw whiskers only for endpoints the capture supplies.
[Probe statistics](../../src/calibration.rs) · [Calibration passes](../test_parameters.md)

Let **Run setup → Save plan…** write a reusable, versioned JSON config with ordered, named blocks. A plan might
run one stability pass, the Performance preset, a read-latency size sweep and a sequential Read/Write/Copy size sweep.
Give each block a stable ID so the same sweep can run before and after stability and retain both sets of points.
Keep block passes, repeats per sweep size and repetitions of the whole plan distinct in the expanded Plan view.
Show the order, effective sizes and estimated sweep time before Start. Both frontends should use the same resolver
with the existing GUI **Load config…** and CLI `tmr config=tuning.json` entry points.

Keep chart selection optional. Default **Final summary → As chart → All** to the views supported by the measured
blocks. Let a saved plan name preferred plots and their source blocks. Two plots can read the same measurements.
Each execution writes its own results JSON with the resolved plan, block and method IDs, actual conditions and
completed measurements. Reopening or comparing the result must work without the original recipe. Preserve the run's
error policy and verdict across blocks. On a stop or halt, distinguish partial blocks from blocks never started.

Native JSON orders and repeats individual test IDs with `test_sequence` and `cycle_order`.
Before this branch, the performance summary and charts skipped named `config=` runs because a custom entry can reuse
a built-in test name. The resolver now identifies chartable methods and records their measured extents. Check GUI
save → CLI load, two instances of the same sweep with different
IDs, a stop during the first sweep, and reopening the result with the recipe moved.
[Current config](../../src/config.rs) · [Performance summary](../../src/reporting/perf.rs) · [Chart extraction](../../src/reporting/perf/charts.rs)

## Bandwidth bar colours and layout

Single-run bandwidth uses distinct skin colours for Read, Write and Copy across all tiers. In a multi-run comparison
each file slot has its own theme colour. Sorting or removing a reference leaves the other run colours alone. Removing the
baseline promotes the first remaining slot to the baseline colour. Each series keeps its letter across operations and tiers.
Legend order follows the slots. Ascending and Descending rank complete bars
within each measurement by raw value and keep equal results in slot order. The baseline still supplies all deltas.
Turnaround lines retain their offered-load x-axis order. Each legend entry gives the CPU model followed by the local start date
and time (`YYYY-MM-DD HH:mm`). Entries for different systems using the same CPU can also show the system model.

Both layouts use one row per measurement in Run and Compare. Full width is the default, with the operation on the
left and the raw value on the right inside the track. **Settings → Appearance → Colours → Place labels and values
outside bars** moves those two labels into aligned columns beside the track. In both layouts, the first row names
the operation. Each comparison row carries its run letter and has separate columns for the signed percentage and the
absolute change from the baseline. The scale supplies the unit for both the raw value and the absolute change. Percentage
changes keep their percent signs. Clipboard text and hover details include units.

The fill and track have rounded corners. **Highlight the bottom edge of bars** defaults off. Unsigned bars have
a coloured tick for a measured zero and an empty track for a missing value. Latency panels with recorded percentiles
show P5, P95, P99 and P50 in separate right-aligned columns at every width. The panel title shares its row with the
column headings. A dash marks a missing percentile, and P50 sets the bar length.

The native 720 × 680 desktop fixture checks label and value placement against the axis in both layouts. With the
December 15 Xeon and November 13 Ryzen results, it also verifies the percentage, absolute difference and warning
occupy separate positions on the same row, including with Ember in the light and dark schemes.

- **Tier bandwidth differences.** For two completed measurements of the same operation, method and unit, show the
  observed GiB/s difference from A and the percentage change when A exceeds zero. Keep both figures visible when the
  CPU, worker count or footprint differs. Add a separate glyph beside the figures to flag those conditions. Keep
  partial and missing states visible and omit deltas where the measurement is incomplete or the methods or units differ.
- **Tier latency differences.** Compare finished P50 measurements of the same recorded kernel and metric. Distinguish
  a changed measurer placement or working set from a change of method. The two December 17 Xeon runs at 10:31 and
  10:44 used only 2 MiB pages across 28 and 24 GiB total. Their clean DRAM read over 7 and 6 GiB per measurer
  changed by −0.625 ns, their fenced write by +0.125 ns and their full DRAM read by −0.750 ns. L1 and L2 read
  P50 were identical. A change in total allocation alone leaves the page-size comparison equal.
- **Measurement details.** The wrapped hover gives the measurement, conditions, any recorded latency percentiles
  and the reason for a comparison warning. Click or press Enter for the full record, including machine, run time
  and measuring setup. The legend carries the CPU model and local start time.

## Proposed memory performance index v1

This is a proposal for Compare. The question is “How much did memory performance change relative to my baseline?”
Give the selected baseline 100 points. Show the overall index alongside bandwidth and read-latency indices so a gain in
one cannot hide a loss in the other. Keep each measurement's existing numeric sort and each run's legend colour.

| Tier | Weight within each index | Bandwidth inputs (aggregate GiB/s) | Read-latency input (ns) |
| --- | ---: | --- | --- |
| DRAM | 50% | DRAM Small sequential Read, Write, Copy | `Lat-DRAM-Read` configured P50 |
| L3 | 25% | L3 sequential Read, Write, Copy | `Lat-L3-Read` configured P50 |
| L2 | 12.5% | L2 sequential Read, Write, Copy | `Lat-L2-Read` configured P50 |
| L1 | 12.5% | L1 sequential Read, Write, Copy | `Lat-L1-Read` configured P50 |

Weight bandwidth and read latency equally. Give DRAM half of each because DIMM tuning is the target, and give shared
L3 more weight than either private cache. These are proposed weights for memory tuning. Predicting application speedups
would require measurements of those workloads. Read, Write and Copy each get one third of their tier's bandwidth weight.

For each tier `t`, take the unrounded saved Performance figures from baseline `A` and candidate `B`.
Use `overall_stats.perf.grid.tiers` (`read_mib_s`, `write_mib_s`, `copy_mib_s`, `latency_p50_ns`) and the recorded steps
to confirm their methods. TMR's grid can fall back to DRAM Full when `memory_full` is true. Require the actual DRAM Small
steps for this profile. Let `s[t]` be the geometric mean of the three throughput ratios `B/A`, and `l[t]` be
`A_P50/B_P50`. With tier weights `w[t]` above,
`BW = 100 × exp(Σ w[t] × ln(s[t]))`, `LAT = 100 × exp(Σ w[t] × ln(l[t]))` and `index = √(BW × LAT)`.
An index of 105 means 5% higher on this profile. The chart and Copy would identify the baseline and profile version
and label the dimensionless score “points (baseline = 100)”.
Changing the baseline recomputes each ratio. Removing another run, or sorting the chart, preserves the values.

**Example from the Xeon VM.** Use `TMR_2026-12-17_10-31-40.json` as A and `TMR_2026-12-17_10-44-15.json` as B. The 16 scored
measurements used the same build, four pinned workers, 512-bit bandwidth kernels, working sets and 2 MiB pages.
The 28 and 24 GiB total allocations affected other measurements. The resulting bandwidth index is **97.55**,
read latency **99.86**, and overall **98.70**. Reversing the baseline gives **101.32** overall.

**Eligibility and scope**

- Require a finished, passed built-in Performance run on both sides, zero recorded test, seal and WHEA errors,
  and all 16 required figures finite, positive and complete. Report “WHEA unmonitored” when applicable.
  Withhold the overall score for an errored, interrupted, mid-run or pruned result missing required evidence.
  Name the missing or incompatible input and keep the measured rows available. Keep the published weights fixed.
- Match the scored kernel and effective SIMD width, Copy byte accounting, step budget, actual per-worker footprints,
  and page-size composition. Different total allocations are fine when the scored extents and page classes match.
  Use the same clean, optimized build until an explicit list identifies other builds with equivalent kernels and accounting.
  An older file qualifies if its steps reconstruct the required figures and conditions.
- A different CPU or host can qualify when those checks pass and the runs match on worker count, SMT occupancy,
  placement across NUMA/L3 domains and virtualization class. Match topology roles across hosts, allowing different logical CPU IDs.
  If a required condition is unknown or differs, give the reason alongside the raw measurements. Show hardware differences
  for eligible pairs. CPU clocks, DRAM clocks and DIMM timings may change intentionally. A cross-host index compares systems
  as tested. Attributing a gain to a single timing requires controlled same-system repeats.
- Keep DRAM Full, clean reads, fenced writes and tail percentiles available as individual diagnostics. The signed
  turnaround difference can cross zero and has no universally better direction, so a ratio would mislead.
  A profile that includes future random throughput or another latency method needs its own version and weights.
- Use the same fixed baseline for independent repeat launches. Show the median and observed min–max range when the
  user groups at least three repeats of each setting. Mark overlapping ranges as inconclusive. A single result can
  show an observed difference. Its within-run P5–P99 describes access latency and cannot establish run-to-run variation.

**Decision before implementation.** Confirm whether this DRAM-first weighting describes the owner's tuning goal.
Test identical runs at 100, reciprocal baseline changes, unchanged ranks when adding a third valid run, a zero
or missing input, mismatched footprints, and the Xeon example. Compare repeat spread on both Ryzen desktops before
using the index to claim a tuning improvement. [Saved chart measurements](../../src/reporting/perf/charts.rs)
· [Performance summary and DRAM Small/Full selection](../../src/reporting/perf.rs)

## What a write or copy latency number means

The original `Lat-*-Write` and `Lat-*-Copy` follow a dependent random read chain. Write adds a cached store to a random
destination. Copy streams each value read to a consecutive destination. The next iteration still waits for the read,
and stores can overlap it. A close result to the read-only chase is expected. These remain useful mixed workloads.
[Latency methods](../../dist/docs/tests/latency.md#lat-l1-to-lat-dramfull-read-write-and-copy)

TMR already has a distinct **Fenced write (ns per 64 B line)** in Performance. The [shipping kernel](../../src/latency_tests.rs)
generates the line index with register arithmetic, issues two 32-byte non-temporal stores to each selected line, executes
SFENCE per line and closes the timed batch with MFENCE. There is no dependent load, target-index table or destination readback.
The CPU observes the cost of issuing and ordering the writes. It has no timestamp for the DIMM finishing an individual
write. In the precursor probe the 5700X at DDR4-3600 measured 90.2–91.8 ns per fenced line and 64.8–65.8 ns per chained
read across boots. On the 8600G at DDR5-6000 the figures were 61.8–62.3 and 65.7–66.5 ns. The individual timings tried
did not shift the idle measurements beyond boot spread. The 5700X tRDWR change under matched load was seen in a
standalone probe; the shipping turnaround test still needs that controlled comparison.
[Probe corrections](117-write-latency.md#corrections-2026-11-17-from-todo-119s-verified-re-read-of-the-raw-probe-outputs)
· [Fenced write measurements and port](119-summary-grid.md#write-latency-w-ntsf-ported-2026-11-19-as-lat-dram-ntstore-sfence-step-4)

Two published methods illustrate what other tools can establish.

- **Intel PCM** estimates average time in the memory controller's write-pending queue from occupancy and insertions on
  supported Intel server CPUs. Intel documents that the request can complete from the system's perspective when posted
  to the controller and leave the queue after issue to DRAM. These are socket-level counters across observed traffic.
  Desktop overclocking is the target. Performance and Stability must work without vendor-specific counters. Revisit a future
  Intel desktop event only as an optional diagnostic once its documented endpoint, availability across the intended client
  CPUs and reproducibility are established. Measure collection overhead on and off with the same workload. Counting in hardware
  and collecting interrupt-driven samples can have different costs. [Windows PMU collection](https://learn.microsoft.com/en-us/windows-hardware/test/wpt/recording-pmu-events)
  [PCM implementation](https://github.com/intel/pcm/blob/0fe632f6bde267eb1fa3102d5af982197f130a9d/src/pcm-latency.cpp#L125-L158)
  · [Intel's counter definitions](https://github.com/intel/perfmon/blob/94d1e01c02612cad89f4911751bd9481fd797afe/CLX/events/cascadelakex_uncore.json#L1615-L1635)
- **glibc** warms up `memcpy` and times repeated calls of a specified length and alignment over the same buffers.
  Elapsed time divided by iterations answers “how much does this N-byte copy cost on average?” The standalone experiment below
  adapts this methodology using the Windows runtime. Repeated warm calls can overlap pending stores. Fixed-size copy cost and
  matched sequential/random bandwidth are separate experiments.
  [glibc benchmark](https://github.com/bminor/glibc/blob/04e750e75b73957cf1c791535a3f4319534a52fc/benchtests/bench-memcpy.c#L37-L91)

## Standalone fixed-size copy experiment

The workspace probe lives in `../copy-latency-test/`, beside TODO 117's write probe. It is an independent Rust crate with
no third-party dependencies. Its readme, release executable, `trial.ps1` and `summarize.py` form the local trial kit.

| Timed operation | One drain per batch | Additional MFENCE per copy |
| --- | --- | --- |
| Windows CRT memcpy | Average elapsed ns per completed call, including the final drain amortised across the batch | Call plus fence cost per copy |
| Explicit x86 REP MOVSB | Same batch boundary and dispatch overhead | Same per-copy boundary |

Measure 64, 256, 1,024 and 4,096 bytes using a hot pair and a sequential rotation over separate ordinary-page buffers
(32 MiB each by default). Record exact lengths, footprint, CPU group and logical processor. Each method warms up first.
Every measured batch copies known data into a poisoned destination and verifies the full destination outside the timer.
The rotating set can fit in last-level cache on some systems. The CRT can also choose REP MOVSB internally.

When the lab is online, run the same hashed release binary at least twice at unchanged settings on each participating system.
Keep desktop results separate from virtual machines, fix the core on hybrid CPUs, and record any controlled timing change
alongside its baseline. Compare medians and repeat ranges within a run and between independent launches. A change within
run-to-run variation is inconclusive. Port a named metric only if it answers a useful question and repeats on the target
desktops.

## Feature branch and desktop evidence

The [plan guide](../../dist/docs/plan-manifests.md) and [portable example](../../dist/configs/cold-warm.tmrplan.json)
cover the single-file v1 manifest, the GUI editor, chart selection, and shared versus per-plan worker allocations.
Run setup opens a saved experiment by name. The builder’s **Use in Run setup** selects the original file for a saved,
unedited plan and holds a new or edited draft entirely in that window’s memory for **Start**. Selecting another file or
preset replaces the active selection. **Save** or **Save as…** keeps the editable plan for another launch. With result
recording enabled, the saved result retains the recipe used for that run, including a run from an in-memory draft.

In the December 21 dual release shakedown, Daddy-Petz completed one visit to each of three blocks. The first block
ran three internal Absolut cycles. Earlier per-plan results copied that first block's cycle count into the top-level
snapshot. Reopening those files uses the manifest and recorded overrides to recover the planned visit count.
The Petz007 setup checkpoint had no performance measurements. Compare shows its saved report when opened alone
and still plots a measured run alongside it.

Calibration saves its measured probes even with the recorder disabled. A later run records the ID of the calibration
it actually used. A controlled stop retains the probes completed before the stop.

On the Ryzen 7 5700X, two calibration captures each retained 324 probes across single-worker, sibling and loaded
phases. Reopening the standalone capture from the CLI recovered its selected L3 refinement at 30,754,720 bytes
and 10.62 ns. Both full sweeps referred to the earlier automatic calibration. The short subsequent runs referred
to the replacement calibration. In shared mode three block visits reused one two-worker allocation. In per-plan
mode three visits used one, two and two workers, with a single recorder header across all three. The actual
allocations were 1, 2 and 2 GiB after the machine's per-worker rounding.

Two independent launches measured the following GiB/s at 64 MiB on one 5700X worker. Both used seed 143,
one physical core, 64-byte payload lines and cached 256-bit indexed methods. Copy counts both source and destination.
The direct-stream runs used the existing registered tests at the same sizes.

| Operation | Direct sequential | Indexed sequential | Indexed shuffled |
| --- | ---: | ---: | ---: |
| Read | 57.82–57.83 | 53.14–53.26 | 22.60–22.63 |
| Write | 34.90–34.94 | 30.62–30.65 | 19.49–19.53 |
| Copy | 46.95–46.96 | 45.47–45.50 | 24.88–24.94 |

Each sweep plus its direct-stream controls took about 107 seconds of benchmark time. An alternating old/new
binary comparison of the existing direct controls at 32 KiB, 1 MiB and 64 MiB gave raw throughput ratios of
0.996–1.006 on this host. The post-LTO check found 256-bit transfers and zero stack accesses in all five generated
indexed inner loops. The scalar guard test checks the shuffled coverage and the written regions.

Across the 168 indexed step records the byte counts equalled 64 times the recorded operation counts. Index sizes
agreed with the actual chunk size for all six methods. Dependent-read P50 at 32 KiB, 1 MiB and 64 MiB measured
0.93–0.94, 6.49 and 40.05–40.17 ns. The two 64 MiB sweeps agreed closely. Write results near L1 had much
greater repeat spread: five alternating-order 32 KiB measurements gave 62.05–123.53 GiB/s for shuffled writes
(median 119.92) and 91.07–128.71 GiB/s for sequential writes. Compare the spread before interpreting a tuning change.

The first integration trial accidentally dispatched indexed names to the old direct-stream kernels. Those results
were discarded. The config resolver now checks the six exact registrations, and a regression verifies each
resolved function pointer before the hardware figures above are accepted.

The clean release executable at `8dcbd85` repeated the 5700X 64 MiB check. Sequential and shuffled GiB/s
were 53.20 / 22.59 for Read, 30.62 / 19.47 for Write and 45.48 / 24.93 for Copy. Shared, per-plan and filtered
manifests passed. With `record=off live=off`, automatic calibration saved the profile in settings and wrote no
result or curve file. The release CLI exported and reloaded the Performance preset and printed the measurements
from a previous sweep. The native WinUI Plan builder fixture and 78 focused tests passed, including controlled
Stop, a later allocation failure and missing indexed worker data.

After recovery from a separate stability run, the Ryzen 5 8600G completed two independent launches of the
same release binary. Each took 114 seconds, with one worker pinned to logical CPU 6, seed 143 and no recorded
test or WHEA errors. Both covered all seven methods at all twelve fixed sizes from 32 KiB through 64 MiB.
Automatic calibration was disabled for these one-worker tests. Each run recorded 104 sweep observations,
including eligible tier measurements, plus nine direct controls. The result reopened on the controller with
the remote recipe absent.

| 8600G at 64 MiB, GiB/s (run 1 / run 2) | Direct sequential | Indexed sequential | Indexed shuffled |
| --- | ---: | ---: | ---: |
| Read | 67.42 / 69.56 | 61.97 / 62.27 | 16.00 / 15.90 |
| Write | 37.83 / 37.66 | 32.83 / 32.75 | 13.74 / 13.80 |
| Copy | 49.98 / 46.88 | 47.29 / 47.54 | 15.17 / 14.83 |

The earlier 8600G direct controls measured 67.97, 39.44 and 50.07 GiB/s at the same size. Fixed-size dependent-read
P50 reached 56.14 / 57.77 ns at 64 MiB, 2.75 / 2.75 ns at 1 MiB and 0.86 / 0.86 ns at 32 KiB.
The additional DRAM tier resolved to 64 MiB for the indexed methods and 1 GiB for the latency method. The latter
fell outside the sweep, while the explicitly requested 64 MiB latency point was measured in both launches.

At 16 MiB, shuffled Copy differed by 28% between the two launches (49.89 and 35.90 GiB/s). A third run
reversed size and operation order on alternate repeats. Across its five repeats, shuffled Copy measured
80.88–89.46 GiB/s at 8 MiB, 25.99–36.75 at 16 MiB and 18.07–20.28 at 32 MiB. At 16 MiB its median was
34.22 GiB/s and sequential Copy ranged from 63.47 to 86.85 GiB/s. The 16 MiB payload also needs a 512 KiB
index on this 16 MiB L3 part. These timings establish the spread at that footprint. They do not isolate its
cause or establish the effect of any BIOS timing change. Keep the indexed methods opt-in.

The independent fixed-size-copy trial ran twice on both desktops. These are the two launch medians in ns for a
256-byte Windows CRT copy. The rotating case uses separate 32 MiB source and destination buffers.

| Desktop | Hot pair, drain per batch | Hot pair, fence per copy | Rotating, drain per batch | Rotating, fence per copy |
| --- | ---: | ---: | ---: | ---: |
| Ryzen 7 5700X | 4.14 / 3.49 | 16.98 / 17.04 | 11.28 / 11.29 | 86.08 / 91.35 |
| Ryzen 5 8600G | 3.57 / 4.16 | 15.05 / 15.65 | 9.79 / 9.51 | 98.97 / 95.21 |

The timed batches verify copied payloads afterwards. Fence placement and buffer reuse change the measured cost
substantially on both hosts. Keep this an experimental copy-time metric until a controlled change in memory
timings produces a repeatable difference above the run-to-run variation.

### Which measurements are ready?

| Measurement | What we established | Where it belongs |
| --- | --- | --- |
| Sequential and shuffled Read, Write, Copy | Changing only the index order reproducibly reduced 64 MiB throughput on both Ryzen desktops. Cache-boundary results showed larger repeat spread. | The six opt-in sweep methods, reported in GiB/s. |
| Fenced write | TMR computes the address in registers and orders a 64-byte non-temporal write at each line. The production Xeon kernel repeated at 182.3 ns per line across three runs. | Keep the existing Performance result in ns per fenced 64-byte line. |
| Fixed-size copy | A known payload reached the destination. Copy size, buffer reuse, transfer instruction and fence policy all affected elapsed ns per copy. | Standalone probe until a controlled memory-setting change exceeds repeat variation. Record the method and footprint with every point. |

The follow-up probe compared the Windows CRT with explicit `REP MOVSB`, `REP MOVSQ`, 256-bit cached and 256-bit
non-temporal transfers at 64, 256, 1,024 and 4,096 bytes. Each Ryzen desktop completed two launches per candidate
with eight repeats per case on a pinned worker. The table gives ranges of the two launch medians for **256 bytes**,
rotating through separate 32 MiB source and destination buffers. The batch condition drains once at the end.

| CPU | Cached, batch (ns) | Streaming, batch (ns) | Cached, fence each copy (ns) | Streaming, fence each copy (ns) |
| --- | ---: | ---: | ---: | ---: |
| Ryzen 7 5700X | 11.42–11.59 | 9.51–9.52 | 92.45–94.99 | 120.71–120.81 |
| Ryzen 5 8600G | 9.56–9.78 | 6.00–6.06 | 94.83–94.89 | 88.06–88.10 |

Both Ryzen desktops advertised ERMS and FSRM. Neither advertised `MOVDIR64B`. The Xeon VM did, so the same probe
also exercised that instruction there. With two 8 MiB buffers, its 256-byte batch measurement was 33.92–34.95 ns
for direct stores and 17.65–17.91 ns for cached vectors. The older four-worker Xeon 128 MiB-per-worker line
rotation gave comparable throughput for `MOVDIR64B` and 256-bit streaming stores (41,126 and 41,089 MiB/s).
These experiments answer different questions. Intel specifies a 64-byte atomic destination write and permits
multiple source reads. None of these user-mode instructions exposes the instant the DIMM finishes the write.
Earlier write experiments also tried flush, writeback and readback sequences. The next discriminating experiment
is a controlled memory-profile A/B/A with the copy method, core, buffer sizes and fence policy held fixed.
Raw CSVs, probe sources, binary hash, CPUID flags and the full table are archived in the workspace under
`baselines/copy-instructions-20261218-233113/`.
[Earlier instruction survey](65-instruction-survey.md) · [Write probes](117-write-latency.md) ·
[Production write cross-check](119-summary-grid.md#write-latency-w-ntsf-ported-2026-11-19-as-lat-dram-ntstore-sfence-step-4) ·
[Intel instruction reference, MOVDIR64B](https://cdrdv2-public.intel.com/671110/325383-sdm-vol-2abcd.pdf#page=799)

## Design references and release checks

[Clam](https://github.com/clamchowder/MicrobenchmarksGui) shows working-set sizes and selectable series on separate
latency and bandwidth plots. [RAM Test Pro](https://pcstonks.com/en/ram-test-pro) documents sequential and random Read,
Write and Copy bandwidth. [TODO 127](127-fft-convolution.md#which-workloads-catch-an-unstable-overclock) tracks
relative fault detection for its proprietary stress tests.
[RunMemTestPro](https://github.com/rictirse/RunMemtestStartup) makes allocation visible. TMR already has the slider and
owns its workers, so the useful addition is the GiB estimate. Keep the current presets and Threads view.

Check physical ↑/↓ and Esc after expanding results and hiding the steps on a desktop where the fixture can take focus.
Review the charts at the minimum supported window size and in light and dark skins. Compare saved figures with the
table and CLI, exercise results from before the new fields, and distinguish measured, skipped and incomplete data.
Record actual sweep time and repeat spread on the two desktops before choosing defaults. Use the project's existing
kernel and code-generation checks when implementing the random access methods. Record completed stages here and
write release notes with the 0.1.4 version bump.
