# TODO 122: memory timings and temperatures with the run, from ZenTimings and LibreHardwareMonitor

## Why (the owner, 2026-11-06)

A keen overclocker wants it all in one place: the timings a run was made at, and the temperatures over the run against its errors, to
see whether heat rising in the DIMMs or the CPU lines up with the errors. TMR can't read either itself. A DIMM's temperature is a sensor
chip on the module, read over the SMBus; a CPU's is in its registers (MSRs on Intel, SMN on AMD); the running timings are the memory
controller's registers. All of it takes kernel mode, and TMR runs in user mode with no driver of its own (CLAUDE.md, the settled
decisions). Tools that ship a signed driver read it already; TMR takes it from them.

## Decided (the owner, 2026-11-06)

- **Timings from ZenTimings, once, at the run's start** (AMD). It isn't needed while the tests run.
- **Temperatures from LibreHardwareMonitor, during the run**: the CPU's and each DIMM's, on Intel and AMD, the one extra app left
  running. ZenTimings' DIMM temperatures would duplicate it (the same sensor chip on the module), unless a check shows they differ.
- **HWiNFO out**: its free version's shared memory is time-limited (12 hours, re-enabled by hand, as remembered; not verified, its site
  refuses automated reads), which an unattended soak can't have. HWMonitor has no interface known to us.

## Post-run analysis to evaluate with the temperature work

Use the run ID to match `logs\Live.jsonl` or the run's paired JSONL file to its errors. At startup, extend the existing field
and unit header with the actual detected sensor IDs, labels and units, including systems with many DIMMs or cores. Report
peak and percentile temperatures per sensor and show the readings around each error. Compare
actual reading times, carry missing readings and sequence gaps through the analysis, and keep repeated observations of a stale
sensor value from biasing its percentiles.

Compare a separate DuckDB SQL tool that reads JSONL directly with a Rust DataFrame implementation using Polars.
Use the same long recording for both and measure peak memory, query time and distribution size. Include a simple streaming Rust
reader as a baseline for peak and threshold queries. Choose the tool when sensor data and representative recordings are available.
The test executable and its recorder need no analytics dependency. [DuckDB JSON reader](https://duckdb.org/docs/stable/data/json/loading_json)
and [Polars user guide](https://docs.pola.rs/).

## The sources, as read in their code (2026-11-06)

### ZenTimings (irusanov/ZenTimings, GPL-3.0; v142.713 of 2026-10-06, the owner's 142.714+9e482d3)

- **No export command**: its startup (`WPF/App.xaml.cs`) takes only its driver cleanup mode and its autostart argument.
- **Live Snapshot** (`WPF/Export/LiveSnapshot.cs`, off by default): keeps a snapshot file current "so that local tools can read the
  current state without talking to the application", every 5 s by default (1 s at the least), after each auto refresh. Written whole (a temp file, then
  `File.Replace`), serial numbers never in it. The folder and name are the user's (default beside ZenTimings,
  `live_snapshot_device_config.json`), and so are the sections, by default the export's (`Settings/ExportSettings.cs`): the DIMMs'
  temperatures and the decoded timings are in both.
- **Its schema**, `zentimings.snapshot` 1.0 (the owner's captures for TODO 117, `baselines\2026-11-05-timings\`):
  - `app`: ZenTimings', its core's and PawnIO's versions; `static`: the system, CPU, board, BIOS and AGESA, SMU, modules, SPD;
  - `config.timings.per_dct[].timings`: decoded, each channel (`CL 14, RCDRD 14, RFC 288, REFI 14029, PHYRDL 28`), in clocks unless
    named `ns`; `dct_mismatch` lists what differs between channels;
  - `config.ddr4_bios_controller`: raw codes (`ProcODT 56, RttNom 7, ClkDrvStren 15`), which its window decodes into ohms;
  - `readings`: `sampled_at`, `stale`, the power table (FCLK, UCLK, MCLK, SoC and VDDP voltages), each DIMM's `dimm_temp_c`;
  - `unavailable`: each missing value and why.
- **It takes outside work**: the snapshot export and the Live Snapshot are a contributor's (PRs 107, 108), the side-by-side channels
  another's (106); an open PR (109, the first contributor's, not ours) adds CPU temperature to its window. If that lands in the
  snapshot too, an AMD user could run ZenTimings alone.

