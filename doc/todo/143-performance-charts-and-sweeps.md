# TODO 143. Performance and Compare charts, working-set sweeps and random bandwidth

**Target release** TMR 0.1.4. **Priority** Immediate. **Status** Planned.

Give an overclocker two ways to read a Performance run. “How fast was each tier?” calls for
bars at the working sets actually tested. “At what size did performance change?” calls for a
line through measurements taken as the working set grows. Compare should answer both questions
for two runs and show which captured memory timings changed.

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
   distinguishable lines for a sweep. Both runs share one scale in each panel. Show actual values, units and differences,
   with the captured ZenTimings changes already available to Compare. Show material differences in thread count, page size,
   footprint or method beside the comparison. For turnaround, compare at the same traffic rate when reporting a delta.
   Independently chosen 75% targets can represent different MiB/s. Keep their original points visible.
   **Check** identical runs, changed settings, unequal load targets and an older result with a missing series.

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
   A comparison delta needs matching measured sizes and methods.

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

## What a write or copy latency number means

The original `Lat-*-Write` and `Lat-*-Copy` follow a dependent random read chain. Write adds a cached store to a random
destination. Copy streams each value read to a consecutive destination. The next iteration still waits for the read,
and stores can overlap it. A close result to the read-only chase is expected. These remain useful mixed workloads.
[Latency methods](../../dist/docs/tests/latency.md#lat-l1-to-lat-dramfull-read-write-and-copy)

TMR already has a distinct **Fenced write (ns per 64 B line)** in Performance. `Lat-DRAM-NTStore-SFence` issues two
32-byte non-temporal stores to each selected line, executes SFENCE per line and closes the timed batch with MFENCE.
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
  This method would need platform-specific counter access and would not cover the two Ryzen systems.
  [PCM implementation](https://github.com/intel/pcm/blob/0fe632f6bde267eb1fa3102d5af982197f130a9d/src/pcm-latency.cpp#L125-L158)
  · [Intel's counter definitions](https://github.com/intel/perfmon/blob/94d1e01c02612cad89f4911751bd9481fd797afe/CLX/events/cascadelakex_uncore.json#L1615-L1635)
- **glibc** warms up `memcpy` and times repeated calls of a specified length and alignment over the same buffers.
  Elapsed time divided by iterations answers “how much does this N-byte copy cost on average?” TMR could independently
  implement that experiment if users need small-copy cost. Specify the copy implementation, payload, alignment, cache
  state and completion criterion. Repeated warm calls can overlap pending stores. For this release, the copy comparison
  is useful bytes per second under matched sequential and random access.
  [glibc benchmark](https://github.com/bminor/glibc/blob/04e750e75b73957cf1c791535a3f4319534a52fc/benchtests/bench-memcpy.c#L37-L91)

## Design references and release checks

[Clam](https://github.com/clamchowder/MicrobenchmarksGui) shows working-set sizes and selectable series on separate
latency and bandwidth plots. [RAM Test Pro](https://pcstonks.com/en/ram-test-pro) documents sequential and random Read,
Write and Copy bandwidth. Its proprietary stress-test names alone do not establish equivalent fault coverage.
[RunMemTestPro](https://github.com/rictirse/RunMemtestStartup) makes allocation visible. TMR already has the slider and
owns its workers, so the useful addition is the GiB estimate. Keep the current presets and Threads view.

Review the charts at the minimum supported window size and in light and dark skins. Compare saved figures with the
table and CLI, exercise results from before the new fields, and distinguish measured, skipped and incomplete data.
Record actual sweep time and repeat spread on the two desktops before choosing defaults. Use the project's existing
kernel and code-generation checks when implementing the random access methods. Record completed stages here and
write release notes with the 0.1.4 version bump.
