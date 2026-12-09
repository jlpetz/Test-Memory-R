# TODO 123: Windows' version and build with every run, and the commit method chosen by it

## Why (the owner, 2026-11-09)

The stitched allocator commits by free-then-allocate because, on build 26100, a `VirtualFree` after a refused large-page
`MEM_REPLACE_PLACEHOLDER` bugchecks 0x139 (TMR-APP CLAUDE.md, the settled decisions). Microsoft's fix is expected in an update (the
owner was told: Patch Tuesday, 2026-11-10). An update raises the revision (UBR), not the build: 26100.4349, then 26100.4652. So TMR
needs the build and revision with every run, both to choose the method by it and to tell runs on different updates apart.

## Decided (the owner, 2026-11-09)

- **Recorded, never fingerprinted**: Windows' version goes to the console, the log and the results, and never into the machine's
  fingerprint (`machine_id`, `MachineIdentity`), so a Windows update doesn't make a calibration stale.
- **The console**: `OS: Windows Server 2025 Datacenter 24H2, build 26100.33650`. In 0.1.4 the CLI and GUI run logs put it directly
  below Build Type, above the runtime versions. **About TMR → Copy version/build info** includes the same OS label before the first run.
- **The commit method shown** on the allocation's start line: `(commits: free-then-allocate)`.

## Built (2026-11-09)

- `src/windows_version.rs`: read once from `HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion` (`ProductName`, `DisplayVersion`,
  `CurrentBuildNumber`, `UBR`, `InstallationType`). A Windows 11 client's `ProductName` still says Windows 10, so a client from build
  22000 on is named 11. WMI's caption names it right but is far slower to ask.
- `Setup::SystemInfo.os` originally supplied the console line after the DIMMs. It still supplies the GUI System tab's `OS:` line.
- Results: `identity.windows` (name, display_version, build, revision; outside `machine_id`); `run_config.memory.commit_method`.
  `--compare-results` notes a different build or revision (a ⚠️, not invalidating), only between two runs that both recorded it.
- `stitched::commit_method_for`: `Replace` on a line, build and revision `REPLACE_FIXED` lists, else free-then-allocate, and why (the
  log file has the reason: `stitched: commits by free-then-allocate: no fix for the refused-replace bugcheck is known for server build
  26100.33650`). The table is empty: every Windows, server and client, is taken as having the bugcheck (the owner).
- **Keyed by line as well as build**: a server's revisions run apart from a client's of the same build. This dev box's Server 2025 read
  26100.33650 while the owner's list had Windows 11 24H2 at 26100.9725, so a client's row keyed by build alone would have taken the
  unfixed server for fixed (33650 past any 9xxx) and picked Replace. `WindowsVersion::server` (from `InstallationType`) is in the
  results too.

## The current revisions (the owner's list, 2026-11-09, before the fix)

