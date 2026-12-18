# TODO 146 — LibreHardwareMonitor integration PRs and lab builds

Track the two WinForms changes separately through upstream review, distribution and verification with TMR.

| Upstream change | State on 2026-12-18 | Behaviour TMR uses |
|---|---|---|
| [#2695 · Temporary session controls](https://github.com/LibreHardwareMonitor/LibreHardwareMonitor/pull/2695) | Open draft, head `f0b3d0d` | Start the loopback server with session-only hardware categories and interval. The optional `--allow-web-config` permits runtime changes to both. Saved settings survive the session. |
| [#2696 · Completed hardware update metadata](https://github.com/LibreHardwareMonitor/LibreHardwareMonitor/pull/2696) | Open and ready for review, head `1a74df8` | Attribute a sensor tree to a completed update using its application instance ID, sequence and UTC completion time. Overlap with an update or change to the tree can yield a null stamp. |

## Lab build

Both changes share base `825536d`. The portable Windows x64 .NET Framework 4.7.2 ZIP combines the two heads at local
merge `c4af18c2e58f`. Its SHA-256 is `6caa4373bc65e1dd169772c596aa3230aa9be319d5ded412ba4fc9d538f6df86`.
The private lab kit holds the ZIP, checksum, smoke results and deployment instructions. The ZIP includes
`LAB-BUILD.json` with the full source revisions. Extract the complete ZIP for each deployment.

A clean extraction exposed the selected network category at 1,000 ms. Changing the categories and interval over
loopback took effect in that session. Two reads of sequence 2 returned the same completion time. Sequence 3 completed
1,003 ms later. On graceful exit, the listener closed and the 19 saved settings checked retained their original values.

## Recorder and upstream follow-up

TMR records `lhm_poll.provider_refresh` when the tree supplies a valid stamp. Per-sensor extrema and counts still use
successful numeric observations, including two observations of one provider update. Missing, null or invalid stamps leave
the object absent. Earlier LHM builds and earlier TMR v3 recordings remain readable. [Flight recorder fields](../../dist/docs/guide.md#memory-timings-temperatures-and-voltages)

1. Track each review, its merge revision and the first published Windows Forms build that contains it. Update the
   local combined build if the switches, endpoint or JSON contract changes.
2. Validate the published package on a signed-out lab host. Check startup and settings restoration, advancing and
   repeated sequences, a new instance ID after a normal restart, and an ordinary capture from an older provider.
3. Point the lab deployment instructions at the verified upstream build when it covers both changes. Keep the current
   package and its hash with the baselines for reproducibility.

TMR-side launch and readiness settings are tracked in [TODO 122](122-timings-and-temperatures.md#unattended-recording-and-readiness).
