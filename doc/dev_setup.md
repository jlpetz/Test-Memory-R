# Setting up a development machine

What a new Windows machine needs to build, test and check TMR as CI does, and what isn't in the
repository (the owner, 2026-11-03: if this machine is lost, check the code out and resume quickly).

## In one go

```
git clone https://github.com/jlpetz/Test-Memory-R.git
cd Test-Memory-R
powershell -ExecutionPolicy Bypass -File tools\setup_dev.ps1 -Check   # what's there and what's missing
powershell -ExecutionPolicy Bypass -File tools\setup_dev.ps1          # installs what's missing
python tools\ci_local.py                                              # CI's checks, here
```

`setup_dev.ps1` installs missing tools from winget, crates.io and Microsoft's fixed-version installers.
`-Window`, `-Installer` and `-Debugger` add the optional ones below. Use an elevated prompt for the first installation.

## What it installs, and why

| Tool | For | From |
|---|---|---|
| Git, the GitHub CLI | the repository; CI's runs and the releases (`gh run watch`) | winget `Git.Git`, `GitHub.cli` |
| Python 3.11+ | `tools\*.py` (the standard library only, including `tomllib` for the build manifest) | winget `Python.Python.3.13`, or any Python 3.11+ already there |
| MSVC 14.52.37025, x64 linker 14.52.37032.0 | the toolset used by CI and the local release builder | the fixed Visual Studio Build Tools 18.13.2 installer with the MSVC 14.52 x64/x86 component |
| Windows SDK 10.0.28000.3231 | the same SDK libraries locally and in CI, under the 10.0.28000.0 directory | Microsoft's installer for `Microsoft.WindowsSDK.10.0.28000`, with its checksum in `tools/windows_sdk.json` |
| rustup, the nightly with rustfmt and clippy, as the default toolchain | the engine uses nightly features (`portable_simd`, the CLFLUSHOPT and AMX intrinsics); the nightly isn't pinned (CLAUDE.md), so CI builds with each new one | winget `Rustlang.Rustup` |
| cargo-nextest, cargo-audit | CI's tests (a process a test) and its advisory check | `cargo install --locked` |
| cargo-about | release.yml's third-party notices | `cargo install --locked` |
| Optional, `-Window`: Windows App Runtime 2, x64 version 2.6.4 or later | running the window | winget `Microsoft.WindowsAppRuntime.2` |
| Optional, `-Installer`: Inno Setup 7, at 7.1.0 | building `dist\tmr.iss`, as release.yml pins it | winget `JRSoftware.InnoSetup.7` |
| Optional, `-Debugger`: WinDbg | crash dumps | winget `Microsoft.WinDbg` |

Windows Server 2022 doesn't ship winget: install App Installer first, or the list above by hand.

On 21 December 2026 the development machine used `rustc 1.103.0-nightly (1e69bab43 2026-12-19)`.
CI follows the nightly channel. The tracked `Cargo.lock` supplies the dependency versions for the locked release build.

## Then

- **Before a push:** `python tools\ci_local.py` runs CI's cargo steps with its commands, read from
  `.github/workflows/Rust-nightly-build.yml` (`--release`: release.yml's). What only CI does (the
  installer, the checksums, the upload, the crates.io and winget jobs) runs on a tag, in GitHub.
