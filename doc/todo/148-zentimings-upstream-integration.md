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

**Could DDR4 BIOS-controller exports carry the labels the GUI uses?** Our 5700X JSON (142.714+9e482d3) has
`config.ddr4_bios_controller.ProcODT = 56` and `RttNom = 7`. Those are valid register codes. ZenTimings decodes
them as `40.0 Ω` and `RZQ/7 (34)`. In v143.791 the manual and live JSON still use the same builder and emit the
integers when this section is selected. On the 8600G, the separate DDR5 APOB section already gives us both
`raw: 60` and `text: "30.0 Ω"` for ProcOdt. Could you add the decoded DDR4 termination and drive-strength labels
alongside the existing numbers so readers can show them without maintaining another decoder?
[DDR4 GUI](https://github.com/irusanov/ZenTimings/blob/v143.791/WPF/MainWindow.xaml.cs#L1009-L1058) ·
[DDR4 decoder](https://github.com/irusanov/ZenStates-Core/blob/869b7e82572337e5a673e92230edc92bddf0e44b/Dictionaries/EncodedValueDictionaries.cs#L104-L148) ·
[Controller export](https://github.com/irusanov/ZenTimings/blob/v143.791/WPF/Export/SnapshotBuilder.cs#L663-L690)

**Could both exports include a labelled CPU Tctl/Tdie reading where supported?** With Sensors selected, our
v143.791 8600G JSON had a Nuvoton `CPU Core` reading, SVI3 VRM temperatures and both DIMM SPD-hub temperatures.
PR #109 proposes a dedicated Tctl/Tdie read for the GUI. Could clients request that specific temperature, with
its source and unit, even when the Sensors window is closed? We'd like the latest cached value on each live read.
[Current sensor export](https://github.com/irusanov/ZenTimings/blob/v143.791/WPF/Export/SnapshotBuilder.cs#L726-L766) ·
[CPU temperature proposal](https://github.com/irusanov/ZenTimings/pull/109)

**Where do applied Intel timings fit?** We need the timings actually applied by the controller on each channel.
Would you consider an Intel contribution to ZenTimings, prefer a sibling project, or point us to another tool?
Which controller generation and hardware captures would make that practical?

Finally, would opening two saved JSON snapshots and highlighting per-channel differences fit your plans for
ZenTimings? Can readers rely on a schema-version change for renamed or removed fields? We credit ZenTimings
as the source in TMR. Is there wording or a link you prefer?
