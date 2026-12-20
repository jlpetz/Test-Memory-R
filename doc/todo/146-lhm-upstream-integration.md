# TODO 146 — LibreHardwareMonitor integration PRs and lab builds

Track the three WinForms changes and the PawnIO memory transport fix through upstream review, distribution and verification with TMR.

| Upstream change | State on 2026-12-21 | Behaviour TMR uses |
|---|---|---|
| [#2695 · Temporary session controls](https://github.com/LibreHardwareMonitor/LibreHardwareMonitor/pull/2695) | Open and ready for review, head `5405103` | `--web-server` or `=on` starts the loopback server. `=off` suppresses a saved listener for this launch. Omission uses the saved preference. Hardware categories and interval can also be set for the session or changed via `--allow-web-config`. |
| [#2696 · Completed hardware update metadata](https://github.com/LibreHardwareMonitor/LibreHardwareMonitor/pull/2696) | Open and ready for review, head `1a74df8` | Attribute a sensor tree to a completed update using its application instance ID, sequence and UTC completion time. Overlap with an update or change to the tree can yield a null stamp. |
| [#2697 · DDR4 page recovery in PawnIO](https://github.com/LibreHardwareMonitor/LibreHardwareMonitor/pull/2697) | Merged 2026-12-19 UTC as `6574388` | Rediscover DDR4 DIMMs and their temperatures when a previous SPD read left page 1 selected. |
| [#2701 · Local sensor pipe](https://github.com/LibreHardwareMonitor/LibreHardwareMonitor/pull/2701) | Open and ready for review, head `e77f18a` on upstream base `5e7d4eb` | Read the same sensor tree as `/data.json` without a TCP port. Windows enforces local-only access. The launching account can grant another account or group access by SID. |

## Lab build

PRs #2695 through #2697 share base `825536d`. The first portable Windows x64 .NET Framework 4.7.2 ZIP combines the two WinForms heads at local
merge `c4af18c2e58f`. Its SHA-256 is `6caa4373bc65e1dd169772c596aa3230aa9be319d5ded412ba4fc9d538f6df86`.
The private lab kit holds the ZIP, checksum, smoke results and deployment instructions. The ZIP includes
`LAB-BUILD.json` with the full source revisions. Extract the complete ZIP for each deployment.

A clean extraction exposed the selected network category at 1,000 ms. Changing the categories and interval over
loopback took effect in that session. Two reads of sequence 2 returned the same completion time. Sequence 3 completed
1,003 ms later. On graceful exit, the listener closed and the 19 saved settings checked retained their original values.

The first DDR4-fixed package uses that WinForms executable and the provider library from `5c07fa9`. Its SHA-256 is
`4357fbdeef5a4f3acb8c8cbf9ab04eb363e50a709a797004ceb09b45bdf591e7`. On the 5700X the original, fixed and
original library launches found zero, four and zero DIMMs on the same boot. The packaged fix then exposed all four
temperatures on three consecutive web refreshes. [DDR4 investigation](147-lhm-ddr4-dimm-discovery.md)

On the 8600G with two DDR5-6000 DIMMs, two original PawnIO launches and a third with the fix each reported two DDR5
slots and a complete scan in 1.15–1.17 s. All three exposed numeric temperatures for DIMMs 0 and 2. The fixed adapter
made one receive-byte probe at 0x30, which returned `DeviceMissing`. It issued no DDR4 page-selector writes.
Off-host, the same BlackSharp DLL recovered a simulated DDR5 hub from page 3 through its MR11 register with either
transport interface. The initial physical hub page on the 8600G was unmeasured.

## Local named-pipe transport

Private Windows Forms build `e55f17c72f9d` adds an independent **Options → Local named pipe** preference and a
read-only local request for the same sensor tree returned by `/data.json`. The lab ZIP includes the original DDR4-fixed
provider DLL. Its SHA-256 is `0b4714a0f44cb579a84a193544aafbe753d577f1aa4cca3500d92330079becc3`. Both switches
accept `on` or `off` per process. Seven WinForms launches verified both saved preferences, independent overrides and
a normal restart. PR #2695 covers the HTTP control. The standalone pipe PR #2701 uses the same pipe server source as this lab build.
Both x64 WinForms Release targets built. Headless tests exercised HTTP/pipe payload parity, two persistent clients, pause/resume and
reconnect. A medium-integrity reader under the same account read the sensor tree from an elevated synthetic provider.

TMR commit `62959b1` adds a reusable framed Windows pipe client and the per-run option `lhm-transport=named-pipe`.
The HTTP and pipe transports share JSON decoding, readiness, recorder columns, temperature extrema, refresh metadata
and poll budgets. The transport choice and exchange timing are recorded in each capture. [Connection setup](../../dist/docs/connected-apps.md#use-a-local-named-pipe-with-the-lab-build)

On the two AMD systems, eight all-thread High-priority stability runs delivered complete CPU and DIMM temperatures
on 368/368 HTTP attempts and 367/368 pipe attempts. Typical pipe replies were faster. The one missed pipe reply
recovered on the next poll. A separate client compared a fresh HTTP connection, a reused HTTP connection and a
reused pipe after each workload. When both connections were reused after load, median times differed by only 0.05–0.18 ms.
The PR includes the per-host medians, 95th percentiles, sample counts and connection policies. [Measurements and workload settings](../../dist/docs/connected-apps.md#http-and-named-pipe-under-full-cpu-load)

## Recorder and upstream follow-up

TMR records `lhm_poll.provider_refresh` when the tree supplies a valid stamp. Per-sensor extrema and counts still use
successful numeric observations, including two observations of one provider update. Missing, null or invalid stamps leave
the object absent. Earlier LHM builds and earlier TMR v3 recordings remain readable. [Flight recorder fields](../../dist/docs/guide.md#memory-timings-temperatures-and-voltages)

1. Track each review, its merge revision and the first published Windows Forms build that contains it. Update the
   local lab build if the switches, endpoint, JSON contract or DDR4 recovery behaviour changes.
2. Validate the published package on a signed-out lab host. Check startup and settings restoration, advancing and
   repeated sequences, a new instance ID after a normal restart, and an ordinary capture from an older provider.
   On the four-DIMM DDR4 host, confirm all four temperature IDs on successive fresh WinForms launches using PawnIO.
3. Point the lab deployment instructions at the verified upstream build when it covers all four changes. Keep the current
   package and its hash with the baselines for reproducibility.

TMR-side launch and readiness settings are tracked in [TODO 122](122-timings-and-temperatures.md#unattended-recording-and-readiness).