- **Building for development testing:** `python tools/build_release.py --locked` builds locally and
  records the compiler, SDK, settings and artifact hashes in `target/release/tmr.build.json`; it
  does not wait for CI. Then `.\target\release\tmr.exe`. A built
  exe keeps its configs, results, logs and settings beside itself; `$env:TMR_HOME = "$PWD"` keeps them
  in the repository's `results\`, `logs\` and `settings\`, which git ignores, instead of under
  `target\release\`, which `cargo clean` empties. That is for a console started normally. Run as
  administrator (an elevated console, or an account that is always elevated, as the built-in
  Administrator on a cloud VM is), TMR uses `%ProgramFiles%\TMR Admin`, or a `TMR_HOME` only
  administrators can change, which a checkout in your profile isn't: `$env:TMR_HOME =
  "$env:ProgramFiles\TMR Dev"` keeps a development build's elevated runs apart. Such a run asks
  before it tests; `--allow-admin` skips the question (the user guide, "Where TMR keeps its files").
- **Large pages:** `tmr.exe --setup-large-pages` from an elevated prompt once, then sign out and back in.

## Updating a lab desktop installation

1. **Choose the build and host.** Use the passing `..\builds\<commit>[-dirty]-<exe-hash>\` archive for a routine deployment.
   Read `source.commit` and `source.status` in `tmr.build.json`. Check `Get-FileHash -Algorithm SHA256` on `tmr.exe` against
   `artifacts.'tmr.exe'.sha256`. Deploy that EXE and manifest together and keep the matching PDB in the archive.
   For a requested fast `cargo build --release` trial, record the build command, checkout revision and status, source EXE path and full
   SHA-256 at build time. Cargo can leave an older `tmr.build.json` beside its output. Back up and remove any mismatched manifest from the
   installation, and record the fast trial's hash and lack of a matching manifest in its deployment receipt.
2. **Inventory and back up.** From Windows PowerShell 5.1 on the development host, dot-source `..\hw-pass\scripts\hosts.ps1`, use
   `$s = Open-TestHost 'daddy-petz'` (or the assigned host), `Invoke-Command -Session $s` and `Copy-Item -ToSession $s`.
   Close the session with `Remove-PSSession $s` in `finally`. Check the active desktop account, running TMR and companion image paths.
   On an idle host, back up the installed EXE, its manifest, the shortcuts and any settings or provider packages to be changed in a dated,
   administrator-controlled rollback directory outside the application and companion search paths. Record original paths, hashes and
   `Get-AuthenticodeSignature` status. Keep the signed release rollback when replacing a lab build.
3. **Install the application and check its launchers.** Use the all-users installation at `%ProgramFiles%\TMR\tmr.exe`.
   The desktop elevation helper checks that exact location. Use the all-users installer on a fresh machine so the application has
   protected binaries and writable `settings`, `configs`, `results` and `logs` directories. For an update, stage and hash the candidate
   before replacing the application files. Check both the public and the intended user's Desktop and Start menu Programs folders,
   including redirected Desktops. In the signed-in user's session, `[Environment]::GetFolderPath('DesktopDirectory')` resolves the
   actual Desktop, including OneDrive. Use `Programs`, `CommonDesktopDirectory` and `CommonPrograms` for the other three folders.
   From WinRM, read `Desktop` and `Programs` in that user's loaded `HKEY_USERS\<SID>\Software\Microsoft\Windows\CurrentVersion\Explorer\User Shell Folders`
   and expand variables for that user. WinRM's own known folders belong to its automation account. Check `TMR.lnk`, `TMR Lab.lnk`
   and the exact link the operator uses. On Daddy-Petz, the OneDrive Desktop's `TMR Lab.lnk` still opened a staging copy after both Start menu links were updated.

   Inspect the existing shortcut at its resolved absolute path (`$linkPath`) on the target. Both the target and working directory
   should refer to the all-users installation. The lab GUI shortcut uses `--gui`. The installer creates the stock TMR shortcut
   with empty arguments. Preserve intentional arguments on other launchers. [Installer shortcuts](../dist/tmr.iss)

   ```powershell
   $app = Join-Path $env:ProgramFiles 'TMR'
   $shell = New-Object -ComObject WScript.Shell
   if (!(Test-Path -LiteralPath $linkPath -PathType Leaf)) { throw "Shortcut missing: $linkPath" }
   $link = $shell.CreateShortcut($linkPath)
   $link | Select-Object TargetPath, WorkingDirectory, Arguments
   if ($link.TargetPath -ne (Join-Path $app 'tmr.exe') -or $link.WorkingDirectory -ne $app) {
       throw "Shortcut still opens another installation: $linkPath"
   }
   ```

   To repair a stale TMR Lab link, set its `TargetPath` to `Join-Path $app 'tmr.exe'`, `WorkingDirectory` to `$app` and
   `Arguments` to `'--gui'`. Call `$link.Save()`, then reopen the link and verify all three fields and the target EXE's hash.

4. **Select the requested companion setup.** For an app-only deployment, preserve the current provider installations, export configuration
   and TMR settings. Record which providers would actually start. TMR reuses a running matching process. On a cold launch it searches
   the version directories listed in `Install::locate` in order, then the stock installation. A private build can serve file or HTTP
   feeds too. Check the startup log for the executable path on a fresh launch, or inspect the process path if TMR reports reuse.
   [Companion lookup](../src/hardware/companions/owned.rs)

   | Requested setup | Deployment and verification |
   | --- | --- |
   | Stock | Extract complete official packages directly under `%ProgramFiles%\ZenTimings` and `%ProgramFiles%\LibreHardwareMonitor`. For a stock cold-start check, park any recognized private directories in the rollback location and have the owner close any running private copies. Configure ZenTimings file export and LHM loopback HTTP. |
   | Private | Verify the ZIPs against their recorded SHA-256, then extract the complete payloads directly into the version directories recognized by the target TMR build. For the December pair these were `%ProgramFiles%\TMR Lab Companions\ZenTimings\f779b7805d15` and `%ProgramFiles%\TMR Lab Companions\LibreHardwareMonitor\0b4714a0f44c`. Verify the extracted files against the package checksums. Record the source package identity as well as the installed path. |

   **Use standard locations** in Integrations controls discovery of the ZenTimings snapshot file. A chosen `zen_file` or a provider's
   `settings_export.xml` can point to an earlier run. Check that the selected file updates, or verify the selected named pipe.
   [Feed discovery and stock provider setup](../dist/docs/connected-apps.md#starting-companions-with-windows-elevation)

5. **Check preferences and record the handoff.** For an ordinary desktop launch, inspect `settings\window.json` under the effective
   `TMR_HOME` or beside the installed EXE. Elevated runs default to `%ProgramFiles%\TMR Admin\settings\window-<SID>.json`.
   When changing preferences, back up the active file and its `.bak`, then use **Settings → Integrations** in the intended account.
   Check the enabled inputs, both **Start with TMR** switches, wait policy, transports and selected snapshot path against the requested setup.
   Verify the installed EXE hash, settings, provider paths and resolved shortcut fields on the target. Save them with the timestamp, host,
   source build and rollback location under `..\baselines\<campaign>\`. Restore the backed-up files to their recorded paths if verification fails.
   [Settings and backups](../dist/docs/guide.md#where-tmr-keeps-its-files)

For a desktop UAC check, have the owner close the selected companions and double-click their usual shortcut from their normal desktop.
With the feeds and **Start with TMR** enabled, ask the owner to respond to the helper's Windows prompt. Verify the launched process image
paths and enabled `ZT-T`, `ZT-S` and `LHM` readings. Record the owner's observation separately from the remote file checks.
For a worked example on the development machine, see `..\baselines\2026-12-23-zen-launch-controls\f779b7805d15\daddy-petz-desktop-613d41c.json`.

## Testing the window

The ordinary local nextest suite runs the window model headlessly. The opt-in desktop fixtures also exercise keyboard focus,
the clipboard, file dialogs and window placement. Run them in a dedicated, signed-in local Windows account with its own
connected, unlocked desktop. That account needs the x64 Windows App Runtime 2.6.4 or later. The Windows Nightly CI job runs
the same fixtures on its hosted desktop.

```powershell
# In your development account. Choose a fresh name inside the provisioned staging directory.
$bundle = 'C:\ProgramData\TMR GUI Tests\Bundles\build-001'
.\tools\prepare_gui_test_bundle.ps1 -TestAccount "$env:COMPUTERNAME\TmrGuiTest" -BundleDirectory $bundle
```

Provision the parent directories under `%ProgramData%\TMR GUI Tests` with a trusted owner and write access limited to
the preparing account, Administrators and SYSTEM. Give the test account read and execute access through that tree.
The preparer checks each directory, requires a new bundle name and applies a protected access list before writing the fixtures.

**Shared development server.** One of its two RDP slots belongs to the development desktop. Window tests and a separate manual
signing login share the other. From elevated development PowerShell, pass the selected fixtures in one batch.

```powershell
.\tools\start_gui_test_session.ps1 -BundleDirectory $bundle -Test desktop_main_window,desktop_controls
```

Omit `-Test` for the entire suite. The dispatcher uses the provisioned private RDP controller to sign in `TMRGuiTest`,
run the batch and verify its Windows sign-out, including after a failed check. A disconnected session still occupies a slot.
If the slot is in use, resume after its occupant signs out. Signing with a YubiKey from the existing development desktop uses
no extra slot. Use `quser` to check who is signed in. If a controller was forcibly terminated and signing needs the slot,
verify the current session ID belongs to `TMRGuiTest` and its fixtures have stopped, then sign out that account.

On this server, `%ProgramData%\TMR GUI Tests\Controller` holds the machine-provisioned sign-in helper, its interop assemblies,
and the development account SID in `developer.sid`. Only Administrators and SYSTEM can modify that directory.
The encrypted login stays in the development account's profile.

**Other test hosts.** In the test account's non-elevated Windows PowerShell session, use the preflight to check its identity, desktop, runtime and staged executable.

```powershell
$bundle = 'C:\ProgramData\TMR GUI Tests\Bundles\build-001'
$id = (Get-Process -Id $PID).SessionId
& "$bundle\run_gui_test_session.ps1" -SessionId $id -CheckOnly
& "$bundle\run_gui_test_session.ps1" -SessionId $id -Test desktop_main_window
```

Omit `-Test` to run all desktop fixtures serially. The runner prints a receipt path beneath the **test account's**
`%LOCALAPPDATA%\TMR GUI Tests\runs`. Each fixture has its own output, error log and exit code. `-RunId <GUID>` selects
a known receipt folder for automation. Test results and scratch preferences use that account's temporary storage.
The development checkout and Rust toolchain are needed only when preparing the bundle.

**README screenshots.** Request `-Test desktop_readme_gallery` in the batch to capture the dashboard, Compare and flight recorder.
The capture uses the GUI’s simulated run and generated recordings with the two lab CPU models. It needs no lab connection.
The three PNGs are in `readme-gallery` beside the receipt. Review the images and copy them into `doc/images`.
Windows Nightly CI includes this capture when a push to `main` changes release notes or when run manually.
Download the `readme-gallery` artifact to review the three images before tagging.

On a host with a manually managed test desktop, an administrator can dispatch the same bundle. Use the session ID of the dedicated account
from `query session` in place of `3`:

```powershell
.\tools\start_gui_test_session.ps1 -BundleDirectory $bundle -SessionId 3 -CheckOnly
.\tools\start_gui_test_session.ps1 -BundleDirectory $bundle -SessionId 3 -Test desktop_main_window,desktop_controls
```

The dispatcher uses a limited, on-demand Task Scheduler task and the test account's interactive sign-in.
Sign out a manually opened test desktop when the batch is finished.
If the host has no spare interactive desktop, use a separate Windows VM or the hosted CI runner.
[Microsoft Task Scheduler RunEx](https://learn.microsoft.com/en-us/windows/win32/api/taskschd/nf-taskschd-iregisteredtask-runex)

For manual inspection **from the test desktop**, the staged executable also supports the selection demo:
```powershell
$env:TMR_TEST_REACTOR_WINDOW = '1'
try { & "$bundle\tmr-gui-tests.exe" --exact window::ui_fixture::desktop_controls --ignored --nocapture }
finally { Remove-Item Env:TMR_TEST_REACTOR_WINDOW }
```

## Build outputs and published crates

The default build puts the console and window in one `target\release\tmr.exe`. Cargo's
`--no-default-features` option leaves the window out for a console-only development build.
Use `python tools/build_release.py --locked` for the standard release build with the SDK selection
and build manifest used by CI. The release builder and `ci_local.py` keep their compiler cache under
`target\ci-build`. Plain `cargo build --release` keeps its usual cache. Both commands write `target\release\tmr.exe`.
Each cache can need one initial build. Switching between commands then reuses the compiled dependencies.

`powershell -File tools/setup_dev.ps1 -Check` verifies the installed SDK and linker. If Visual Studio servicing replaces
the pinned linker, rerun setup. For a manual installation, select the **Build Tools** bootstrapper for **18.13.2**
and add the MSVC 14.52 x64/x86 component. If a machine already has a newer Build Tools installation on the same channel,
follow Microsoft's version rollback or installation guidance. Update `tools/windows_sdk.json` when deliberately changing the tools for CI.
[Microsoft's fixed-version bootstrappers and installation guidance](https://learn.microsoft.com/en-us/visualstudio/releases/2026/release-history)

The crates are published on crates.io: [`test-memory-r`](https://crates.io/crates/test-memory-r),
the exe, and its parts, [`test-memory-r-engine`](https://crates.io/crates/test-memory-r-engine),
[`test-memory-r-cli`](https://crates.io/crates/test-memory-r-cli) and
[`test-memory-r-gui`](https://crates.io/crates/test-memory-r-gui). Build from the repository for
its release settings; the exe's crate page explains the limitations of `cargo install`.

The workspace also contains `test-memory-r-recorder`, the local flight recording library shared by the engine and GUI.

## Not in the repository

The repository holds the code and its documentation. These live beside it or in the user profile, so
a lost machine loses them unless they are kept somewhere else:

- `CLAUDE.md` and `AGENTS.md` (gitignored), the coding agents' instructions, and `..\CLAUDE.md`, the
  workspace's;
- `.claude\` (gitignored): the agents' local settings and the project's skills;
- `..\TODO.md`, `..\TODO_ARCHIVE.md` and `..\todo_check.py`, the task list (its detail files are in
  `doc\todo\`, in git);
- `..\TM5\` and `..\TM5_Source\`, the reference TM5 sources and configs, and the probe crates
  `..\*-test*\`;
- `..\hw-pass\docs\remote-runs.md`, the lab runbook for unattended CLI tests and visible GUI tests on a signed-in desktop.
  It covers launch, output collection and recording verification. For a full campaign, see "Comparing a later run" in `..\hw-pass\README.md`;
- `..\baselines\<date>\`, the hardware campaigns' results and logs, kept for comparison outside git because they carry machine IDs,
  and `..\builds\<commit>[-dirty]-<exe-hash>\`, the EXE, PDB and manifest of each passing `tools/ci_local.py` run
  (older build directories remain where they were);
- the agents' memory, in the user profile (`%USERPROFILE%\.claude\projects\<the repository's path>\memory\`).

No secret is in the repository: the release's tokens are GitHub secrets.
