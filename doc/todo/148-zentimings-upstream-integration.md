# TODO 148 — ZenTimings one-shot timings and session-only sensor access

Coordinate the public discussion, implementation, review and first compatible upstream release. TMR currently reads
the v1.0 Live Snapshot file. Captures on the 8600G use its per-channel applied timings and per-DIMM temperatures.
The existing export remains available to users with an older ZenTimings build.

## Contribution

Opened upstream [Ideas discussion #122](https://github.com/irusanov/ZenTimings/discussions/122) after the 8600G
completed the single- and dual-provider captures. It links TMR and asks the maintainer about the interface,
second-account access and the related export questions.

[Draft PR #123](https://github.com/irusanov/ZenTimings/pull/123) targets upstream master with the opt-in
`--snapshot-pipe` listener. It offers one shareable snapshot of cached applied timings and the latest requested live
sensor groups at a negotiated interval. Each published hardware pass carries UTC completion time in milliseconds, a
sequence and a process instance ID. Releasing the subscription or disconnecting restores the GUI's cadence. The
pipe accepts local clients, defaults to the same account and allows an explicit second SID at launch.
The discussion also covers applied Intel timings, decoded DDR4 termination and drive-strength labels, CPU temperature,
saved-snapshot comparison, schema compatibility and attribution. [Original requirements and rationale](122-timings-and-temperatures.md#zentimings-maintainer-requests-refreshed-2026-12-18)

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
The TMR application still uses the file reader.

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

## Draft for owner review

Proposed replacement text for the existing discussion #122. The open pipe PR #123 and the private CPU-export
prototype have separate scopes. The private lab archive holds the 5700X overclock snapshot from
5 November and the 8600G one-off snapshot from 18 December. The DDR4 display strings below come from the decoder
bundled with the 5700X build.

The original eight topics included viewing one saved JSON snapshot and comparing two in ZenTimings. The published
discussion already asks about the viewer. TMR compares timings in its own saved results, so the viewer is an optional
ZenTimings feature. Schema compatibility is the integration requirement. Discovery and reuse of an already elevated
launcher remain relevant to unattended starts. The transport results below come from the local benchmark's raw trials.
[Original questions](https://github.com/jlpetz/Test-Memory-R/commit/191d16c626a93cc6d20b0742c8a85d3ea766ce43) ·
[Published discussion](https://github.com/irusanov/ZenTimings/discussions/122) ·
[Transport report and method](../../../baselines/2026-12-18-flight-recorder/controller-transport/REPORT.md)

---

Hi Ivan, thanks to you and b1zya for Live Snapshot. We use it to correlate memory-test errors with the applied
timings on each channel and the temperature of each DIMM. On a Ryzen 8600G, v143.791 gave us both channels and
both DIMMs. Our Windows stability tester is [Test Memory R (TMR)](https://github.com/jlpetz/Test-Memory-R).

**What would you prefer for unattended clients?** File → Export already gives us a one-off snapshot from the GUI.
Live Snapshot writes the selected sections together each time it publishes. Selecting timings and sensors therefore
repeats the timings in every file. We'd like to attach to a running ZenTimings, request the applied timings once,
then optionally select live sensor groups and a refresh interval for that run. A client could release or change
its request between runs and leave the user's saved settings intact. [One-off export](https://github.com/irusanov/ZenTimings/blob/v143.791/WPF/MainWindow.xaml.cs#L2652-L2664) ·
[Live Snapshot](https://github.com/irusanov/ZenTimings/blob/v143.791/WPF/Export/LiveSnapshot.cs#L200-L212)

Our poll and your refresh can drift. With Auto Refresh at 2 s on the 8600G, changing only “Write at most every”
from 2 s to 1 s moved publication from roughly every 4 s to roughly every 2 s. Returning the latest completed
batch, its UTC completion time in milliseconds, a refresh sequence and a process instance ID would let us date
a sample, count skipped updates and recognise a restart. Reporting the effective interval would also help when
the GUI needs a faster cadence. Which interface would best serve your other consumers?

- **A local duplex named pipe** is our preference for one Windows client reading about every two seconds. Our draft
  uses a single `--snapshot-pipe` startup switch to enable it. One connection carries commands and cached JSON.
  Each message has a four-byte length. It needs no TCP port or HTTP headers. Closing the connection releases
  the client's temporary settings. Our PowerShell test uses .NET's
  `NamedPipeClientStream` with a helper to write the length and read a complete reply. The pipe's access list
  can identify the account allowed to send commands. Would same-account access by default, with an explicit
  grant for an automation account using WinRM while the GUI runs in a desktop session, suit your users?
  [Draft implementation and protocol](https://github.com/jlpetz/ZenTimings/blob/6c83189b3922f320a8635a1a532d97f3897ca5d4/SNAPSHOT_PIPE.md) ·
  [Windows pipe permissions](https://learn.microsoft.com/en-us/windows/win32/ipc/named-pipe-security-and-access-rights)
- **Loopback HTTP** would let someone open a readings URL in a browser or use `curl` or PowerShell's
  `Invoke-RestMethod` directly. LHM's Windows Forms app uses .NET's `HttpListener`, backed by Windows HTTP.sys.
  ZenTimings could bind to `127.0.0.1` and reuse the same cached reply over HTTP keep-alive. It would need a port,
  request handlers and authorisation for configuration commands. A Windows URL reservation controls who may
  **serve** the URL. Other local users may connect to loopback, so the app must also decide which **clients**
  may change its cadence. A per-run token with release or expiry could handle abandoned sessions.
  Would the scripting convenience suit your wider audience?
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
We prefer the pipe because its Windows permissions and connection lifetime fit our sessions.

Would adding that refresh metadata to today's file be a useful first step? How should a portable client discover
an existing endpoint or a user-selected file, and learn which sensors and units the machine offers? For a timings-only
script, would a shareable export to stdout or a file followed by exit fit your plans? That export could omit serial
numbers and raw register dumps. Our unattended launcher can start elevated and reuse a running instance.

**Could DDR4 BIOS-controller exports carry the resistance a user sees in the GUI?** Our 5700X JSON (142.714+9e482d3)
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

**Could the CPU-temperature work in PR #109 also serve exports?** Its main-window **CPU temperature** option
and **CPU (Tctl/Tdie)** in the Sensors window show the same thermal-register reading. Our v143.791 8600G export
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

**Would you accept a read-only contribution adapting an existing Intel timing decoder?** SolidSnake1765's
MIT-licensed C# exporter reads Intel memory-controller timing registers through PawnIO. CPU ZeeZ has a separate
open-source decoder. The C# exporter's Alder/Raptor Lake path returns the first usable channel. One possible first
PR would adapt that code with attribution, report each populated channel separately and validate it on one LGA1700
DDR5 configuration. Would that belong in ZenStates-Core with the results exposed through ZenTimings, or would you
prefer a sibling project? Which register captures and independent timing readouts would you want for review?
[C# timing decoder](https://github.com/SolidSnake1765/rtss-overlay-preset/blob/75382e56c188d46100fe05062f23775d386c3b5a/src/Exporter/MemoryTimings.cs#L360-L394) ·
[Exporter licence](https://github.com/SolidSnake1765/rtss-overlay-preset/blob/75382e56c188d46100fe05062f23775d386c3b5a/LICENSE) ·
[CPU ZeeZ Intel decoder](https://github.com/joaoregis/cpuzeez/blob/v1.1.0/src/chipset/intel.rs#L193-L207)

**How should consumers interpret `schema_version`?** TMR compares applied timings saved in two TMR results by
channel and field name. Can readers ignore additional fields within a compatible version, and expect a version
change if an existing field is renamed, removed, or changes units or meaning?

We credit ZenTimings as the source in TMR. Is there wording or a link you prefer?
