# TODO 148 — ZenTimings one-shot timings and session-only sensor access

Coordinate the public discussion, implementation, review and first compatible upstream release. TMR currently reads
the v1.0 Live Snapshot file. Captures on the 8600G use its per-channel applied timings and per-DIMM temperatures.
The existing export remains available to users with an older ZenTimings build.

## Contribution

The preferred interface is an opt-in local duplex named pipe. A client can request one shareable timings snapshot,
then request the latest cached sensor groups at a negotiated interval. Each completed provider refresh should have a
millisecond UTC timestamp, a sequence and an instance ID. Keep settings temporary and release the live request on
disconnect. Use local same-user access by default. Discuss an explicit grant for a second automation account.
The maintainer questions also cover applied Intel timings, decoded DDR4 termination and drive-strength labels, CPU
temperature, saved-snapshot comparison, schema compatibility and attribution. [Original requirements and rationale](122-timings-and-temperatures.md#zentimings-maintainer-requests-refreshed-2026-12-18)

## Acceptance on the TMR side

- Establish the session, obtain timings without enabling a live sensor export, and retain them in the recording header.
- With live readings requested, record provider time, sequence and instance separately from TMR time. Check repeats,
  a skipped update, disconnect and reconnect. Preserve GUI preferences across sessions.
- On Petz007 exercise timings-only plus LHM with ZenTimings sensors off. Keep the paired JSONL, result and run log.
- Track upstream review, the first published Windows build, and when TMR can offer the new interface in **Integrations**.
