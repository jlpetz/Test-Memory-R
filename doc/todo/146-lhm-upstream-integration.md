# TODO 146 — LibreHardwareMonitor integration PRs and lab builds

Track the two WinForms changes and the PawnIO memory transport fix through upstream review, distribution and verification with TMR.

| Upstream change | State on 2026-12-19 | Behaviour TMR uses |
|---|---|---|
| [#2695 · Temporary session controls](https://github.com/LibreHardwareMonitor/LibreHardwareMonitor/pull/2695) | Open and ready for review, head `f0b3d0d` | Start the loopback server with session-only hardware categories and interval. The optional `--allow-web-config` permits runtime changes to both. Saved settings survive the session. |
| [#2696 · Completed hardware update metadata](https://github.com/LibreHardwareMonitor/LibreHardwareMonitor/pull/2696) | Open and ready for review, head `1a74df8` | Attribute a sensor tree to a completed update using its application instance ID, sequence and UTC completion time. Overlap with an update or change to the tree can yield a null stamp. |
| [#2697 · DDR4 page recovery in PawnIO](https://github.com/LibreHardwareMonitor/LibreHardwareMonitor/pull/2697) | Open and ready for review, head `5c07fa9`; first [CI run](https://github.com/LibreHardwareMonitor/LibreHardwareMonitor/actions/runs/50236968684) reports `action_required` with zero jobs started | Rediscover DDR4 DIMMs and their temperatures when a previous SPD read left page 1 selected. |

## Lab build

All three PRs share base `825536d`. The first portable Windows x64 .NET Framework 4.7.2 ZIP combines the two WinForms heads at local
merge `c4af18c2e58f`. Its SHA-256 is `6caa4373bc65e1dd169772c596aa3230aa9be319d5ded412ba4fc9d538f6df86`.
The private lab kit holds the ZIP, checksum, smoke results and deployment instructions. The ZIP includes
`LAB-BUILD.json` with the full source revisions. Extract the complete ZIP for each deployment.

A clean extraction exposed the selected network category at 1,000 ms. Changing the categories and interval over
loopback took effect in that session. Two reads of sequence 2 returned the same completion time. Sequence 3 completed
1,003 ms later. On graceful exit, the listener closed and the 19 saved settings checked retained their original values.

The default package for all lab deployments and tests uses that WinForms executable and the provider library from `5c07fa9`. Its SHA-256 is
`4357fbdeef5a4f3acb8c8cbf9ab04eb363e50a709a797004ceb09b45bdf591e7`. On the 5700X the original, fixed and
original library launches found zero, four and zero DIMMs on the same boot. The packaged fix then exposed all four
temperatures on three consecutive web refreshes. [DDR4 investigation](147-lhm-ddr4-dimm-discovery.md)

On the 8600G with two DDR5-6000 DIMMs, two original PawnIO launches and a third with the fix each reported two DDR5
slots and a complete scan in 1.15–1.17 s. All three exposed numeric temperatures for DIMMs 0 and 2. The fixed adapter
made one receive-byte probe at 0x30, which returned `DeviceMissing`. It issued no DDR4 page-selector writes.
Off-host, the same BlackSharp DLL recovered a simulated DDR5 hub from page 3 through its MR11 register with either
transport interface. The initial physical hub page on the 8600G was unmeasured.

## Recorder and upstream follow-up

TMR records `lhm_poll.provider_refresh` when the tree supplies a valid stamp. Per-sensor extrema and counts still use
successful numeric observations, including two observations of one provider update. Missing, null or invalid stamps leave
the object absent. Earlier LHM builds and earlier TMR v3 recordings remain readable. [Flight recorder fields](../../dist/docs/guide.md#memory-timings-temperatures-and-voltages)

1. Track each review, its merge revision and the first published Windows Forms build that contains it. Update the
   local lab build if the switches, endpoint, JSON contract or DDR4 recovery behaviour changes.
2. Validate the published package on a signed-out lab host. Check startup and settings restoration, advancing and
   repeated sequences, a new instance ID after a normal restart, and an ordinary capture from an older provider.
   On the four-DIMM DDR4 host, confirm all four temperature IDs on successive fresh WinForms launches using PawnIO.
3. Point the lab deployment instructions at the verified upstream build when it covers all three changes. Keep the current
   package and its hash with the baselines for reproducibility.

TMR-side launch and readiness settings are tracked in [TODO 122](122-timings-and-temperatures.md#unattended-recording-and-readiness).
