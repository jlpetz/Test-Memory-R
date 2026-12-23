# TODO 122: memory timings and temperatures with the run, from ZenTimings and LibreHardwareMonitor

## Why (the owner, 2026-11-06)

A keen overclocker wants it all in one place: the timings a run was made at, and the temperatures over the run against its errors, to
see whether heat rising in the DIMMs or the CPU lines up with the errors. TMR can't read either itself. A DIMM's temperature is a sensor
chip on the module, read over the SMBus; a CPU's is in its registers (MSRs on Intel, SMN on AMD); the running timings are the memory
controller's registers. All of it takes kernel mode, and TMR runs in user mode with no driver of its own (CLAUDE.md, the settled
decisions). Tools that ship a signed driver read it already; TMR takes it from them.

## Original scope (the owner, 2026-11-06)

- **Timings from ZenTimings, once, at the run's start** (AMD). It isn't needed while the tests run.
- **Temperatures from LibreHardwareMonitor, during the run**: the CPU's and each DIMM's, on Intel and AMD, the one extra app left
  running. ZenTimings' DIMM temperatures would duplicate it (the same sensor chip on the module), unless a check shows they differ.
- The owner ruled out proprietary HWiNFO. We had no known integration for HWMonitor.

## Provider decision and alternatives (2026-12-03)

Keep **ZenTimings for applied AMD timings** and **LibreHardwareMonitor (LHM) for live CPU and DIMM sensors on AMD and Intel**.
ZenTimings can also supply live DIMM temperatures and voltages independently. Our 5700X/DDR4 captures show a one-channel
`PHYRDL` change with identical primaries. The 8600G/DDR5 captures distinguish the two DIMMs' VDDQ readings. ZenTimings already
exports those distinctions. LHM supplies CPU temperatures and sensor IDs through its local HTTP server. Its SPD timings describe
the module's profiles. Applied Intel timings remain open. [ZenTimings](https://github.com/irusanov/ZenTimings) · [LibreHardwareMonitor](https://github.com/LibreHardwareMonitor/LibreHardwareMonitor)

