# TMR user guide

TMR (Test Memory R) tests whether your memory, and its overclock, is stable. It is inspired by TM5
(TestMem5), built for today's Windows and hardware, and runs TM5's `.cfg` files. This guide is for TMR
0.1, its first public release: it works, but it is young, and its options and files may still
change between versions. The project's page has the details:
<https://github.com/jlpetz/Test-Memory-R>.

> **An unstable overclock can freeze, crash or restart your PC while TMR runs**: that is what a
> memory test is for. Save your work and close other programs first.

## Installing

- **The installer** (`tmr-<version>-setup.exe`, from
  [GitHub Releases](https://github.com/jlpetz/Test-Memory-R/releases)) installs for all users, in
  `C:\Program Files\TMR`, after a UAC prompt; or choose "Install for me only" on its first page, in
  `%LOCALAPPDATA%\Programs\TMR`, with no prompt. It adds TMR to the Start menu and `tmr` to the PATH,
  and Settings > Apps uninstalls it.
- **winget**, once TMR's package is accepted there: `winget install Petz.TMR`. winget installs it
  for you only, and brings the two runtimes below with it. For all users, install the runtimes
  first (the two commands below), then `winget install Petz.TMR --scope machine`: with `--scope`,
  winget asks the same scope of each package TMR depends on, and neither runtime offers both.
- **The bare `tmr.exe`**, from the same releases: put it in a folder of its own that you can write
  to. TMR keeps its files beside it ([run as administrator, elsewhere](#where-tmr-keeps-its-files)).

TMR needs:

- **Windows 11, or Server 2022 or later.** The window needs Windows 11 or Server 2025; the console
  runs on Server 2022 too.
- **A CPU from 2015 or later**: Intel 6th gen Core (Skylake) or AMD Ryzen (Zen) and later. TMR
  checks at startup, and says so on an older one.
- **The Microsoft Visual C++ Redistributable (x64)**, which most PCs have (the first command
  below). Without it Windows won't start `tmr.exe`. TMR takes it from Windows' `System32` folder
  only, where the Redistributable puts it: a copy of its DLL beside `tmr.exe` isn't used.
- **Windows App Runtime 2, x64 version 2.6.4 or later**, supplies the window's controls. If it is missing
  or too old, TMR offers to open Microsoft's download page. The second command below installs it.

On a new PC, these install both runtimes: the console needs the first, the window both.

```
winget install --id Microsoft.VCRedist.2015+.x64 --exact --source winget
winget install --id Microsoft.WindowsAppRuntime.2 --exact --architecture x64 --source winget
```

TMR bundles neither runtime, on purpose: each is shared by many programs, so your PC keeps one
copy of each up to date.

## Large pages, once

TMR tests fastest on large (2 MB) and huge (1 GB) pages, which need the "Lock pages in memory"
privilege. Grant it once, from a console run as administrator:

```
tmr --setup-large-pages
```

That grants it to you, the account you're signed in as. To grant it to a group you're in, or to
another account, name it after `Group:` or `User:`:

```
tmr --setup-large-pages Group:Administrators
tmr --setup-large-pages User:.\alex
tmr --setup-large-pages "Group:Remote Desktop Users"
```

The prefix says which you mean, as a user and a group can share a name. A name alone is looked
for on this PC and in the domain it's in; `.\alex` is this PC's own account `alex`, and
`CORP\witches` names the domain's (`Group:CORP\witches`). Put a name with spaces in quotes. The
English names of Windows' own groups (`Administrators`, `Users`, `Everyone` and the like) work on
Windows in any language.

Run as administrator, TMR asks too, when its account doesn't have the privilege: whom to grant it
to, your account first, then the groups you're in, the broad ones last and warned of (Users, and
the groups Windows puts everyone who signs in a certain way in, such as Everyone). A broad pick
asks again: any program of any of those accounts could then lock memory away from Windows.

Then sign out of Windows and back in, or restart it: a privilege reaches your programs only at
your next sign-in (Microsoft: a restart isn't needed). From then on TMR has it in every run, run as
administrator or not, whether you sign in as an administrator or as a standard account. On a PC in a domain, a domain Group Policy that sets this
privilege replaces one granted on the PC.

Without it TMR warns and asks first, whenever `maxpage=` allows large pages (as it does unless you
change it): it runs on regular 4 KB pages, which are slower, only when you say so this time, or
when you give `minpage=reg-page maxpage=reg-page`, which asks nothing. Not run as administrator, it
asks whether to run on them this time or quit, to be started as administrator. No answer (an
empty line, or the window's question closed) quits, running nothing. `tmr --remove-large-pages`
takes the privilege away again (from you, or from the `Group:` or `User:` named).

### Running as Administrator

Once the privilege is granted and you have signed in again, run TMR normally: it needs
administrator rights only to grant or remove the privilege. Started as administrator anyway (Run
as administrator, an elevated console, or an account that is always elevated, such as the
built-in Administrator), TMR still runs, with three differences:

- **It keeps its files in a home of its own**, `%ProgramFiles%\TMR Admin` unless `TMR_HOME` names
  another, not beside `tmr.exe`: its own configs, results, logs, calibrations and window settings
  (see [Where TMR keeps its files](#where-tmr-keeps-its-files)).
- **It asks before it tests**, after the large-page check: "Run memory tests as Administrator
  using <folder>?" Only yes runs the tests; anything else exits, having run nothing. In the
  window, **Settings → Allow administrator runs without asking** stops the question for your
  account, in that home, from when you switch it on. On the console, `--allow-admin` does the
  same for one run, for example `tmr --allow-admin plan=quick`, and a run with no console to
  answer from (a script, a scheduled task, a remote session) needs it: without it, the run exits
  with status 2. A config can't set it.
- **It refuses locations other accounts can change**: its home, the companions it starts, a
  notification script, and every folder above them. The message names the path, the access and
  the account. If you trust every account that can change them (a tool you use may have given its
  sandbox group Modify on `C:\`, for example), an administrator can allow them for their account:
  - When this stops the window from starting, TMR asks. **Yes** starts it and turns on
    **Settings → Allow unprotected locations**, under the administrator switch, for your account
    in that home. That switch turns it off again, or on when a companion or script is refused later.
  - Run normally, TMR starts companions through an administrator helper, after the UAC prompt.
    The helper asks the same question when it needs to; **No** starts no companions.
  - In a window that isn't elevated the switch is greyed. **\*Requires administrator to check or
    change** shows its state after the UAC prompt and offers to change it. It is the switch of the
    account that approves the prompt.
  - On the console, `--allow-unprotected` allows them for one elevated run, for example
    `tmr --allow-unprotected plan=quick`; without elevation it does nothing. A console run follows
    the switch too.

  **Warning:** TMR then uses, and runs as administrator, whatever those accounts put there, such
  as a replaced companion or notification script.

`--setup-large-pages` and `--remove-large-pages` never ask, and granting the privilege ends the run
so you can sign in again.

## Running a test

After installation and the large-page setup, these commands cover the usual starting points:

| Command | What it runs |
|---|---|
| `tmr plan=quick` | the stability tests once |
| `tmr plan=stability` | the stability tests for three cycles |
| `tmr config=my_tm5.cfg` | the tests and cycles from a config; see [Configurations](#configurations) |

The built-in plans leave 10% of available memory free by default and test the rest. `memory=`
changes that; a config can supply its own allocation settings. The first run on a machine also
measures the cache calibration, which takes about two minutes before testing starts.

A run tests every thread's whole share or none. When Windows can't find enough 1 GB and 2 MB pages
(they fragment as Windows runs), TMR finishes each thread on 4 KB pages, up to 5% of its share,
locked in RAM as the large pages are. A thread short by more stops the run before testing, saying
by how much and what to change: a bigger reserve (`memory=`), fewer threads (`cpus=`), a restart,
or another `minpage=`:

| `minpage=` | 4 KB pages |
|---|---|
| `reg-lock` (the default) | where the large pages run short, locked in RAM, up to 5% of a thread's share |
| `reg-page` | whatever the large pages leave, pageable: Windows may page them out under pressure |
| `large` | none: a thread the large pages leave short stops the run |

The Memory report's 4 KB column says which kind a run took.

- **Double-click TMR** (or its Start menu entry) for its window. The header and **System** tab
  show the CPU, caches, RAM and DIMMs before you press Start. Open **Run setup** for the plan,
  cycles, error action, CPU and memory controls, **Load file…** and the command-line box. The picker accepts
  experiment plans (`.tmrplan.json`), individual TMR configs (`.json`) and TM5 configs (`.cfg`). Choose a memory
  mode to reserve from available RAM, reserve from installed RAM, or target an allocation directly. Each takes
  a percentage or a size in GiB. Drag the slider, or focus it and use the arrow keys. GiB sliders span zero to installed
  capacity in 0.25 GiB steps. The command-line box accepts exact sizes, including fractions between slider steps.
  **Target GiB** sets the total to test before rounding. The two reserve modes first subtract the chosen amount from
  their respective bases. With 32 GiB installed and 24 GiB available, reserving 8 GiB leaves 16 GiB to test from
  available RAM or 24 GiB from installed RAM. A zero target leaves nothing to test.
  TMR splits the test amount among the selected workers, then rounds each share. The native default is **Up / 16 MiB**.
  An 8 GiB target gives eight workers exactly 1 GiB each. With fourteen workers, each share rounds up to 592 MiB
  for a total of 8 GiB + 96 MiB.
  The estimate shows the rounded total, RAM already in use and the reserve left for Windows. It shows the rounding
  adjustment when the total changes. Expand **Rounding** to see the calculation or change **Direction**
  (`blkround=up|down|nearest`) and **Granularity** (`blkroundtarget`). For the same fourteen workers, **Down / 16 MiB**
  gives 576 MiB each, or 128 MiB below the 8 GiB target. Set **Up / 1 GiB** if you want whole-GiB shares.
  **Use run default** restores the plan or config value for that control.
  TM5 configs normally round down to their Lock Memory Granularity. Both the estimate and the CLI allocation report
  flag a projected shortfall or a reserve below 2% of Windows-usable RAM.
  For advanced settings, `largechunk` sets the initial request size for 2 MiB pages. `largefloor` sets the smallest
  such request and supplies the rounding step when no granularity is specified. Huge-page-only runs
  (`minpage=huge maxpage=huge`) use a 1 GiB floor. TMR reports an incompatible explicit step before starting.
  A custom `blkroundtarget` must be a multiple of the applicable floor and fit
  within the larger of `largechunk` and `hugechunk`. If rounding would exceed the mode’s reference amount, TMR tries
  a smaller step. The expanded calculation shows the rule it used.
  TMR measures availability again at Start. Loading a config inherits its settings until you choose an override.
  Press **Start** to test. Setup collapses and becomes read-only during the run. The caption keeps the plan or config filename
  and the main overrides for screenshots. After a run, edit the next setup and press **Run again**.
  The ticker shows the data processed and the average speed since the current step began. The left end of the progress
  bar shows the recent speed across workers in MiB/s. Select its chevron or rate to open the last minute of throughput
  below the bar. **3 s avg** uses roughly the last three seconds of each worker’s active time. **Seal avg** measures
  from the start of the seal stage. The percentage in the middle tracks overall run progress.
  Finished steps appear in run order, oldest first. The list follows new steps while you are at the bottom.
  Scroll up to read an earlier result and return to the bottom to resume following. The final summary follows the
  last step. Click a row to open its report and use **↑** and **↓** to browse neighbouring reports.
  **Expand results** gives the Run tab to the results, with status, elapsed time, errors and the run action in a
  single header. When you expand the list, you can continue from the selected step with **↑** or **↓**.
  **Hide steps** gives the open report the full width. With the list hidden, **↑** and **↓** on the **Show steps**
  button still browse results. Click or Tab into the report to scroll or select its text. **Show steps** returns
  keyboard focus to the current row.
  **As chart** also opens this layout. **Dashboard** restores the gauges, and **Run setup** opens
  the setup controls. **Esc** leaves a chart or closes a selected report. **Copy**
  copies the displayed report. For an excerpt, choose
  **As text**, drag across the rows and press **Ctrl+C**. **As table** restores the formatted report,
  where you can also select a single value. Plan, System, Threads and Memory show the run's setup
  information.

  **Performance charts.** In a finished run with recorded benchmark measurements, open **Final summary → As chart**. In **Compare**, use
  **Choose files…** to replace the selection with one or more saved runs. TMR takes the first eight paths
  Windows returns and assigns them to A through H in that order, with A as the initial baseline. Windows can return
  files in a different order from your Ctrl/Shift clicks. Opening a comparison gives the report the space used by
  the live gauges. The compact header shows the current session's status, elapsed time and errors, with **Stop**
  available during a live test. **Dashboard** restores the gauges on Compare. **Expand results** hides them again.
  **Files (2/8)** means two of eight slots are filled. Expand the list to **Choose…** a file for one slot or remove it with **×**.
  Hover over a letter for the full path and run details. Click or right-click the letter, or focus it and press Enter, for **This run**
  and commands to copy the file name, folder or full path. **Make A** exchanges that file with A and preserves the other slots.
  The chart header starts at **All** unless a single manifest run specifies a **Plan report**.
  Scroll down through **Bandwidth**, **Latency** and **Turnaround**, or select one in the header to focus on it.
  The Run chart opens full width. Choose **Show steps** to browse the list beside it. Returning to **Final summary**
  restores the chart and its selected metric. This also works when inspecting a saved run.
  Each run offers the metrics it recorded. **As table** and **As text** open the underlying report. Run and Compare
  each remember their view and chart filter when you switch tabs. **Copy** includes the displayed metrics, run
  conditions and differences.

  For a working-set sweep, **Bandwidth by size** plots the measured sizes along a curve.
  Choose **Read**, **Write** or **Copy** to see the recorded sequential and shuffled measurements for that operation.
  **All** restores the other operations. **Bandwidth by tier** and **Latency by tier** show horizontal bars
  for the tier probes the sweep actually measured. Check the payload per worker when comparing the same
  cache tier on different machines. An ordinary sweep point near a cache boundary does not supply a tier bar.

  In a single bandwidth chart, colour identifies Read, Write or Copy. With multiple runs, the baseline has a
  dedicated colour and each reference carries its own colour and file letter. Sorting or removing a reference keeps
  the remaining colours stable. If you clear the baseline, the first remaining file takes the baseline colour.
  **Chart order** defaults to **Legend**.
  **Ascending** puts the lowest value first for each measurement, useful for latency. **Descending** puts the
  highest first, useful for bandwidth. Ties follow legend order, and partial or missing results follow the ranked
  bars. Sorting preserves file assignments and the comparison baseline. The legend gives the CPU model followed
  by the local start date and time. Read each run's
  percentage and absolute change from the baseline in the two columns inside the track. The axis gives
  the unit. A completed latency test using the same measurement method shows its observed change even when the
  working set changed. The warning glyph flags conditions such as worker count, working-set size or the mix of page
  sizes. Hover for the measurement, conditions and reason for the warning. Click the row or press Enter for the
  full details. Latency charts show recorded P5, P95 and P99 in right-aligned columns beside P50, even at minimum
  window width. The bar length represents P50. A dash marks a percentile the run did not record.

  Expand **Files** and select **Open in Run** beside a file to inspect that saved run across the tabs. The compact header shows
  the saved run’s verdict, elapsed time and error count. Hover over the time and errors to see the file path.
  **Run** shows the summary and every recorded step, with **Older steps** and **Newer steps** on runs longer
  than 200 steps. **Plan**, **System**,
  **Threads** and **Memory** show the configuration, machine and allocation recorded when the test ran. **Log** shows
  the last 1,000 lines when it finds a log with the same filename stem and run ID, first in the sibling `logs` folder,
  then beside the JSON. If a test is running, it continues while you inspect the saved run, including any enabled
  flight recording. **Stop live run** stops that test. **Back to live** returns to its current progress on the Run tab.

  Reopened steps use the live report layout in table, text and clipboard views. A full recording made with this
  version saves each measuring worker’s sample count and latency percentiles in its results JSON. For earlier full
  recordings, keep the matching log beside the JSON to recover the latency cells printed during the run. A JSON
  opened on its own shows the measurements it contains, with a dash for unavailable latency cells. Compact
  recordings keep per-worker rows only for workers with errors or alarms.

  Cache and DRAM each have a horizontal scale shared by all runs in that panel. Bandwidth is aggregate GiB/s.
  The working set is per thread. Read latency gives P50 in ns and the recorded percentiles where available.
  Fenced write gives ns per 64-byte line. The **Turnaround** line chart plots read latency under competing writes
  minus read latency under competing reads. A point below zero means reads completed sooner under write traffic.
  Whiskers span the recorded paired windows. Hover over a point for its target and measured read/write traffic.
  A single percentage sweep shows offered load as a percentage of its lower read/write peak. Compare overlays one
  line per run on a shared MiB/s axis because the same percentage can mean different traffic on different machines.
  Missing or unmatched levels leave gaps. Compare gives a numerical difference at matching rates and test conditions.

  Config and manifest runs show the registered measurement method and actual working set for each measured step.
  An edited test called `Lat-DRAM-Read` that chased 2 MiB appears as a 2 MiB dependent read. Earlier files can show
  these panels when the saved kernel and measured extent identify the measurement. Workload throughput from
  stability tests remains in the individual step reports.

  Fixed-size sweeps plot measured bytes per worker on a logarithmic horizontal axis. Bandwidth is aggregate GiB/s
  across workers. Each point is the median of its complete repeats. Hover to see the requested and actual bytes,
  repeat count, and range. A size with no complete repeat leaves a gap. Selected cache and DRAM tiers have separate
  labelled markers at their actual working sets within the sweep range. A latency marker's whiskers extend from
  the lowest captured P5 to the highest P95 when those percentiles were recorded. Bandwidth whiskers span the repeats.
  Separate block visits keep their own series. **Plan report** follows the manifest's selected panels and source
  blocks. **All** shows every available panel. **Copy** includes the displayed chart points.
  The CLI command `tmr --show-results <result.json>` lists the individual observations, including incomplete steps.

  **Log → Copy** copies the latest displayed log entries, up to 1,000 lines. **As text** holds those
  lines still while the run continues. **Copy** then copies the held lines, and **Ctrl+C** copies a
  selection. **Resume live log** takes you to the latest line and restores warning and error colours.
  You can try both views under **Menu → Demo**.

  **Menu → Settings** uses the main window's available space. You can resize the window while editing.
  The tabs and **Close** button stay visible as you scroll. **Esc** also closes Settings.

  **Appearance → Skin** starts with **TMR default (spaced)** on a fresh install. Choose **TMR default (narrow)**
  for tighter spacing with the same colours and fonts. Other skins include **Mint**, **Ember**, **Retro**, **Dracula** and **Black**.
  For brighter controls and charts, try **Neon Terminal** (cyan on near-black), **Afterglow** (pink on violet)
  or **Signal Studio** (orange controls and a cyan baseline). Each has a light palette too.
  Look for **PC ·** for hardware and utilities, **F1 ·** for the 2026 Formula 1 liveries, **Moto ·** for
  motorcycles and **Car ·** for road cars. Each skin has light and dark colours. For the red-on-black
  ROG look, choose **PC · ASUS ROG** and set the display mode beside **Skin** to **Dark**.
  **As Windows** follows the Windows app colour mode. **Light** and **Dark** switch the whole window,
  including the colour editor and its preview.
  The **Skin** picker includes three editable slots. Your previous Custom skin is **Custom 1**.
  Editing a built-in's colours, fonts or spacing copies that skin and your edit into **Custom 1**,
  replacing its previous contents. To keep working on **Custom 2** or **Custom 3**, select that slot before editing.

  **Vibrance** applies across skins. At 0% you see the original colours. Raise it to strengthen the accent
  on the gauge needles, selected tab, active switches and accent buttons. It also strengthens chart colours
  and increases the fill behind bar labels as their contrast allows. The picker and shared theme files
  keep the original colour values. Run verdicts and error indicators keep their status colours.

  **Load theme…** replaces the selected Custom slot. If a built-in is selected, the file goes into **Custom 1**.
  To compare two themes, select **Custom 2** and load the first file, then select **Custom 3** and load the second.
  Switch between them in **Skin** as often as you like. Closing Settings saves all three slots in the same window settings file.
  Load accepts a portable TMR theme or a saved `window.json`. The latter supplies the sender's selected skin and
  both palettes. Recorder, integration and other run preferences stay yours. If a font is missing, the window uses its usual fallback.

  **Save theme…** exports the selected built-in or Custom slot, including current edits, to a named JSON file. It includes
  both palettes, fonts, sizes, spacing and the skin's own chart options. Display mode, Vibrance and your two
  chart overrides stay in your window settings and apply across all slots. Keep as many theme files as you like.
  TMR reads its window settings on startup and opens an external theme only when you select it.
  You can also share a small theme with just the changes you want. The example shipped in `docs\` sets a 4-DIP margin and
  a teal accent in both light and dark mode. [Loadable example theme](example.theme.json)

  The theme format version is independent of the TMR release. Missing fields use TMR defaults, and version 1
  readers skip unfamiliar fields. An unsupported format version or an invalid value for a recognised field
  leaves your current appearance in place and shows the reason beside **Load theme…**.

  Expand **Layout** to adjust spacing in Windows device-independent pixels. Both TMR default skins leave 8 pixels
  around the window content. Spaced leaves 8 between sections and 6 between controls. Narrow uses 6 and 4.
  Section spacing also sets the padding inside cards. The window margin can go down to zero.

  Under **Fonts**, one installed family controls general text and formatted tables. The Log, plain-text reports
  and timer share a monospaced family, with separate sizes for the timer and report text. The default is
  Cascadia Mono with Consolas as a fallback. The CLI uses your terminal profile's font.

  Under **Colours**, choose the role to edit in the active palette. Use the display mode beside **Skin** to
  work on the other palette. **Window background** and **Primary text** also colour the
  title bar. **Accent and throughput** colours the selected tab, slider range and selected controls as well as
  the live throughput line. The example chart previews all eight series colours. With a full comparison, A uses
  **Chart · Baseline**, B uses **Chart · Current run**, and C through H use **Reference 1** through **Reference 6**.
  A shared theme can override `chart_series_1` through `chart_series_8` in either palette. Older themes retain their
  saved colours and inherit TMR's light or dark defaults for any missing ones.
  **Place labels and values outside bars** moves the operation and its measured value to either side of the track.
  **Highlight the bottom edge of bars** adds a bright series-colour line to each measured fill.
  Each has three choices. **Follow skin** uses the selected skin's setting, including one supplied in a shared file.
  Built-ins place the labels inside and leave the edge off. Choose **On** or **Off** to keep your preference across
  every skin and import. The preview, Run and Compare use these choices. When sharing a theme, the two fields under
  `appearance` carry the author's defaults. Your display overrides stay in your own window settings.
  **Control background** colours buttons and inputs. When sharing a custom skin, keep the
  light palette's control surfaces light and the dark palette's surfaces dark so WinUI's tab names, dropdown
  items, radio and switch labels stay readable. Cards, table stripes, status indicators and the progress bar
  have their own roles. Restore an individual colour or use **Restore appearance defaults (all slots)** to reset all three Custom slots,
  select **TMR default (spaced)**, set Vibrance to zero and return both bar options to **Follow skin**. Close Settings to save your edits.

  The window keeps its settings in
  `settings\window.json` in TMR's home (beside tmr.exe, or as [below](#where-tmr-keeps-its-files);
  run as administrator, one for each Windows account): the chart shown or hidden, the theme,
  whether a run starts as it opens (`tmr --gui --start` does that once), whether serial numbers are kept, the last run's
  parameters, its colours, and its size and place on the screen as it closed, maximized or not
  (it opens there again only if that is still on a screen). **Menu → Settings** sets the
  theme, header gauges, starting on open and the serial numbers, and, run as administrator, whether it asks
  before testing. The line above the box, the header's last, says
  before a run what cache calibration it finds; the first run on a machine measures one before its
  tests (about 2 minutes), or **Menu → Calibrate** measures it
  now, with the seal's fastest width. The menu saves a first calibration automatically. For an existing
  cache or seal calibration, choose **Keep existing** or **Replace** for that measurement. **Stop**
  ends calibration at its next checkpoint. The Log tab shows which completed measurements were saved.
- **Copy build details for a bug report.** Open **Menu → About TMR → Copy version/build info**. The report includes the Windows edition,
  feature version and full build number, followed by the loaded VC++ and Windows App Runtime versions. The run log shows these under
  **Startup Mode & Parameters**. CLI runs list Windows and VC++. About uses the main window's width for the report.
  To copy a few lines, drag across the text and choose **Copy** from the right-click menu or press **Ctrl+C**.
- **Choose workers in Run setup.** Pick **cores** for one worker per physical core or **threads**
  to include SMT siblings. **Skip cores** reserves whole physical cores, starting with the
  lowest-ranked ones. A built-in run reserves one by default. A TM5 import reserves zero.
  Choose **0** to use them all or **By core ID** to reserve a particular core.
  **Workers** takes a percentage of the remaining eligible CPUs or an exact count. For example,
  on 4 cores / 8 threads, reserving one core leaves 6 eligible threads. At 50% TMR runs 3 workers.
  The count updates as you edit. Hover over it for the logical CPU IDs and reserved core numbers.
  **Use run default** removes that override. A `skip-cores=2-4` range or `skip-cores=25%` in the
  command-line box also updates the preview.
- **Set thread priorities in Settings → General.** **Worker thread priority** defaults to **Above normal** for both
  GUI and CLI runs. If live readings drop out when every logical CPU is busy, try **Normal** workers with
  **Above normal** companions in Settings → Integrations. In TMR’s ordinary Normal process class, Above normal workers have Windows base priority 9
  and High workers have base 10. **Realtime (time-critical)** reaches base 15 in the same process class.
  The run monitor and companion readers follow the workers. **Window thread priority during a run** defaults to
  **Follow workers**. The idle window runs at Normal.
  Both choices are saved in `settings\window.json` (a per-account `window-<SID>.json` when elevated).
  You can override either for one run. For example, enter `priority=high` or `window-priority=normal` in the
  **Run setup** command-line box or on the CLI. An explicit worker argument overrides the native plan’s
  `system.thread_priority`, which overrides the saved choice. **Follow workers** uses the effective priority for that run.
  The run log reports the worker setting. [Companion readings under full CPU load](connected-apps.md#keeping-temperatures-current-under-cpu-load)
- **Try the window with sample data** from **Menu → Demo**, or launch `tmr --gui --demo`. The header shows
  an example CPU temperature and DIMM A2 temperature. Hover over **Rec** for recording status, `ZT-T` for the example
  timings, or `ZT-S` and `LHM` for the simulated feeds. The three steps replay quietly in 30 seconds by default.
  The speed menu offers 15, 30 or 60 seconds.
  Turn on **Notify** beside the CPU and free RAM gauges to replay the same demo with
  a Windows sound and a visible notice at its first error and again when it finishes **Failed**. The chime uses TMR’s output device in
  Volume mixer, including Remote Audio in a redirected desktop session. All six sample errors still appear
  with notifications off. Each new demo starts muted. **Exit demo** restores your real notification
  preference and your previous run or setup. The demo uses simulated observations, allocates no test memory and
  creates no run log or results file.
- **Read the header** to see this PC's CPU busy percentage and how much physical RAM Windows has available.
  The **Free** needle points left as memory runs low and right as more becomes available. Its percentage is
  relative to the physical RAM Windows can use. **Gauges only** labels the dials **CPU** and **Free**.
  Hover over them to see the readings, or use either text mode to keep the values visible.
  The gauges refresh about every three seconds, including
  before Start and during a demo. Click the gauges to cycle between gauges and text, text only,
  and gauges only. Settings offers the same choice. Display changes during a test are saved when
  the run finishes. Beside the gauges, **Notify** and **Rec** sit above the three feed dots. Between runs, click **Rec** to
  change the saved recording preference or click a feed to enable or disable it while auto-detection is on.
  The CPU make and model appear on separate lines. Hover over the CPU or caches for the full hardware details.
  The console's live ticker shows the CPU percentage, free RAM percentage and available amount before Runtime.
- **Read the Word bits strip** beside the Run tab's Errors heading. Each group of eight marks is
  one byte of the checked 64-bit word, with bit 0 at the left and bit 63 at the right. A brighter
  mark means more failed checks reported that bit. Click the strip for a full-window table of exact counts and the number
  of rescanned words that flipped each way. The column headings stay visible as you scroll. Error messages can arrive during a step. The strip
  updates when a step or final seal check finishes. WHEA events have their own count.
- **From a console**, type `tmr plan=stability` for the stability plan, 3 cycles of it: any
  setting starts a run, and `tmr` alone lists every setting and starts nothing. Press Ctrl+C to
  stop a run sooner, and it stops at its next checkpoint and writes its report. In the classic
  Windows console, which draws TMR's emoji as boxes, a WARNING at the run's start and end says
  so, and how to get Windows Terminal, which draws them. Some settings:

  | Setting | What it does |
  |---|---|
  | `plan=quick` | the stability tests once; `plan=all` runs every test (`tmr --help` lists the plans) |
  | `cycles=10`, `duration=3600` | stop after 10 cycles, or after an hour |
  | `memory=10%-from-available` | leave 10% of the free memory for Windows, and test the rest (the default) |
  | `cpus=50%` | test on half the CPUs: the cores Windows prefers first, spread evenly over the CPU's L3 caches |
  | `skip-cores=1` | leave the core Windows ranks lowest free, for Windows (the default; `skip-cores=0` uses every core) |
  | `config=my_tm5.cfg` | run a TM5 config, or a TMR `.json` one |
  | `record=compact` | a smaller results file for long runs: per-thread rows only where errors were, unindented; `record=off` keeps no results file and no log file |
  | `errors=halt` | stop at the first error |
  | `errors=halt:100` | go on past errors, and stop once the run has found 100 (about: it is counted twice a second) |
  | `calibrate=recheck` | probe the stored cache calibration before the tests (about 15 s) and measure it again if the cache has changed; `calibrate=always` measures every run, `calibrate=off` takes none (by default the first run on a machine measures one) |
  | `--serials` | keep the memory modules' serial numbers, the system's UUID and the machine's fingerprints in the output, the log and the results file (left out by default) |

  `tmr --help` explains every setting.

  Memory units are case-insensitive. `MiB` is 1,048,576 bytes and `MB` is 1,000,000 bytes.
  The historical bare `memory=2048MB` reserves 2 GiB, as does `memory=2048MiB`. With an explicit
  suffix, `memory=2048MB-from-available` reserves 2,048,000,000 bytes. A TM5 file’s `Reserved
  Memory for Windows (Mb)` and native JSON’s `max_available` field `reserve_mb` both count MiB.
  Results record the interpreted request exactly, before the per-thread allocation is rounded.

### Display language

On first launch the window and console use the first supported language in your Windows
display-language list. For example, `es-MX` selects Español. The Chinese translation uses
Simplified characters. For `zh-TW`, TMR tries the next preferred language. If none match,
TMR uses English. Detection works offline.

Choose **Menu → Settings → Language** to set a lasting preference for both the window
and the console in this TMR home. Choose **Follow Windows** to return to automatic selection.
If Windows starts matching a different translation while you have a language pinned, the
window offers to follow Windows or keep your choice. It checks at launch and when you open
Settings. Choosing **Keep** acknowledges that change. Console commands never ask.

For one invocation, `--language=es`, `--language=Spanish` and `--language=6` all select
Spanish. `--language=system` follows Windows for that invocation. These switches leave the
saved preference alone. A language already stored by an older preview stays selected.

| ID | Code | Display language |
|---|---|---|
| 1 | `en` | English |
| 2 | `it` | Italiano |
| 3 | `ru` | Русский |
| 4 | `zh` | 简体中文 (Simplified Chinese) |
| 5 | `ja` | 日本語 |
| 6 | `es` | Español |

The selector covers window navigation, the main controls and settings, and the console's quick
help, live progress and final verdict. Detailed engine reports, diagnostic messages and the
full command reference currently use English. Config keys, test names, result files and exit
codes have the same meaning in every language. Try `tmr --language=es --help`.

### Release checks and interrupted runs

**Add TMR to Windows Startup apps** is the first switch in **Settings → General**. It defaults to off. Turning it on
adds a **TMR** entry for your account in **Task Manager → Startup apps** and **Windows Settings → Apps → Startup**.
You can disable or re-enable the entry in either place. The switch in TMR shows whether this copy is registered, so
it stays on if you disable the entry in Windows. Turning the switch off removes the entry.

When the entry is enabled, Windows opens this copy of `tmr.exe --gui` at sign-in with your usual desktop permissions.
To also begin testing, turn on **Start the run as the window opens**. The recovery notice holds an automatic test after
an interrupted session. If you move a portable copy, enable the sign-in option from its new location.

The window checks once at startup by default. Its title shows **Checking version…**, then
**Up to date**, **Update available** with the release number, or **Offline** if it could not
establish the latest version. A development build ahead of the published version is up to date.
In **Menu → Settings** you can disable the startup check, check manually, or open the
latest release in your browser. `tmr --gui --no-update-check` skips the automatic check for one
launch. The background request has a four-second network timeout and a five-second process
deadline. A check downloads and installs no updates.

If a recorded window session ends abruptly, the next window shows the last available log entry,
the latest complete live sample if available, and buttons for its log and matching results. Recovery
checks up to 32 recent TMR log names in this home and recognizes logs written with this feature.
A normal window close or completed session does not raise the notice. **Dismiss** acknowledges
the entry. The notice holds a saved **Start on open** preference so you can inspect the evidence.
Press **Start** when ready. An explicit `--start` takes effect immediately. Demo runs in memory.

### Live history

During a recorded CLI or GUI suite, TMR appends one `sample` row per sampling interval to a single JSONL file,
even when there are no hardware feeds. The default is two seconds. **Menu → Settings → Integrations** sets the
interval for both frontends. The first line is a `header` with the format (`tmr.live`), version,
run ID, timestamped run name, frontend, interval and field units. In version 3 it also lists the
sources, their discovery status, the ordered sensor columns and any captured startup timings.
Each sample carries the run ID, sequence (`seq`), UTC and elapsed times, cycle, step, work,
error counts, system load and one `values` array covering every registered sensor. The array
has the same length and order throughout the run. A missing reading is JSON `null`. The CLI,
window gauges and recorder share the same observations. The recording stores available and total physical bytes.

| Run settings | Run log | Results | Live history |
|---|---|---|---|
| `record=full` or `record=compact` | Yes | Yes | On by default |
| `record=compact live=off` or `record=full live=off` | Yes | Yes | Off |
| `record=off` | No | No | Off |
| `record=off live=on` | No | No | On |

**Flight recorder** in **Settings → General** and **Settings → Integrations** controls the same preference for full and compact runs in both
frontends. The `.log` and result `.json` follow the separate `record=` setting above.
Under **Settings → Integrations → Recording**, **Sensor collection** chooses which live channels enter the recording.
**Light** (default) keeps the usual CPU and DIMM readings and selected voltage rails. **Full** records all numeric sensor
channels the enabled companions publish at discovery, up to 2,048 in total. Use `sensor-scope=light` or `sensor-scope=full`
to override the saved choice for one run. Both open with CPU and DIMM temperatures selected in the analyser.
A TMR JSON test plan can set `"live": true` or `false` under `"system"`. A `live=on` or
`live=off` argument overrides the plan and saved preference. With `record=off`, only an explicit
`live=on` or `"live": true` enables history. After an interrupted history-only GUI run, the window
offers the last sample and opens the logs folder.

| History retention | File | When to choose it |
|---|---|---|
| Keep latest (default), `live-keep=latest` | `logs\Live.jsonl` | Inspect the most recent run. The next recorded run using this setting replaces it. |
| Keep each run, `live-keep=paired` | `logs\<run>.live.jsonl` | Keep a run for later comparison. Its filename shares the log and result stem. A history-only file includes the run ID and frontend in its name. |

#### Inspect a flight recording

After a run, choose **Flight recorder** in the Run tab’s **Results** heading. In **Compare → Selected files** each result has its own
**Flight recorder** button. You can choose the run's transcript (`.log`) in Compare when its matching result JSON is beside it or in the
sibling `results` folder. The recorder is also available after **Open in Run**. The analyser fills the window and resizes when you maximise it.
**Close** returns to the page you came from. **Esc** restores an expanded chart first, then returns to that page.

TMR pairs files by their recorded run ID. It looks beside the result and in the matching `logs` folder for the dated recording or
`Live.jsonl`. Keep the `.log` with the recording to see timestamped log events. Choose **Locate matching recording…** if you moved that run's JSONL.
If the latest recording has already been replaced, you need that run’s dated copy. **Open recording…** opens any standalone JSONL,
including when you're already viewing another run. You can also reach it from **Menu → Flight recorder**. **Open latest** reads a fresh snapshot.

The analyser opens with CPU package or representative CPU temperatures and individual DIMM temperatures where recorded.
Expand **Sensors** and choose a unit to show its chart. All of its sensors share one scrollable alphabetical checklist, with one sensor per row.
The unit you're editing has a solid accent, other visible charts have a tinted button, and hidden charts have a plain button.
Click a tinted unit to browse its sensors. Click the solid unit to hide its chart. Showing it again restores your checked channels.
Opening a unit for the first time selects its available channels if it has no defaults. **Defaults** restores the CPU/DIMM view.
In a recording with both feeds, toggle **ZT** (ZenTimings) or
**LHM** (LibreHardwareMonitor) to hide or restore that feed's selected channels. The picker prefixes each channel with its source.
The legend, hover tooltip and reading inspector use the same prefixes while channels from multiple feeds are visible.
Each unit has its own vertical scale. With multiple charts shown, drag **Chart height** from fit to full height and scroll
between charts. **Expand** in a chart heading temporarily gives that chart the detail view and overview. **Restore** brings
back the other charts at the same zoom and height.
The panels share one elapsed-time axis and cursor. A channel marked **no readings** was registered but returned no numeric values.
**Test transitions** in the legend shows or hides step names and dashed boundaries on all plots. Errors and click-to-inspect remain available.
Hover over a step name to read it in full. Hover over an error line for its details, or click it to inspect nearby sensor readings.
**First error** brings the readings around the failure into view. When only a counter increase is available, the analyser shows when
the increase was reported. The check itself may have happened earlier in the step.

**Traces** defaults to a line with markers at the observations. Choose points, a plain line, or a min–max band with a
sample-weighted mean for dense readings. Three stroke widths are available. The chart joins successive provider updates through
ordinary repeat ticks and breaks across missing readings or outages. Click a plot to see the surrounding readings and their
timestamps. Inside a min–max band the inspector also shows the interval, reading count, extrema and mean. Zooming across the
edge of a condensed interval shows its retained observations.

| Gesture | In the analyser |
| --- | --- |
| Hover over a recorded point | Show its sensor name, value and elapsed time. |
| Click a detailed plot | Inspect readings and events at that time. |
| Drag across a detailed plot | The shaded band follows the pointer. Release to zoom into the highlighted interval. |
| Ctrl+wheel over a plot | Zoom around the pointer. The ordinary wheel scrolls the page. |
| Right-click a plot | Return to the previous view. **Full run** restores the whole recording. |
| Drag in the overview | Draw a range on the empty track, move its middle, or resize either edge. Click outside it to recenter. |

An incomplete recording opens through its last complete row. A final recorder sample means recording finished. When TMR finds a
saved result with the same run ID, it also displays the test verdict.

#### Share or open a run bundle

Choose **Share run…** in the Run tab’s Results heading after a test or beside a result in **Compare → Files**.
The preview lists the saved result and the matching files TMR found. These can include the transcript, flight recording and the run’s
primary calibration curve. **Save ZIP…** creates a portable `.tmrrun.zip`. Choose the ZIP in **Compare → Choose files…** on another PC
to open the result, recording and calibration together. ZIPs and individual result files can be selected in the same comparison.
The letter on each selected row opens file details and copy commands. **Make A** swaps that result with the baseline.

**Sanitize personal and device identifiers** starts enabled. TMR remembers your choice. It scrubs the packaged copies of known
identifiers and personal paths, and includes decoded ZenTimings measurements. Models, timestamps, measurements and pairing IDs
remain available for comparison. Review custom names before sharing. With sanitizing off, the ZIP includes the recorded identifiers.
If a recorder file ends mid-row, the bundle keeps its complete rows. Sharing requires a saved result with a run ID.

A bundle holds up to 1 GiB of uncompressed data, including up to 64 MiB each for the result and log and 32 MiB for the
calibration. TMR checks member digests and pairing IDs before opening a bundle and releases its temporary files when it closes the imported run.

#### Calibration recordings

**Standalone calibration** has its own run ID and header. **Keep latest** writes `logs\Live-calibration.jsonl`.
**Keep each run** writes `logs\<run>.<id>.calibration.live.jsonl`. When enabled, the text log shares that name up to `.calibration`.
A calibration leaves the last stability recording available for recovery. Both **Menu → Calibrate** and the CLI
calibration commands use the saved recorder and sensor settings. A combined cache and seal calibration has one recording.

Cache calibration also saves its measured working sets to `results\<id>.calibration.json`. This includes automatic
calibration before a run and works with the flight recorder off. A run with `record=off` skips the automatic curve file.
A standalone recording shares the curve's ID.
Stopping after a probe saves the measurements so far and leaves the stored calibration in place. Passing
`--no-save` skips the curve and profile save. The diagnostic `--calibrate-curve` checks shared L3 reach separately.

Open **System → Run calibration** for the calibration a run used, or **Open calibration curve…** for another capture.
The picker starts in this TMR home's `results` folder. You can browse to a `.calibration.json` from another machine.
Profiles saved before curve recording contain the chosen tier sizes and latencies. Run a new cache calibration to capture the individual probes.
With a curve open, choose **Compare curve…** to overlay a second capture. A and B keep their own colour, tier markers
and probe selector. Select a phase to compare the same measurement and sharing arrangement at each capture's actual sizes.
For a phase captured on only one system, that curve appears by itself. **Remove B** returns to the first capture.
With an older result, **Calibrated tiers** shows the saved measurements. From the CLI,
`tmr --show-calibration <file.calibration.json>` prints the placements, tier picks and each measured repeat.
The horizontal axis is the actual working set per worker in powers of two. Selected markers show where TMR chose
each tier, and dashed guides show the CPU's nominal capacities. The probe selector shows P5, P50 and P95 latency for
one repeat and the range of repeat medians at its size. For shared probes each statistic is the median across workers.
To share a Performance run with its calibration, keep the curve beside the results JSON. Delete the curve to remove
the probe history. The performance result still contains its original tier sizes and calibration ID.

In Settings, **Keep a dated recording for each run** selects paired retention for both frontends.
A plan can set `"live_keep": "latest"` or `"paired"` under `"system"`. The command line takes
precedence. Disabling live history leaves previous recordings in place. If TMR cannot reuse
`Live.jsonl`, for example because another run is writing it, TMR reports why and tries the paired name.
It also preserves a pre-existing file with an unrecognized header.
To match a history to a log or result, check the header’s `run_id` in either location.
After a history-only run’s file is reused, recovery can still find older GUI logs. **Dismiss**
acknowledges an older interruption you have already inspected.

The file grows until the run ends. At the default two-second interval, 48 hours produces about 86,400 samples plus any
failed checks and their summaries. The **Light** profile on the two Ryzen lab desktops projected to **120–122 MiB for 48 hours**
at two seconds. For **Full** on a Ryzen 5 8600G with 66 ZenTimings and 203 LHM channels, budget about **280 MiB
for 48 hours** at two seconds, **560 MiB** at one second, or **110 MiB** at five seconds. These raw JSONL estimates use
saved provider values and measured sample overhead. The actual size depends on the enabled devices, numeric precision and
error events. To estimate your own recording, measure the file's growth over ten representative minutes and multiply by 288.
ZenTimings' applied timing table is stored once in the header when that option is enabled.

A background writer hands each complete line to Windows. If its 256-event queue
fills, a gap in `seq` shows how many collector rows were dropped. At an orderly stop,
TMR records dropped check detail and exact first and last detection times and counts for each
affected step and error class. It drains the queue, writes an `ended: true` sample and requests a disk sync.
A hard reset can lose recent cached writes. Recovery reads backwards to the latest complete,
matching sample and can also read the earlier two-file format. To inspect or plot the run yourself,
read the file in sequence and ignore an incomplete last line.

The file contains the test names from your plan and any captured hardware snapshot and sensor labels. The **Sanitize** commands process the log and
results. Review the JSONL file yourself before sharing it.

## Memory timings, temperatures and voltages

To add applied AMD timings or CPU and DIMM readings, start your chosen companions before the suite and select the feeds
under **Menu → Settings → Integrations**. The setup guide covers minimum versions, companion menus, refresh rates and the
four status indicators. After a run, changing an integration previews the choices for the next run. [Connected apps](connected-apps.md)

The temperature line shows the current CPU core average, hottest core and DIMM temperatures when exposed. TMR uses
LibreHardwareMonitor's reported core average and maximum, or calculates them from the cores present in that poll. On CPUs exposing
only CCD, die, package or control temperatures, the line names the measurement. A DIMM temperature takes precedence over its SPD hub
reading within ZenTimings. The dashboard groups readings under **ZT** and **LHM**. When both feeds have temperatures, click the line
to cycle through both feeds, ZenTimings alone and LHM alone. Each feed starts at its first reading. A line that fits stays at the left edge.
Long lines scroll automatically. Right-click to hold the current position while values update. Right-click again to resume from that spot.
Hover for the full sensor names and values. These display choices leave collection and recording active for every enabled feed.
A lost feed's temperatures disappear. **Full** retains the numeric sensor channels published by each enabled feed at discovery,
including fan RPM, clocks, power and load where available. The viewer's sensor choices affect display only.

TMR accepts startup timings from a fresh schema 1.0 snapshot with serial numbers and raw dumps omitted. **Compare** shows changes
by channel and field, including `PHYRDL`, `REFI` and `RFC`, alongside throughput and the change in median latency for steps that
measured it. Intel runs can use LibreHardwareMonitor for sensors. Applied Intel timings are currently unavailable.

Each sensor has a source, an ID and its unit, such as `°C`, `V`, `RPM` or `MHz`. A LibreHardwareMonitor DIMM index identifies a module in that
provider. Only a reported slot label or an independent hardware check can tie it to a motherboard slot.
By default, before the first step TMR gives the enabled readers a shared 500 ms discovery window. For unattended runs,
**Settings → Integrations → Wait for enabled feeds before starting** checks all selected inputs before allocation or
calibration. For ZenTimings sensors and LHM with refresh metadata, the wait compares supported sensor IDs and units
across two advancing updates. Older LHM releases qualify with one numeric response. Before starting the workload,
TMR checks the admitted feeds again for a consistent sensor list and at least one usable registered value.
Set a shared deadline and choose whether to fail or continue when a feed is missing or the enabled recorder cannot
write its header and first sample. [Waiting for companions before a test](connected-apps.md#waiting-for-companions-before-a-test)

During a run TMR polls only the live sources that supplied at least one supported numeric reading during startup.
Ordinary discovery can reserve columns for advertised sensors with empty values. If every value is empty, or ZenTimings
has only a stale file, those columns stay empty and TMR leaves the source alone for the rest of the run.
Each new run checks the enabled feeds again. With **Rec** off and no live sources registered, the
sensor sampler stays off. During the run a missing sensor on a registered source keeps its slot and resumes there when it
returns. After a failure, TMR normally waits one, then two, then at most three polling intervals between attempts.
With a two-second interval the waits are 2, 4 and 6 seconds. If LHM times out while returning HTTP headers or a body,
TMR polls again on the next normal tick for the first three consecutive misses. From the fourth consecutive miss it waits
three intervals. A successful poll resets the count.
The saved run log records the first failure and the next successful read. `RUST_LOG=debug` also records unsuccessful retries.

Idle preview and startup discovery allow 400 ms for the selected LHM transport, starting when the reader begins its request. The collector
accepts a discovery result within 500 ms of starting discovery. Once LHM has registered, each scheduled tick allows 800 ms
for the response and 900 ms for the complete reader result. Both runtime windows begin when the collector starts the poll,
so a late reader has less time left. ZenTimings has its own 500 ms
deadline. Both readers start together. The collector publishes the combined row as soon as they finish or their deadlines expire.

The first ZenTimings reading stays current for up to 30 seconds from its source timestamp. After two different timestamps,
TMR allows three intervals at the slower of the observed export rate and polling rate, capped at 30 seconds. LHM expires
after three TMR polls without a usable response. A failed read turns the live indicator red immediately. When you stop or finish a
run, the feed dots keep their final colours. An amber `ZT-S` means the last readings were usable and the observed exports had
been consistently slower than the expected interval. Hover for the observed timing and counts of new and repeated timestamps.
When ZenTimings live readings are enabled, the header stores the requested export spacing in `zen_expected_period_ms`.

`feeds` has one entry per source in header order. Its three numbers are TMR's elapsed and UTC milliseconds when it read that
source, then the source's last known refresh in UTC milliseconds. If the read fails, the first two are `null`. A fresh read
of an unchanged ZenTimings export advances the observation clock and leaves its sensor values `null` until its refresh time
advances. For LHM, the third entry stays null. Its optional clock describes a complete application update. Individual
devices may update more slowly. Brief voltage excursions between polls can go unobserved.

Each attempted ZenTimings or LibreHardwareMonitor read adds `zen_poll` or `lhm_poll` to its sample row. `outcome` gives the
result of that attempt. `dispatch_at_unix_ms` aligns it with other logs even when it failed. TMR measures durations with
a monotonic clock. Older v3 recordings and ticks skipped during backoff omit these optional objects.

| Field | Time measured in microseconds |
|---|---|
| `dispatch_late_us` | From the scheduled tick until the collector dispatches the request. Discovery has no scheduled tick. |
| `reader_wait_us` | From dispatch until the reader thread starts the request. |
| `file_us` (ZenTimings) | Checking the snapshot path, opening the file and reading its contents. Discovery sums the time spent on all candidate paths. |
| `http_us` (LHM) | From starting the loopback connection through receiving the response body, or until the HTTP operation fails. |
| `pipe_us` (ZenTimings or LHM) | Time spent on named-pipe requests and replies, including connection or reconnection. ZenTimings discovery can include more than one command. |
| `parse_us` | JSON decoding, validation and sensor extraction, including time spent before a failure. ZenTimings discovery sums these times across candidates. |

Only completed measurements appear. `collector_deadline` means the reader missed the collector's deadline. TMR can report
its dispatch delay even when the reader supplies no timings. The header records the LHM runtime limits in `lhm_http_budget_ms`
and `lhm_run_reader_budget_ms`. Discovery uses `lhm_discovery_http_budget_ms` for HTTP and `reader_budget_ms` for the complete
read. `reader_budget_ms` also applies to ZenTimings during the run. For a scheduled LHM read, sum `reader_wait_us` and `http_us`
to see how much of the HTTP window the reader used after dispatch. On discovery, compare `http_us` alone with the discovery HTTP
limit. For a named-pipe recording, `lhm_transport` is `named-pipe` and the corresponding limits are
`lhm_pipe_budget_ms` and `lhm_discovery_pipe_budget_ms`. Use `pipe_us` for that exchange. An older v3 header with only
`lhm_http_budget_ms` used that limit for all LHM polls.
LHM's `timed_out: true` marks a socket timeout or an expired HTTP deadline. `outcome` identifies the stage, such as
`read_headers` or `read_body`. Other failures in those stages, including a rejected HTTP status or a truncated response,
omit the flag.
LHM refreshes its hardware independently of the HTTP request. Builds supporting refresh metadata include
`lhm_poll.provider_refresh` on responses that can be attributed to one completed hardware update. Within one
`instance_id`, an equal `sequence` means both polls saw the same pass. A jump from 40 to 43 means two intervening passes
were unobserved. A new instance ID starts a new sequence. `completed_at_unix_ms` is the provider's UTC completion time.
TMR records numeric readings on every successful poll. Older builds and responses with a missing, null or invalid
stamp omit the object. [LHM refresh metadata](https://github.com/LibreHardwareMonitor/LibreHardwareMonitor/pull/2696)

For ZenTimings, an `open_file` or `read_file` outcome can carry `os_error`. For example, code **32** means Windows reported a
sharing violation. `parse` identifies malformed JSON, `validate` identifies an unusable snapshot and `stale` flags an old or
stale-marked snapshot. `ok` means a fresh export was parsed. `numeric` says whether the fresh export supplied a numeric value
for a registered sensor. `startup_timings` in the header shows whether applied timings were captured.

Compare `refresh_at_unix_ms` with `generated_at_unix_ms` to see how far apart ZenTimings stamped the readings and generated
the export. `refresh_source` identifies `readings.sampled_at` (`sampled_at`) or the `generated_at` fallback on an auto-refresh
export with no readings section. These are provider clocks, with the precision supplied by the export. `refresh` is `first`,
`advanced`, `repeated` or `backwards` relative to the last fresh observation. Switching clock sources starts a new comparison.
The recorder's `seq` counts TMR samples. ZenTimings snapshot schema 1.0 supplies no provider sequence or instance ID to count missed publications
or confirm a provider restart.

The private ZenTimings 1.1 snapshot format supplies the hardware pass's `instance_id`, `sequence` and
`completed_at_unix_ms` under `zen_poll.provider_refresh` in TMR's JSONL. Here `refresh_source` is `completed_at`.
The provider increments the sequence once per completed hardware pass. Re-reading one sequence leaves numeric
columns empty for that tick. `refresh_skipped` counts intervening passes when the sequence advances by more than one.
A changed instance ID marks the observation as `restarted`. The capture header identifies the selected `zen_transport`,
and a pipe reply can include the effective refresh cadence as `provider_interval_ms`.

Results include the observed minimum, maximum and count for each sensor, even with `live=off`. Each extreme carries its
observation time, its active cycle and step, and the number of readings from that sensor in that step. The row's cycle and
step describe progress at collection. If a source was read in another step, `feed_steps` gives its zero-based source index and
actual cycle, step and name. Test, seal and WHEA failures have separate `failed_check` rows with their detection times.
WHEA rows also retain the Windows event time when available. Setup observations carry UTC time and a null suite time.

For a table in DuckDB or Polars, read the first object's `sensors` array once and look up the position of the desired source
and sensor ID. Filter `kind = 'sample'` and select that position from `values`. Declare `values` as a list of floating-point
numbers so an initially empty column can accept a later reading. Array positions start at one in DuckDB SQL and zero in Polars.
TMR registers up to 2,048 sensors across all sources per run to keep each sample within its 64 KiB recovery limit.

To inspect an error, use `live-keep=paired` and run the following from the source checkout with Python 3.
The report shows the observations on either side of the earliest recorded failure for every sensor, with their actual time
offsets. It labels missing readings and incomplete recordings. Use the full trace to follow a DIMM's warm-up over several polls.

```
python tools/first_error_readings.py "D:\TMR\logs\TMR_2026-11-30_14-20-05.live.jsonl"
```

## Reading a result

The console and window report the same three error sources:

| Source | What it means |
|---|---|
| Test | the test read data that differed from what it expected |
| Seal | a check found changed data left sealed between tests or chunks; see [the seal](tests/seal-and-bench.md) |
| WHEA | Windows reported a hardware error during the run; its event details identify the reported component |

Any of these fails the step or run. A failed check marked **"not reproduced on rescan"** still
counts: the first check saw a mismatch, even though a later read did not. Error counts can
include repeated observations of the same word; they are not a count of distinct damaged cells.
The [stability test guide](tests/stability.md#how-they-check) explains the checks and rescans.

A completed run with no errors passed the work it performed. An interrupted or crashed run has
only partial results, even if no errors were recorded. `errors=halt` stops on the first failed
check before TMR overwrites the failing chunk again.

A script can read the exit code: 0 passed, 1 failed or found errors, 2 stopped before testing,
3 interrupted. Errors still give code 1 if the run was also interrupted.

## Run notifications

**Notify** beside the CPU and free RAM gauges enables the account's event actions. The same switch appears at the top of **Menu → Settings →
Run notifications**. On a fresh profile it starts off, with the built-in first-error and end
chimes ready for the first time you turn it on. Muting keeps your chosen actions.
An existing profile keeps the actions you had enabled.

While idle, TMR saves the switch immediately. During a test or calibration the switch takes effect
in memory. TMR saves the final choice after the workload ends, including an orderly Stop. If the machine crashes
first, the next launch uses the previously saved choice. Turning notifications back on applies
to future events. A first error already observed while muted stays silent. Muting stops a custom
sound that is playing. A built-in chime already playing can finish, and a command already running
keeps its original timeout.

Each of the four events has independent **Sound** and **Command** choices for the active Windows account and elevation.

- **When TMR starts** fires once when the normal GUI opens, even if it stays idle. For a CLI test it fires when the
  invocation has been accepted as a real run. Help, settings commands and Demo leave startup actions idle.
- **When a test plan starts** fires once per accepted plan, before the workload. An automatic launch can trigger both
  startup events. **Run again** triggers only the test-start event.
- **First error** fires once, even if the first sample contains hundreds of errors. Test
  mismatches, seal errors and WHEA hardware events all count, including corrected WHEA events.
  The monitor checks every half second. A first error found during the final WHEA check still
  comes before the end notification.
- **End of run** uses the verdict in the results. The built-in sounds are Windows Critical
  Stop for the first error or a failed run, Asterisk for a pass, and Exclamation for a clean
  user stop or a run that could not start testing. A clean time limit passes. Stopping after
  an error still fails. Preflight, standalone calibration and Demo leave real-run actions idle.
- **Sound** accepts a built-in chime or a local recording. Its **Choose…** button offers WAV, MP3,
  FLAC, AAC (`.aac` or `.m4a`), WMA and other common formats. **All files** lets you try
  another extension. Windows needs a decoder for the audio and a reader for its container.
  **Play sound** lets you hear the file on this PC without running the command.
  You can choose a separate end sound for a pass or failure. Each initially uses the common
  end sound. Clean stops and runs that did not start always use the common end sound.
  The Windows mixer controls TMR’s volume and output device, including Remote Audio in an RDP
  session. Each custom clip can play for up to 60 seconds. The run's cues play in event order.
  [Windows codec support](https://learn.microsoft.com/en-us/windows/apps/develop/media-authoring-processing/supported-codecs)
- **Command** accepts an absolute path to a `.ps1` or `.exe`. Windows PowerShell runs the
  script noninteractively with profiles disabled, under its normal execution policy.
  Scripts can send a message or read the run artifacts if you configure them to do so.
  Each event can start its command while the other command or a sound is still running.
  After 60 seconds TMR terminates the command and its remaining descendants. Delivery failures appear in
  diagnostics and leave the run verdict intact.

For **First error**, **Passed** or **Failed**, choose **Shut down**, **Restart**, **Sleep**, **Hibernate** or
**Restart to UEFI setup (BIOS)**. A first-error power action ends the run in an orderly way. TMR attempts the configured
result save, flushes the log and gives the selected notifications time to finish. If both first error and failed end match,
the first-error action takes precedence. Cancel a pending action in the window or press **Ctrl+C** in the CLI.
`tmr --notifications capabilities` checks which actions Windows makes available to this account.

Either start event can also **arm the next boot to enter UEFI setup**. Windows keeps running. Choose **While TMR is open**
or **While this test plan runs** to clear TMR's request when that scope ends normally. Choose **Leave armed after exit**
to keep it until the next boot. Muting after a start event keeps the lifetime already chosen for that request.
When both events arm it, TMR shares the request. A pre-existing firmware request stays in place. Arming needs firmware
support and the Windows firmware-environment privilege. If the PC crashes or freezes
while armed, the next automatic restart or manual reset should enter setup once the board gets through POST.

Two optional recordings are in `sounds\` beside the installed executable. Portable users can
extract the release’s `tmr-<version>-sounds.zip` beside `tmr.exe`. Choose `Failure-siren.flac`
under **First error** for a nine-second alarm, and `Pass-applause.m4a` under the passed end sound
for applause after a clean run. To hear the siren only at a failed finish, choose it under the
failed end sound instead. The pack includes each recording’s source and license.

From PowerShell, the following sets a first-error siren and pass-only applause. Substitute the
absolute path to your sounds folder. The end command in the example is optional.

```powershell
tmr --notifications
tmr --notifications first-error 'sound=C:\Program Files\TMR\sounds\Failure-siren.flac'
tmr --notifications end 'pass-sound=C:\Program Files\TMR\sounds\Pass-applause.m4a'
tmr --notifications end 'command=C:\Program Files\TMR Hooks\Notify.ps1'
tmr --notifications on
```

For an overnight test, these commands select a start chime, arm UEFI during the test, and shut down after a pass.
Each choice can be turned off separately.

```powershell
tmr --notifications app-start sound=built-in
tmr --notifications test-start uefi=scoped
tmr --notifications end pass-power=shutdown
tmr --notifications on
```

`tmr --notifications end pass-sound=inherit fail-sound=inherit` restores the common end sound
for both verdicts. Using `off` for either verdict silences just that end sound.
`tmr --notifications end sound=off` mutes the default end sound while keeping any explicit
pass or failure sound.
`tmr --notifications off` mutes the profile and preserves the events’ choices for next time.
`sound=off` or `command=off` disables that action alone. `tmr --notifications reset` restores
the quiet factory profile with built-in cues and no commands. Ordinary settings live in the account’s
`%LOCALAPPDATA%\TMR\notifications.json`. Administrator settings live in
`settings\notifications-<SID>.json` under the verified administrator home. An elevated command
runs as administrator. Its target and containing path must pass TMR’s administrator ownership
and permission checks, unless you allow unprotected locations. Put scripts and their helpers in an
administrator-controlled folder.
Elevated commands start in the protected TMR home with Windows system paths. Shared run plans
cannot configure these actions.

| Child environment variable | Value |
| --- | --- |
| `TMR_EVENT` | `app_start`, `test_start`, `first_error` or `end` |
| `TMR_ERRORS`, `TMR_RUNTIME_SECS` | Total errors observed when the event fired and elapsed whole seconds |
| `TMR_OUTCOME`, `TMR_EXIT_CODE` | End only. `passed` (0), `failed` (1), `not_run` (2), or `interrupted` (3) |
| `TMR_END_REASON` | End only, when known. `completed`, `time_limit`, `halted`, or `interrupted` |
| `TMR_LOG` | Path to this run’s log if opened |
| `TMR_RESULTS` | End only, when the final results were successfully saved |

## What each test does

The [test reference](tests/README.md) lists the plans and every test, with its defaults. Each
family has a guide explaining its purpose, how it runs and how to read its report:

| Guide | What it covers |
|---|---|
| [Stability tests](tests/stability.md) | data patterns, moving inversions, strides, random accesses and block moves |
| [Refresh and exchange](tests/refresh-and-exchange.md) | data left waiting, data passed between cores and shared-line traffic |
| [The seal and Bench tests](tests/seal-and-bench.md) | checking data between steps and measuring pattern generation and verification |
| [AMX tile test](tests/amx.md) | the experimental matrix-unit test on CPUs with AMX |
| [Latency](tests/latency.md) | access latency in each cache tier and DRAM |
| [Latency under load](tests/loaded-latency.md) | read latency while other cores read or write |
| [Bandwidth](tests/bandwidth.md) | read, write and copy throughput at each memory tier |

Use `plan=stability` or `plan=quick` to look for errors. `plan=perf` measures performance; its
latency and bandwidth tests do not verify data. Its summary opens on a table of each cache tier's
and the memory's bandwidth and latency, and one of the memory's latency under load:
[reading the summary](tests/README.md#reading-the-summary). See [choosing tests yourself](tests/README.md#choosing-tests-yourself)
to run individual tests or compare SIMD widths.

For a quiet telemetry baseline, use `tmr --cli test=Sleep cycles=1 cpus=1 memory=256MiB-target calibrate=off live=on`.
The normal runner allocates its worker span and discovers the enabled companions. During the 30-second Sleep step each
worker waits and reports zero bytes and memory operations. Stop and Ctrl+C remain available. Select Sleep by name or
in a custom config. Built-in workload plans skip it. In a config each Sleep pass is one second and the usual step timing
limits apply. Measure the Sleep interval separately from allocation, discovery and shutdown.

## Latency under load

Two tests measure what a memory setting does to a read's latency while the other cores keep the
memory busy, which the other latency tests, unloaded, don't see. How to read their table, what the
turnaround's sign means and why their chart steps: [tests/loaded-latency.md](tests/loaded-latency.md).
`plan=perf` runs them after those; on their own, run them by name:
`tmr test=Lat-Loaded-DRAM,Lat-Turnaround-DRAM`.

- **Lat-Loaded-DRAM** (about 10 s a cycle) times a read idle, while every other core writes to
  memory as fast as it can, and while they read as fast as they can. Its two loaded rows swing 10-15%
  between boots, so they show only large changes: on a Ryzen 7 5700X (DDR4, two DIMMs a channel)
  raising tRRD_L from 4 to 6 lifted reads under flat-out reads to 356-392 ns, above all 15 runs at
  other settings (302-350). Compare several runs.
- **Lat-Turnaround-DRAM** (about 50 s) does the same, then holds the other cores to 25%, 50% and
  75% of the lower of those two speeds, writing and then reading at the same speed. Its
  turnaround at each level is the latency under writes less that under reads: what writes cost a
  read beyond the time they take. It holds within about 0.3 ns from boot to boot there, and raising
  tRDWR from 8 to 12 moved it 12 ns at 50% and 24 ns at 75%, and no other test.

Each figure is a median (a turnaround's taken so that a slow drift, as the memory warms, cancels),
with the lowest and highest in brackets: a change is real when it clears them. A level's share is
of each run's own speed, which a faster setting raises, so to compare two settings at the same
load, give the second run the `load-levels=` the first one's report prints.
`load-pairs=` and `load-window-ms=` set how many windows they take and how long; `tmr --help`
explains each. Each thread tests 1 GiB of its memory (more on a CPU with a large L3), and the
figures compare only between runs on the same page size (large pages, which TMR takes when it
can). They also compare only at the same `cpus=` and `skip-cores=`, as any bandwidth figure does:
those set how many cores load, which the report shows.

## Configurations

To run a saved plan, choose **Run setup → Load file…**, select the file, then press **Start**. For an experiment plan,
the setup caption shows its name and cycle count, and **Plan builder** is highlighted.

To edit an experiment, choose **Plan builder → Open…**, then **Use in Run setup → Start**. A saved plan with no pending
edits runs from its original file. A new plan or unsaved edits run from a copy held in that window’s memory.
Use **Save…** or **Save as…** to keep a plan for the next launch. Choosing a different file or preset in Run setup
replaces the current selection. [Experiments with multiple plans and working-set sweeps](plan-manifests.md)

`config=` loads either a TM5 `.cfg` or a TMR `.json` file. A relative path is looked for in the
current folder, then in TMR's `configs\` folder. Put the configs you use there and run them by
name:

```
tmr config=my_tm5.cfg
tmr config=my_tm5.cfg cycles=1 errors=halt
tmr config=my_tm5.cfg --startup-debug
```

Explicit command-line settings override the config. The last command validates the settings
and prints the startup plan without allocating test memory or running tests. A config supplies
its own test list, so `config=` cannot be combined with `plan=`.

### Checking a JSON file

```
tmr --check-config plan configs\soak.json unknown=halt
tmr --check-config settings settings\tmr-cfg.json unknown=warn
```

Both commands check the file at the path you give. They read that file once and leave it and any
backup alone. For a plan, the check also resolves the enabled tests, their settings and the cycle
order. Allocation and hardware-dependent checks still happen when you start a run.

| Unknown-field policy | Result |
|---|---|
| `unknown=accept` (default for the checker) | Ignore extra fields. |
| `unknown=warn` | List each extra field by its JSON path and succeed if the rest is valid. |
| `unknown=halt` | List the extra fields and return exit code 2. Useful for release configs. |

Malformed JSON and invalid recognized settings fail in every mode. An ordinary `config=…` run
continues to reject unknown plan fields so a misspelled test parameter is caught before a run.
An ordinary app-settings save preserves extra fields.

### Importing a TM5 config

TMR keeps the test numbers, sequence and repeated entries, and translates the timing and chunk
settings. There are deliberate differences:

- **Memory coverage.** Every imported test covers the full allocation. TM5's Testing Window
  sizes chunks; it does not limit the amount of memory the test covers in TMR.
- **Rounding.** Each thread's share rounds down to the config's Lock Memory Granularity (at
  least 16 MiB, in steps of 16 MiB), as TM5 does, so the config's Reserved Memory for Windows is
  kept. TMR's own plans round up, normally to 16 MiB, which can take part of the reserve. `blkround=` and
  `blkroundtarget=` override either.
- **2 MB pages** are asked for 64 MB at a time (TMR's own plans: 128 MB), so when they run short
  the threads end closer together. TM5 has no such setting; `largechunk=` overrides it.
- **Test 0.** An enabled RefreshStable test 0 becomes the seal around the tests, even when 0 is
  absent from Test Sequence. A 0 in the sequence also adds an explicit Seal-Check step.
- **Patterns.** SimpleTest modes 0, 1 and 2 become native pattern programs:

  | TM5 mode | TMR program |
  |---|---|
  | 0 | `ident, switch, random, switch` |
  | 1 | `linepair, switch, random, switch` |
  | 2 | `lines, switch, random, switch` |

  Each family runs as a pattern/inverse pair. The pairs advance through the program over write
  rounds and suite cycles, with new keys as the run progresses. The original Pattern Param0/1
  values are reported, but do not feed the native generators.

The startup report shows the pattern substitutions; the log has the original fields and the
effective settings. `patterns=legacy` selects TMR's older numbered adaptations for comparison,
not exact TM5 reproduction.

Otherwise TMR reads a `.cfg` as TM5 does:

- **Tests and Test Sequence.** Only `[Test0]` to `[Test(Tests-1)]` are read (Tests is 6 when
  missing), and a Test Sequence entry at or above Tests is skipped. Without a Test Sequence, TM5's
  default one runs: `6,12,14,2,15,10,5,1,4,3,0,13,9,7,8,1,11`. Anything but a digit separates the
  numbers (a letter is refused as a typo); the first 127 characters and the first 32 numbers count,
  and a number keeps its lowest byte, as TM5 stores it, so 258 is test 2.
- **Missing values.** A missing key, an empty number and a missing section take TM5's default:
  Cycles 3, Tests 6, Channels 2, Testing Window Size 1024 MB, Lock Memory Granularity 16 MB. An
  empty text value stays empty, as TM5 0.12.3 reads it: an empty `Function=` on an enabled test is
  refused, as any function TMR doesn't know is, and an empty `Test Sequence=` runs every enabled
  test once.
- **Numbers.** Hex is written with `0x`, an `h` after it, or a letter A-F in it; anything else is
  decimal, and a fraction is dropped. Pattern Param0 and Param1 written as digits only are decimal.
  The import report keeps the original Pattern Param0/1 spelling. Native programs supply their own
  data. With `patterns=legacy`, the generator uses the low 32 bits and warns about wider values.
  For example, 1usmus_v3's 9-digit hex values use their last 8 digits. Quotes around a value and a
  `;` comment after it are dropped.
- **Odd values.** A SimpleTest Pattern Mode TMR doesn't have runs as TM5 runs it, by its lowest
  byte (1 or 2, else 0); TMR's own mode numbers (10, 11, 13, 15-17, 20, 21, 30-33) keep their
  meaning. A negative Parameter runs as 0, and a negative Test Block Size as TM5's shift to bytes
  in 32 bits leaves it: -1 to -2048 the window, -3584 512 MB, -4096 1 MB. Interleave Type 0 on two
  or more channels walks each strided SimpleTest in 128-byte visits, as TM5's 128-bit mode does;
  `channels=` and `pattern-mode=` on the command line pick that walk again (one channel is type
  1's walk, and a numbered mode visits one line). A disabled test's Function isn't checked,
  Test0's included.
- **Wider ranges.** TMR takes any Channels from 1, a Lock Memory Granularity of 1-1024 MB and a
  Tests of 1-16, where TM5 takes 1-3, 1-512 MB and 2-16.

A crash can damage a `.cfg` with no visible sign, so TMR warns, naming the file and the line,
about NUL bytes (what a crash leaves), a line that is neither a `[section]` nor a `key=value`, a
key or section TM5 doesn't read, a key before the first section, a header without its `]`, a
repeated section or key, text that isn't UTF-8, a missing section, a `[TestN]` at or above Tests,
a number truncated to 32 bits, a negative Parameter or Test Block Size, an unusual Test Sequence
separator or a number of 256 or more in it, and a Tests, Channels or Lock Memory Granularity
outside what TMR takes. These are warnings, not errors: the file loads, read as TM5 reads it. The
first of a repeated key or section counts, a header without its `]` still starts its section, and
NULs and spaces around a name or a value are ignored. A value that isn't a number in TM5's form
stops the run, and so does a negative Cores, Cycles or the like: TM5 checks such a number without
its `-` and then stores it negated, so `Cycles=-3` would run 253 cycles.

### TMR JSON configs

The installer puts `demo_comprehensive_test.json` and `demo_tm5_compatible.json` in `examples\`,
beside `tmr.exe`. They show TMR's system and per-test settings, and make starting points for your
own plans. Run one with `tmr config=demo_tm5_compatible.json`: a run started normally looks for a
name in the current folder, then in its home's `configs\`, then in `examples\`. Run as
administrator it doesn't look in `examples\`, so give it the path. `tmr --create-demo-configs`
writes copies to edit into the home's `configs\`. Use `--startup-debug` to inspect an edited config
before running it.

For access-order comparisons, the installer also includes
[`access_geometry.json`](../configs/access_geometry.json). It runs SimpleTest and Mem-Sequence
with several spacings and groups of 1, 2, 4, 8 and 16 adjacent lines.
The [access geometry guide](tests/access-geometry.md) explains what changes, how to run it,
and how to add these per-test settings to your own config.

## Where TMR keeps its files

TMR keeps its files in one folder, its home. Which folder that is depends on how TMR was started:

| Started | Its home |
|---|---|
| normally | the folder `tmr.exe` is in; or `TMR_HOME`, when it names a folder |
| as administrator | `%ProgramFiles%\TMR Admin`; or `TMR_HOME`, when it names a folder only administrators can change |

`TMR_HOME` is an environment variable (`setx TMR_HOME D:\tmr`, then open a new console). Run as
administrator, TMR takes it only when it is a full path (`C:\...`, not a relative one or a share)
on a local drive, only administrators can change that folder, and nobody else can move or replace
a folder above it. A folder in your user profile (Documents, Downloads, a git checkout there)
doesn't qualify: your own account can change it. A folder in `C:\Program Files`, such as
`C:\Program Files\TMR Dev`, does. TMR makes the home's four folders, and `TMR Admin` itself, with
permissions only administrators and Windows itself can change, and checks them at every start. If
they are no longer as TMR made them, it stops and says so: close TMR and rename the folder to keep
what is in it (or point `TMR_HOME` at a new one), and the next start makes a new home.
**Allow unprotected locations** ([Running as Administrator](#running-as-administrator)) skips
these ownership and permission checks; TMR still makes its folders with its own permissions.
`--setup-large-pages` and `--remove-large-pages` still run meanwhile, with no log file.

Run as administrator, TMR starts with none of the files of its normal runs: its own calibrations,
results and logs, and window settings for each Windows account. A config from elsewhere still
runs, given its path. A damaged settings file there is reported and left as it is, not set aside
as `<name>.unreadable` and replaced.

In its home:

| | What it holds |
|---|---|
| `configs\` | your configs and any editable demos you generate |
| `results\` | one `TMR_<date>_<time>.json` a run, saved at the end of setup and as the run goes, so a crash keeps the cycles saved so far |
| `logs\` | the run’s `TMR_<date>_<time>.log` and, when enabled, `Live.jsonl` or a dated `.live.jsonl` history |
| `settings\` | `tmr-cfg.json`, what TMR's calibrations (`tmr --calibrate-all`) measured, and of which system (`tmr --show-calibration` shows it, and whether it is this machine's); `window.json`, the window's settings |

Calibration saves preserve custom and newer-version fields in `tmr-cfg.json`, including nested
fields. A tag on an individual DIMM or SIMD width follows that entry across a reorder. Replacing
or removing the entry also removes its tags.

TMR writes each file in `settings\` whole: a crash or a power cut while it saves leaves the last
save as it was. After each save it writes a copy of that save beside it, `tmr-cfg.json.bak` and
`window.json.bak`. If a file is damaged all the same (edited by hand and broken, say), TMR uses its
`.bak` copy instead, and keeps the damaged file as `<name>.unreadable` for you to look at or delete.
For `tmr-cfg.json` it says so as a run starts, among the console's setup lines and on the window's
System tab (`tmr --show-calibration` names the copy too); for `window.json`, in the window's Errors
list as the window opens. On a share or a drive where TMR can't make a new file in `settings\`, it
writes each save in place, so a crash while it saves can still damage the file, and it can make no
`.bak` there, only rewrite one already there: with none, a damaged file's settings are lost, and
TMR starts from its defaults.

A file you delete is not brought back from its copy: TMR starts again from its defaults. The 0.1.2
release and earlier kept `tmr-cfg.json` and `window.json` beside `tmr.exe`. The next run started
normally copies each into `settings\`, when that has neither the file nor its `.bak`, and leaves
the old one in place. A run as administrator copies none: it has settings of its own.

Ordinary notification edits preserve extra top-level fields. Restore defaults clears them along with the saved preferences.
TMR 0.1.3 cannot read a notification profile that a newer build has stamped with a reset ID.

To recover from a bad preference, choose **Settings → General → Restore defaults…** or run
`tmr --reset-settings`. The confirmation identifies the affected settings files. It resets the window and run preferences,
recorder, integrations, and the account’s event actions. Manage the Windows sign-in registration separately in General.
For an administrator launch it also clears
that account’s saved permission to start a test without asking, and turns off **Allow unprotected locations**. TMR keeps
recoverable copies of the previous settings.
The CLI works with damaged preferences and accepts `--reset-settings --yes` for unattended recovery. Saved test profiles,
measured calibrations, logs, results and recordings stay in place.

The run's last lines say where its results file went. `tmr --compare-results <one> <other>`
compares two results files, by their names in `results\` or by their paths. It matches the two
runs' tests by name (a TM5 config's by test number too): it lists the tests only one of them ran
and those that ran with other settings, then how each test both ran changed.

`tmr --show-results <file>` shows a run's end again, from its results file (found the same way):
a line saying how the run ended (it finished, was stopped, reached its time limit or halted on
errors, with its verdict; or it never finished, killed or crashed, and its figures go up to its
last saved cycle), which run it was, then the final summary as the console showed it. A run that
crashed in its first cycle leaves the file saved at the end of setup: it has no cycle, so no
figures, and its result is "no test ran". A file from another version of TMR is shown in this
version's layout, and TMR says so above it.

A results file describes the system it came from, so runs can be told apart: the CPU, the BIOS
and the memory modules' part numbers and speeds. A run leaves out the DIMMs' serial numbers, the
motherboard's system UUID and the two fingerprints TMR makes of the machine and its memory, unless
it is given `--serials` (`tmr plan=stability --serials`), which keeps them in the output, log and
results; in the window, Settings has the same switch, off by default. Files from the 0.1.2 release
or earlier have them: it kept them by default. A file that left them out has
`(left out: --serials keeps it)` for its `machine_id` and `memory_id`.

To share a run's files, `tmr --sanitize <results file or log>` (**Menu → Sanitize results and log…**
in the window) writes copies of both beside them, `<name>.sanitized.json` and
`<name>.sanitized.log`, without the serials, the UUID and the fingerprints, nor your user folder and
OneDrive organisation in paths, the PC in a share's path (`\\PC\share`), the Windows account and PC
names, or SIDs: each is `<removed>`. Either file names the pair, by its path or its name in
`results\` or `logs\`; the other must be there (or in the same folder) with the same run ID, or
nothing is written. Read the copies before posting them: a name TMR didn't write, in a config's name
or a folder outside `C:\Users\`, is still there.

That is the one to use when you have both files. To share one file alone, or one whose partner is
gone or from another run (a log from before TMR recorded run IDs), `tmr --sanitize-single <results
file or log>` (Sanitize one file, in the same menu) writes a copy of that file only, without looking
for its partner or checking a run ID. It removes the same things as far as that file shows them, and
says what it couldn't. A results file alone can't know the PC and user names only its log gives (the
Windows account, a hardware error event's PC), so one in the results file outside `C:\Users\` stays,
such as a config in a folder named for you (`D:\<your name>\`). A log alone finds the serials, the
UUID and the fingerprints by TMR's own lines for them (each DIMM's, the system's, a calibration's
identity check) rather than from a results file, so one only a line of another kind has, as in an
older build's log, stays.

## Uninstalling

Settings > Apps > TMR (Test Memory R), or `winget uninstall Petz.TMR`. Your configs, results, logs
and settings stay in TMR's folder, and so do a `TMR_HOME` folder and `%ProgramFiles%\TMR Admin`,
when TMR was run as administrator; delete them when you no longer want them.

## Help

Report a problem at <https://github.com/jlpetz/Test-Memory-R/issues>, with the run's results
file and its log, your Windows version and your CPU.
