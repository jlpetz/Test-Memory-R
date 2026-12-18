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

PR #109 is open. It adds the worker read for the main readout and Sensors window. Its author tested a 9800X3D.
Its older core pin checks only bit 19 for the 49 °C adjustment. A follow-up should use the current core when
rebasing. The reading and decoder can be shared without importing LHM or duplicating the GUI work.
[PR worker read](https://github.com/b1zya/ZenTimings/blob/1bc2b43934ee0b3b98ca67379af4b05d0c592780/WPF/MainWindow.xaml.cs#L993-L1038) ·
[GUI cache](https://github.com/b1zya/ZenTimings/blob/1bc2b43934ee0b3b98ca67379af4b05d0c592780/WPF/MainWindow.xaml.cs#L1081-L1083) ·
[PR core pin](https://github.com/irusanov/ZenStates-Core/blob/3cd193166fde06f064e591e0a319cf58953498ed/Cpu.cs#L1575-L1610)

The local review patch adds `readings.cpu_tdie_c` to the Sensors selection in both one-off and live exports.
The GUI and exporter share the worker's single measurement. On supported Zen families, Sensors can be selected
before the first successful reading, including on a board with no other sensor group. A first request may return
null until a refresh completes. With Auto Refresh off it returns null. It adds no synchronous hardware read to
the exporter. The patched WPF Release compiled on the PR's original source and core pin. The built JSON writer
round-tripped 42.125 °C and null. Hardware validation of the ZenTimings value and timing remains open.

TMR's current ZenTimings reader extracts power-table voltages and DIMM telemetry. Once upstream agrees the CPU
field and its meaning, add an explicit mapping and verify recordings with a ZenTimings-only feed, an older export,
and both providers enabled. Each CPU reading should retain its provider and label so the user can compare them.
[Current reader](../../src/hardware/zen.rs#L165-L197)

## Draft for owner review

Proposed replacement text for discussion #122. The private lab archive holds the 5700X overclock snapshot from
5 November and the 8600G one-off snapshot from 18 December. The DDR4 display strings below come from the decoder
bundled with the 5700X build.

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

- **Local duplex named pipe** is our preference. One launch switch enables it. Timings, live configuration and
  cached reads use the same connection without reserving a TCP port. The provider owns message framing, access and
  cleanup on disconnect. Would same-account access by default, with an explicit read/write grant for a second
  local automation account, fit how you want to support desktop and WinRM sessions? [Draft implementation](https://github.com/irusanov/ZenTimings/pull/123)
- **Loopback HTTP** supports the same requests and makes it easy to inspect replies from a browser or script,
  as with LibreHardwareMonitor. It adds a listener and port, and the server must decide who can change settings.
- **Shared memory** lets many local readers copy the latest sample independently. It needs a versioned layout,
  a way to copy a complete update and a control channel for per-run requests. A bounded ring would add value for
  consumers who need every intervening sample. For ours, counting missed refreshes is sufficient.

Would adding that refresh metadata to today's file be a useful first step? How should a portable client discover
an existing endpoint or a user-selected file? A one-shot stdout export would also suit timings-only scripts.

**Could DDR4 BIOS-controller exports carry the resistance a user sees in the GUI?** Our 5700X JSON (142.714+9e482d3)
has `config.ddr4_bios_controller.ProcODT = 56`. This is a valid register encoding for **40.0 Ω** of processor-side
termination. A user comparing a saved run with a BIOS setting would expect 40 Ω. The same capture has `RttNom = 7`
for DRAM nominal termination. Its DDR4 mode-register encoding selects **RZQ/7**. With the nominal 240 Ω DDR4
reference, that is about **34.3 Ω**. The GUI decoder displays `RZQ/7 (34)` using whole ohms.

In v143.791 both manual and live JSON still emit the integers when the DDR4 BIOS-controller section is selected.
On the 8600G the separate DDR5 APOB section already gives us `raw: 60` and `text: "30.0 Ω"` for ProcOdt.
Would you keep the existing raw fields and add the GUI label and a numeric nominal resistance in ohms wherever
your decoder knows it? DDR4 RTT fields should retain their RZQ label. Disabled, Hi-Z or unknown encodings could
omit the numeric resistance. Using the appropriate decoder for each memory generation and field would also keep
a future reader from interpreting the same integer using the wrong table.
[DDR4 GUI](https://github.com/irusanov/ZenTimings/blob/v143.791/WPF/MainWindow.xaml.cs#L1009-L1058) ·
[DDR4 decoder](https://github.com/irusanov/ZenStates-Core/blob/869b7e82572337e5a673e92230edc92bddf0e44b/Dictionaries/EncodedValueDictionaries.cs#L104-L148) ·
[DDR4 reference resistance and label formatting](https://github.com/irusanov/ZenStates-Core/blob/869b7e82572337e5a673e92230edc92bddf0e44b/Common/EncodedValues.cs#L70-L106) ·
[Controller export](https://github.com/irusanov/ZenTimings/blob/v143.791/WPF/Export/SnapshotBuilder.cs#L663-L690)

**Could both exports include the CPU die temperature where supported?** With Sensors selected, our v143.791
8600G JSON had a Nuvoton `CPU Core` reading, SVI3 VRM temperatures and both DIMM SPD-hub temperatures. On both
the 5700X and the 8600G, LHM separately reported `Core (Tctl/Tdie)` from the CPU's thermal register. ZenStates-Core
already supplies this reading through `Cpu.GetCpuTemperature()`. PR #109 uses it on the refresh worker for the GUI.
Would you welcome a small export contribution that shares that read when either a GUI or export client requests it?
We'd like one labelled value in °C per completed refresh, available with the Sensors window closed, and a missing
value when the read fails. On older parts that have a control-temperature offset, a label identifying the actual
quantity (e.g. corrected Tdie) would help consumers.
[Current sensor export](https://github.com/irusanov/ZenTimings/blob/v143.791/WPF/Export/SnapshotBuilder.cs#L726-L766) ·
[Bundled CPU-temperature method](https://github.com/irusanov/ZenStates-Core/blob/aeeabc00b48456e0bf4013667a542c2352ffec58/Cpu.cs#L2254-L2297) ·
[CPU temperature proposal](https://github.com/irusanov/ZenTimings/pull/109)

**Where do applied Intel timings fit?** We need the timings actually applied by the controller on each channel.
Would you consider an Intel contribution to ZenTimings, prefer a sibling project, or point us to another tool?
Which controller generation and hardware captures would make that practical?

Finally, would opening two saved JSON snapshots and highlighting per-channel differences fit your plans for
ZenTimings? Can readers rely on a schema-version change for renamed or removed fields? We credit ZenTimings
as the source in TMR. Is there wording or a link you prefer?