Both projects have years of releases and usable Windows interfaces. Their maintainers handle registers, board quirks and driver
updates. TMR owns the readers and recording. Users who want every reading must configure two companions and keep the live
sources running. Bundling would reduce setup but give TMR responsibility for packaging and updating those components. We have no
game-specific anti-cheat compatibility evidence for any of these combinations. The run works with either companion or neither.
[ZenTimings releases](https://github.com/irusanov/ZenTimings/releases) · [LHM releases](https://github.com/LibreHardwareMonitor/LibreHardwareMonitor/releases) · [Companion setup](../../dist/docs/guide.md#memory-timings-temperatures-and-voltages)

| Candidate reviewed | What TMR could use | Gap and reason to revisit |
| --- | --- | --- |
| **CPU ZeeZ v1.1.0** (Rust, MIT or Apache-2.0) | The Windows CLI already exports a JSON report, lists sensor IDs with `-sensors`, and writes a one-second sensor CSV with `-log`. It reports CPU and DIMM temperatures and supported voltage rails through PawnIO. | The AMD reader counts active channels but decodes timings from the **first**. It includes `tREFI` and `tRFC`. Its released decoder has no `tPHYRDL` field. Its hardware reference is a 7900X. It also has a Windows Intel MCHBAR decoder for Skylake through Arrow Lake. Upstream reports build and CI coverage for Intel and is still seeking hardware verification. The sensor CLI and Intel timings are independent trial candidates. For an AMD timing replacement, look for a per-channel export that reproduces the 5700X change. [Project and CLI](https://github.com/joaoregis/cpuzeez/tree/v1.1.0#usage) · [AMD decoder](https://github.com/joaoregis/cpuzeez/blob/v1.1.0/src/chipset.rs#L412-L471) · [Intel coverage](https://github.com/joaoregis/cpuzeez/blob/v1.1.0/README.md#feature-coverage) |
| **NWinfo v1.6.7** (Win32/C, Unlicense for NWinfo itself) | The JSON CLI can select its built-in `IMC`, `CPU`, `DIMM` and `ZEN` providers. The project documents DDR4/DDR5 thermal sensors and CPU voltages. It can also load LHM with additional DLLs. | Its exported controller timings are `tCL`, `tRCD`, `tRP`, `tRAS` and `tRC`. That leaves `tREFI`, `tRFC` and `tPHYRDL` unavailable through that interface. Its multi-year release history and working CLI make it worth testing for extra sensors or Intel primaries. Check the actual rails and sustained sampling cost on the target board. [Project](https://a1ive.github.io/nwinfo/) · [CLI and providers](https://a1ive.github.io/nwinfo/docs/) · [Exported timing fields](https://github.com/a1ive/nwinfo/blob/v1.6.7/libnw/sensor/imc.c#L805-L822) |
| **Roch Viewer v1.1.2** (Rust, GPL-3.0) | Its AMD decoder really does expose `tPHYRDL`, `tREFI` and `tRFC` per channel. It also supports Intel LGA1700/1851 timings and reports temperatures and DDR5 PMIC rails on supported hardware. | The AMD profile accepts desktop Ryzen 9000 and experimental 7000. Both the AM4 **5700X** and Phoenix **8600G** are excluded. Windows has a manual text dump. The JSON `dump` command is compiled for Linux. Windows register reads use the separately supplied InpOutx64 driver, which upstream describes as unmaintained and persistent. A Windows export would make a useful Intel trial. Broader AMD support is a separate requirement for replacing ZenTimings. [Project and platforms](https://github.com/1xroch/Roch-Viewer/tree/v1.1.2) · [AMD platform check](https://github.com/1xroch/Roch-Viewer/blob/v1.1.2/crates/rochviewer/src/platform_profiles.rs#L70-L104) · [Decoded fields](https://github.com/1xroch/Roch-Viewer/blob/v1.1.2/crates/rochviewer/src/amd/timings.rs#L375-L404) · [CLI platform selection](https://github.com/1xroch/Roch-Viewer/blob/v1.1.2/crates/roch-viewer-app/src/main.rs#L23-L38) · [Windows driver and dump](https://github.com/1xroch/Roch-Viewer/blob/v1.1.2/docs/reference.md) |

CPU ZeeZ and Roch Viewer both shipped Windows releases in November 2026. Their public repositories date from October and August
2026 respectively. NWinfo's dates to 2021. On a future review, look for releases that address reported hardware or export issues
and a maintainer-supported way to obtain readings unattended. A source that adds Intel timings or one useful rail can complement
the current pair. To consider a full replacement, compare both channels on the 5700X and 8600G, identify each DIMM and measured
rail, and check timestamps, gaps and polling cost through a run. Board sensors are a secondary interest. The owner prioritises
CPU and DIMMs. Upstream interest in the missing features is unconfirmed. [CPU ZeeZ history](https://api.github.com/repos/joaoregis/cpuzeez) · [Roch Viewer history](https://api.github.com/repos/1xroch/Roch-Viewer) · [NWinfo history](https://api.github.com/repos/a1ive/nwinfo)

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
- TMR reads `/data.json` on `127.0.0.1:8085` without a login. Upstream added an explicit loopback-only listener option
  after v0.9.6. The [connected apps guide](../../dist/docs/connected-apps.md#minimum-versions) records the first compatible
  versions and how to configure the listener on a given build.

## Gap analysis against contributor PR 1

The comparison covers PrimeBuild-pc's hardware-reading changes at PR head `bc320fc` and TMR's implementation through `774a980`.
The contributor established that both companions can be consumed read-only, that a missing companion need not prevent a test,
and that an optional startup reading belongs in results. TMR keeps those choices, ZenTimings' source-time freshness check and
bounded loopback reads. The first GUI patch searched display text for up to four temperatures. The PR head used the narrower
reader described below. [PR #1](https://github.com/jlpetz/Test-Memory-R/pull/1) · [First window patch](https://github.com/jlpetz/Test-Memory-R/pull/1/commits/daa18c2865164727b2a7f4b7823515665a46b295) · [PR head reader](https://github.com/PrimeBuild-pc/Test-Memory-R/blob/bc320fc1a3dcabfc3dc41812d9942c66e886edf1/src/external.rs)

| Surface | Contributor PR | TMR at the first review (`774a980`) |
| --- | --- | --- |
| Installation and controls | GUI download action and `--get-readings [--launch]` fetch pinned, hash-checked archives. Setup is staged and locked. Elevated TMR refuses to fetch or launch. `TMR_TIMINGS` selects the snapshot. | Users install and start companions themselves. **Settings → Integrations** saves discovery, three independent inputs, a snapshot path and interval for GUI and CLI. Existing PR installations can point **Choose** at the same file. The PR offered easier first setup. Its later launches trusted the presence of the extracted EXE. TMR avoids owning that installation and update path. [PR installer](https://github.com/PrimeBuild-pc/Test-Memory-R/blob/bc320fc1a3dcabfc3dc41812d9942c66e886edf1/src/companions.rs) · [TMR setup](../../dist/docs/guide.md#memory-timings-temperatures-and-voltages) |
| Interface to the companions | ZenTimings Live Snapshot file plus LHM's `127.0.0.1:8085/data.json`, each capped at 1 MiB. The HTTP request has a 200 ms budget. The Zen file must report a fresh timestamp and `stale=false`. | Same file format and HTTP endpoint. TMR checks Zen's schema and accepts a startup timings snapshot only with serials and raw dumps omitted. LHM sensor IDs and units identify which values TMR can record. LHM supplies no device refresh timestamp, so a successful poll proves that the server answered. [TMR Zen reader](../../src/hardware/zen.rs) · [LHM reader](../../src/hardware/libre.rs) |
| Timing and voltage coverage | The saved timings string holds first-channel `CL-RCD-RP-RAS`. The final reader takes the warmest Zen DIMM temperature, preferring each module's SPD hub reading, or falls back to LHM's maximum. **It does not read voltages or CPU temperatures.** | TMR captures all exported timing fields for each channel. It keeps separate source and module IDs for DIMM temperatures, CPU thermal sensors, supported AMD core/SoC rails and exported DIMM VDD/VDDQ/VPP. Both sources can report the same module. Provider labels preserve the evidence until physical slot identity is verified. [PR reader](https://github.com/PrimeBuild-pc/Test-Memory-R/blob/bc320fc1a3dcabfc3dc41812d9942c66e886edf1/src/external.rs#L24-L85) · [TMR sensor tests](../../src/hardware/tests.rs) |
| Acquisition and GUI/CLI | The runner reads both sources sequentially for the startup result. The ordinary CLI ticker has no sensor display. The GUI separately reads in the background at launch and during tests or calibration, every 2 s with data or 15 s without. The GUI shows a short timing and temperature line. | Enabled readers get one shared 500 ms discovery window. During a suite an engine collector polls them concurrently, publishes cached observations for both frontends and queues rows for a separate disk writer. The GUI shows CPU/DIMM temperatures and separate indicators for recording and each feed. The interactive CLI displays cached source lines. The PR could pick up a companion started mid-test and refresh during standalone calibration. TMR freezes columns at startup and retries registered feeds. Since 0.1.3, standalone calibration has also gained its own recording with the same fixed columns. [PR window](https://github.com/PrimeBuild-pc/Test-Memory-R/blob/bc320fc1a3dcabfc3dc41812d9942c66e886edf1/crates/tmr-gui/src/window.rs#L298-L337) · [TMR collector](../../src/hardware/collector.rs) · [CLI ticker](../../crates/tmr-cli/src/render/mod.rs) |
| Results, comparison and analysis | Optional `external` contains `line`, `timings` and `dimm_c`. Compare checks the primary strings when both are present. One startup maximum and a last-known GUI line cannot reconstruct a sensor trace. | Results expose optional `zen_timings`, per-source `sensors` extrema and `failed_checks` summaries. Compare reports changes by channel and timing alongside step throughput and median latency where measured. With live history enabled, JSONL v3 registers sensor IDs and units in its header, then writes an ordered `values` array and feed clocks per tick. Missing samples stay `null`. Failed-check events between ticks let `tools/first_error_readings.py` bracket the first error. These records take more space and reader code. A voltage spike between two source refreshes can still go unobserved. [TMR results](../../src/results.rs) · [Recorder](../../src/live_history.rs) · [First-error reader](../../tools/first_error_readings.py) |

The PR also showed its last saved sensor and timing line in the interrupted-run dialog. TMR's recovery dialog shows the last
recorded test position and error counts. To inspect temperatures from an interrupted run, open its JSONL if recording was enabled.
[PR recovery dialog](https://github.com/PrimeBuild-pc/Test-Memory-R/blob/bc320fc1a3dcabfc3dc41812d9942c66e886edf1/crates/tmr-gui/src/window.rs#L1657-L1673) · [TMR recovery](../../crates/tmr-gui/src/recovery.rs)

As of 21 December, [PR #1](https://github.com/jlpetz/Test-Memory-R/pull/1) remains open at `bc320fc`.
Users install the companions using the [setup guide](../../dist/docs/connected-apps.md), and **Start with TMR** can launch them. Recording deliberately
fixes its columns at discovery and resumes a registered feed on reconnect. Each recorded standalone calibration gets its own file.
The analyser shows individual sensor histories. The proposed last three samples for an unexpected shutdown remain in
[TODO 140](140-flight-recorder-preview.md#recovery-after-an-unexpected-shutdown).

**Compatibility and extension.** Older ordinary results still load when the new optional fields are absent. A tool written for the
PR's `external.dimm_c` needs to select a source and sensor from the new results or recording. TMR does not convert the experimental
`external` object, whose maximum carried no module ID. At the Rust API, the PR's `external_sample()` and `external_line()` did I/O
on demand. TMR's run frontends use `ProgressTracker::hardware_view()` and `hardware_lines()` to read the cache. Sensor IDs, units,
feed clocks and nullable values already generalise to another source. A third live provider needs an adapter, explicit source routing in the collector and temperature display,
and an entry in the idle preview, settings and badges. The existing routing assumes every non-Zen source is LHM. An Intel timings
provider also needs a provider-aware snapshot and comparison path alongside the current Zen-specific result. [PR exports](https://github.com/PrimeBuild-pc/Test-Memory-R/blob/bc320fc1a3dcabfc3dc41812d9942c66e886edf1/src/lib.rs#L60) · [TMR progress API](../../src/progress.rs) · [Provider registration](../../src/hardware/collector.rs)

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
   each exposed CCD and each DIMM's live temperature. The original design marked the source unavailable on loss and retried
   every 15 s. The [8600G recordings](#hardware-captures-before-the-preview) led to the shorter retry for registered sources. Follow the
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
The first GUI recording preview is proposed for 0.1.4. [TODO 140](140-flight-recorder-preview.md) covers opening a file and finding
the first error in context. Longer-run analyses follow once representative recordings exist.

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

### Light and Full collection in 0.1.7

Light preserves the previous live channels. Full admits numeric sensors from the same published ZenTimings snapshot or pipe batch
and LHM tree. Choosing Full changes TMR’s decoding and storage. The provider requests, refresh intervals and startup timing capture
are the same in both profiles. The header records the choice in `sensor_scope`. Its ordered sensor columns are fixed for that run.

| 48 hours of uncompressed JSONL | 1-second interval | 2-second interval | 5-second interval |
|---|---:|---:|---:|
| Light, based on two recorded Ryzen runs | 239–244 MiB | 120–122 MiB | 48–49 MiB |
| Full, 66 ZenTimings + 203 LHM channels on the Ryzen 5 8600G | 562 MiB | 281 MiB | 112 MiB |

The Light estimates use the mean complete sample size from the 21 December shakedown. Daddy-Petz had 18 columns and Petz007
had 21. The Full estimate combines Petz007’s 18 December LHM HTTP tree and 20 December ZenTimings pipe snapshot with mean
non-value sample overhead from its 21 December run. Passing the saved snapshots through the production Full decoders yielded
a 2,115-byte JSON values array, including missing values. At one sample every two seconds, the estimate is
`(1,293 + 2,115) × 86,400 / 1,048,576 ≈ 281 MiB`. The earlier estimate using the unconverted provider values was 278 MiB.
The 5700X ZenTimings snapshot yielded 53 channels, including seven fans. A matching full LHM tree was unavailable for that host.
These estimates exclude one-time header and error-event bytes. Actual sensor counts, numeric precision and workload diagnostics vary.

Each file contains one run. Recovery can identify individual samples by their run ID, even in older headerless segments.
In the 2,588-sample 5700X file the sample IDs used 113,872 bytes (2.96% of the raw file). Omitting them saved 548 bytes
after gzip compression at level 6. The v3 format retains the IDs.

### Discovery

The owner chose a fixed catalog for each run. During setup two independent readers discover the enabled companions together,
with a shared deadline of 500 ms before the suite clock starts. The collector registers each supported provider ID, including a
reported sensor with a null value. Ambiguous duplicate IDs are omitted. A readable stale ZenTimings file can describe columns.
Its values stay null and its reader is released for the rest of that run.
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
At the 720-DIP minimum width, `Notify` and `Rec` sit beside the gauges with `ZT-T`, `ZT-S` and `LHM` underneath.
Between runs, `Rec` and the three feeds toggle their saved preferences. The feed toggles follow the auto-detection master.
During a run, `Notify` can mute alerts and the other dots show the active session. `Rec` tracks the JSONL writer from opening
through final sync or failure, even with no sensors. A solid blue dot means armed or opening, a hollow grey ring means off, green
means writing and red means the writer failed. The on and off marks have the same diameter.
`ZT-T` shows readiness before the suite, then the result of capture and the primary timing line on hover. `ZT-S` and `LHM`
follow usable data. Two distinct ZenTimings timestamps establish its observed export interval. A reading expires after three
intervals at the slower of export and polling, capped at 30 seconds from the provider timestamp. The first reading uses the
30-second bound. LHM has no provider clock and expires after three TMR intervals. A failed read clears the display immediately.
With live history off, the GUI can still show CPU and DIMM temperatures. At Stop or completion the live feed dots retain their
status at suite end. Fresh feeds stay green or amber according to their observed cadence, unavailable or stale feeds stay red,
and disabled feeds stay hollow. The tooltip describes that final observation. Time spent viewing the result does not age it.
On Start and Run again, an enabled feed last seen as unavailable or delayed stays red through setup. The first discovery
result for the new suite takes over. Each run starts with fresh timings and temperature readings.
The in-memory demo supplies simulated readings.

The main window shows CPU core average and hottest core where reported or calculable from a poll. Ryzen CCD or die/control
readings retain their own labels. Each DIMM keeps its provider identity. The recording retains the selected rails and timing
snapshot. GUI, collector and writer tests cover missing, stale and repeated readings, settings persistence and failed recording.
The 8600G ZenTimings runs are recorded below. The 5700X and live LHM checks are still open. [Setup and indicators](../../dist/docs/guide.md#memory-timings-temperatures-and-voltages) · [Intel core sensors](https://github.com/LibreHardwareMonitor/LibreHardwareMonitor/blob/v0.9.6/LibreHardwareMonitorLib/Hardware/Cpu/IntelCpu.cs#L304-L378) · [AMD CCD sensors](https://github.com/LibreHardwareMonitor/LibreHardwareMonitor/blob/v0.9.6/LibreHardwareMonitorLib/Hardware/Cpu/Amd17Cpu.cs#L298-L327)

## Hardware captures before the preview

On 2026-12-17 the owner prioritised trying the shipped recorder on real hardware before building TODO 140.
The first retained GUI recording had 165 consecutive v3 samples in 328.561 s. Its median sample spacing was 2.001 s at a
configured 2 s. The last row had `ended: true` and zero errors. Both providers reported `unavailable` during discovery,
so the header had zero sensor columns and no startup timings. The JSONL, log and result have the same run ID.
The three files are under `../baselines/2026-12-17-flight-recorder/recorder-only/` relative to the checkout.
On 2026-12-18 the 8600G completed one performance cycle (26 steps) and one stability cycle (13 steps) under WinRM,
using the existing main release build `0bb5f02`, six cores and 6 GiB. Both exited 0 with zero test, seal or WHEA errors.
Each recording saved the startup timings once. On both channels, 90 of 93 decoded fields matched the owner's manual
export exactly. The three differences were measured frequency and the two nanosecond values derived from it. Ten of
15 registered ZenTimings columns supplied numbers, including both DIMM SPD-hub temperatures. LHM was unavailable.

| Plan | Recorder rows | New ZenTimings timestamps | Repeated | No observation during load | A1 / B1 peak |
| --- | ---: | ---: | ---: | ---: | --- |
| Performance | 153 | 77 | 75 | 0 | 46.50 / 47.75 °C |
| Stability | 138 | 63 | 58 | 16 | 55.25 / 58.75 °C |

Each total includes a final row without a poll. TMR's median row spacing was 2.008 s in both runs. TMR polling,
ZenTimings auto-refresh and live export were all set to 2 s. Every observed timestamp change in performance was 4 s.
After TMR exited, five consecutive file versions also had timestamps 4 s apart when checked directly every 250 ms.
ZenTimings v143.791 attempts DDR5 telemetry reads on accepted Auto Refresh ticks, with a minimum interval of half
the configured refresh period. Its snapshot writer separately checks whether the full configured write interval has
elapsed at the start of the tick, then records its write tick after refresh. Two equal 2 s settings can therefore
publish on alternate ticks. The owner lowered only the export minimum to 1 s. At idle, 23 successive file versions
had a median interval of 1.999 s. In matched 12-thread high-priority runs, the median file publication interval fell
from 3.982 s to 2.011 s. TMR went from 24 first reads and 23 repeats to 47 first reads and no repeats. The 47 new
files in the second recording window gave 46 complete intervals, with a maximum of 2.893 s. These are publication
times. The individual sensor chips' conversion times are not supplied.
[Hardware tick](https://github.com/irusanov/ZenTimings/blob/v143.791/WPF/MainWindow.xaml.cs#L1365-L1380) · [DDR5 reads](https://github.com/irusanov/ZenStates-Core/blob/aeeabc00b48456e0bf4013667a542c2352ffec58/Hardware/DRAM/MemoryConfig.cs#L754-L829) · [Export eligibility](https://github.com/irusanov/ZenTimings/blob/v143.791/WPF/Export/LiveSnapshot.cs#L122-L159)
In stability, two gaps of about 18 s each began with an unsuccessful request. TMR's 15 s retry delay suppressed the
next seven polls each time. TMR's row sequence stayed continuous and all ten sensors resumed in their original columns.
The target file's NTFS rename and close records show that it was replaced about every 4 s through both gaps.
For each first miss, the TMR row time fell between rename-old and close, within replacement windows lasting 6 and 10 ms.
A transient read failure during replacement is the leading explanation for those two misses. The 0.1.3 recording omits
the operation and OS error. The 15 s delay came from the contributor's GUI discovery loop, which avoided timing out
on a closed port on every tick. The original design adopted that interval before the collector froze its columns at startup.
Main now retries registered sources after one, two and at most three polling intervals. On a readable response the delay
resets. The default run log records the first missed request and recovery. A failed ZenTimings file operation identifies
the stage and Windows error where available. A reader deadline or full queue gets its own reason. Subsequent failed
attempts appear at debug level. [Original rationale](https://github.com/PrimeBuild-pc/Test-Memory-R/blob/bc320fc1a3dcabfc3dc41812d9942c66e886edf1/crates/tmr-gui/src/window.rs#L322-L329)

Sample age is TMR's UTC time after reading and parsing minus ZenTimings' whole-second `readings.sampled_at`.
The largest apparent age, 4.733 s, was a successful repeat read about 15 ms before the next file reached the live name.
The paired files, target-file journal extract, manual reference, plot and report are under `../baselines/2026-12-18-flight-recorder/`.

Five matched 8600G runs at `b483b7c` used Mem-PageExchange, Mem-MovingInv and Mem-ModuloX, 30 s each.
Four compared six physical cores and all twelve logical CPUs at normal and high priority with 12 GiB allocated.
The fifth used all twelve at high priority and reserved 2 GiB from available RAM. TMR obtained 23.8125 GiB,
and the Windows sampler observed a minimum of 2.73 GiB available. All allocations used 1 GiB and 2 MiB pages.
All five runs passed. Each recorded ZenTimings through the workload with no missing TMR sequence number or failed
poll transition. Across runs, file publication medians were 3.982–4.023 s. The Windows load sampler took up to
14.057 s to produce its first CPU figure on twelve threads at high priority. TMR applies the worker priority to
its collector and provider readers. The Windows load sampler, disk writer and external ZenTimings process have
their own scheduling. These runs support retaining the existing priorities on this setup.

The 8600G completed a performance cycle and a stability cycle at each of two loads with LHM alone on 2026-12-18.
LHM Windows Forms `0.9.7-pre795` supplied CPU Tctl/Tdie, two DIMM temperatures and two CPU SVI voltage readings
to TMR. Both voltage channels stayed at 1.55 V throughout, so their interpretation on Phoenix remains unverified.
LHM's raw JSON also exposed VDD, VDDQ, VPP, VIN, two VOut rails and power per DIMM. TMR's LHM reader omits those IDs.
On this MSI PRO A620M-E, both hubs reported temperatures. LHM DIMM #0 and #2 correspond to SPD addresses 0x50 and 0x52.
The earlier ZenTimings A1/B1 sensor labels followed enumeration order. Both APOB tables list sockets A1 and B1 but give
address 0x00 for each, leaving their mapping to the two hubs unverified. TMR now uses DIMM #0 and #2 for address-only labels.
The higher-temperature channel was #2 in all 140 paired observations of the high-load stability capture on 18 December.
Its peak was 63.75 °C, against 59.50 °C on #0. [Paired observations](../../../baselines/2026-12-18-flight-recorder/petz007/lhm-only/stability-high/TMR_2026-12-18_11-32-26.live.jsonl)
[Lab diagnostics](../../../baselines/2026-12-19-zen-integration/slot-topology-diagnostics/REPORT.md) · [LHM hardware IDs](https://github.com/LibreHardwareMonitor/LibreHardwareMonitor/blob/825536d1f9fbee053c1bd93a3f43dc3d562bcf88/LibreHardwareMonitorLib/Hardware/Memory/DimmMemory.cs#L32-L35) · [Controller slot numbering](https://github.com/Blacktempel/BlackSharp.Hardware/blob/8aa8767c6ba6ae57b966498a82d048848ea8e448/BlackSharp.Hardware.Memory/Reading/MemoryReader.cs#L304-L330)
At six cores, normal priority and 6 GiB, all 286 workload rows held five numeric readings. At twelve logical CPUs,
high priority and 12 GiB, LHM readings were missing from two of 152 performance workload samples and five of 144 stability workload samples.
Every miss recovered on the next tick. The failed HTTP polls took 199.93–223.64 ms against a 200 ms I/O budget.
All 590 recorder rows retained their sequence. All four runs passed with zero test, seal or WHEA errors.
The private flight-recorder baseline holds the recordings, raw sensor inventory and temperature plot under `lhm-only/`.

On the signed-out 5700X/DDR4 machine, LHM showed all four DIMM temperatures on one launch. Another launch supplied CPU
readings at 14.7 s but still had no numeric DIMM temperatures after 75 s. A direct probe using the deployed LHM library and
the existing PawnIO driver reproduced the omission after over 20 minutes idle, with TMR and the web server absent. Windows
reported four DDR4 sticks. BlackSharp returned `slots=0, type=Other, complete=False` during memory discovery. Only the
total and virtual memory nodes existed on the following 61 updates. This places the observed failure before DIMM objects
or temperature channels are created. A second trace showed both controllers opened and four addresses returned
unrecognised SPD headers. A later hardware trace confirmed that SPD page 1 was still selected. Adding receive-byte
support to LHM's PawnIO transport let BlackSharp recover page 0 and expose all four temperatures on the same boot.
[DDR4 discovery investigation](147-lhm-ddr4-dimm-discovery.md)

At this revision LHM asks BlackSharp to discover DIMMs when it creates the memory group. Polling updates existing nodes.
The preceding implementation retried when it found no SPD accessor. That older condition would not cover a detected DIMM
with no temperature reading. [LHM memory group](https://github.com/LibreHardwareMonitor/LibreHardwareMonitor/blob/825536d1f9fbee053c1bd93a3f43dc3d562bcf88/LibreHardwareMonitorLib/Hardware/Memory/MemoryGroup.cs#L31-L51) · [Earlier retry condition](https://github.com/LibreHardwareMonitor/LibreHardwareMonitor/blob/9e2d677cefff5c614ecc38da88fbc447eb478e2a/LibreHardwareMonitorLib/Hardware/Memory/MemoryGroup.cs#L97-L174) · [BlackSharp discovery](https://github.com/Blacktempel/BlackSharp.Hardware/blob/8aa8767c6ba6ae57b966498a82d048848ea8e448/BlackSharp.Hardware.Memory/Reading/MemoryReader.cs#L245-L258)

With both providers running on the 8600G, full performance and stability cycles at medium and high load captured
startup timings and 20 sensor columns. Both readers succeeded on all 286 medium-load workload polls. At high load,
LHM succeeded on 119 of 146 attempts in performance and 102 of 137 in stability. Of the 62 failures, 54 occurred
while reading HTTP headers and eight while reading the body. The 95th percentile of successful HTTP durations
reached 174 and 181 ms respectively against the 200 ms budget. ZenTimings had eight file-open failures across
the two high runs. All eight reported Windows error 2 (file not found) and recovered at the next poll. These are
observed errors from this campaign. The earlier two 18 s gaps have no recorded Windows error code. The two LHM
CPU voltage readings again stayed at 1.55 V. All four runs passed and the recorder sequences stayed continuous.
Across the four suites each mapped DIMM had 471 simultaneous numeric observations across the two providers. For both
A1 and B1 the median temperature difference was 0.00 °C in each suite and the greatest absolute difference was 0.25 °C.

### Diagnosing the longest LHM gaps on the 8600G

The 13.947 s performance gap and 14.130 s stability gap each contained three HTTP header failures and three recorder
ticks skipped by TMR's retry delay. In the stability run, LHM's update sequence advanced from 1164 to 1175 in 13.890 s
of provider time. In performance it advanced from 869 to 883 in 14.240 s. TMR dispatched all six requests, each reader
started within 78 µs, and ZenTimings answered on every tick in both windows. All six failures took 205–215 ms
against the 200 ms socket budget. In each gap Windows reported socket timeout 10060 for the first failure. Across both
full runs, logs confirmed 49 timeouts out of 62 HTTP failures. For the other 13, the recording supplies the failure stage
and elapsed time. No poll hit the shared 500 ms collector deadline in either gap.

We repeated three 30-second stability steps with 12 pinned workers, a 12 GiB target, seed 122 and TMR polling both
feeds every two seconds. With high-priority workers and LHM at Normal, its three temperature columns were filled on 70/90
eligible ticks at 200 ms (70/87 HTTP attempts) and 83/90 at 400 ms (83/89 attempts). The longer budget admitted 17
successful responses over 200 ms. Both budgets still produced an eight-second gap. Two further 200 ms runs changed
one priority at a time. Normal TMR workers yielded 44/44 eligible ticks and High workers with LHM at Above Normal
yielded 45/45. These two runs averaged 55.76 and 55.78 GiB/s against 55.80–55.87 GiB/s in the two High/Normal
controls. The provider's sequence still advanced more slowly in the Above Normal run, so delivery and hardware
refresh cadence should be measured separately.

The first change gave LHM a 400 ms HTTP budget inside the shared 500 ms deadline. When a registered LHM feed times out
reading headers or a body, the next attempt stays on the normal tick for the first three consecutive misses.
Continued failure backs off to the existing cap. The optional `lhm_poll.timed_out` records a confirmed timeout even
when the log suppresses the repeated message. Discovery still freezes the catalog and the collector drops late replies.

**Choosing the runtime budget.** The 400 ms comparison held the existing 500 ms outer deadline fixed to isolate one
variable. That outer deadline also bounds startup discovery and idle GUI previews. The recorder sets its next tick
at the beginning of each sample. It sends one request per eligible feed and waits only the time remaining until
the next tick. The inner-to-outer margin allows for reader scheduling and parsing. A slow LHM response
can therefore delay a row containing an already-available ZenTimings reading, and a stop may wait for that capture.
The memory workers continue independently. [Recorder scheduling](../../src/live_history.rs) · [Collector](../../src/hardware/collector.rs)

We selected **800 ms for HTTP and 900 ms to collect a registered LHM response during a run** for the next comparison. An
independent long-timeout client on the 8600G completed three high-load requests in 489, 640 and 698 ms.
TMR's own failed 400 ms reads have unknown completion times. At a one-second interval, a 900 ms outer deadline
leaves a nominal 100 ms before the next tick. Windows scheduling can still run late. The collector anchors both runtime
deadlines to the start of the tick and discards late results. ZenTimings keeps its own 500 ms limit. LHM discovery allows
400 ms from when the reader begins and accepts results within 500 ms of starting discovery. The JSONL header records the limits.
In a local one-second trial using TMR's HTTP reader and collector, a loopback server deliberately delayed the first
response byte by 650, 698 or 1,100 ms. The 800/900 ms pair captured the 650 and 698 ms replies on their original
ticks. The 400/500 ms pair timed out on both. Neither captured the 1,100 ms reply. On this idle machine tick starts
stayed 1,000.0–1,000.6 ms apart. When the server continued working after a client timeout, it briefly had two active
handlers. TMR associated each successful reply with the right request. An injected reader delay after HTTP completion
also confirmed that waiting nearly 900 ms delays the whole row, including a ready ZenTimings sample.
[Recorder scheduling](../../src/live_history.rs) · [LHM transport](../../src/hardware/libre.rs)

Using the 400 ms build with the previous retry schedule and LHM at Above Normal, all 153 eligible ticks in the
full high performance plan contained the CPU die and both DIMM temperatures. The longest gap was 2.038 s and the
successful HTTP p95 was 36.83 ms. The full stability run froze at the desktop and Windows later recorded an unclean
restart with bugcheck code zero. The recovered recording contained 37 consecutive samples through 73.117 s, during
Mem-PageExchange, and an in-progress result checkpoint. LHM returned the CPU and both DIMM temperatures on 35/36
workload polls. The final poll failed while reading headers at 411.886 ms. The recorded test, seal and WHEA error
counts were zero through the last complete row. The freeze has no established cause or incident dump. The private
`petz007/lhm-reliability` archive holds these receipts. The subsequent one-second runs exercised the new retry policy.
[User guidance](../../dist/docs/connected-apps.md#keeping-temperatures-current-under-cpu-load)

**One-second polling with a registered LHM feed.** Eight short runs compared `0fee28f` (400/500 ms) and `819da86`
(800/900 ms). Each ran Mem-PageExchange, Mem-MovingInv and Mem-ModuloX with 12 High workers, a 12 GiB allocation,
and both providers registered. Both LHM process priorities ran twice with each budget, with the old build before and
after the new build at each priority. The same LHM process and fixed library served all eight runs. Each allocated
5 GiB in huge pages and 7 GiB in large pages. Median reported system CPU utilisation was 100% in every run. Eligible
ticks exclude discovery and empty terminal frames. The 400 ms Normal group includes one successful final-seal poll.

| HTTP / reader | LHM process | CPU and both DIMMs / eligible ticks | Header timeouts | HTTP p95, successful | Longest successful-read gap | Mean workload throughput |
|---|---|---:|---:|---:|---:|---:|
| 400/500 ms | Normal | 175/182 | 7 | 271 ms | 2.149 s | 55.96 GiB/s |
| 800/900 ms | Normal | 178/182 | 4 | 542 ms | 2.365 s | 56.02 GiB/s |
| 400/500 ms | Above normal | 180/180 | 0 | 49 ms | 1.305 s | 55.82 GiB/s |
| 800/900 ms | Above normal | 180/180 | 0 | 42 ms | 1.259 s | 55.93 GiB/s |

The 800 ms budget admitted 13 successful responses over 400 ms at Normal priority, including 12 over 500 ms.
Successful-response percentiles exclude timed-out requests. The slower replies now included can raise this percentile.
TMR attempted every eligible LHM tick. All eleven misses were confirmed HTTP header timeouts. No attempt hit the outer
collector deadline and the longest interval between consecutive dispatches was 1.044 s. All eight workloads passed.
ZenTimings answered 711/724 polls and reported 13 file-open failures. The wider LHM window reduced the missing count on
this host. Raising LHM priority gave the most consistent delivery with all logical CPUs busy. The raw JSONL, logs and
per-run settings are saved in the [private crossover report](../../../baselines/2026-12-18-flight-recorder/petz007/lhm-800ms/one-second-crossover/REPORT.md).

Of 713 complete LHM samples, 328 carried a timestamp identifying a single hardware pass. Their median age at TMR's
observation was 384 ms, p95 was 834 ms and the oldest was 1.595 s. All came from one LHM process instance. One stamped
sequence repeated within a run. Average completed hardware-update periods across the runs ranged from 1.31 to 1.47 s
despite LHM's 1 s setting. The other 385 numeric samples have unknown batch age. A complete recorder row establishes
delivery. Its temperatures can have individual hardware cadences. [Per-run refresh ages](../../../baselines/2026-12-18-flight-recorder/petz007/lhm-800ms/one-second-crossover/REFRESH-AGE.md)

A ninth run used the 800/900 ms build, Normal-priority LHM and a separately instrumented copy of its Windows Forms
server with the same sensor library. All 90 requests during the three workload steps matched one server record each.
The final seal supplied one more successful poll. Two consecutive workload requests
timed out waiting for headers during Mem-PageExchange. The first reached managed LHM code 2 ms after dispatch, then
waited 107 ms for its handler and spent 873 ms of wall time building the sensor tree. TMR timed out at 816 ms, before
the server attempted its write. The next request reached the managed accept callback 835 ms after dispatch, about 19 ms
after TMR's read timed out. Each later write reported Windows error 64. Two successful reads took 600 and 715 ms, of
which 482 and 640 ms elapsed serialising the tree. TMR's reader scheduling delay stayed below 0.13 ms. These phase
times include time waiting to run. The trace cannot split pre-accept delay among the client, HTTP.sys and the managed
continuation. [Phase-by-phase trace](../../../baselines/2026-12-18-flight-recorder/petz007/lhm-800ms/one-second-trace/SERVER-PHASES.md)

### Measuring collection cost

The explicit `test=Sleep` step kept the normal recorder running while one worker slept for 30 s. With both providers
already running, six trials in forward and reverse order measured process counters over the middle 26 s. TMR consumed
zero measurable CPU ticks with feeds and recording off. Reading the two feeds with recording off or on cost one
15.625 ms Windows accounting tick in each trial (0.060% of one logical CPU). Recording added roughly 16 KiB of
logical writes. In a separate matched comparison, six workers ran Mem-MovingInv at normal priority over 6 GiB for
30 s. Mean throughput across two trials was 63.96 GiB/s with feeds off, 64.09 with feeds on and 63.81 with recording
also on. The 0.23% difference between recording and feeds off was smaller than the 0.38% spread between recorded repeats.

On 20 December both signed-out AMD hosts captured ZenTimings timings once with **ZT-S** off. LHM supplied CPU and all
DIMM temperatures on 29/29 workload polls per host. The lab script kept ZenTimings open. Closing it after the header
is written remains a separate check. The following procedure also covers a controlled timing change with paired saved results.
[Two-host builds and recordings](148-zentimings-upstream-integration.md#signed-out-verification-on-both-amd-hosts)

On 21 December, the saved Petz007 results at DDR5-6000 and DDR5-5600 each matched their separate ZenTimings preflight
on all 93 exported timing fields per controller. At 6000 the recorded RDWR values were 21 and 20 on DCT0 and DCT1.
At 5600 both were 20. These captures verify that a changed memory profile survives in the result and preserves the
per-controller readings. [Petz007 captures and BIOS changes](../../../baselines/2026-12-21-dual-release-shakedown/REPORT.md)

1. To reproduce the **LHM-only** reference on the 8600G, run LibreHardwareMonitor with ZenTimings closed. In TMR enable
   **LHM**, turn off **ZT-T** and **ZT-S**, and use **Flight recorder** and **Keep a dated recording for each run**.
   Save an inventory of the live LHM feed and compare its sensor labels, IDs and units with the columns TMR records.
2. Repeat the same workload and TMR polling interval with both companions open and populated. Enable **ZT-T** for startup
   timings and **ZT-S** for live readings alongside **LHM**. Compare the results with the archived ZenTimings-only
   capture of the same workload. Record the versions, TMR interval, ZenTimings auto-refresh and live-write intervals,
   and LHM update interval. Compare the header's channels, DIMM labels and units with the provider windows.
   Examine non-null temperatures and rails through the run and gaps in TMR's `seq`. For ZenTimings, compare observation
   UTC with the provider time in `feeds`. Record typical and high sample ages under load and how often the timestamp repeats.
   The current export's whole-second precision limits this check. The proposed provider sequence would quantify skipped refreshes.
   For LHM, compare TMR's observation time with the optional provider update stamp. Older builds supply only the TMR time.
   Keep the JSONL, log and result together.
   For one stability cycle use `tmr plan=stability cycles=1 memory=6GiB-target record=full live=on live-keep=paired`.
   The global `duration=` is checked between cycles. Step limits determine how long an individual cycle runs.
3. For the separate startup-timings check, use **ZT-T** and **LHM** with **ZT-S** off. Once TMR captures the timings,
   close ZenTimings and check that LHM readings continue. Repeat the provider comparison on the other memory generation.
   Use the planned controlled timing change to check that the per-channel
   difference survives in the saved result. When a run records a failure, try the existing first-error reader on it.
   [Companion setup](../../dist/docs/connected-apps.md) · [Recorder fields and first-error command](../../dist/docs/guide.md#memory-timings-temperatures-and-voltages)

### Unattended recording and readiness

WinRM can start a recorded CLI plan with `record=full live=on live-keep=paired`. Today the selected sources,
ZenTimings file path and polling interval come from the launch account's saved integration settings. A portable
ZenTimings export outside the discovery paths needs an explicit `integrations.zen_file` there. In the December 18
hardware check, a private `TMR_HOME` kept the run settings separate from the interactive user's preferences.

For a fully unattended run, start the CLI under the automation account. An on-demand, noninteractive scheduled task
can own the process when it must outlive the remote connection. The capture above used a ZenTimings instance that
was already exporting in a signed-in session. For the later dual-provider capture, WinRM cold-started stock
ZenTimings v143.791 in session 0 with a private copy of its export settings. The export advanced after 3.6 s.
The fixed LHM build supplied CPU and both DIMM readings after 15.1 s. Both launches used existing hardware drivers.

The 8600G lab script also started a closed LHM Windows Forms `0.9.7-pre795` directly in session 0 under an already-elevated
WinRM account. A verified portable copy used the saved loopback settings and existing drivers, with CPU and RAM enabled by
default. The first successful readiness check with numeric CPU and both DIMM temperatures came 12.8 s after launch. TMR's
30 s run passed with all five readings in every workload row. The desktop user remained signed in during this cold app start.

For a run the signed-in user wants to watch, an on-demand task can launch `tmr.exe --gui --start <run arguments>`
using that user's interactive token. Task Scheduler can target a specific console or RDP session. The existing GUI
starts the test once and exposes its normal Stop and Close controls. For a strictly read-only observer, keep the
CLI under the automation account and let a separate desktop viewer follow the paired JSONL by run ID with read
access to that recording. Closing such a viewer would leave the run active. TMR has no live GUI attach command today.
[GUI startup](../../dist/docs/guide.md#running-a-test) · [Interactive task logon](https://learn.microsoft.com/en-us/windows/win32/taskschd/principal-logontype) · [Selecting the session](https://learn.microsoft.com/en-us/windows/win32/api/taskschd/nf-taskschd-iregisteredtask-runex)

Tested on the 8600G with `b483b7c` on 2026-12-18. WinRM started a task registered for the signed-in desktop user
with an interactive token, limited run level and no time trigger. The same registration launched the demo and then
a real `--gui --start` run. UI Automation in the desktop session observed the TMR window change from Running to
Passed. Mem-MovingInv completed one 30 s step on a single worker using 256 MiB of 2 MiB pages. The paired recording
ended cleanly. For repeated scripted runs, use one named on-demand task for the TMR executable and select the run
configuration per launch. The trial tasks were removed after verification.

In the follow-up desktop check, the hardware launcher opened TMR in the upper left and a read-only viewer of that
run's log below it. The viewer appeared after placement. Windows measured a 6-pixel gap between the two visible
frames and the right half of the 2560 × 1392 work area remained available. Both windows can be moved after startup.
This layout belongs to the hardware launcher. An ordinary TMR launch uses its saved window placement.

The real GUI run also checked the new read-error diagnostic. An exclusive read handle briefly locked a private copy
of the export. The ordinary INFO log reported `open snapshot failed (Win32 32) after 0.60 ms` and a one-tick retry.
Recovery was logged 2.018 s later. The next row had all ten numeric readings again. The six earlier post-fix load
and export comparisons had no read failure during the workload. The OS error in the original two replacement-time
misses remains unknown. The log, paired files and desktop observations are in the campaign’s `desktop-launch/` folder.

Microsoft Sysinternals PsExec can launch directly into a chosen interactive session with `-i`. This is a lab option
for an authorised administrator and uses a remote service. The selected desktop and the account running TMR are
separate choices. Ordinary RunAs or alternate PowerShell credentials alone select an identity. For a built-in
watch mode, an opt-in helper already running in the signed-in user's session could open a viewer for a specific
run. It would only need read access to that recording. [PsExec](https://learn.microsoft.com/en-us/sysinternals/downloads/psexec) · [Per-user GUIs](https://learn.microsoft.com/en-us/windows/win32/services/interactive-services)

**Opportunistic startup (default).** The GUI previews enabled feeds while idle. Each suite performs its own discovery after allocation and
any in-run calibration, just before the suite clock starts. Standalone calibration performs discovery before its first phase.
Both readers run concurrently. Discovery ends as soon as their replies arrive, subject to one shared 500 ms ceiling. When the
master switch is off or all inputs are disabled, there are no readers to wait for. A provider needs a supported numeric
reading to keep its live reader. A missing provider, stale snapshot or catalog with only null values receives no further
requests during this run. Each new run checks again. A registered provider can resume in the same columns after a missed poll.
[Preview and feed selection](../../src/hardware/integrations.rs) · [Suite startup](../../src/runner.rs) · [Discovery](../../src/hardware/collector.rs) · [Standalone calibration](../../src/live_history.rs)

**Optional pre-allocation wait.** Under **Integrations**, the following settings apply to GUI runs, CLI runs and standalone
calibration. A script can override them for one launch with `wait-for-feeds=on`, `feed-wait-seconds=30` and `fail-on-timeout=on`.

| Setting | Behaviour |
|---|---|
| Wait for enabled feeds before starting | Off by default. When on, check just the enabled ZT-T, ZT-S and LHM inputs under **Auto-detect companions**. Skip the wait when that set is empty. |
| Maximum wait (seconds) | Defaults to 30 s once waiting is enabled, editable for slower exports. All inputs share the same deadline. Start as soon as they are ready. |
| Fail startup if a feed times out or the recording cannot start | Off by default. When enabled, a feed timeout stops before allocation or calibration, and a recording startup failure stops before the workload. Otherwise report the failure and continue. |

Start the opt-in wait before allocation or standalone calibration. Check the inputs concurrently, honour Stop or Ctrl+C, and
keep the suite timer stopped. Publish progress as the state changes in the GUI and CLI and preserve the outcome in the run
log when enabled. For example, `2/3 feeds ready · ZT-T ready · ZT-S ready · LHM waiting for a numeric reading`.
On timeout include elapsed wait, the last observation for each missing input and the action taken. Cancelling the wait
cancels the run.

| Enabled input | Evidence that ends its wait |
|---|---|
| ZT-T | One fresh, shareable snapshot containing valid applied timings. Retain it for the run. |
| ZT-S | Two observed refreshes with identical supported sensor IDs and units. Each must be fresh, at most 30 s old and have at least one numeric reading. Use the refresh sequence within one process instance, or advancing `readings.sampled_at` timestamps in older exports. |
| LHM | With refresh metadata, two advancing updates in one instance under the same identity, freshness and numeric checks. An advertised but missing stamp leaves the feed pending. Stock LHM without refresh metadata qualifies with one supported numeric response. |

The wait compares the two most recent usable, distinct updates observed by TMR. A repeated read leaves progress at 1/2.
An unusable read breaks the pair. A new instance, backwards clock or changed sensor set starts another pair. A provider
may complete extra passes between TMR polls. Equal values, reordered readings and transient nulls on individual channels
are valid. A supported, uniquely identified sensor with a null reading retains its column. A lab comparison that requires
particular DIMMs can check their IDs explicitly because a stable sensor list can still be incomplete.
Carry the accepted timing snapshot through allocation. Just before opening the recorder, recheck the live sources that passed
the wait, using the ordinary shared startup budget. A qualified source lost, restarted or advertising a different sensor
list during setup follows the same fail-or-continue
policy. If the wait times out and the run continues, report which inputs were left out and skip them until the next run.
Apply this per input even when ZT-T and ZT-S share a file. A missing timings snapshot stays missing if ZT-S continues polling. A timings-only
success needs no live reader. A live source present at the workload boundary and lost later follows the ordinary retry rules.

**Feeds and recording.** The master switch and the three feed switches determine what TMR reads. The feed dots report what
it received. Even with **Rec** off, the collector can display temperatures and accumulate extrema for saved results. **Rec**
controls the time series in the flight-recorder JSONL. With **Rec** on and no companions, TMR can still record run progress.

**Flight recorder startup and recovery.** With recording enabled, TMR asks the writer to confirm the JSONL header and first
sample before the workload. The same Integrations failure policy applies to startup writes and unavailable feeds. On a
startup write failure, strict runs stop and best-effort runs continue. During a workload, a failed write turns **Rec** red.
The writer logs one warning per outage and logs recovery when writing resumes. Acknowledgement covers successful OS writes.
If that acknowledgement consumes a polling interval, TMR rechecks admitted live feeds before releasing the workers.
[Recorder and writer](../../src/live_history.rs)

TMR now records each attempted LHM poll's dispatch UTC, scheduling delay, reader wait, HTTP duration, JSON parsing time and
outcome in JSONL. Missing phases stay absent when the reader misses the collector deadline. The first captures used a
200 ms HTTP budget. The header now records the discovery and runtime limits. The recorder defaults to a 2 s interval.
[Recording fields](../../dist/docs/guide.md#memory-timings-temperatures-and-voltages) · [Deadline measurements](#diagnosing-the-longest-lhm-gaps-on-the-8600g)

Each attempted ZenTimings read now carries the same dispatch and reader scheduling measurements in `zen_poll`, with file
access and JSON processing timed separately. A failed file operation carries the Windows error code when available. For
a supported snapshot TMR records the provider's `generated_at` and `readings.sampled_at` when available. Existing v143.791
exports stamp these to whole seconds. Successive fresh timestamps can advance, repeat or go backwards. Counting skipped
refreshes and recognising a provider restart still require ZenTimings to supply the proposed sequence and instance ID.

The ZenTimings live indicator now tracks distinct and repeated export timestamps. Amber requires a full window of six observed
advances. Four must exceed the requested export period by more than 25%, and at least two of those slow intervals must
include a repeated stamp seen while TMR was polling on time. The rolling window also clears amber as the cadence recovers.
A failed read resets that evidence. The header stores the requested export period, which defaults to the recorder interval.
ZT-T captures timings once. The LHM dot uses receipt of usable sensor values. Builds supporting the update stamp also
expose the provider clock in the recording. [Interpreting the dots](../../dist/docs/connected-apps.md#check-a-run)

Replaying the saved Petz007 12-thread high-priority pair at a 2 s target, the old ZenTimings export minimum produced amber
at sample 13 (24.089 s), on 35 of 47 successful polls. With the 1 s write minimum, all 47 reads had new stamps and remained
green. Selecting a 4 s target kept the original capture green too. These are retrospective classifications of the archived
timestamps in the workspace's `../baselines/2026-12-18-flight-recorder/petz007/load-comparison/` recordings.

## Companion setup and calibration planned for 0.1.4

Put each companion's minimum version, official release link and the versioned setup guide in **Settings → Integrations**.
Offer an explicit per-companion **Download** using a tested release and pinned SHA-256. Open the downloaded tools' folder and
keep the setup instructions accessible from TMR. Keep installation and download separate from startup. For an elevated launch,
resolve and verify the installed executable and its loadable dependencies from an administrator-controlled location. Each
companion manages its own driver.

**Start with TMR** is an opt-in per companion in **Settings → Integrations** and the CLI. A normal desktop launch reads the
account's settings. A suite or standalone calibration uses its effective settings before feed discovery. TMR reuses a running
provider and starts the selected missing companions. Existing stock installations use their saved export preferences.
The tested private builds take per-launch transport switches. [Settings and CLI example](../../dist/docs/connected-apps.md#starting-companions-with-windows-elevation)

Pair **Start with TMR** with **Close on TMR exit** per companion, on by default. Keep a handle to the instance this TMR
session actually launched. On normal GUI exit or CLI session completion, request a graceful close of that instance.
With the option off, leave it running. Reused apps, including manually opened or other users' instances, stay open.
Stopping a recording never closes its companions. Abrupt termination of TMR cannot guarantee delivery of the close request.
If startup used the elevated helper, arrange an authorised close operation for that same instance at launch.

**Process priority** appears alongside **Start with TMR**, shared by GUI and CLI. It defaults to **Automatic**,
with **Normal** and **Above normal** as explicit overrides.
For an LHM instance TMR starts, Automatic selects Above normal during a run that requests live LHM readings and
pins High workers on every available logical CPU. At one-second polling with the 800 ms runtime HTTP budget this gave
180/180 complete temperature samples, against 178/182 with LHM at Normal. Successful HTTP p95 fell from 542 ms to 42 ms.
Use the ordinary launch priority otherwise. Start ZenTimings at its ordinary
priority until a matched run shows a benefit for that provider. Apply the choice to the owned process handle,
including when the elevated launcher creates it. Recompute at run boundaries for an instance kept across runs
and restore its original class after the run. Reuse user-opened companions at their existing priority. Show the
effective process class, worker priority and any failure to apply the selection in the run log so a user can
reproduce the run without Task Manager.

TMR now accepts **`priority=above-normal`** for its workers and the collector threads that follow them. The process
runs in the Normal class. Across the five completed 8600G runs, Windows reported base 9 (`THREAD_PRIORITY_ABOVE_NORMAL`)
for the 12 busiest threads in each Above normal run and base 10 (`THREAD_PRIORITY_HIGHEST`) in each High run.
Ordinary threads in an Above normal LHM process also start at base 10. Windows can boost running threads above base.

With the same 800/900 ms release, 12 GiB and one-second polling, Above normal workers plus Normal LHM delivered
182/182 complete samples (HTTP p95 253 ms, longest gap 1.533 s, mean 55.90 GiB/s). High workers plus Above normal
LHM delivered 180/180 (p95 46 ms, longest gap 1.327 s, mean 55.92 GiB/s). Lowering TMR is a practical choice
for users who start LHM themselves. Raising LHM gives the provider more time before the deadline when TMR uses
all logical CPUs at High. These three short stability steps on one host
do not measure the scheduling sensitivity of other performance or latency tests. The first High/Normal control
returned 90/91 complete samples. Windows recorded an unexpected reboot at 23:45:35 AEDT during the second High/Normal
control (Kernel-Power 41, bugcheck code zero). The recovered JSONL contains 61 consecutive samples. The last, at
23:45:19 during Mem-MovingInv, had zero test, seal and WHEA errors. The in-progress result has no final statistics.
Windows recorded no planned shutdown or crash dump for this incident. The trigger remains unknown. The campaign
statistics above exclude this partial run.

On 19 December 2026 we made Above normal the default worker priority for GUI and CLI runs. Both worker priority
and window priority during a run are saved in **Settings → General**. The window follows the effective worker setting
by default. CLI arguments and native plans can still override a saved worker choice. The Integrations page recommends
Above normal with live feeds and High as an option for runs without sensors.
[Windows scheduling priorities](https://learn.microsoft.com/en-us/windows/win32/procthread/scheduling-priorities) ·
[Worker and companion priority comparison](../../../baselines/2026-12-18-flight-recorder/petz007/tmr-worker-priority/priority-crossover/REPORT.md)

On 23 December the owner ran the same 26-step Performance plan four times on the 5700X with all 16 logical CPUs pinned and 16 GiB.
All used two-second sampling, Zen file export and LHM HTTP. With Above normal workers and both companions at Auto (Normal), Zen supplied
89/157 and 73/158 fresh readings. LHM supplied CPU and all four DIMM temperatures on 152/157 and 155/158 ticks. Raising both companions
to Above normal gave 112 fresh Zen readings from 152 successful polls and 75 complete LHM readings from 158 ticks, including 63 HTTP
header timeouts and 20 ticks without an LHM poll. With both companions still Above normal and the workers set to Normal, all 160 ticks
had a fresh Zen reading and complete LHM temperatures. All 160 HTTP polls succeeded, 77 with distinct hardware timestamps. The longest
interval between consecutive Zen hardware completions fell from 9.408 s to 2.030 s. The last two runs took 315 and 320 s and averaged
351,784 and 338,886 MiB/s across the suite. Each worker setting with raised companions was tested once. The earlier release shakedown
used eight workers, one per physical core, and both named pipes. [Captures, definitions and earlier comparisons](../../../baselines/2026-12-23-zen-launch-controls/f779b7805d15/DADDY-PETZ-PRIORITIES.md)

| How TMR starts | How to launch the selected companions |
|---|---|
| Ordinary interactive desktop | The default all-users TMR installation requests UAC once for an elevated helper. It retains the owned process handles for priority changes and graceful close while the original TMR process keeps the desktop user's settings, arguments and privilege level. The helper exits when its TMR session ends. |
| Already elevated, including an unattended WinRM session | TMR can launch the verified companions directly with its existing token. Continue the run under that identity using its protected TMR home. This path works with everyone signed out. |
| Non-elevated unattended session, or desktop user declines UAC | Give an actionable launch status. Continue with any accessible feeds under the configured wait and timeout policy. A job requiring prompt-free administrative startup must itself start with an elevated token. |

On 21 December, elevated production TMR `80f963b` launched both private companions on both Ryzen desktops through WinRM.
With named pipes and one-second provider updates, discovery registered both timing channels and both sources' CPU and DIMM sensors
(four DDR4 DIMMs on the 5700X, two DDR5 DIMMs on the 8600G). Petz007's preserved checkpoint includes both sources before
and after a real test error. [TODO 140](140-flight-recorder-preview.md#petz007-first-error-21-december-2026)
records the check against the analyser. The [release shakedown report](../../../baselines/2026-12-21-dual-release-shakedown/REPORT.md)
tracks final run evidence and owned-process cleanup. Interactive UAC acceptance and denial,
and preserving an already-open instance, still need separate checks.

The installed `tmr.exe` keeps its current `asInvoker` launch level. Windows evaluates a manifest before TMR can read
settings. Marking it `requireAdministrator` or marking its shortcut **Run as administrator** would prompt for ordinary
desktop starts even when all companions are disabled or already running. Conditional elevation belongs at the point when
a launch actually needs it. The privileged launcher accepts known companion selections and supported session options.
The original process keeps the TMR command line, including paths and test parameters. Passing arbitrary user-specified
commands through the launcher would give those commands administrator rights. [Current TMR manifest handling](../../crates/tmr-app/build.rs) · [Windows application manifests](https://learn.microsoft.com/en-us/windows/win32/sbscs/application-manifests#requestedexecutionlevel) · [Proposed startup settings](#unattended-recording-and-readiness)

The private LHM startup accepts a hardware interval, for example 1 s while TMR records every 2 s. Changing an owned LHM's
launch interval takes effect on the next run. An externally opened LHM retains its own interval. Zen pipe clients request the
interval when they start a live subscription. In file mode the GUI's expected interval controls the TMR cadence indicator.

**Distribution proposal.** Keep the existing, hash-pinned ZIPs as separate lab packages. For a public preview, offer a separate
optional download per provider after verifying the corresponding source, build instructions, notices and bundled components.
ZenTimings uses GPLv3. LHM uses MPL 2.0 and lists third-party terms. The lab LHM package's dependency advisories also need
review before public distribution. Prefer qualified official builds as the PRs reach releases. The TMR installer continues
to install TMR alone. [ZenTimings license](https://github.com/irusanov/ZenTimings/blob/master/LICENSE) · [LHM notices](https://github.com/LibreHardwareMonitor/LibreHardwareMonitor/blob/master/THIRD-PARTY-NOTICES.txt) · [Lab packages](../../../hw-pass/docs/remote-runs.md)

The owner wants startup choices to apply to one session. Ask each provider for a supported way to request a refresh interval
and selected data in memory. Release any temporary feed/configuration session at exit. For a user-opened instance,
attach to its existing feed or request a temporary session and release it afterwards.
Preserve the user's GUI preferences and their open instance. TMR's generic startup command supervises its process tree for at most 60 seconds.
It does not wait for sensor discovery. [Command lifetime](../../dist/docs/guide.md#run-notifications)

Standalone calibrations now use the same sensor discovery, fixed columns and reconnect behavior as stability runs.
The CLI and GUI give each recorded calibration its own run ID and header. **Keep latest** writes `Live-calibration.jsonl`,
and **Keep each run** pairs `<run>.<id>.calibration.live.jsonl` with the text log when enabled. A combined cache and seal calibration uses
one recording with two steps. Calibration files stay outside stability recovery. The
[recording preview](140-flight-recorder-preview.md#recovery-after-an-unexpected-shutdown) describes the planned last-three-samples view.

## ZenTimings maintainer requests, refreshed 2026-12-18

In v143.791, **File → Export…** can save a one-off JSON snapshot from the GUI. Live Snapshot replaces the whole file
with the selected sections on a completed auto-refresh when the write interval is due (default five seconds). If timings
and sensors are both selected, each published file contains both. TMR saves the startup timings once and reads subsequent
files only for enabled live readings. The release accepts no launch override for export sections, cadence or a one-shot
capture. A second invocation normally brings the existing window forward.
[Startup](https://github.com/irusanov/ZenTimings/blob/v143.791/WPF/App.xaml.cs#L116-L163) ·
[Manual export](https://github.com/irusanov/ZenTimings/blob/v143.791/WPF/Windows/ExportDialog.xaml.cs#L293-L335) ·
[Live writer](https://github.com/irusanov/ZenTimings/blob/v143.791/WPF/Export/LiveSnapshot.cs#L122-L157)

### Maintainer discussion

The questions were posted together in GitHub Ideas after the four dual-provider workload runs and the matched collection-cost trials.
The draft below records the original proposal. Its side-by-side viewer was an optional ZenTimings feature idea.
TMR already compares the embedded timings in its own result files. The revised discussion asks how to recognise
incompatible changes to the exported fields. [Published discussion](https://github.com/irusanov/ZenTimings/discussions/122) · [Implementation PR](https://github.com/irusanov/ZenTimings/pull/123) · [Published questions and research notes](148-zentimings-upstream-integration.md#published-maintainer-questions)

> Hi Ivan, I maintain Test Memory R, an open-source Windows memory stability tester. Thanks to you and b1zya for Live Snapshot.
> On a Ryzen 8600G we recorded both channels' timings and both DIMMs' temperatures from v143.791. We'd like to line
> up those readings with the first memory error in a run.
>
> Would you consider a startup switch that just enables a local, two-way Windows named pipe? TMR could connect to a new or
> already-listening copy of ZenTimings and make the following requests over that same connection.
>
> 1. At run start, ask for the existing shareable JSON snapshot of applied timings on all channels. A timings-only run is done here.
> 2. For live readings, request the sensors and a preferred refresh interval, usually two seconds. ZenTimings would reply with
>    what it can supply and the interval it will actually use.
> 3. Poll for the latest completed readings from the cache. Could each reply include the UTC refresh-completion time to milliseconds,
>    a sequence that advances on every completed refresh and an ID that changes when the counter resets? At 2 s Auto Refresh,
>    changing the file write minimum from 2 s to 1 s gave us roughly twice as many distinct readings under load.
>
> At run end, TMR could release its live request and ask for a different setup next run over the same pipe. Disconnecting
> would also release the request. The user keeps their saved GUI preferences and can keep ZenTimings open throughout.
> Our scripted test ran via WinRM under a second account on the same PC. Could the person enabling the pipe grant a
> second local account read/write access, including an automation account running without administrator rights?
>
> A duplex pipe is our preference because it would let us configure each run and read your cached JSON over one local
> connection. Would that fit ZenTimings, or would another interface suit the other tools you want to support?
> [Test Memory R](https://github.com/jlpetz/Test-Memory-R)

### Follow-up questions for Ivan

Pair the integration request with the question about applied Intel timings, then group the AMD export and tooling
questions below it. The 5700X DDR4 snapshot supplies a concrete example of the controller encoding.

> Do you see applied Intel memory timings fitting ZenTimings, a sibling project or another maintainer's tool?
> LHM gives us temperatures, but SPD profiles cannot tell us the timings actually applied by an Intel controller.
> If there's a platform you'd consider, which generation and hardware captures would help you assess it?

> Our 5700X snapshot gives the raw DDR4 controller codes `ProcODT = 56` and `RttNom = 7`. Could the export include
> the ohms or RZQ labels from the window alongside those codes? On AMD CPUs where you can read Tctl/Tdie, could that
> labelled CPU temperature also appear in `readings` alongside the DIMM temperatures? We saw the sensor work in PR #109.
>
> TMR saves your original snapshot with each result and compares the timings per channel. Would opening two saved
> ZenTimings JSON snapshots side by side, with changed fields highlighted, fit your plans for ZenTimings itself?
> Can downstream readers rely on a schema version change when a field is renamed or removed? We credit ZenTimings
> as the source. Is there wording or a link you prefer?

### What to ask for first

Recommend a local duplex Windows named pipe with same-user access by default. The startup switch enables the listener. Once connected,
TMR sends requests and ZenTimings replies over the same pipe, including when TMR changes the feed between runs.
Both applications run on Windows. ZenTimings targets .NET Framework 4.7.2 with built-in pipe support, and its snapshot builder works from cached
data. A client can connect after ZenTimings starts. Across five 5700X and 8600G exports, the compact JSON snapshot
was **9.6–13.4 KiB** and the `readings` object **1.0–1.2 KiB**. At TMR's usual two-second cadence that is about
**0.5–0.6 KiB/s** of sensor payload for one reader. We have measurements of payload size only.
[ZenTimings target framework](https://github.com/irusanov/ZenTimings/blob/v143.791/WPF/ZenTimings.csproj#L7-L16) ·
[Snapshot builder](https://github.com/irusanov/ZenTimings/blob/v143.791/WPF/Export/SnapshotBuilder.cs#L23-L36) ·
[.NET pipe operations](https://learn.microsoft.com/en-us/dotnet/standard/io/pipe-operations)

- **Startup snapshot.** On request, return the existing shareable snapshot with per-channel timings. Omit serials and raw
  dumps. A timings-only client finishes here.
- **Live feed setup.** TMR requests its sensor selection and preferred refresh interval over the pipe. ZenTimings reports
  discovery readiness, available sensor IDs, labels, units and the effective interval of its shared sampler. It can keep a
  rate already in use by the GUI or another client. The request applies to that connection and leaves saved settings intact.
- **Latest readings.** Publish the selected sensor values, source time and sequence together after each completed refresh.
  Keep an immutable copy available to all readers and serve replies outside hardware acquisition and UI work. Requesting
  the latest copy on demand avoids a backlog for a paused client. Preserve missing or known stale values. DIMM telemetry has its own
  throttling, so the completion time describes the batch and an individual sensor can be older.
  [ZenTimings refresh](https://github.com/irusanov/ZenTimings/blob/v143.791/WPF/MainWindow.xaml.cs#L1320-L1380)
- **End of run.** Release the connection's live request. TMR can request new timings and configure the next run on the same
  connection. A disconnect also releases that client's request, including when TMR exits unexpectedly.

The hardware runs exercised two Windows accounts. ZenTimings was in the owner's interactive desktop session and
the CLI ran in session 0 through WinRM. Both processes were local to the test PC. The automation token had the
built-in Administrators group enabled. The default Windows pipe security descriptor grants that group full control,
which would allow this client to open a duplex pipe. A second account relying only on the default Everyone read
grant cannot open a duplex client or send a request. An explicit client read/write grant to a chosen account or
local group would support that case. If the producer chooses an owner-only policy, it needs an opt-in for any second
account it intends to serve. .NET's `CurrentUserOnly` checks both account and elevation on Windows. A logon-SID-only
grant would exclude a separate logon. A local-only listener can serve both sessions through a discoverable pipe name.
[Windows pipe permissions](https://learn.microsoft.com/en-us/windows/win32/ipc/named-pipe-security-and-access-rights) ·
[.NET PipeOptions](https://learn.microsoft.com/en-us/dotnet/api/system.io.pipes.pipeoptions)

### Proposed handling of independent refresh and recording clocks

Give each set of readings a **UTC refresh-completion time with milliseconds**, a **refresh sequence** and a
**provider session ID**. Stamp a batch when acquisition finishes. Increment its sequence once even if every value
is unchanged. Reading or exporting that cached batch returns the same fields. A new session ID establishes a new
baseline whenever the counter resets. In v143.791 the exporter formats UTC to whole seconds and its export handler
updates a timestamp when the timer fires. A timer can fire while the preceding refresh is busy.
[Export timer](https://github.com/irusanov/ZenTimings/blob/v143.791/WPF/MainWindow.xaml.cs#L2516-L2540) ·
[Timestamp format](https://github.com/irusanov/ZenTimings/blob/v143.791/WPF/Export/SnapshotBuilder.cs#L237-L240)

For example, suppose ZenTimings finishes refreshes 40, 41 and 42 at 1.990, 4.010 and 5.990 seconds. Both apps aim for two seconds.

| TMR poll | Latest source refresh | Age at the poll | What TMR can record |
|---|---|---|---|
| 2.000 s | 40 | 10 ms | First observation of 40. |
| 4.000 s | 40 | 2,010 ms | Same refresh. Keep the display value with its age and leave the new reading empty. |
| 6.000 s | 42 | 10 ms | Accept 42 immediately. One intervening refresh, 41, went unobserved. |

Within a session, two advancing sequences give the unseen count as `new - previous - 1`. A faster provider can produce
gaps in normal operation. Conversely, consecutive sequences can all be nearly a period old if TMR consistently polls just
before the provider finishes. TMR already records its observation UTC, elapsed run time and the latest known source UTC.
Today it recognises a repeated ZenTimings timestamp. The current recorder's `seq` counts TMR rows. A provider sequence
and session ID would let the recorder distinguish skipped source updates and restarts. For error correlation, use the
source time to date the readings and the observation time to establish when TMR received them. A wall-clock correction
can distort their difference. Use sequence for ordering and monotonic elapsed time since the last advance to detect a stall.
[Collector](../../src/hardware/collector.rs) · [Recorder](../../src/live_history.rs)

Keep the recorder on its existing cadence and take the newest completed batch on each poll. After a late poll, one read
brings TMR current. If hardware captures show that polling persistently just before refresh gives unhelpfully old samples
around failures, try scheduling the next read just after the expected completion and retain its actual observation time.
Keep the test workers independent of this scheduling. If clients need delivery immediately on refresh, a change notification
can wake a reader to fetch the latest batch. Either approach can be evaluated using sample
age under load. A ring read at the original instant would still contain only the batches that had finished by then.

### Transport choices for the maintainer

| Interface | Who benefits | Work the provider takes on |
|---|---|---|
| **Local named pipe** (recommended for TMR) | Windows clients can attach to an open app and configure each run. The pipe needs no TCP port. | Frame the replies, grant access to the intended local accounts, handle disconnects and serve slow clients off the refresh path. |
| **One pagefile-backed shared snapshot** | Many native readers can copy the latest values independently, with no request to service per reader. | Specify capacity, layout, version and access. Readers need a way to obtain a coherent copy during an update and to recognise a restarted writer. [Memory-mapped files](https://learn.microsoft.com/en-us/dotnet/standard/io/memory-mapped-files) |
| **Loopback HTTP** | Scripts and existing HTTP tools can inspect the JSON directly. LHM already offers this interface. | Own the local listener, address and port, requests and client lifetime. An existing web API or a broader scripting audience would favour this choice. |

A **ring buffer** adds bounded history to an interface. It earns its space when a client needs the intervening values,
such as a voltage excursion between TMR polls. The publisher and readers then need a capacity and a way to report
overwritten samples. For the latest-value use case, the counter already quantifies the gap.

As a smaller upstream change, the existing file export could carry the same session ID, sequence and precise completion
time. That would let us measure age and skipped refreshes on the hardware runs ahead of any IPC work. With the file,
both the configured write interval and TMR's poll timing can contribute to the observed gaps.

### Follow-ups from the original list

- **Unattended timings and discovery.** A supported one-shot mode could return a shareable JSON snapshot on stdout and exit.
  This serves users who want timings once and then close ZenTimings. ZenTimings would own its usual elevation and driver lifecycle.
  A documented way to discover the user-selected file or endpoint would help portable installations. Ivan has already pointed
  library consumers to ZenStates-Core for memory configuration. A separate experimental one-shot CLI fork currently targets a
  specific 9950X3D and motherboard. [Ivan's library answer](https://github.com/irusanov/ZenTimings/issues/44#issuecomment-3910632736) ·
  [One-shot fork and supported platform](https://github.com/POEG1726/ZenTimings-Mod#what-the-mod-adds)
- **Sensor coverage.** The existing export supplies per-DIMM temperatures, VDD/VDDQ/VPP where supported and power-table
  voltages. PR 109 proposes CPU temperatures in the UI and was open on 2026-12-18. Check the installed build's
  exported readings when collecting the AMD runs. [CPU temperature PR](https://github.com/irusanov/ZenTimings/pull/109) ·
  [DIMM telemetry](https://github.com/irusanov/ZenTimings/blob/v143.751/WPF/Export/SnapshotBuilder.cs#L821-L879)
- **Snapshot interpretation and comparison.** The v143.751 beta exports raw DDR4 controller termination and drive-strength
  values, and can open a debug report. The saved JSON comparison question concerns the machine-readable snapshots.
  [Controller export](https://github.com/irusanov/ZenTimings/blob/v143.751/WPF/Export/SnapshotBuilder.cs#L681-L690) ·
  [Debug report viewer](https://github.com/irusanov/ZenTimings/blob/v143.751/WPF/MainWindow.xaml.cs#L2627-L2640)
- **Intel scope.** Applied timings need a validated decoder for each supported controller generation and hardware
  to check it. The [Intel notes](#intel) and [alternative providers](#provider-decision-and-alternatives-2026-12-03)
  record the candidates already investigated.

## LibreHardwareMonitor maintainer request

The 0.9.7-pre795 Windows Forms entry point still accepts no arguments. Its HTTP sensor operations do not expose
hardware group selection or the update interval. We added the per-launch configuration request and the option of
temporary changes through an existing loopback listener to upstream's open unattended-server issue.
[Posted request](https://github.com/LibreHardwareMonitor/LibreHardwareMonitor/issues/1035#issuecomment-7826918672) ·
[WinForms entry point](https://github.com/LibreHardwareMonitor/LibreHardwareMonitor/blob/825536d1f9fbee053c1bd93a3f43dc3d562bcf88/LibreHardwareMonitor.Windows.Forms/Program.cs#L18-L35) ·
[HTTP sensor operations](https://github.com/LibreHardwareMonitor/LibreHardwareMonitor/blob/825536d1f9fbee053c1bd93a3f43dc3d562bcf88/LibreHardwareMonitor.Windows.Forms/Utilities/HttpServer.cs#L285-L328)

The [WinForms draft PR](https://github.com/LibreHardwareMonitor/LibreHardwareMonitor/pull/2695) adds session-only
startup options and a single `--allow-web-config` opt-in on the loopback server. It exposes the sampling interval
and the enabled state of all ten hardware categories. A client can enable or disable named categories or `ALL`
between runs. TMR should request its categories and wait for the expected numeric readings before fixing the
recording columns.

A separate upstream PR, ready for review, adds a `Refresh` object to `/data.json`. `CompletedAtUnixMs` dates a completed WinForms hardware
update pass. `Sequence` advances once per completed pass, and `InstanceId` gives a restarted application a new baseline.
Repeated reads of the same pass keep its sequence. A read without an unambiguous pass, including one overlapping an update,
has a null stamp. Individual devices can refresh less often. Both WinForms targets passed a live endpoint smoke test, and a
controlled loopback fixture exercised concurrent reads and hardware membership changes. TMR now records the optional stamp
in `lhm_poll.provider_refresh` and preserves readings from older builds. [Refresh metadata PR #2696](https://github.com/LibreHardwareMonitor/LibreHardwareMonitor/pull/2696) · [Upstream and lab build tracking](146-lhm-upstream-integration.md)

The v0.9.6 Windows Forms app already serves cached sensor values over HTTP. Its listener, CPU/RAM selection and hardware
update interval come from saved preferences. Its entry point accepts no command-line options for them. TMR reads
`http://127.0.0.1:8085/data.json`. The explicit loopback address choice landed after v0.9.6.
[Entry point](https://github.com/LibreHardwareMonitor/LibreHardwareMonitor/blob/v0.9.6/LibreHardwareMonitor/Program.cs#L16-L30) ·
[Web and update settings](https://github.com/LibreHardwareMonitor/LibreHardwareMonitor/blob/v0.9.6/LibreHardwareMonitor/UI/MainForm.cs#L302-L422) ·
[Loopback option](https://github.com/LibreHardwareMonitor/LibreHardwareMonitor/pull/2579)

> We use LibreHardwareMonitor's local HTTP feed in Test Memory R to line up CPU and DIMM temperatures with memory-test
> errors. Could the Windows app accept launch options for a single session to enable CPU and RAM monitoring, serve
> `/data.json` on loopback and select the hardware update interval? Today users set these manually in LHM. We'd like
> their ordinary settings to survive a TMR session. If a copy is already running, what would you recommend for attaching
> to it? Could the existing feed also expose the last completed refresh time to milliseconds, a sequence that advances on
> every completed refresh and an ID that changes when the sequence resets? Then clients could tell how old a sample is,
> count skipped refreshes and recognise a provider restart. [Test Memory R](https://github.com/jlpetz/Test-Memory-R)

## Intel

- **ZenTimings covers AMD.** The first integration has no validated source of applied Intel timings. A future Intel provider would need
  verified coverage of the controller generations and fields it claims. The existing LibreHardwareMonitor reader can operate on Intel
  independently.
- **The access exists.** PawnIO's official signed modules (namazso/PawnIO.Modules, LGPL-2.1) include `IntelMCHBAR` (the memory
  controller's registers), `IntelMSR`, `IntelPCHThermal`, `SmbusI801` and `SmbusPIIX4` (the DIMMs' sensors) and `AMDFamily17`.
  SolidSnake1765's RTSS C# exporter reads Intel 6th–14th generation running timings through `IntelMCHBAR`, using Intel's
  public register descriptions (datasheets 337345, 636761 and 767626, volume 2). Its MIT licence covers `src/Exporter`.
  Code reuse requires keeping the copyright and permission notices. The Alder/Raptor Lake path returns the first usable
  channel. Exporting all populated channels requires a change to that path and verification on physical hardware.
  [RTSS decoder](https://github.com/SolidSnake1765/rtss-overlay-preset/blob/75382e56c188d46100fe05062f23775d386c3b5a/src/Exporter/MemoryTimings.cs#L360-L394) · [Exporter licence and scope](https://github.com/SolidSnake1765/rtss-overlay-preset/blob/75382e56c188d46100fe05062f23775d386c3b5a/LICENSE)
- **Existing readers to try first.** CPU ZeeZ already has an unattended Windows report, NWinfo exports primary timings and Roch Viewer
  decodes timings on recent Intel sockets. Their coverage and export gaps are in the [provider decision](#provider-decision-and-alternatives-2026-12-03).
  Validate candidates against the same physical Intel desktop. The VM exposes no memory controller, and layouts vary by generation.
- Earlier suggestions included asking the ZenTimings maintainer about an Intel contribution and using CPU-Z's `-txt=` report for
  primaries. Reading MCHBAR from TMR through PawnIO would reopen the owner's decision to keep driver access in the companions.

## Portable startup diagnostics on 0.1.5–0.1.6 (2026-12-22)

On the dedicated standard-user Windows desktop, portable 0.1.6 reproduced both messages from PR #1 in the GUI Log and CLI. Each strict
feed check stopped before allocation. [Contributor’s report](https://github.com/jlpetz/Test-Memory-R/pull/1#issuecomment-7935053674)

- With neither companion present, auto-start reported that TMR must be installed in Program Files. TMR now checks each requested
  companion’s supported install locations before requesting elevation. It names each missing program and reuses running instances.
  When an installed program needs elevation, the helper independently locates it and validates its installation before launch.
- With a running ZenTimings stand-in and `LiveSnapshotEnabled=false` in its export settings, both ZT-T and ZT-S showed
  `read snapshot folder metadata failed (Win32 2)`. Discovery discarded the disabled settings and returned the last fallback error.
  File discovery now retains the export setting and suggests enabling Live Snapshot JSON if the candidate files are missing.
  Selecting a custom file reports that path when it is missing. Disabled Zen feeds and pipe mode skip snapshot file discovery.

These checks used a simulated provider with no hardware driver. Establishing why polls were missed under load or whether a particular
DDR4 kit exposes a readable temperature sensor would require data from that system.
