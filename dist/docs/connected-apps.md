# Connecting ZenTimings and LibreHardwareMonitor

For crash recovery alone, leave **Flight recorder** on in **Settings → Integrations** or **General**. Full and compact runs write test progress,
error counts, CPU use and available memory every two seconds by default, even on a PC with no sensors. **Rec** beside **Notify**
turns green when TMR has written the JSONL header. [Recording locations, retention and recovery](guide.md#live-history)

Add **ZenTimings** to capture the memory timings actually applied on AMD, or **LibreHardwareMonitor** for live CPU and DIMM
temperatures on AMD and Intel. Install either app or both. Start them manually or enable **Start with TMR** for each companion
in **Settings → Integrations**. Each companion manages its own hardware driver. TMR can read its feed as your usual account.

## Starting companions with Windows elevation

The ZenTimings and LHM Windows Forms executables request administrator privileges. Windows checks the token of the process
starting them. An administrator normally launches apps from the desktop with a filtered token. [ZenTimings manifest](https://github.com/irusanov/ZenTimings/blob/v143.791/WPF/app.manifest#L19) · [LHM manifest](https://github.com/LibreHardwareMonitor/LibreHardwareMonitor/blob/825536d1f9fbee053c1bd93a3f43dc3d562bcf88/LibreHardwareMonitor.Windows.Forms/Resources/app.manifest#L10) · [How UAC works](https://learn.microsoft.com/en-us/windows/security/application-security/application-control/user-account-control/how-it-works)

- **At the desktop**, enable the feeds and **Start with TMR** for the apps you want. TMR reuses a running companion. If one or both
  need to start, the all-users TMR installation in `%ProgramFiles%\TMR` can request one UAC prompt for its helper. The helper
  stays available to adjust priority and close the processes it started. Your TMR window keeps its original account and settings.
  You can also start a portable companion yourself and point TMR at its feed.
- **As a standard user**, you can save both **Start with TMR** switches and **Wait for enabled feeds before starting** in Settings.
  TMR applies the startup choices when you next open the window or start a run. With both startup switches off,
  waiting for readings from companions you opened yourself requires no elevation.
- **For a signed-out run**, use an elevated automation account and `--allow-admin`. TMR starts the companions with that account’s
  token. Install the provider and its driver before the unattended run. A noninteractive account requiring elevation gets a
  launch diagnostic. The existing wait and fail-or-continue settings determine whether the run proceeds with the available feeds.
  [TMR administrator settings](guide.md#where-tmr-keeps-its-files)
- **Close on TMR exit** is on by default for each companion TMR starts. An app you opened yourself stays open. Stopping a test
  keeps the companions available for the next test in the window. The default **TMR +1** runs both companions one named
  priority level above the workers. The default **Above normal** workers give **TMR +1 (High)**. With **Normal** workers
  the same setting gives **TMR +1 (Above normal)**. An old `auto` setting loads as **TMR +1**. Explicit fixed settings keep their class.
  The idle window uses the saved worker preference when starting companions. At run start TMR uses the effective plan and
  command-line settings. It reapplies relative choices when a plan block changes worker priority, and restores the original
  Windows class after each run. On exit it requests
  a graceful close and allows up to ten seconds per owned process. A companion still busy at that deadline can remain open.

The first run or calibration log includes the companion messages from opening the TMR window, including startup failures.
If TMR reuses a companion it started, each run also records the PID, executable path, original launch switches and priority
for that run. For an externally started companion, the entry identifies the running process and its expected feed.

For a stock installation, extract the complete provider under `%ProgramFiles%\ZenTimings` or `%ProgramFiles%\LibreHardwareMonitor`
and configure its ordinary file or loopback export once. For the tested private builds, extract the complete ZenTimings package to
`%ProgramFiles%\TMR Lab Companions\ZenTimings\da3a8dc0641c` (`f779b7805d15` for TMR 0.1.8) and the LHM package to
`%ProgramFiles%\TMR Lab Companions\LibreHardwareMonitor\0b4714a0f44c`. Place the executable directly inside the indicated folder.
Automatic startup searches the listed lab builds first, then the normal installation under `%ProgramFiles%`. A copy
opened manually from the desktop can supply readings. The **Use standard locations** setting selects where to find
the snapshot JSON and its export settings. Its search order is listed under **Set up ZenTimings on AMD** below.
When TMR enables a snapshot output, this ZenTimings build defers its automatic update and changelog prompts.
An ordinary launch from the desktop uses the user's saved update preferences.
`TMR Lab Runs` is used only when a selected file or the provider's export settings point there.
Use administrator-controlled folders and dependencies for elevated startup. Enable ZenTimings Advanced Mode for live pipe sensors.
With the private LHM build, choosing HTTP opens `127.0.0.1:8085` without authentication for this launch. Other accounts on
the same PC can read that feed. The named pipe restricts access to the provider account and its authorized reader.

For example, this elevated CLI run requests Zen timings once and lets LHM capture the live temperatures. Both use the lab builds’
pipes. TMR waits up to 45 seconds for its inputs before allocating test memory and writes the recorder header before the workload.

```powershell
tmr --cli --allow-admin test=Sleep cycles=1 memory=256MiB-target auto-detect=on zen-start=on lhm-start=on zen-transport=named-pipe lhm-transport=named-pipe zen-timings=on zen-sensors=off lhm-sensors=on lhm-interval-ms=1000 wait-for-feeds=on feed-wait-seconds=45 fail-on-timeout=on record=full live=on live-keep=paired
```

**Match TMR interval** requests the recorder cadence from the provider. The private Zen pipe accepts any whole interval from
1,000 to 60,000 ms for a live subscription. The private LHM launch accepts 250, 500, 1,000, 2,000, 5,000 or 10,000 ms.
For a single run use `zen-interval-ms=1500`, `lhm-interval-ms=500`, or `match` for either. The recorder keeps its own polling clock.
In file mode, when the installed ZenTimings advertises launch cadence controls, TMR sets its hardware refresh to
**Expected ZenTimings export interval** (initially the recorder interval) and requests a snapshot after each completed refresh.
Older ZenTimings builds use their saved refresh and file write intervals. A manually opened LHM uses its own update interval. For custom slow feeds,
allow enough startup time for two provider updates. For `zen-priority` and `lhm-priority`, choose a fixed process class
(`normal`, `above-normal`, `high`, `realtime`) or a position relative to the workers (`tmr-2`, `tmr-1`, `tmr+0`, `tmr+1`, `tmr+2`).
Relative choices count named levels and stop at **Idle** or **High**. **Realtime** is an explicit choice for the whole companion
process. It can delay keyboard, mouse and disk activity. Windows may grant High for a Realtime request. The run log records the
requested and observed classes. A companion started outside TMR keeps its own priority.
Use `zen-close-on-exit=off` or `lhm-close-on-exit=off` to keep an instance TMR started after TMR exits.

## Minimum versions

| Reading | First compatible stable release | What TMR reads |
|---|---|---|
| ZenTimings applied AMD timings and available DDR5 sensors | **v140.665** | Live Snapshot JSON schema `1.0`, with timings per channel and supported SPD hub temperatures and DIMM rails. The interface first shipped in **v140.644 beta**. [Stable release](https://github.com/irusanov/ZenTimings/releases/tag/v140.665) · [First beta](https://github.com/irusanov/ZenTimings/releases/tag/v140.644) |
| ZenTimings DDR4 DIMM temperatures | **v141.706** | Adds the module’s thermal sensor to the same file as `dimm_temp_c` when the DIMM has one. First available in **v141.703 beta**. [Stable release](https://github.com/irusanov/ZenTimings/releases/tag/v141.706) · [First beta](https://github.com/irusanov/ZenTimings/releases/tag/v141.703) · [DDR4 export](https://github.com/irusanov/ZenTimings/blob/v141.706/WPF/Export/SnapshotBuilder.cs#L886-L924) |
| LibreHardwareMonitor CPU and DIMM sensors | **v0.9.5** | The Windows app’s `/data.json` supplies `SensorId`, `Type` and `RawValue`. v0.9.4 already had the endpoint but omitted `RawValue`. The loopback setting below varies by build. [v0.9.5 release](https://github.com/LibreHardwareMonitor/LibreHardwareMonitor/releases/tag/v0.9.5) · [v0.9.5 JSON fields](https://github.com/LibreHardwareMonitor/LibreHardwareMonitor/blob/v0.9.5/LibreHardwareMonitor/Utilities/HttpServer.cs#L723-L739) · [v0.9.4 JSON fields](https://github.com/LibreHardwareMonitor/LibreHardwareMonitor/blob/v0.9.4/LibreHardwareMonitor/Utilities/HttpServer.cs#L611-L628) |

These minimums come from the tagged source and releases. Which sensors produce a value depends on the CPU, board and DIMMs.

## Set up ZenTimings on AMD

1. Start ZenTimings and let its timings and sensors populate. Under **Tools → Options**, enable **Advanced mode** and **Auto refresh**.
2. Open **File → Live snapshot file…**, enable the live file and choose **JSON**. Select **Timings, all channels** for startup
   capture. For live readings, also select the power table and DIMM voltage and temperature sections. Save the settings.
   [ZenTimings menus](https://github.com/irusanov/ZenTimings/blob/v140.665/WPF/MainWindow.xaml#L48-L63) · [Export options](https://github.com/irusanov/ZenTimings/blob/v141.706/WPF/Windows/ExportDialog.xaml.cs#L82-L105)
3. In TMR, open **Menu → Settings → Integrations** and enable the ZenTimings inputs you want. File discovery checks
   the directory of a running ZenTimings copy, followed by `ZenTimings` under TMR home, `%ProgramFiles%`,
   `%LOCALAPPDATA%` and `%ProgramData%`. TMR reads `settings_export.xml` to find the selected JSON directory and filename.
   Without a settings file it checks `live_snapshot_device_config.json`. If multiple running copies have different exports,
   or you want to use a manual snapshot, select the file with **Choose…**.
4. Before **Start**, hover over `ZT-T` to check that TMR sees fresh timings. If you only want timings, turn off the ZenTimings
   live input and close ZenTimings once the tooltip says the run captured them. For temperatures and voltages, keep it refreshing.

For a single timings capture in ZenTimings v143.791, you can also use **File → Export…** with auto refresh on. Include
**Timings, all channels** and omit serial numbers and raw dumps. Use **Choose…** in TMR to select the saved JSON and start the
run while the snapshot is fresh (up to 30 seconds old at discovery). TMR saves the timings once. With the live file enabled,
ZenTimings includes all its selected sections each time it writes, even when TMR only uses the live sensors after startup.
[ZenTimings manual export](https://github.com/irusanov/ZenTimings/blob/v143.791/WPF/Windows/ExportDialog.xaml.cs#L293-L335)

### One-time timings and optional live readings over a pipe

For a pipe-only recording with the private ZenTimings build, start `ZenTimings.exe --snapshot-pipe --snapshot-file=off`.
Both switches accept `=on` or `=off`. A bare switch means `on`. Omitting `--snapshot-pipe` leaves the pipe off.
Omitting `--snapshot-file` uses the saved Live Snapshot setting. For live readings, enable **Advanced Mode**.
In **Settings → Integrations → ZenTimings connection** select **Local named pipe**, or pass `zen-transport=named-pipe`
for one run. **ZenTimings snapshot file** is the default.

- For timings with LHM sensors, enable **ZenTimings · timings at run start** and **LibreHardwareMonitor · live sensors**.
  Leave **ZenTimings · live sensors** off. TMR requests the applied timings
  once for the recording header. Only LHM supplies live sensor rows.
- For live ZenTimings readings, enable **ZenTimings · live sensors**. TMR requests the live groups for the
  session. ZenTimings returns its effective refresh interval and releases the request when the session ends. For unattended
  capture, enable **Wait for enabled feeds** so TMR can confirm the sensor list across two hardware refreshes.
- For a standalone JSON file from the same private build, run `ZenTimings.exe --export-timings timings.json`.
  Use `--export-timings -` with redirected stdout for a script. The file can be selected as the timings input in TMR.

The pipe defaults to the account running ZenTimings. To grant a second local automation account access, add
`--snapshot-pipe-reader=<SID>` when starting ZenTimings. Older builds continue to work with the file setup above.
[ZenTimings interface proposal](https://github.com/irusanov/ZenTimings/discussions/122)

## Set up LibreHardwareMonitor on AMD or Intel

1. Start the LibreHardwareMonitor Windows app. Under **File → Hardware**, enable **CPU** and **RAM**. Look for a temperature
   reading in the app’s sensor tree for each device you want to monitor. [LibreHardwareMonitor releases](https://github.com/LibreHardwareMonitor/LibreHardwareMonitor/releases)
2. Open **Options → Remote Web Server → Interface / Port**. Choose `127.0.0.1` and port `8085` if your build offers it. In
   v0.9.5 and v0.9.6, the address list can omit loopback. For a local-only listener on those systems, use an upstream Windows
   Forms build containing PR #2579. `0.0.0.0` listens on all network interfaces. [Upstream loopback fix](https://github.com/LibreHardwareMonitor/LibreHardwareMonitor/pull/2579) · [Official builds](https://github.com/LibreHardwareMonitor/LibreHardwareMonitor#nightly-builds)
3. Switch on **Options → Remote Web Server → Run**. On the same PC, open `http://127.0.0.1:8085/data.json` in a browser.
   TMR needs the JSON tree to open without a login. It connects only to that address and port. [Web server controls](https://github.com/LibreHardwareMonitor/LibreHardwareMonitor/blob/v0.9.6/LibreHardwareMonitor/UI/MainForm.Designer.cs#L968-L996)
4. Enable **LibreHardwareMonitor · live sensors** in TMR’s **Integrations** tab. Leave the app running.
   A green `LHM` dot means TMR received usable readings. **Sensor collection → Light** includes CPU and DIMM temperatures and
   measured AMD core/SoC voltages. **Full** also includes fans, clocks, power and other published channels. A category needs
   to be enabled in LHM for it to publish those sensors. TMR also records the completion time and sequence of
   LHM's hardware update when the server supplies them. [Recording fields](guide.md#memory-timings-temperatures-and-voltages)

### Use a local named pipe with the lab build

In a Windows Forms build that supports it, select **Options → Local named pipe** to save a preference. For an
unattended launch, use `--named-pipe=on --web-server=off` for the pipe alone, or `--web-server=on --named-pipe=off`
for HTTP alone. Each switch overrides its own saved preference for this process. A bare switch means `on`. Omitting
a switch uses its saved GUI setting. Enable the hardware categories you want LHM to collect.

In TMR, select **Settings → Integrations → LibreHardwareMonitor connection → Local named pipe**. For a single run,
use `lhm-transport=named-pipe` or `lhm-transport=http`. HTTP is the default for existing installations. TMR checks
the selected transport and records its name in the JSONL header. A pipe connection reads the same sensor IDs, units
and hardware refresh metadata as the local web server. Keep one pipe-enabled LHM instance available to TMR. The pipe
accepts clients on this PC under the account running LHM. To grant another local automation identity access for that
launch, pass `--named-pipe-reader=<account-SID>` alongside `--named-pipe`.

## Check a run

**Auto-detect companions** and all three inputs default to on. Turn off the master switch for a recorder-only setup.
It remembers the individual selections. GUI and CLI use this TMR home’s `settings\window.json` (`window-<SID>.json` for
an elevated run). For a CLI-only setup, set `"auto_detect": false` inside its `"integrations"` object to disable the readers.

Between runs, click **Rec** to change the recording preference. With auto-detection on, click **ZT-T**, **ZT-S** or **LHM** just
below it to change that input and refresh its preview. Each click updates the same preference as Settings.
During a run the dots report its actual recording and feed status. Hover for details.

| Header control | What to look for |
|---|---|
| `Rec` | A solid blue dot means recording is enabled for the next run or the file is opening. A hollow grey ring means off. The dot turns green while the JSONL writer is active and red if writing fails. |
| `ZT-T` | Green before the run means a fresh timing snapshot is ready. During the run it means timings were captured. Hover for the data rate and primary timings. |
| `ZT-S` | Green means live readings are arriving. Amber means they are still usable but the observed export interval consistently exceeds your target. Hover to see timing and repeat counts. If it turns red, check Auto Refresh and the selected file. |
| `LHM` | Green means the selected connection returned usable sensors. If it turns red, check the readings in LHM and that its selected listener is enabled. For HTTP, you can also check the browser URL above. |

A dotted feed circle means waiting for discovery. A red feed dot means readings are unavailable or stale. A disabled feed
stays hollow. At Stop or completion, **ZT-S** and **LHM** keep their final status and tooltip, including an amber **ZT-S**.
You can toggle **Rec** for the next run and still inspect both final feed indicators.

The final **ZT-S** and **LHM** tooltips and the **Sensor feed reliability** section of the Log show how many polls returned a
usable numeric reading out of the attempts. The totals include the accepted opening sample and polling rounds published before
the run ended. Startup probes and skipped retry intervals are excluded. Consecutive failed polls count as one dropout.
A repeated provider update can still supply a usable reading. An older update from the same provider instance counts as a failure.
Delayed periods count episodes when the provider reported stale data or the last reading expired.

When the companion identifies its refreshes, TMR shows distinct updates, repeated reads, and the longest observed time
without a new update, including the interval from the last update to the end of the run. TMR measures these intervals when the
reader receives a sample. An unstamped numeric reply interrupts the timing. With an unstamped provider, the successful and
failed poll counts are still available.

TMR checks the enabled feeds at the start of every run. A live feed needs a fresh reading from at least one supported
numeric sensor. If the provider is absent, its export is stale or every sensor value is empty, TMR makes no further
requests to that feed until the next run. This also applies after an optional startup wait expires and you choose to
continue. A feed that supplied a reading and then drops out can reconnect during the same run. A timings-only capture
needs just its startup snapshot.

With **Rec** off, connected feeds still supply the display and saved sensor minima and maxima. With no connected live
feeds and **Rec** off, the sensor sampler stays off. With **Rec** on, TMR can still record the test’s progress.
**Menu → Demo** shows simulated readings.

**Sensor and recorder interval** sets both polling and recording to 1, 2 (default), 5 or 10 seconds. For readings
about every two seconds with ZenTimings v143.791, set **Auto Refresh** to **2000 ms**, Live Snapshot **Write at most every**
to **1 second** and TMR to **2 seconds**. The write setting is a minimum interval checked on each refresh. With both
ZenTimings settings at two seconds, the next refresh can arrive just before the write is due and skip that export. On an
8600G, changing only the write minimum from two seconds to one doubled the number of files published during a matched run.
LHM’s **Options → Update Interval** defaults to one second. The timing of brief voltage excursions depends on when the
companion actually samples them. [ZenTimings export timing](https://github.com/irusanov/ZenTimings/blob/v143.791/WPF/Export/LiveSnapshot.cs#L122-L159) · [LHM interval](https://github.com/LibreHardwareMonitor/LibreHardwareMonitor/blob/v0.9.6/LibreHardwareMonitor/UI/MainForm.cs#L362-L397)

**Expected ZenTimings export interval** tells TMR how often you want a new live snapshot. It defaults to the TMR interval.
If you deliberately export every four seconds and record every two, select **4 seconds** here. TMR uses this target to judge
the observed cadence and to configure a new ZenTimings process that supports launch cadence controls. For an existing instance
or a build without those controls, set its refresh and export intervals in ZenTimings. Occasional repeats are normal when the clocks drift.
An amber dot keeps showing temperatures. Compare the observed interval and target in its tooltip before adjusting ZenTimings.

The GUI shows the current CPU core average, hottest core and DIMM temperatures where available. With only die, CCD or package
readings it names the measurement. TMR keeps the DIMM slot label supplied by ZenTimings. When only the SPD address is known,
TMR displays `DIMM #0` through `DIMM #7` for addresses `0x50` through `0x57`. For example, `DIMM #2` identifies address `0x52`.
Its physical socket depends on the board. The recording keeps the address in the sensor ID.
With the flight recorder off, the GUI still shows live values, and a saved result includes
available startup timings, sensor minima, maxima and observation counts. To examine temperatures and voltages
around the first error, keep a paired recording. To compare a timing change against throughput or measured latency, open the
two results files in **Compare**. [Reading the hardware data and locating the first error](guide.md#memory-timings-temperatures-and-voltages)

### Waiting for companions before a test

For an unattended capture, enable the feeds you need in **Settings → Integrations** and start the companions manually or with TMR.
Turn on **Wait for enabled feeds before starting**. TMR checks them together before allocating test memory or measuring
a calibration. **Maximum wait (seconds)** defaults to 30 for the whole group. The GUI and CLI report progress.

- **ZenTimings timings** needs one shareable set of applied timings.
- **ZenTimings sensors and LHM with refresh metadata** need two observed updates with the same supported sensor IDs and
  units. Each update must be fresh and contain at least one numeric value. The age limit is 30 seconds, extended to three
  effective refresh intervals on the Zen pipe when that is longer. An identified DIMM
  can have a null temperature and fill its column later. Repeated reads of one update count once. Older ZenTimings files
  use the readings timestamp. When a sequence is available, TMR checks for an advance within the same provider instance.
- **Older LHM releases** expose no hardware clock. TMR accepts one response with a supported numeric sensor.

Two matching updates can arrive before a provider discovers every device. If a comparison requires particular DIMMs,
check their sensor IDs in your launcher as well. The recorder keeps the startup columns for the whole run.

After setup, TMR checks the live feeds that passed the wait again, just before recording and starting the workload.
If a live feed disappeared, restarted or changed its sensor list during setup, TMR names it and applies your fail-or-continue setting.
It retains the one-shot timings snapshot. If opening the recording takes a full polling interval, TMR checks those live
feeds once more before releasing the workers. A green idle preview never qualifies a live feed for the run.

By default TMR reports any missing inputs at the deadline and continues with the available ones. Enable
**Fail startup if a feed times out or the recording cannot start** to stop instead. When recording is on, the same
policy covers writing the JSONL header and first sample before the workload starts. During a run, a write failure turns
**Rec** red and logs one warning for the incident. A successful retry turns it green again and logs recovery. A gap in
the recording covers the missed samples.

For a single CLI run, add `wait-for-feeds=on feed-wait-seconds=30 fail-on-timeout=on live=on`.
Leaving the wait off preserves the ordinary shared 500 ms discovery pass before the workload. Registered LHM feeds use
the [runtime budgets and retry behaviour](guide.md#memory-timings-temperatures-and-voltages) under either setting.

## Measured collection cost

On a Ryzen 5 8600G, polling both companions every two seconds used about **0.06% of one logical CPU** in TMR while its
test worker slept. Keeping a paired flight recording added about **16 KiB of writes over 26 seconds**. We also measured
throughput while six workers ran the same memory test.

| TMR settings | TMR CPU time in 26 s with a sleeping worker | TMR logical writes in 26 s | Six-worker Mem-MovingInv mean |
|---|---:|---:|---:|
| Feeds off, recording off | 0 measured ticks | 0 KiB | 63.959 GiB/s |
| Both feeds on, recording off | 15.625 ms | 0 KiB | 64.093 GiB/s |
| Both feeds on, recording on | 15.625 ms | 16.0–16.1 KiB | 63.812 GiB/s |

Each setting ran twice in reverse order on the second pass. We measured the middle 26 seconds of each 30-second
`Sleep` step to exclude startup and shutdown. Windows accounted for TMR's CPU time in 15.625 ms ticks. The write
counts are process I/O and can include buffered writes. Both companions kept refreshing in every trial. Their own
CPU time ranged from 0.30–1.20% of one logical CPU for LibreHardwareMonitor and 1.92–3.30% for ZenTimings.

The throughput runs used 6 GiB and one normal-priority worker on each physical core. With recording on, mean throughput
was 0.23% below the feeds-off mean. The two recorded runs differed by 0.38%, so this test could not resolve a slowdown
that small.

### Keeping temperatures current under CPU load

When workers occupy every logical CPU, sensor apps compete with the test for CPU time. For companions started by
TMR, use **TMR +1** in **Settings → Integrations → Process priority**. This gives **High** with the default
**Above normal** workers. If the summary shows failed polls or long gaps, try **Normal** in **Settings → General →
Worker thread priority** with both companions at **TMR +1 (Above normal)**. To try that pairing for one run, use
`priority=normal zen-priority=tmr+1 lhm-priority=tmr+1`. If you started a companion yourself, its Windows process
priority stays as you set it.

On a Ryzen 7 5700X with 64 GiB of DDR4-3600, all 16 logical CPUs ran the same 26-step Performance plan. With
**Normal** workers and both companions at **Above normal**, ZenTimings provided a fresh reading on all 160 polls.
LHM supplied CPU and four DIMM temperatures on all 160 polls, with a hardware timestamp on 77. The preceding
run used **Above normal** workers and the same companion settings. It saw 112 fresh Zen readings and 75 complete
LHM readings across 158 polls. The two runs took 320 and 315 seconds respectively. Each pairing was measured once
using Zen file export, LHM HTTP and two-second polling.

On a Ryzen 5 8600G, both feeds answered all 286 medium-load polls at the default two-second interval. To test
the shortest supported interval, we polled every second with 12 High-priority workers on all 12 logical CPUs and a
12 GiB target. Each setting ran the same three stability steps twice. A complete sample held the CPU temperature and
both DIMM temperatures in the same recorder row.

| LHM process priority | 400 ms HTTP, 500 ms reader | 800 ms HTTP, 900 ms reader | Longest gap at 800 ms |
|---|---:|---:|---:|
| Normal | 175/182 complete | 178/182 complete | 2.365 s |
| Above normal | 180/180 complete | 180/180 complete | 1.259 s |

TMR now gives a registered LHM feed 800 ms for HTTP and 900 ms for the reader to finish. At Normal priority,
13 successful responses took over 400 ms. Four others still timed out waiting for headers. With LHM at Above normal,
95% of successful requests finished within 43 ms. The longest interval between poll starts across all eight runs was
1.044 s. Discovery allows 400 ms for HTTP and 500 ms overall. The default recording interval is two seconds.

In a follow-up on the same 8600G, **Above normal** TMR workers with LHM at **Normal** captured **182/182** complete
temperature samples and averaged **55.90 GiB/s**. **High** workers with the **LibreHardwareMonitor process** set to
**Above normal** in Task Manager captured **180/180** and averaged **55.92 GiB/s**. In the first pairing, 95% of
successful HTTP reads finished within 253 ms. In the second they finished within 47 ms. Each sensor follows its own
hardware update cadence. Where LHM supplies a refresh timestamp, the recording includes it so you can check the age.
[Reading poll diagnostics](guide.md#memory-timings-temperatures-and-voltages)

### HTTP and named pipe under full CPU load

We repeated the same three stability steps twice per transport on a Ryzen 5 8600G and a Ryzen 7 5700X. TMR ran
High-priority workers on every logical CPU with a 12 GiB target and polled every second. LHM ran at Normal and
refreshed every second. Both listener preferences were saved on. Each launch enabled just the selected transport,
and each run checked the actual listener states before and after measurement.

| System | Listener | Polls with CPU and every DIMM / attempts | Median / 95th percentile exchange | Longest gap between complete readings |
|---|---|---:|---:|---:|
| 8600G, two DIMMs | HTTP | 182/182 | 69 / 198 ms | 1.38 s |
| 8600G, two DIMMs | Named pipe | 182/182 | 5 / 236 ms | 1.51 s |
| 5700X, four DIMMs | HTTP | 186/186 | 86 / 417 ms | 1.52 s |
| 5700X, four DIMMs | Named pipe | 185/186 | 11 / 410 ms | 2.04 s |

The pipe usually answered sooner. On the 5700X it once took longer than the 800 ms budget to get the first reply
bytes. On the 8600G, both HTTP runs also had a final-seal recorder row with no attempted poll. The table counts
attempts and reports exchange times for successful replies. Keep the **Above normal** worker default when sensor
delivery matters with all CPUs occupied.

In the one-worker Sleep runs with two-second polling, named pipe reduced median LHM private memory by about
0.9 MiB on both machines. LHM used 0.36% of one logical CPU with either transport on the 5700X, and 0.96% with
HTTP versus 1.11% with pipe on the 8600G. TMR used 0.06–0.09% of one logical CPU. These short windows showed
no consistent CPU saving.
