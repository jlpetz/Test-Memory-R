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
| MSVC 14.52.37025, x64 linker 14.52.37032.0 | the toolset used by CI and the local release builder | the fixed Visual Studio Build Tools 18.13.0 installer with the MSVC 14.52 x64/x86 component |
| Windows SDK 10.0.28000.2957 | the same SDK libraries locally and in CI; its directory is named 10.0.28000.0 | Microsoft's installer, with the version and checksum in `tools/windows_sdk.json`; `setup_dev.ps1` installs it when missing |
| rustup, the nightly with rustfmt and clippy, as the default toolchain | the engine uses nightly features (`portable_simd`, the CLFLUSHOPT and AMX intrinsics); the nightly isn't pinned (CLAUDE.md), so CI builds with each new one | winget `Rustlang.Rustup` |
| cargo-nextest, cargo-audit | CI's tests (a process a test) and its advisory check | `cargo install --locked` |
| cargo-about | release.yml's third-party notices | `cargo install --locked` |
| Optional, `-Window`: Windows App Runtime 2, x64 version 2.6.4 or later | running the window | winget `Microsoft.WindowsAppRuntime.2` |
| Optional, `-Installer`: Inno Setup 7, at 7.1.0 | building `dist\tmr.iss`, as release.yml pins it | winget `JRSoftware.InnoSetup.7` |
| Optional, `-Debugger`: WinDbg | crash dumps | winget `Microsoft.WinDbg` |

Windows Server 2022 doesn't ship winget: install App Installer first, or the list above by hand.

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

## Testing the window

On an interactive x64 Windows desktop, install the optional `-Window` tools, then run the native tests serially.

```powershell
cargo test -p test-memory-r-gui --lib window::ui_fixture::desktop_ -- --ignored --test-threads=1 --nocapture
```

Windows UI Automation operates the production window in a disposable TMR home and a second window with scripted measurements.
The tests exercise the menu, tabs, demo chart, dialogs, log scrolling and native text selection across log and table rows.
They run in Windows Nightly CI as a separate step. The ordinary local `nextest` suite works on a machine without the Windows App Runtime.

To compare the three native text controls by hand, run this in PowerShell and open **Selection** in the fixture window. Drag
across the sample lines in each control and press **Ctrl+C**. **Log** and **Summary** in the same window use TMR's production controls.

```powershell
$env:TMR_TEST_REACTOR_WINDOW = '1'
try { cargo test -p test-memory-r-gui --lib window::ui_fixture::desktop_controls -- --exact --ignored --nocapture }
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
the pinned linker, rerun setup. For a manual installation, select the **Build Tools** bootstrapper for **18.13.0**
and add the MSVC 14.52 x64/x86 component. If a machine already has a newer Build Tools installation on the same channel,
follow Microsoft's version rollback or installation guidance. Update `tools/windows_sdk.json` when deliberately changing the tools for CI.
[Microsoft's fixed-version bootstrappers and installation guidance](https://learn.microsoft.com/en-us/visualstudio/releases/2026/release-history)

The crates are published on crates.io: [`test-memory-r`](https://crates.io/crates/test-memory-r),
the exe, and its parts, [`test-memory-r-engine`](https://crates.io/crates/test-memory-r-engine),
[`test-memory-r-cli`](https://crates.io/crates/test-memory-r-cli) and
[`test-memory-r-gui`](https://crates.io/crates/test-memory-r-gui). Build from the repository for
its release settings; the exe's crate page explains the limitations of `cargo install`.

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
