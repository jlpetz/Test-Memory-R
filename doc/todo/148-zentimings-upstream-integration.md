# TODO 148 — ZenTimings one-shot timings and session-only sensor access

Coordinate the public discussion, implementation, review and first compatible upstream release. TMR currently reads
the v1.0 Live Snapshot file. Captures on the 8600G use its per-channel applied timings and per-DIMM temperatures.
The existing export remains available to users with an older ZenTimings build.

## Contribution

Opened upstream [Ideas discussion #122](https://github.com/irusanov/ZenTimings/discussions/122) after the 8600G
completed the single- and dual-provider captures. It links TMR and asks the maintainer about the interface,
second-account access and the related export questions.

[PR #123](https://github.com/irusanov/ZenTimings/pull/123) is open and ready for review as of 19 December 2026. It targets upstream master with the opt-in
`--snapshot-pipe` listener. It offers one shareable snapshot of cached applied timings and the latest requested live
sensor groups at a negotiated interval. Each published hardware pass carries UTC completion time in milliseconds, a
sequence and a process instance ID. Releasing the subscription or disconnecting restores the GUI's cadence. The
pipe accepts local clients, defaults to the same account and allows an explicit second SID at launch.
The discussion also covers applied Intel timings, decoded DDR4 termination and drive-strength labels, CPU temperature,
schema compatibility and attribution. [Original requirements and rationale](122-timings-and-temperatures.md#zentimings-maintainer-requests-refreshed-2026-12-18)

## Provider verification on the 8600G

At upstream PR head `6c83189b3922`, an elevated WinRM client connected in session 0 with GUI Auto Refresh and the
file export both off. TIMINGS reported CL34 on DCT 0 and 1, with raw dumps and serial numbers omitted. The client
selected DIMM readings, read sequences 1, 1 and 2 from the same instance, switched the interval from 1 to 2 seconds
and released its request. ZenTimings restored the GUI's settings, exited successfully and created zero export files.
A prior revision denied local WinRM clients because their token carries the network logon SID. The tested revision
enforces local transport at pipe creation. A different unelevated account opening an elevated provider with an
explicit SID grant still needs a hardware check.

The private lab kit holds the verified Windows .NET Framework 4.7.2 ZIP with SHA-256
`81c6830fd94ddf910b702d42c06803ab70df4f2ac0c48842b4d358f2aba72242`. Its hardware client was a script.
That test predates TMR's ZenTimings pipe client.

## Private integration build and review order (20 December)

The private WPF ZIP is built from `ef7c6467c26b` with the same ZenStates-Core DLL as the initial pipe package.
SHA-256 is `26d075c1b18c210cd42fe0295b62deafeeee9c184194a80b10592d76521c9b2b`. The local ZenTimings
branch `codex/zen-148-review` has the identical Git tree, with one commit per review item on top of PR #123.
Ivan confirmed on Discord that Intel support is outside ZenTimings’ scope. He will look at the other proposals.

| Local review commit | Discussion item | What can be reviewed |
|---|---|---|
| `4c018f4` | §3 · refresh stamp | One completed-pass timestamp, sequence and instance ID shared by the JSON file and the pipe. |
| `4e76ff8` | §1 · per-launch controls | Independent `--snapshot-pipe` and `--snapshot-file` switches accept bare, `=on` and `=off`. |
| `d043dba` | §7 · CPU temperature | The core supplies one requested CPU die reading per refresh. Exporters share that reading, including null when unavailable. |
| `fc8cf0f` | §6 · DDR4 decoding | Raw fields stay available alongside their GUI labels, RZQ values and known nominal resistances. |
| `3012b2a` | §5 · one-shot command | Export shareable timings to a file or stdout and exit. Usage failures, recovery and settings migration preserve the saved preferences. |
| `eb8731b` | §4 · sensor discovery | Stable channel IDs, units, labels and JSON pointers. Clients can inspect a completed pass without enabling acquisition. Includes custom file discovery documentation. |
| `34d6146` | DDR4 teardown follow-up | Private guard against disposing the PawnIO SMBus module after the shutdown wait expires. Process exit can still end the worker. |
| `7358e92` | §9 · compatibility | Document additive fields, breaking schema changes and attribution. |

**DDR4 page recovery.** ZenStates-Core's PawnIO reader already selects and verifies the lower page at startup and attempts
to restore it after upper-page reads. The temperature reader addresses the TSOD separately. A controller replay ran the
actual reader/decoder through 12 cases including an initially selected upper page, an interrupted read and immediate
reopen. A separate teardown fixture reproduced the six-second WPF race before the guard and passed after it. No core
page-selector patch was required. On archived 5700X data, the packaged decoder returned 40 Ω for ProcODT code 56 and
240/7 Ω for RttNom code 7. [Pinned core reader](https://github.com/irusanov/ZenStates-Core/blob/aeeabc00b48456e0bf4013667a542c2352ffec58/Hardware/DRAM/DDR4/Spd/Ddr4SpdReader.cs)

The private TMR branch `codex/zen-recorder-integration` supports `zen-transport=file|named-pipe`. A run can capture
the timings once and use LHM alone for live temperatures, or subscribe to ZenTimings live sensors. Both preserve
the provider's completed-batch metadata when available. [Connection settings](../../dist/docs/connected-apps.md#one-time-timings-and-optional-live-readings-over-a-pipe)

## Proposed upstream PRs for owner review (20 December)

Ivan will review the AMD and integration proposals. His Discord reply rules out Intel timings for ZenTimings.
He suggested VainViewer; its suitability for an automated applied-timings export is unverified.
Only #123 is open. The eight private review commits above are a lab stack. The proposed public boundaries below
allow file users to benefit while the named pipe is under review. Each PR would link back to discussion #122 and
carry its own tests. Keep the original lab verification attached to the exact build it exercised.

| Proposed PR | Discussion item | Scope and review order |
|---|---|---|
| Local session for timings and live sensors (existing #123) | §1, §2 | Keep `TIMINGS`, `CONFIGURE`, `LATEST`, `RELEASE` and PID-based local access. Before merge, accept bare/on/off for `--snapshot-pipe`. Reuse the file switch parser, the completed-pass stamp and descriptors as those PRs land. Expose `CAPABILITIES` and `PREVIEW` here when the descriptor builder is available. |
| Control periodic snapshot file output for one launch | §1 | Standalone GUI/file change on master. `--snapshot-file` and `=on` force export on using saved format, path, sections and write interval. `=off` suppresses file construction and writing. Omission uses the GUI setting. The private kit accepts the old spelling for existing lab scripts. The proposed public interface documents only the paired names. |
| Timestamp completed hardware refreshes and document schema compatibility | §3, §9 | Standalone for files. Export `refresh.completed_at_unix_ms`, `sequence` and `instance_id` from the worker. Re-reading the same pass preserves the stamp. The first additive change can introduce schema 1.1. Define compatible additions, major-version changes and source attribution here. |
| Describe sensor channels and document custom file discovery | §4 | Standalone for files. Expose `readings.channels[]` with ID, label, unit and JSON pointer. Document the portable executable's `settings_export.xml`. The pipe uses the same descriptors. Cached `PREVIEW` and `CAPABILITIES` can live in #123 or in a follow-up after the descriptor and pipe changes merge. |
| Export applied timings once to a file or stdout | §5 | Standalone CLI on master. `--export-timings timings.json` and `--export-timings -` return shareable per-channel timings and exit without starting the GUI. Distinguish this new process from a `TIMINGS` request against an already running provider. |
| Decode DDR4 termination and drive strengths | §6 | Standalone addition to the shared snapshot builder. Keep the raw BIOS codes and add GUI labels and nominal ohms. Keep APOB per-channel values distinct from BIOS-level values. Pipe and CLI can reuse the builder regardless of which lands first. |
| Include the requested CPU die temperature in exports | §7 | Coordinate with Ivan and b1zya on #109. The prototype uses the current core getter once per requested pass. Present the shared optional acquisition, missing-value behavior and export field for design review; adapt to Ivan’s preferred core interface. The pipe is an additional consumer. |
| Investigate shutdown with a slow startup SPD read | Additional finding, held for evidence | A simulated busy worker reproduced the cleanup ordering. We have no physical reproduction on either AMD host. Measure time to worker completion on a normal close and whether ordinary cleanup succeeds before proposing a timeout change. |

Before publication, build each split against its proposed base. The reviewed lab ZIP combines the features.
TMR currently recognizes snapshot versions 1.0 and 1.1 explicitly. Revisit its reader before promising support for
future 1.x files. Validate the combined build with fresh AMD captures and the second-account pipe access check.
One naming choice for #123 is whether to rename `--snapshot-pipe-reader=<SID>` to `--snapshot-pipe-allow-sid=<SID>`
before release. The grant lets that local account request timings and change its live subscription.

The shutdown fixture holds the SPD completion flag false across a simulated timeout and substitutes test doubles for
disposal and uninstall. It demonstrates that the current WPF cleanup can reach `Cpu.Dispose()` while the SPD worker
is marked active. This disposes the shared PawnIO SMBus module handle. The separate optional uninstall targets
`inpoutx64`. The private early return also skips that unrelated cleanup, and process exit can still end the background
SPD worker. An extra grace period would help a slow read that finishes during the extension. There is no observed
overrun duration from either host to pick that extension. Keep this item separate from the seven integration PRs.
[Core disposal](https://github.com/irusanov/ZenStates-Core/blob/aeeabc00b48456e0bf4013667a542c2352ffec58/Cpu.cs#L2394-L2418) ·
[Optional driver cleanup](https://github.com/irusanov/ZenTimings/blob/v143.791/WPF/Helpers/DriverCleaner.cs#L13) ·
[Shutdown fixture and results](../../../baselines/2026-12-18-flight-recorder/zen-ddr4-spd-replay/REPORT.md)

### Draft edits to the original discussion

Append a short “Implementation” line to each numbered section with the actual upstream links after publication.
Keep the original evidence and alternatives. In §1 and §2, call #123 open and refresh the link to its protocol.

| Section | Links or status to append |
|---|---|
| §1 · timings and live sessions | #123 and the file-output switch PR, with the pipe-only example `--snapshot-pipe --snapshot-file=off`. |
| §2 · transport | #123 and the updated protocol. |
| §3 · refresh identity | Completed-refresh and schema PR. |
| §4 · discovery | Channel descriptors and file discovery PR, plus #123 for the pipe commands once included. |
| §5 · one-shot CLI | Timings CLI PR. |
| §6 · DDR4 | Decoded DDR4 PR with the 5700X example. |
| §7 · CPU temperature | CPU-export proposal and #109, with the open core-design decision. |
| §8 · Intel | Close as outside ZenTimings’ scope. Mention VainViewer as the suggested lead. |
| §9 · compatibility | Completed-refresh and schema PR. |

### Draft follow-up comment for discussion 122

Thanks, Ivan. I’ve linked the implementation for each topic in the original post. The file-output switch, completed-refresh
metadata, sensor descriptions, one-shot CLI and decoded DDR4 settings can each be reviewed on their own. The pipe in
[#123](https://github.com/irusanov/ZenTimings/pull/123) can reuse the same startup conventions, refresh stamp and channel
descriptions. With `--snapshot-pipe --snapshot-file=off`, TMR can read the applied timings once and record live sensors
without enabling periodic file writes or changing the user’s saved settings.

For CPU die temperature, the export proposal shows how manual export, the file and the pipe can share one requested hardware
reading. We’d like to coordinate that part with you and b1zya on [#109](https://github.com/irusanov/ZenTimings/pull/109).
Understood on Intel being outside ZenTimings’ scope. Thanks for the VainViewer suggestion.

## Acceptance on the TMR side

- Establish the session, obtain timings without enabling a live sensor export, and retain them in the recording header.
- With live readings requested, record provider time, sequence and instance separately from TMR time. Check repeats,
  a skipped update, disconnect and reconnect. Preserve GUI preferences across sessions.
- On Petz007 exercise timings-only plus LHM with ZenTimings sensors off. Keep the paired JSONL, result and run log.
- Track upstream review, the first published Windows build, and when TMR can offer the new interface in **Integrations**.

## CPU die temperature implementation check

LHM returned `/amdcpu/0/temperature/2`, labelled **Core (Tctl/Tdie)**, on both the 8600G and 5700X. The 5700X
also had a separate **CCD1 (Tdie)** sensor. LHM's AMD CPU reader acquires the PCI bus, reads the thermal register
at SMN `0x59800`, and converts bits 31–21 in steps of 0.125 °C. It subtracts 49 °C for the encoded range when
either bit 19 is set or bits 17–16 are both set. Neither lab CPU has a further model offset. On selected early
Ryzen and Threadripper CPUs LHM exposes the control temperature (Tctl) and corrected die temperature (Tdie)
separately. A motherboard's `CPU Core` input, DIMM temperature and the CPU's CCD reading each have their own source.
[LHM hardware read](https://github.com/LibreHardwareMonitor/LibreHardwareMonitor/blob/825536d1f9fbee053c1bd93a3f43dc3d562bcf88/LibreHardwareMonitorLib/Hardware/Cpu/Amd17Cpu.cs#L193-L198) ·
[LHM range, offsets and labels](https://github.com/LibreHardwareMonitor/LibreHardwareMonitor/blob/825536d1f9fbee053c1bd93a3f43dc3d562bcf88/LibreHardwareMonitorLib/Hardware/Cpu/Amd17Cpu.cs#L288-L324)

The core bundled with ZenTimings v143.791 already implements the same conversion in `Cpu.GetCpuTemperature()`.
On offset models it returns the corrected Tdie. A failed PCI mutex acquisition (up to 5 seconds) or exhausted
register read (up to 10 tries) returns null. There is no plausibility check on a successful register word. A zero
word on these two CPUs decodes to 0 °C. Track read failure separately from a valid numeric zero. LHM's PCI lock
wait at the corresponding sampling point is 10 ms. A ZenTimings export should request one reading on the refresh
worker and share its result with consumers. Its actual cost under contention still needs measurement.
[ZenStates-Core address](https://github.com/irusanov/ZenStates-Core/blob/aeeabc00b48456e0bf4013667a542c2352ffec58/Common/Constants.cs#L24-L26) ·
[Conversion and failure semantics](https://github.com/irusanov/ZenStates-Core/blob/aeeabc00b48456e0bf4013667a542c2352ffec58/Cpu.cs#L2254-L2297) ·
[Register retries](https://github.com/irusanov/ZenStates-Core/blob/aeeabc00b48456e0bf4013667a542c2352ffec58/Cpu.cs#L1046-L1066)

PR #109 remains open and unmerged. Ivan put it on hold pending changes to ZenStates-Core's runtime options and
power-table layouts. He suggested exposing Tctl and IOD through core sensor groups or a similar structure and
collecting optional sensors on demand. The contributor offered to do that work. Ivan said the design was still
undecided. The limited IOD power-table coverage is separate from the CPU thermal-register read.
[Ivan's review](https://github.com/irusanov/ZenTimings/pull/109#issuecomment-5866362359) ·
[Contributor's reply](https://github.com/irusanov/ZenTimings/pull/109#issuecomment-5869152546) ·
[Ivan's follow-up](https://github.com/irusanov/ZenTimings/pull/109#issuecomment-5869320244)

The proposed main-window option **CPU temperature** has a **CPU temperature (Tctl/Tdie)** tooltip. Its readout
and the **CPU (Tctl/Tdie)** item in the Sensors window take the same worker value. The author tested a 9800X3D.
Its older core pin checks only bit 19 for the 49 °C adjustment. A follow-up should use the current core when
rebasing. The reading and decoder can be shared without importing LHM or duplicating the GUI work.
[PR worker read](https://github.com/b1zya/ZenTimings/blob/1bc2b43934ee0b3b98ca67379af4b05d0c592780/WPF/MainWindow.xaml.cs#L993-L1038) ·
[GUI tooltip](https://github.com/b1zya/ZenTimings/blob/1bc2b43934ee0b3b98ca67379af4b05d0c592780/WPF/ViewModels/MainViewModel.cs#L740-L748) ·
[GUI cache](https://github.com/b1zya/ZenTimings/blob/1bc2b43934ee0b3b98ca67379af4b05d0c592780/WPF/MainWindow.xaml.cs#L1081-L1083) ·
[PR core pin](https://github.com/irusanov/ZenStates-Core/blob/3cd193166fde06f064e591e0a319cf58953498ed/Cpu.cs#L1575-L1610)

The local review patch adds `readings.cpu_tdie_c` to the Sensors selection in both one-off and live exports.
The GUI and exporter share the worker's single measurement. On supported Zen families, Sensors can be selected
before the first successful reading, including on a board with no other sensor group. A first request may return
null until a refresh completes. With Auto Refresh off it returns null. It adds no synchronous hardware read to
the exporter. The patched WPF Release compiled on the PR's original source and core pin. The built JSON writer
round-tripped 42.125 °C and null. Hardware validation of the ZenTimings value and timing remains open. This private
prototype tested export feasibility. Ivan's suggested shared core sensor would let the existing builder enumerate
it alongside other sensors. An exporter could request the reading and consume its completed value in both file
modes and the proposed session. Upstream can choose the resulting schema.

TMR's current ZenTimings reader extracts power-table voltages and DIMM telemetry. Once upstream agrees the CPU
field and its meaning, add an explicit mapping and verify recordings with a ZenTimings-only feed, an older export,
and both providers enabled. Each CPU reading should retain its provider and label so the user can compare them.
[Current reader](../../src/hardware/zen.rs#L165-L197)

## Published maintainer questions

The owner approved the revised questions, and the original discussion post was updated in place on 18 December 2026.
The open pipe PR #123 and the private CPU-export prototype have separate scopes. The private lab archive holds the 5700X overclock snapshot from
5 November and the 8600G one-off snapshot from 18 December. The DDR4 display strings below come from the decoder
bundled with the 5700X build.

The original eight topics included viewing one saved JSON snapshot and comparing two in ZenTimings. TMR compares
timings in its own saved results, so we retained the viewer as an optional idea in these notes. The revised discussion
asks about schema compatibility. Discovery and reuse of an already elevated
launcher remain relevant to unattended starts. The transport results below come from the local benchmark's raw trials.
[Original questions](https://github.com/jlpetz/Test-Memory-R/commit/191d16c626a93cc6d20b0742c8a85d3ea766ce43) ·
[Published discussion](https://github.com/irusanov/ZenTimings/discussions/122) ·
[Transport report and method](../../../baselines/2026-12-18-flight-recorder/controller-transport/REPORT.md)

---

Hi Ivan, thanks to you and b1zya for Live Snapshot. We use it to correlate memory-test errors with the applied
timings on each channel and the temperature of each DIMM. On a Ryzen 8600G, v143.791 gave us both channels and
both DIMMs. Our Windows stability tester is [Test Memory R (TMR)](https://github.com/jlpetz/Test-Memory-R).

### 1. Give a client one timings snapshot and a temporary live sensor feed

At the start of a memory test, TMR needs the timings actually applied on each channel **once**. During the test,
it only needs the latest sensor readings. File → Export handles the first operation at the desktop. Live Snapshot
writes all selected sections together, so selecting both also writes the timings on every refresh. [One-off export](https://github.com/irusanov/ZenTimings/blob/v143.791/WPF/MainWindow.xaml.cs#L2652-L2664) · [Live Snapshot](https://github.com/irusanov/ZenTimings/blob/v143.791/WPF/Export/LiveSnapshot.cs#L200-L212)

We propose an opt-in session with the following workflow. Our launcher can start ZenTimings elevated or attach to
an instance started with the listener enabled. The commands below are implemented in our draft PR.

1. `TIMINGS` returns the cached applied timings for each available channel. A timings-only client can disconnect here.
2. `CONFIGURE 2000 dimm,power_table` requests those live groups every two seconds. ZenTimings replies with the
   effective interval, taking the GUI's refresh needs into account. `LATEST` then returns the most recent completed readings.
3. `RELEASE` or disconnect drops the client's request and restores the GUI's cadence. The next run can choose a different
   interval or set of sensors without changing the user's saved preferences.

**Would you support this workflow?** Our preferred transport is the duplex pipe described next. [Draft PR #123](https://github.com/irusanov/ZenTimings/pull/123)

### 2. Prefer a local duplex named pipe for Windows automation

- **A local duplex named pipe** is our preference for one Windows client reading about every two seconds. Our draft
  uses a single `--snapshot-pipe` startup switch to enable it. One connection carries commands and cached JSON.
  Each message has a four-byte length. It needs no TCP port or HTTP headers. Closing the connection releases
  the client's temporary settings. Our PowerShell test uses .NET's
  `NamedPipeClientStream` with a helper to write the length and read a complete reply. The pipe's access list
  can identify the account allowed to send commands. We propose same-account access by default, with an explicit
  grant for an automation account using WinRM while the GUI runs in a desktop session. A client that started or
  selected a ZenTimings instance knows its PID. The draft uses `\\.\pipe\ZenTimings.Snapshot.<PID>` so the client
  can find that instance without scanning ports or installation folders.
  [Draft implementation and protocol](https://github.com/jlpetz/ZenTimings/blob/6c83189b3922f320a8635a1a532d97f3897ca5d4/SNAPSHOT_PIPE.md) ·
  [Windows pipe permissions](https://learn.microsoft.com/en-us/windows/win32/ipc/named-pipe-security-and-access-rights)
- **Loopback HTTP** would let someone open a readings URL in a browser or use `curl` or PowerShell's
  `Invoke-RestMethod` directly. LHM's Windows Forms app uses .NET's `HttpListener`, backed by Windows HTTP.sys.
  ZenTimings could bind to `127.0.0.1` and reuse the same cached reply over HTTP keep-alive. It would need a port,
  request handlers and authorisation for configuration commands. A Windows URL reservation controls who may
  **serve** the URL. Other local users may connect to loopback, so the app must also decide which **clients**
  may change its cadence. A per-run token with release or expiry could handle abandoned sessions.
  [LHM creates its HttpListener](https://github.com/LibreHardwareMonitor/LibreHardwareMonitor/blob/825536d1f9fbee053c1bd93a3f43dc3d562bcf88/LibreHardwareMonitor.Windows.Forms/Utilities/HttpServer.cs#L50-L58) ·
  [LHM listener](https://github.com/LibreHardwareMonitor/LibreHardwareMonitor/blob/825536d1f9fbee053c1bd93a3f43dc3d562bcf88/LibreHardwareMonitor.Windows.Forms/Utilities/HttpServer.cs#L104-L131) ·
  [Windows HttpListener](https://learn.microsoft.com/en-us/dotnet/api/system.net.httplistener?view=netframework-4.7.2) ·
  [URL reservations](https://learn.microsoft.com/en-us/windows/win32/http/namespace-reservations-registrations-and-routing)
- **Shared memory** lets many local readers copy the latest sample independently. It needs a versioned layout,
  a way to copy a complete update and a control channel for per-run requests. A bounded ring would add value for
  consumers who need every intervening sample. For ours, counting missed refreshes is sufficient.

We tested the same cached 1,964-byte reply over persistent connections on one Windows machine. For the ten
requests per transport that followed a two-second pause, median round trips were **0.057 ms by pipe** and
**0.371 ms via HTTP**. Including the two calls immediately after warmup gives 0.057 and 0.360 ms across twelve
requests each. These measure complete local request/reply time with the client and server APIs. They exclude
hardware reads, JSON generation and startup. Our CPU counters could not resolve a difference at this cadence.
**Would you prefer the pipe in PR #123, or does the convenience of HTTP for browsers and scripts better fit your other users?**

### 3. Stamp each completed refresh once and expose that stamp in Live Snapshot too

We propose a single `refresh` object shared by the live endpoint and the existing file. It identifies **the hardware
pass that supplied the readings**. Reading the endpoint twice or rewriting the file for the same pass should return
the same stamp. For example, if a client sees sequence 40 twice and then 43 from the same instance, it knows that
two updates intervened even if the temperatures happen to be identical.

| Field | What ZenTimings would report |
|---|---|
| `completed_at_unix_ms` | UTC time in milliseconds when the hardware pass finished. A client can calculate how old that batch was when read. |
| `sequence` | Increment once per completed pass. Repeated reads can be distinguished from skipped updates. |
| `instance_id` | A new ID when ZenTimings starts, so clients know when to reset the sequence comparison. |

Our pipe draft already returns these fields. **The additional change we propose is to publish the same object in the
existing Live Snapshot file.** File users could benefit even if the pipe decision takes longer. On our 8600G, with
Auto Refresh at 2 s, reducing “Write at most every” from 2 s to 1 s moved file publication from roughly every 4 s to
roughly every 2 s. The current file supplies `generated_at` and `readings.sampled_at` to whole seconds. Would you
accept the completed-pass stamp as an additive file-format change? [Existing timestamps](https://github.com/irusanov/ZenTimings/blob/v143.791/WPF/Export/SnapshotBuilder.cs#L105-L131) · [Timestamp precision](https://github.com/irusanov/ZenTimings/blob/v143.791/WPF/Export/SnapshotBuilder.cs#L237-L240)

### 4. Document how clients find a custom file and identify its sensors

For file-based integrations, we propose documenting the default `live_snapshot_device_config.json` beside ZenTimings
and how to read the selected directory and filename from `settings_export.xml`. A user who chose an export folder could then let TMR find it
automatically. Would you support that lookup as a public interface, or prefer that clients take the path from the user?
[Export settings](https://github.com/irusanov/ZenTimings/blob/v143.791/WPF/Settings/ExportSettings.cs#L12-L39)

Once connected, TMR can build its list of sensors from the first completed readings. Our preference is to include a
stable sensor ID, display label and unit alongside each available value. That lets us distinguish two DIMMs and label
°C and volts correctly without a second discovery service. Would you accept that convention for live readings?

### 5. Optional convenience for timings-only scripts

`TIMINGS` in section 1 covers TMR's one-shot requirement. For a script that just wants JSON, a separate convenience
would be a command such as `ZenTimings --export-timings <file>` that writes one shareable snapshot and exits. Passing
`-` could select stdout. We'd use the same shareable fields as `TIMINGS`, omitting module serials and raw register dumps. This
is an **optional CLI proposal**. Would you want it in a follow-up after the session interface?

### 6. Export the decoded DDR4 termination and drive-strength values alongside the raw codes

Our 5700X JSON (142.714+9e482d3)
has `config.ddr4_bios_controller.ProcODT = 56`. This is a valid register encoding for **40.0 Ω** of processor-side
termination. A user comparing a saved run with a BIOS setting would expect 40 Ω. The same capture has `RttNom = 7`
for DRAM nominal termination. Its DDR4 mode-register encoding selects **RZQ/7**. With the nominal 240 Ω DDR4
reference, that is about **34.3 Ω**. The GUI decoder displays `RZQ/7 (34)` using whole ohms.

In v143.791 both manual and live JSON still emit the integers when the DDR4 BIOS-controller section is selected.
On the 8600G the separate DDR5 APOB section already gives us `raw: 60` and `text: "30.0 Ω"` for ProcOdt.
Would you keep the existing raw fields and add the GUI label and a numeric nominal resistance in ohms wherever
your decoder knows it, including the DDR4 drive-strength fields such as `ClkDrvStren`? DDR4 RTT fields should retain
their RZQ label. Disabled, Hi-Z or unknown encodings could omit the numeric resistance. Using the appropriate decoder
for each memory generation and field would also keep
a future reader from interpreting the same integer using the wrong table.
[DDR4 GUI](https://github.com/irusanov/ZenTimings/blob/v143.791/WPF/MainWindow.xaml.cs#L1009-L1058) ·
[DDR4 decoder](https://github.com/irusanov/ZenStates-Core/blob/869b7e82572337e5a673e92230edc92bddf0e44b/Dictionaries/EncodedValueDictionaries.cs#L104-L148) ·
[DDR4 reference resistance and label formatting](https://github.com/irusanov/ZenStates-Core/blob/869b7e82572337e5a673e92230edc92bddf0e44b/Common/EncodedValues.cs#L70-L106) ·
[Controller export](https://github.com/irusanov/ZenTimings/blob/v143.791/WPF/Export/SnapshotBuilder.cs#L663-L690)

### 7. Include PR #109’s CPU temperature in manual and live exports

The proposed main-window **CPU temperature** option and **CPU (Tctl/Tdie)** in the Sensors window show the same
thermal-register reading. Our v143.791 8600G export
had a Nuvoton `CPU Core` reading, VRM temperatures and both DIMM temperatures. We used LHM to obtain the
explicitly labelled CPU Tctl/Tdie on this system and on a 5700X.

Ivan, you suggested exposing the sensor from ZenStates-Core and enabling its reads at runtime. When that work
proceeds, could selecting the sensor in an export or a client session also enable it? We'd like **File → Export**
to include the latest completed reading once and **Live Snapshot or a client session** to expose it on subsequent
refreshes while requested, even with the Sensors window closed. All consumers could share one acquisition. A
missing reading can be null, with the label and °C identifying the quantity, including corrected Tdie on older
CPUs with an offset. Would extending the existing exporter to consume that core sensor fit the direction you
and b1zya are discussing?
[Current sensor export](https://github.com/irusanov/ZenTimings/blob/v143.791/WPF/Export/SnapshotBuilder.cs#L726-L766) ·
[CPU-temperature readout](https://github.com/b1zya/ZenTimings/blob/1bc2b43934ee0b3b98ca67379af4b05d0c592780/WPF/MainWindow.xaml.cs#L1035-L1083) ·
[Ivan's review of PR #109](https://github.com/irusanov/ZenTimings/pull/109#issuecomment-5866362359) ·
[b1zya's proposed follow-up](https://github.com/irusanov/ZenTimings/pull/109#issuecomment-5869152546)

### 8. Start Intel support with a read-only decoder for one validated platform

Would you welcome a first contribution for LGA1700 DDR5? SolidSnake1765's
MIT-licensed C# exporter reads Intel memory-controller timing registers through PawnIO. CPU ZeeZ has a separate
open-source decoder. The C# exporter's Alder/Raptor Lake path returns the first usable channel. One possible first
PR would adapt that code with attribution, report each populated channel separately and validate it on one LGA1700
DDR5 configuration. Would that belong in ZenStates-Core with the results exposed through ZenTimings, or would you
prefer a sibling project? Which register captures and independent timing readouts would you want for review?
[C# timing decoder](https://github.com/SolidSnake1765/rtss-overlay-preset/blob/75382e56c188d46100fe05062f23775d386c3b5a/src/Exporter/MemoryTimings.cs#L360-L394) ·
[Exporter licence](https://github.com/SolidSnake1765/rtss-overlay-preset/blob/75382e56c188d46100fe05062f23775d386c3b5a/LICENSE) ·
[CPU ZeeZ Intel decoder](https://github.com/joaoregis/cpuzeez/blob/v1.1.0/src/chipset/intel.rs#L193-L207)

### 9. Document schema compatibility for downstream readers

TMR compares applied timings saved in two results by channel and field name. We propose that clients ignore additional
fields within a compatible version and that `schema_version` change when a field is renamed, removed, or changes units
or meaning. Does that match the contract you want downstream readers to rely on?

We credit ZenTimings as the source in TMR. Is there wording or a link you prefer?