| Windows | Build.revision | Update | Date |
|---|---|---|---|
| Windows 11 26H2 | 26300.9818 | 2026-10 D (preview) | Oct 28, 2026 |
| Windows 11 26H1 (new hardware only) | 28000.3365 | 2026-10 D (preview) | Oct 28, 2026 |
| Windows 11 25H2 | 26200.9818 | 2026-10 D (preview) | Oct 28, 2026 |
| Windows 11 24H2 | 26100.9725 | 2026-10 OOB | Oct 26, 2026 |
| Windows 11 23H2 | 22631.7654 | 2026-10 OOB | Oct 26, 2026 |
| Windows 10 22H2 (ESU; TMR doesn't support 10) | 19045.7811 | 2026-10 OOB | Oct 26, 2026 |
| Server 2025 (this dev box, read) | 26100.33650 | | 2026-11-09 |

Server 2022 (20348) isn't listed there: it hadn't been checked yet.

## The fix: CVE-2026-119965, Patch Tuesday 2026-11-10

Microsoft's fix shipped 2026-11-10 as a security update, Elevation of Privilege, Important, for the vulnerability TMR reported:
<https://msrc.microsoft.com/update-guide/vulnerability/CVE-2026-119965>. Its affected-product list, read from MSRC's own API
(`api.msrc.microsoft.com/sug/v2.0/.../affectedProduct`, 2026-11-11), gives the exact fixed build for each Windows line, which is a
stronger source than an announcement: it is Microsoft's own confirmation of the specific issue reported, not a general release note.
The owner's call (2026-11-11): bake these in directly, rather than waiting on an on-box repro, which stays optional (below).

Two KBs cover several lines — not one superseding the other, but two parallel servicing mechanisms shipped the same day, each
confirmed (checked on their own KB pages, 2026-11-11) to fix this CVE: a **Hotpatch** update (applies the fix live, no reboot, needs
baseline KB5127648 already installed — a narrower, opt-in track) at the lower revision, and the regular monthly **cumulative update
(LCU)** everyone else gets at a higher one. Both are in the CVE's own per-build list, so the lower number is still the correct floor:
a Hotpatch box settles at it, an LCU box passes through it on the way to the higher one, and the two tracks' numbers don't interleave,
so there's no in-between revision that's unpatched but reads as fixed. 23H2 and Server 2022 have no Hotpatch track, hence one KB each.

| Line | Build | Fixed from | Hotpatch KB (used) | LCU KB (same fix, the default path) |
|---|---|---|---|---|
| Windows 11 24H2, client | 26100 | 9911 | KB5132043 | KB5132061 (9974) |
| Windows 11 25H2, client | 26200 | 9911 | KB5132043 | KB5132061 (9974) |
| Windows 11 26H2, client | 26300 | 9911 | KB5132043 | KB5132061 (9974) |
| Windows 11 23H2, client | 22631 | 7711 | KB5131087 | — (no Hotpatch track for this build) |
| Windows Server 2025, server | 26100 | 33730 | KB5131077 | KB5131080 (33822) |
| Windows Server 2022, server | 20348 | 5870 | KB5131090 | — (no Hotpatch track for this build) |

This dev box's 26100.33650 (above) sits 80 revisions short of the server fix (33730): still unpatched, by the owner's choice (patching
paused on purpose, so the unfixed state could still be read here). `REPLACE_FIXED` now carries all six rows (`src/memory/stitched.rs`,
2026-11-11); `the_real_fixed_builds_match_cve_2026_119965` pins each against the CVE's own numbers, one revision above and below.

Not in the CVE, so still free-then-allocate at any revision: build 28000 (Windows 11's next feature update, 26H1, new hardware only),
and any build before 23H2 (client) or Server 2022 (server) that the CVE doesn't name — absence here reads as "not proven fixed," not
"not affected."

Checked live on this box (2026-11-11, a disposable test, not kept): `WindowsVersion::detect()` read 26100.33650/server as above, and
`commit_method_for` returned `FreeThenAllocate ("server build 26100.33650 predates the bugcheck's fix (26100.33730)")` — the wiring
end to end, on the one build this box can prove, without needing the on-box repro below.

## Optional: an on-box repro, not run

The probe for one still exists and wasn't run: `../stitch-test/` (not in git), its narrowing repro `trigger=` built but never
triggered (its FINDINGS.md: E5 bugchecked Server 2025 26100.33438 with `0x139_e_INVALID_REFERENCE_COUNT_nt!KiFastFailDispatch`, from
`MiDeletePartialVad`). It would deliberately bugcheck whichever machine runs it (never this dev box), so it stays the owner's own call
to run, not something to do from here. With the CVE's own fixed-build numbers now in `REPLACE_FIXED`, it would only be for extra
confidence, not for the table to be trustworthy: a crash-then-patch-then-clean-run cycle on the US VM, if the owner wants it before
trusting `Replace` on a freshly patched box.

## TODO 124: no override; a visible warning instead (the owner, 2026-11-11)

Asked whether TMR should let someone force the commit method (`commitmethod=`, say): no such parameter exists, and none is wanted.
The only use for one would be forcing `Replace` on a build `REPLACE_FIXED` doesn't clear — which is just choosing to reproduce the
bugcheck, no safer gated version of that makes sense. Decided instead: keep auto-selection as built, `FreeThenAllocate` the default
when the build is below its line's fixed revision or isn't detected, and add a visible warning for that case (today's
`stitched: commits by free-then-allocate: ...` line was `log::info!`, not shown on the console in a release build by default).

Built, once the owner's own repro (below) had confirmed the table independently of the CVE reading: three distinct `log::warn!`
messages, not two and not merged, since "Windows' version couldn't be read at all" and "it read fine but isn't in `REPLACE_FIXED`"
are different failures and only the second names a build/revision —

```
Windows' version couldn't be read, so CVE-2026-119965's fix status is unknown: using the free-then-allocate workaround, to avoid
an OS bugcheck.

Windows build 28400.100 isn't in TMR's list for CVE-2026-119965 (a newer release?): using the free-then-allocate workaround, to
avoid an OS bugcheck.

Windows build 26100.33650 predates CVE-2026-119965's fix (needs 26100.33730+): using the free-then-allocate workaround, to avoid
an OS bugcheck.
```

— each a single line, no URL (the CVE number is searchable), "bugcheck" only (not "panic", which this file's own vocabulary already
gives a different, narrower meaning: `errors=panic`, `panic=abort`). The confirmed-fixed case is unchanged: `log::info!`, not a
warning, since nothing is affected. `choose()`'s `FreeThenAllocate` return is now the complete message, not a fragment; `Replace`'s
stays a fragment its call site wraps, as before (`src/memory/stitched.rs`).

A date-based secondary check (the owner asked: does Windows' build info carry a release date TMR could use as a fallback) was
considered and dropped. Checked live on this box: `BuildLab`/`BuildLabEx` carry build 26100's own original compile date
(`240331` = 2024-03-31), fixed for every revision of that build, patched or not; `InstallDate` (`1764635835` → 2025-12-02) is this
machine's own provisioning date, not any revision's release date, and doesn't move when a later cumulative update is applied in
place. Worse than merely useless: a box imaged from an old, pre-fix ISO after any cutoff date, not yet Windows-Updated, would read
as "good" on an install-date check while still unpatched — the wrong direction for a safety feature. The UBR itself is already the
precise signal (a build's cumulative-update guarantee: a higher UBR always carries every earlier fix), which a date never improves on.

### Done: the owner's own repro (2026-11-11)

Not `../stitch-test/` — `../stitch-test2/`, the newer harness that mounts the real `src/memory/stitched.rs` directly (via a thin
shim, `INTEGRATION.md`), with explicit `commit=free-alloc`/`commit=replace` modes, each OS call journalled to disk before it is made
so a crash dump can be matched to the exact call. The owner crashed this dev box with it before patching, confirmed clean after,
independent of the CVE reading. Patched build: **26100.33822** — the LCU revision, not the Hotpatch one (33730): a second
confirmation point above the floor in `REPLACE_FIXED`, on the other servicing track from the one the table's row names.

Then a live TMR run there, `(commits: replace)` on the allocation's start line, picked automatically:
```
[14:38:10] ⏳ Allocating 56.00 GiB for 4 threads with the stitched allocator (commits: replace)
[14:38:10] ⏳ stitched: 1GB huge pages, 56.00 GiB to go
[14:38:12] ✅ stitched: NUMA 0: 48 × 1 GiB granted (1GB huge)
[14:38:12] ❌ stitched: NUMA 0: 1 GiB (1GB huge) for thread 0 refused: error 1450 ...
[14:38:12] ⏳ stitched: 2MB large pages, 8.00 GiB to go
[14:38:13] ✅ stitched: NUMA 0: 64 × 128 MiB granted (2MB large)
[14:38:13] ✅ stitched: 56.00 GiB for 4 threads in 3.05 s, 225 calls to Windows: 113 commits (1 refused), 111 placeholder splits, 1 VA reservation
```
The refusal that would have bugchecked under the old workaround (a refused 1 GiB replace, then whatever freed or split that
placeholder next) instead fell straight through to the 2 MiB pass and finished clean — the mechanism holds in production, not only
in the probe. `REPLACE_FIXED`'s precondition is met; the warning (above) is still unbuilt, its scope still open.
