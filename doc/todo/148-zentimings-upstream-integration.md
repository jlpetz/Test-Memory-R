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