### LibreHardwareMonitor (LibreHardwareMonitor/LibreHardwareMonitor, MPL-2.0, v0.9.6 of 2026-02-14)

- DIMM temperatures, DDR4 and DDR5 (`Hardware/Memory`: `SpdThermalSensor`, over the SMBus through RAMSPDToolkit and PawnIO); Intel's
  and AMD's CPU temperatures.
- Its "timings" are SPD's: the minimums the module advertises (`tAA`, `tRCD`, `tRP`), not the controller's. No use for an overclock.
- Read from its app's web server (its options; port 8085 by default): `/data.json` (the sensor tree), `/metrics` (Prometheus),
  `/Sensor?action=Get&id=...`. It has an optional login; set it to listen on this PC only.

## PrimeBuild-pc's reader in PR 1, reviewed 2026-11-30

| Part | What the contributor built | What to reuse |
| --- | --- | --- |
| Window and results | The first GUI searched display text for up to four temperatures. The revised shared reader saves an optional startup `external` block. Compare reports a change when both runs have different `CL-RCD-RP-RAS` strings from the first channel. Subsequent refreshes belong to the window. | The optional results field, compatibility with older results, and the existing comparison and display entry points. [Window patch](https://github.com/jlpetz/Test-Memory-R/pull/1/commits/daa18c2865164727b2a7f4b7823515665a46b295) · [Results patch](https://github.com/jlpetz/Test-Memory-R/pull/1/commits/4b89f9495c4ab7fd5934bf856b42466051e66998) |
| Acquisition | `TMR_TIMINGS` selects a file. The reader requires `stale=false` and an RFC 3339 `sampled_at` aged 0–30 s. Both inputs have a 1 MiB cap. The loopback HTTP read has a 200 ms deadline. It returns the warmest ZenTimings DIMM if available, otherwise the warmest matching LibreHardwareMonitor DIMM. The GUI refreshes in the background during runs and calibration, every 2 s with a nonempty line and every 15 s with an empty one. The runner separately calls both readers synchronously at startup. | The freshness check, bounded reads and retry cadence. Move acquisition into one engine-owned sensor thread and track each source's availability independently. [Reader and tests](https://github.com/jlpetz/Test-Memory-R/blob/35f6816f1fcc782a2d4b0b6e7701da45f8522c38/src/external.rs) · [Window refresh](https://github.com/jlpetz/Test-Memory-R/blob/bc320fc1a3dcabfc3dc41812d9942c66e886edf1/crates/tmr-gui/src/window.rs#L324-L330) |
| Companion setup | The GUI menu and `--get-readings` download pinned releases. The later patch verifies archive hashes, locks and stages installation, and refuses download or launch from an elevated TMR. `--launch` is explicit. A later invocation accepts an extracted executable by its presence. | Publish setup instructions with the reader. If managed setup is wanted, keep the archive checks and review how to verify an existing installation before launch. [Downloader](https://github.com/jlpetz/Test-Memory-R/pull/1/commits/97a556ebdc2fc163c2f755143662acb559953a2b) · [Installation changes](https://github.com/jlpetz/Test-Memory-R/blob/35f6816f1fcc782a2d4b0b6e7701da45f8522c38/src/companions.rs) |

Two captures in `../baselines/2026-11-05-timings/daddy-petz/` make a regression case. `baseline` and `zphyrdl-synced` both show
`14-14-14-28` on both channels. DCT 0's `PHYRDL` went from 28 to 26 clocks, while DCT 1 stayed at 26. The PR's comparison
reports no timing change. The baseline also contains four distinct DIMM readings, which a single maximum cannot recover.

LibreHardwareMonitor v0.9.6, the PR's pinned release, formats temperature `RawValue` as text with a °C suffix. The PR handles a
number or bare numeric text, including a decimal comma. Upstream also exposes DIMM resolution and thermal limits as `Temperature`.
Select the live sensor by provider identity. In this release it is `/memory/dimm/<index>/temperature/0`. A user can rename a sensor,
and the module index alone cannot identify its motherboard slot. Accept both the released Celsius string and the numeric raw value
in newer source. [Tagged web server](https://github.com/LibreHardwareMonitor/LibreHardwareMonitor/blob/v0.9.6/LibreHardwareMonitor/Utilities/HttpServer.cs#L720-L749) · [Temperature formatting](https://github.com/LibreHardwareMonitor/LibreHardwareMonitor/blob/v0.9.6/LibreHardwareMonitor/UI/SensorNode.cs#L39-L41) · [DIMM sensors and limits](https://github.com/LibreHardwareMonitor/LibreHardwareMonitor/blob/v0.9.6/LibreHardwareMonitorLib/Hardware/Memory/DimmMemory.cs#L18-L74) · [Current web server](https://github.com/LibreHardwareMonitor/LibreHardwareMonitor/blob/master/LibreHardwareMonitor.Windows.Forms/Utilities/HttpServer.cs)

## Initial design reviewed before v2

1. **Save applied AMD timings first.** Read one Live Snapshot in the background at run start. Accept the configured JSON path or
   `TMR_TIMINGS`, with discovery beside a known ZenTimings installation. Check the source schema, version, freshness and presence of
   decoded timings. Store the source, version, capture time and complete source snapshot in the optional results block, respecting
   the run's serial-number setting. Surface a single reason if a configured snapshot is unusable. Both frontends can show the data
   rate in MT/s and the primaries. Compare decoded timing keys by DCT number and name, preserving source units and missing values.
   Start the tests on schedule even when a source is slow. Intel can use the temperature reader independently.
2. **Record individual temperatures.** Poll LibreHardwareMonitor's `/data.json` on loopback every 2 s for CPU package/Tctl/Tdie,
   each exposed CCD and each DIMM's live temperature. On loss, mark the source unavailable once and retry every 15 s. Follow the
   subscription pattern in `src/system_load.rs`. Keep sensor I/O independent of the Windows load sampler, workers, progress ticker
   and disk writer. GUI, CLI and recorder consume the same published observations. A missing device produces a gap in its series.
3. **Extend the existing JSONL.** Put the sensors already discovered in the header, each with source, provider `SensorId`, label and
   unit (`°C`). If discovery finishes later or a DIMM appears mid-run, append its definition before its first reading. The existing
   writer owns that ordering, the 64 KiB line limit, and the final drain before the `ended` sample. Split large catalogs and batches
   across bounded records. Keep latest and paired retention, history-only runs and recovery of v1 and legacy rotating recordings.
   The current `read_header` accepts exactly version 1, so update recovery and latest-file reuse together with a format bump.
4. **Time the observation and the failure.** Give each sensor poll its own sequence, UTC observation time and milliseconds from the
   same monotonic run origin as error detection. Carry a provider sample time when available. `/data.json` supplies no hardware
   timestamp, and its DIMM reader can retain its previous value after a hardware read fails. With this endpoint, peaks and
   percentiles describe the values TMR observed. Hardware sample age is unknown. Write each poll once. Preserve two equal readings
   from distinct polls and expose missing polls or lost records by sequence.
   [Web response fields](https://github.com/LibreHardwareMonitor/LibreHardwareMonitor/blob/v0.9.6/LibreHardwareMonitor/Utilities/HttpServer.cs#L720-L749) · [DIMM update path](https://github.com/LibreHardwareMonitor/LibreHardwareMonitor/blob/v0.9.6/LibreHardwareMonitorLib/Hardware/Memory/Sensors/SpdThermalSensor.cs#L12-L19)

   Timestamp each failed test or seal check on its failure path before any rescan, including `rescan=off` and the cycle's final
   seal. Keep WHEA events separate, with their Windows event time when available, observation time and corrected status. One check
   can yield many bad words. The two-second progress counters and TODO 130's one-shot notification cannot date each check.
   Send error marks to the same recorder without waiting. Preserve the first and last detection times and exact counts per step
   and error class in results, including partial steps and cycle-level events. If the bounded queue fills, record how much detail
   was lost. Attribute each observed peak to the step active at the reading's time and report how many readings covered that step.
   These summaries still work with `live=off`.

For “did errors start as a DIMM warmed up?”, match `run_id`, then show the preceding and following observations of **each** sensor
with their actual time offsets from the first failure. Show gaps explicitly. The temperature trace establishes timing. Identifying
a failing physical module requires separate evidence. The first hardware check is an owner-run comparison on daddy-petz or petz007
of the same DIMM in both apps, accounting for sample time and resolution. Keep both source-labelled readings if they disagree beyond
that resolution. Exercise the reader with duplicate display labels and a DIMM disappearing and reappearing in a four-DIMM fixture.
The longer-run analyses and GUI chart follow once representative recordings exist.

## First implementation, 2026-11-30

The owner selected ZenTimings and LibreHardwareMonitor. TMR discovers either independently and uses its documented local data
interface. The first implementation used environment variables for disabling discovery and choosing a portable snapshot.
The shared Integrations settings below supersede those controls. This keeps TMR usable as
a standalone tester and leaves driver installation, permissions, lifecycle and compatibility with each companion. Another provider
can supply the same source-labelled readings later if it demonstrates better coverage. The current integration uses `std`,
`serde_json` and `chrono`, all already in TMR.

The results contain the startup ZenTimings snapshot, per-sensor extrema and coverage, and check summaries. Compare shows the
per-DCT timing changes alongside the measured step throughput and median latency differences. The 5700X and 8600G captures in
`../baselines/2026-11-05-write-latency/zentimings/` exercise DDR4 and DDR5. On the 8600G, A1 and B1 both reported 1.365 V VDD,
but VDDQ was 1.380 V on A1 and 1.365 V on B1. The reader keeps each rail and DIMM separate. A PMIC range such as `< 85 C`
does not produce a numeric temperature. The AMD SVI rail filters follow the provider's sensor IDs. Intel core VIDs are voltage
requests. [LibreHardwareMonitor AMD](https://github.com/LibreHardwareMonitor/LibreHardwareMonitor/blob/v0.9.6/LibreHardwareMonitorLib/Hardware/Cpu/Amd17Cpu.cs#L118-L137) · [Intel](https://github.com/LibreHardwareMonitor/LibreHardwareMonitor/blob/v0.9.6/LibreHardwareMonitorLib/Hardware/Cpu/IntelCpu.cs)

One sampler reads the local files and HTTP endpoint. The progress ticker and test threads use cached state and perform no
companion I/O. The v2 recorder starts with an empty sensor catalog, writes definitions as discovery finishes, and writes a
multipart startup snapshot so a crash in the first long test can leave the applied timings in the flight record. It preserves
separate clocks for observations, source samples and Windows events. Setup WHEA observations precede the suite clock.
Repeated ZenTimings sample timestamps count once. Equal values from consecutive LibreHardwareMonitor polls remain distinct
observations because the endpoint supplies no hardware sample timestamp.

The source-tree tool `tools/first_error_readings.py` reads the recording in two passes. For each sensor it shows the closest
readings before and after the first failed check, their offsets, and any missing observations at the bracketing polls.
The long-recording percentile and chart work above
awaits representative recordings. The first owner hardware check is a paired run on the 5700X and 8600G to verify slot
identities, rails, sampling cadence under load and timing differences across a controlled BIOS change.

### Recording size check, 2026-12-02

The original 144-temperature estimate assumed that the header declared the sensor order. An array of 144 decimal values at
one decimal place took 721 bytes, or 29.7 MiB/day at two-second intervals. Progress and resource fields brought that estimate
to about 50 MiB/day. In v2 the writer batches a source's readings, up to 64 per line, but repeats the full sensor ID beside
every value. The header describes the record types. A separate definition introduces each sensor when it appears.

| Recurring uncompressed records | 8 hours (MiB) | 24 hours (MiB) |
|---|---:|---:|
| v2 progress and system resources alone | 6.8 | 20.5 |
| v2 progress, 10 captured 8600G ZenTimings readings and 6 illustrative LibreHardwareMonitor readings | 21.2 | 63.6 |
| v2 progress and 144 illustrative temperatures from one source | 90.2 | 270.8 |
| Same 144 temperatures, modeled with declared column positions and a timed array per poll | 17.3 | 52.2 |

These are byte counts from encoding representative rows every two seconds, without running TMR under load. The model kept
the v2 progress fields, a 32-character run ID and the `Mem-SimpleV2-512_A` test name. The 144-temperature case uses 16 DIMM
IDs and 128 per-core IDs to check scaling. Current CPU filters select package, die and CCD sensors. Totals exclude headers,
definitions, the one-time timings snapshot and failures.

## Fixed sensor columns and one row per collector tick (v3, 2026-12-02)

The owner chose a fixed catalog for each run. During setup two independent readers discover the enabled companions together,
with a shared deadline of 500 ms before the suite clock starts. The collector registers each supported provider ID, including a
reported sensor with a null value. Ambiguous duplicate IDs are omitted. A readable stale ZenTimings file can describe columns.
Only a fresh, shareable snapshot supplies applied timings. A source that misses discovery has no sensor columns until the next
run. `discovery` records the outcome for each source. TMR registers up to 2,048 sensors across sources to leave space for
progress fields and long numeric values within its 64 KiB sample bound. A warning reports how many sensors exceeded that limit.

The first line declares `sources`, ordered `sensors` with source, provider ID, label and unit, and `startup_timings` as the
original snapshot object when available. The header has its own 4 MiB bound. In each `sample` row, `values[i]` belongs to
`sensors[i]`. Missing, ambiguous, stale or unrefreshed readings remain `null`. A returning sensor resumes its original column.
A new sensor can join on the next discovery. Registration and order cover the GUI, CLI and results even with recording off.

One collector requests the enabled sources on the same tick, every two seconds by default. The I/O workers share a deadline so a stalled file cannot hold
up the other feed. An expired request cannot publish into a later tick. The collector updates the cached display and extrema
and sends the whole progress, system-load and sensor row to the existing bounded disk writer. Each feed has one TMR observation
time (suite milliseconds and Unix UTC milliseconds) and one last known provider refresh (Unix UTC milliseconds, if available).
ZenTimings' clock can advance less often than TMR's. LibreHardwareMonitor's clock is unknown. When a read crosses a step
boundary, `feed_steps` gives the source's actual cycle and step. `failed_check` rows carry exact detection times between samples.
An orderly end adds check summaries, then a final progress row. The error report reads v2 and v3. Recovery also accepts v1.

For the same 144 one-decimal temperatures as the sizing check, with progress, populated resource fields and *two* source
clocks, v3 encoded **18.4 MiB in eight hours and 55.2 MiB in 24 hours** (1,340 bytes per tick averaged over the day).
This model walks 43,200 two-second ticks with a 32-character run ID, `Mem-SimpleV2-512_A`, CPU at 100%, a 64 GiB system
and growing byte and time counters. It excludes the one-time header and any failures. The acquisition cadence and daily
volume under test load still need the owner's hardware run.

### Reading a DIMM column

Each JSONL line is an object. Both engines need the header's position mapping to turn a `values` entry into a named sensor.
Declaring the types avoids losing a sensor's first numeric value after a long initial gap. It also lets an error query
request a `class` column when the first failure occurs hours into the run. A query covering several recordings must resolve the
position separately for each run.

This DuckDB query looks up a DIMM by provider ID and retains its gaps. `generate_subscripts` returns the one-based list position.

```sql
WITH stream AS (
    SELECT * FROM read_ndjson('Live.jsonl', columns = {
        kind: 'VARCHAR', run_ms: 'BIGINT', values: 'DOUBLE[]',
        sensors: 'STRUCT(source VARCHAR, id VARCHAR, label VARCHAR, unit VARCHAR)[]'
    })
), catalog AS (
    SELECT unnest(sensors) AS sensor, generate_subscripts(sensors, 1) AS pos
    FROM stream WHERE kind = 'header'
)
SELECT t.run_ms, t.values[c.pos] AS dimm_c
FROM stream AS t CROSS JOIN catalog AS c
WHERE t.kind = 'sample' AND c.sensor.source = 'LibreHardwareMonitor'
  AND c.sensor.id = '/memory/dimm/0/temperature/0'
ORDER BY t.run_ms;
```

In Polars the position is zero-based. This example uses its Python binding and projects the fields needed for a trace.

```python
import json
import polars as pl

path = "Live.jsonl"
with open(path, "rb") as f:
    sensors = json.loads(f.readline())["sensors"]
pos = next(i for i, s in enumerate(sensors)
           if (s["source"], s["id"]) == ("LibreHardwareMonitor", "/memory/dimm/0/temperature/0"))
schema = {"kind": pl.String, "run_ms": pl.Int64, "values": pl.List(pl.Float64)}
trace = (pl.scan_ndjson(path, schema=schema)
         .filter(pl.col("kind") == "sample")
         .select("run_ms", pl.col("values").list.get(pos).alias("dimm_c"))
         .collect())
```

DuckDB 2.0.1 and Polars 2.2.0 both read a recording from TMR's writer containing 144 sensors in one `values` list per tick.
We chose 144 for the file-size comparison. Separate synthetic inputs exercised 2,048 and 4,096 sensors per tick. Each engine
read every value, also expanded them into 2,048 and 4,096 individually named columns, and preserved `null`, `0.0` and `42.25`
in the final sensor position across three samples. With the 8600G startup snapshot and 250 initially empty ticks, both engines
also returned `0.0` then `42.25` in the chosen slot. The engines ran as standalone analysis tools.
[DuckDB JSON input](https://duckdb.org/docs/stable/data/json/loading_json) ·
[Polars JSON input in Rust and Python](https://docs.pola.rs/user-guide/io/json/)

## Shared integration settings and GUI feed status, 2026-12-03

**Menu → Settings → Integrations** persists auto-detection, separate startup timings and live readings from ZenTimings,
live LibreHardwareMonitor readings, an optional ZenTimings snapshot path and the sampling interval. Both frontends use the
same `integrations` object as the window, including the per-account elevated settings file and legacy path and backup handling.
An older settings file defaults to all three inputs enabled and two seconds. Turning off auto-detection preserves the switches.
The selected 1, 2, 5 or 10 seconds applies to both run acquisition and JSONL rows. Each companion controls its own refresh.

Before Start the GUI checks enabled sources on background threads, with one outstanding read per companion. The suite performs
its own bounded discovery and freezes the catalog. A timing-only selection releases the ZenTimings reader after that capture.
`ZT-T` shows readiness before the suite, then the result of capture and the primary timing line on hover. `ZT-S` and `LHM`
follow usable data. Two distinct ZenTimings timestamps establish its observed export interval. A reading expires after three
intervals at the slower of export and polling, capped at 30 seconds from the provider timestamp. The first reading uses the
30-second bound. LHM has no provider clock and expires after three TMR intervals. A failed read clears the display immediately.
`REC` follows the writer from opening, through writing the header and
samples, to final sync or error. The two live dots return to hollow at suite end. The in-memory demo supplies simulated readings.

The main window shows CPU core average and hottest core where reported or calculable from a poll. Ryzen CCD or die/control
readings retain their own labels. Each DIMM keeps its provider identity. The recording retains the selected rails and timing
snapshot. GUI, collector and writer tests cover missing, stale and repeated readings, settings persistence and failed recording.
Hardware verification on the 5700X and 8600G and post-run plots remain follow-ups. [Setup and indicators](../../dist/docs/guide.md#memory-timings-temperatures-and-voltages) · [Intel core sensors](https://github.com/LibreHardwareMonitor/LibreHardwareMonitor/blob/v0.9.6/LibreHardwareMonitorLib/Hardware/Cpu/IntelCpu.cs#L304-L378) · [AMD CCD sensors](https://github.com/LibreHardwareMonitor/LibreHardwareMonitor/blob/v0.9.6/LibreHardwareMonitorLib/Hardware/Cpu/Amd17Cpu.cs#L298-L327)

## ZenTimings maintainer requests, refreshed 2026-12-02

### Discord draft for Ivan

> Hi Ivan, I maintain Test Memory R, an open-source Windows memory stability tester. Thanks to you and b1zya for Live Snapshot.
> We save the applied timings for each channel at run start, then line up DIMM temperatures and voltages with the first memory error.
> The per-channel detail already pays off. In one DDR4 comparison, `PHYRDL` changed on just one channel while all four primary timings stayed the same.
>
> Would you consider an opt-in, read-only local feed from the running ZenTimings app? We need the full snapshot once. Every two seconds
> after that we only need the latest `readings` from a completed refresh. A localhost HTTP endpoint serving those cached values would
> work well for us. Clients could poll without triggering another hardware read or requiring a file write.
>
> The details that matter to us are a refresh timestamp or sequence, stable DIMM and rail IDs with units, and a way to tell when DIMM
> discovery is ready. Then we can distinguish a sensor holding at 40 °C from a feed that stopped updating. Would HTTP fit your plans,
> or would you prefer a Windows named pipe or a small readings-only file? We can use the same JSON fields with any of those.
>
> A one-shot JSON export would also help people who only want startup timings. If the CPU temperature work in PR 109 lands, could
> Tctl/Tdie be included in `readings`? We credit ZenTimings as the source and would be happy to use your preferred attribution.
> [Test Memory R](https://github.com/jlpetz/Test-Memory-R)

### What to ask for first

1. **Let another app read ZenTimings' latest completed refresh.** LibreHardwareMonitor already serves current values on local HTTP.
   ZenTimings' builder already constructs `zentimings.snapshot` from cached data. The live writer periodically replaces a file
   containing the selected sections. Both the stable v142.713 and the v143.751 beta use this approach. The existing export and its
   per-channel timings are what made the TMR integration possible. [Snapshot export PR](https://github.com/irusanov/ZenTimings/pull/107) ·
   [Snapshot builder](https://github.com/irusanov/ZenTimings/blob/v143.751/WPF/Export/SnapshotBuilder.cs#L19-L37) ·
   [Live file writer](https://github.com/irusanov/ZenTimings/blob/v143.751/WPF/Export/LiveSnapshot.cs#L199-L249)
2. **Reuse the full snapshot at startup and just `readings` during a run.** An example would be `GET /v1/snapshot` for configuration
   and discovery, and `GET /v1/readings` for subsequent ticks. Enable the interface explicitly, bind HTTP to loopback, and publish
   the user's selected shareable sections with serials and raw dumps omitted. ZenTimings would publish one completed refresh for all
   readers. A conditional GET could return `304` when the client already has that refresh. If used, the ETag should change on each new
   refresh even when every temperature stays level, and a restart must be distinguishable from an unchanged sample. [HTTP conditional GET](https://www.rfc-editor.org/rfc/rfc9110.html#name-if-none-match)
3. **Document freshness, identity and discovery once.** Keep `readings.sampled_at` on the provider's clock. The beta emits whole
   UTC seconds. Fractional seconds or a refresh sequence would distinguish successive updates within a second. A stable module ID
   for the session, slot label where known, rail name, unit and nullable value let a client register its columns once. The beta
   initializes SPD and DIMM telemetry in the background, so a discovery-ready indication would distinguish a warming-up provider
   from a system with no supported DIMM sensors. Ask which schema changes are additive and which require a version bump.
   [Timestamp format](https://github.com/irusanov/ZenTimings/blob/v143.751/WPF/Export/SnapshotBuilder.cs#L237-L240) ·
   [Beta release notes](https://github.com/irusanov/ZenTimings/releases/tag/v143.751)

Across five saved 5700X and 8600G captures, the complete snapshot occupied **9.6–13.4 KiB** after compact JSON serialization.
The existing `readings` object occupied **1.0–1.2 KiB** under the same encoding (UTF-8, no indentation). Those are payload sizes.
They establish how much repeated data can be omitted. Runtime overhead under test load still needs measurement.

With today's file TMR could watch for replacements and reuse its parsed snapshot between writes. This would save rereads on our
side while leaving the rate of new observations tied to ZenTimings' file interval.
Loopback HTTP is our first choice because ordinary scripts can query it and TMR already has a local HTTP reader. A user-scoped,
local Windows named pipe can carry the same two responses without reserving a TCP port. Both consume the existing refresh cache.
The smallest file-based improvement would be a discoverable readings-only export alongside the one-time full snapshot. It keeps
atomic file replacement and still writes each refresh to disk. At one poll every two seconds, a latest-value response fits TMR's
recorder even if ZenTimings refreshes faster. [Windows named pipes](https://learn.microsoft.com/en-us/dotnet/standard/io/pipe-operations)

### Follow-ups from the original list

- **Unattended timings and discovery.** Ask about a supported one-shot capture that writes a shareable JSON snapshot and exits.
  This serves users who want timings once and then close ZenTimings. ZenTimings would own its usual elevation and driver lifecycle.
  A documented way to discover the user-selected file or endpoint would help portable installations. Ivan has already pointed
  library consumers to ZenStates-Core for memory configuration. A separate experimental one-shot CLI fork currently targets a
  specific 9950X3D and motherboard. [Ivan's library answer](https://github.com/irusanov/ZenTimings/issues/44#issuecomment-3910632736) ·
  [One-shot fork and supported platform](https://github.com/POEG1726/ZenTimings-Mod#what-the-mod-adds)
- **Sensor coverage.** The existing export already gives us per-DIMM temperatures, per-DIMM VDD/VDDQ/VPP where supported and power-table
  voltages. Ask if CPU Tctl/Tdie could appear in the exported readings when available. PR 109 proposes CPU/IOD temperatures in the UI
  and is open as of this review. [CPU temperature PR](https://github.com/irusanov/ZenTimings/pull/109) ·
  [DIMM telemetry](https://github.com/irusanov/ZenTimings/blob/v143.751/WPF/Export/SnapshotBuilder.cs#L821-L879)
- **Snapshot interpretation and comparison.** Keep the request for decoded DDR4 controller termination and drive-strength values
  (ohms or RZQ) alongside the raw codes. A view that opens and compares two saved JSON snapshots is still of interest. The beta
  already opens debug reports and TMR Compare already reports per-channel timing differences between runs.
  [Controller export](https://github.com/irusanov/ZenTimings/blob/v143.751/WPF/Export/SnapshotBuilder.cs#L681-L690) ·
  [Debug report viewer](https://github.com/irusanov/ZenTimings/blob/v143.751/WPF/MainWindow.xaml.cs#L2627-L2640)
- **Intel and credit.** Ask separately whether Intel timings fit the project or a sibling if hardware and maintainers become
  available. TMR identifies ZenTimings as the source and can follow Ivan's preferred attribution. Keep the first conversation
  focused on the read-only feed.

## Intel

- **ZenTimings covers AMD.** The first integration has no validated source of applied Intel timings. A future Intel provider would need
  verified coverage of the controller generations and fields it claims. The existing LibreHardwareMonitor reader can operate on Intel
  independently.
- **The access exists.** PawnIO's official signed modules (namazso/PawnIO.Modules, LGPL-2.1) include `IntelMCHBAR` (the memory
  controller's registers), `IntelMSR`, `IntelPCHThermal`, `SmbusI801` and `SmbusPIIX4` (the DIMMs' sensors) and `AMDFamily17`. A small
  overlay, SolidSnake1765/rtss-overlay-preset (no licence, so not to copy; October 2026), reads Intel 6th-14th gen running timings with
  `IntelMCHBAR`, decoded from Intel's public datasheets (vol. 2: 337345, 636761, 767626).
- **Routes**: Intel in ZenTimings as a contribution, asking the maintainer first (its Discussions), its name and core being AMD's; or
  TMR reading it itself through PawnIO, which reopens the settled no-driver decision (its trigger: ring-0 observability through a
  different driver), the owner's call. CPU-Z's command-line report (`-txt=`) is the fallback for the primaries.
- **Blocked either way on an Intel desktop**: a VM shows no memory controller, and each generation decodes differently.
