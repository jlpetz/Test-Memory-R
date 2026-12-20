# TODO 104: publish on release, crates.io pages and a winget package

Raised 2026-10-24 by the owner: at the first tagged release, publish every crate on crates.io and
put TMR in winget. The release itself stays GitHub Releases' (`release.yml`: `tmr.exe` with both
frontends, and `tmr.pdb`); crates.io and winget point at it.

## Decided (the owner, 2026-10-25)

A survey of the repo, the packages, winget and the installers (2026-10-25, each part checked by a
second agent) came first; the owner's calls on it:

- **0.1.0** for all four crates, released together: the API isn't stable, so no 1.x. The window's
  title and the console's banner read different crates' versions, so they stay equal.
- **Names**: `test-memory-r` (the app, bin `tmr`), `test-memory-r-engine`, `test-memory-r-cli`,
  `test-memory-r-gui`, lib names kept. winget: `Petz.TMR` (no `Petz` publisher in winget-pkgs on
  2026-10-25). Both are permanent once used.
- **Files beside the real exe**, not the current folder: `configs\`, `results\`, `logs\` and
  `tmr-cfg.json` (and the window's `window.json`, TODO 109). `TMR_HOME` points them elsewhere: for `cargo
  run`, whose exe is under `target\` (`cargo clean` would take the results with it), the scripts
  and the test hosts. The current folder was wherever TMR started: the shell's, System32 for an
  Explorer-style launch or an elevated prompt, Documents over WinRM; and even `--help` made
  `logs\` there. `current_exe()` gives the path the exe was started by, which can be a
  symlink or a short (8.3) name, so it is resolved first (`src/home.rs`).
- **A light installer, Inno Setup**, which gives TMR its own folder with `docs\` and `configs\`
  in it: all users by default (UAC), "install for me only" offered on its first page and by
  `/CURRENTUSER`. For all users it's `C:\Program Files\TMR`, which users can't write, and TMR
  runs its tests unelevated, so the installer makes `configs\`, `results\`, `logs\` and
  `tmr-cfg.json` writable by users, never the exe's folder or the exe (anyone able to replace it
  could have an admin run their program). An upgrade never overwrites a config; an uninstall leaves
  what TMR and the user made. The bare `tmr.exe` stays a release asset, for TM5-style use.
- **winget** takes the installer (`InstallerType: inno`), listed twice, `Scope: machine` and
  `Scope: user`. winget's own preference (`installBehavior.preferences.scope`) defaults to `user`
  (winget-cli `UserSettings.h`), so a winget user gets a per-user install unless they set
  `machine` or pass `--scope machine`; the installer then asks UAC itself, so no elevated terminal
  is needed (that is a portable package's limit). Listing machine only would force it, and break
  `--scope user`. But `--scope` asks the same of the dependencies, and neither runtime offers both
  (the 2026-10-26 manifest review): `--scope machine` fails where the Windows App Runtime is
  missing, `--scope user` where the VC++ runtime is. A plain `winget install Petz.TMR` installs
  them; the guide says to install them first for all users (0.1.1).
- **No bundled runtimes** (the owner: each system keeps its own up to date), so no `+crt-static`:
  winget brings `Microsoft.VCRedist.2015+.x64` and `Microsoft.WindowsAppRuntime.2` (2.4+) as
  dependencies, which it installs for every installer type; the installer checks for them and says
  where to get them.
- **Results files keep the hardware IDs** (the SMBIOS system UUID, the DIMMs' serials): the UUID
  tells a user which system a file came from. The README says what a file holds.
- **Unsigned for 0.1.0.** winget installs carry a trusted mark, so SmartScreen doesn't stop them;
  a browser download gets "Run anyway". Signing (SignPath's free OSS program once there's a
  release, or a certificate) is for later; individual Artifact Signing is US and Canada only.

Found by the survey and to fix in 0.1.0: the window crate includes `../../tmr-app/tmr.ico` (it
can't package); LICENSE-APACHE held only the notice; the engine would ship `research/`, `doc/`,
`tools/` and `.mcp.json`; workspace profiles don't travel into a member's package, so a `cargo
install` of the app would get no LTO and `panic = unwind`; `--version` must exit and leave no file
behind (winget's checks run it, and fail a package whose uninstall leaves files); the privilege
check exported the security policy into the current folder.

## 0.1.1: the first on crates.io and winget (the owner, 2026-10-28)

0.1.0 is on GitHub Releases only: its guide's winget advice was wrong, and the owner has app changes
for the next release, so 0.1.1 is the first version on crates.io and winget (0.1.0 isn't rebuilt:
it was public, and its published checksums would stop matching). Ready: release.yml's crates-io
and winget jobs (20b52f0, off until set up), the `release` environment (only `v*.*.*` tags deploy
to it, no reviewers; created 2026-10-28), the reviewed manifest in `dist/winget/` and
`tools/winget_manifest.py`. In order:

1. The version: `[workspace.package] version` and the three `=` pins in `[workspace.dependencies]`
   to 0.1.1, `TMR_BLESS=1 cargo test --workspace` for the two goldens' version lines, the checks;
   push; CI green; tag `v0.1.1`. release.yml checks the packages and uploads; its crates-io job is
   skipped (no `PUBLISH_CRATES`) and its winget job only says there's no token.
2. The owner tries the release on a desktop (Windows 11): the installer, for all users and for one;
   a run unelevated; an upgrade; an uninstall. Then `python tools/winget_manifest.py 0.1.1`, and
   with local manifests on (`winget settings --enable LocalManifestFiles`, elevated) a plain
   `winget install --manifest <its folder>` (no `--scope`: that installs both runtimes).
3. crates.io by hand (Publishing, above): an account with a verified email, a token
   (`publish-new`, `publish-update`, a few days), `cargo login`, then from a fresh clone of
   `v0.1.1` the dry run and `cargo +nightly publish --workspace`.
4. Each crate's trusted publisher (crate > Settings > Trusted Publishing > GitHub): owner `jlpetz`,
   repository `Test-Memory-R`, workflow `release.yml`, environment `release`; then the repository
   variable `PUBLISH_CRATES` = `true`. After the first release it publishes: "Require trusted
   publishing" on each crate, and the step 3 token revoked.
5. winget by hand: fork microsoft/winget-pkgs (jlpetz), a branch with the three files in
   `manifests/p/Petz/TMR/0.1.1/` and nothing else, the PR `New package: Petz.TMR version 0.1.1`
   with the template's boxes and a note for the validator: tmr.exe with no arguments starts a
   memory test that runs until stopped, so its executable check should run `tmr.exe --version`
   (exits 0, writes no file); the installer is unsigned; an uninstall leaves the user's configs,
   results and logs. The owner posts the CLA agreement on it. Four weeks or more.
6. Once it's merged: the bot account `petz-io` (made 2026-10-28, two-factor on; never a
   collaborator anywhere) has forked winget-pkgs (`petz-io/winget-pkgs`, master only); its classic
   PAT, `workflow` (which GitHub makes take all of `repo`: it reaches only the bot's own fork),
   with an expiry and a renewal reminder, becomes the `release` environment's secret `WINGET_TOKEN`
   (`gh secret set WINGET_TOKEN --env release --repo jlpetz/Test-Memory-R`). Its first pull request asks it to sign the CLA
   too. From then on each tag's winget job syncs the fork and opens the version's PR (Komac
   2.17.1: a newer Inno Setup in release.yml needs a newer Komac, checked with `komac update
   --dry-run` first).

A re-run of a release run is safe: the upload replaces no asset, the crates-io job leaves out what
crates.io has, and Komac opens no second PR for a version (one in any state stops it, even a
closed one: resubmit by hand, `--skip-pr-check`).

## Releases

- **0.1.1** (2026-11-06): tag `v0.1.1` at 0473f26, release.yml green. All four crates published on crates.io by hand from a fresh
  clone of the tag (live at 0.1.1, 2026-11-12). winget PR microsoft/winget-pkgs#471507 opened, CLA signed, `winget install
  --manifest` passed on Server 2025 and Windows 11's user scope; `ElevationRequirement` moved onto the machine installer (37f00ed;
  the PR's 993350e).
- **0.1.2** (2026-11-20): tag `v0.1.2` at 66a34db (TODO 119's grid, clean and write latency and DRAM sizing; TODO 126's access
  geometry; nightly 2026-11-19 and a `cargo update`). Local `ci_local.py --release` and GitHub's CI green first; release.yml run
  44693902052: build green, winget's notice (no token), crates-io skipped. The six assets' SHA-256s check against SHA256SUMS.txt;
  tmr.build.json names 66a34db with a clean checkout. Left for the owner: the installer tried on a desktop, the crates by hand,
  winget after 0.1.1's PR. Its release page had only GitHub's changelog link, titled with the tag: titled "TMR 0.1.2" and given its
  notes by hand on 2026-11-29, as 0.1.1's had been (0.1.0 left as it is, the owner).

## Each release, in order (from 0.1.3; the owner, 2026-11-29)

1. **The version bump and the release notes, one commit:** `[workspace.package] version` and all workspace `=` pins in
   `[workspace.dependencies]`, `TMR_BLESS=1 cargo nextest run --workspace --all-targets` for the goldens' version lines, and
   `dist/release-notes/<version>.md`, the release page's text (what goes in it: `dist/release-notes/README.md`). The build-tool check
   (`ci_local.py --quick` and every CI run) fails while the version has no notes, so a bump without them is caught at the bump.
2. `python tools/ci_local.py --release`, push, GitHub's CI green.
3. The owner's hand checks for the release (TODO 104's entry lists the current ones).
4. Tag `v<version>`. The workflow checks that the tag matches the version and has release notes. In SignBouncer, approve the TMR
   build and confirm the application/uninstaller and installer signing rounds. After verification, the workflow publishes
   "TMR <version>" with its notes and GitHub's "Full Changelog" link.
5. After it: crates.io and winget as in the 0.1.1 list above. Starting with TMR 0.1.4, check the
   installer manifest in the winget PR before merge. For `Microsoft.WindowsAppRuntime.2`, set
   `MinimumVersion: 2.6.4` if Komac copied `2.4.0` from the previous catalog entry. Later PRs inherit
   the corrected minimum once that entry merges. `python tools/winget_manifest.py <version>` applies
   the minimum when generating a local submission.

For the first release with `test-memory-r-recorder`, arrange publishing access for that package before running the
workspace publish job. Use the existing first-publication and trusted-publisher procedure above. The recorder is an
engine and GUI dependency and shares the workspace version.

## 0.1.4 signing and winget planning (2026-12-04)

The first `Petz.TMR` submission, for 0.1.1, is open. Validation and the CLA passed. A moderator's review is outstanding.
At 04:50 UTC on December 4, Microsoft's oldest-first search for review-ready **new packages** returned 5,055 open PRs.
Of those, 2,279 were created before TMR (`2026-11-05T15:13:01Z`), putting it about 2,280th by age. To repeat the count, use the
“New packages ready for moderator review” link in the moderation guide and add `created:<2026-11-05T15:13:01Z`. Moderators can
review submissions in a different order. [TMR submission](https://github.com/microsoft/winget-pkgs/pull/471507) and
[Microsoft's queue and policy](https://github.com/microsoft/winget-pkgs/blob/master/doc/Moderation.md#before-you-request-assistance).

The December 4 proposal considered SignPath's OSS program. The owner subsequently chose the attended EV signing workflow below.
[Foundation application](https://signpath.org/apply) and [certificate conditions](https://signpath.org/terms).

## Signing releases with the SSL.com EV YubiKey

The owner confirmed on 2026-12-14 that release signing is ready. SignBouncer is the Windows GUI for reviewing and approving
releases from TMR and the owner's other projects. TMR builds and packages on GitHub's Windows runners. [SignBouncer](https://github.com/jlpetz/SignBouncer)
The [private signing repository](https://github.com/jlpetz/release-signing) holds the trusted worker, the public
leaf-certificate SHA-256 fingerprint in `signing-policy.json`, and the instructions for setting up or moving the worker.

1. The build checks the crate versions and notes, builds and stages the application, and runs the pinned Inno Setup compiler
   with external uninstaller signing enabled. Its first pass produces an unsigned uninstaller template. The source workflow uses
   SignTool `/dg` and the [queue’s published certificate](https://github.com/jlpetz/release-signing-certificates) to prepare both executables. It keeps the
   originals, digests, public certificate and source revision in its own build state. The signing request artifact contains only the two unsigned PKCS#7 templates (`.p7u`).
2. The protected `signing` environment dispatches the private workflow and waits for that exact run. Its hosted intake verifies
   the source run, release ref, main ancestry, successful producer, immutable artifact, Authenticode PE request structure and pinned
   signer. It derives each SHA-256 signing digest independently. Daddy-petz receives only two base64 digests, signs them in one
   SignTool `/ds` process and returns only their `.dig.signed` signatures.
3. The hosted packaging job verifies each returned signature against its original digest. It runs `/dg` again on fresh copies to create
   the PE signature placeholders and checks that the digests match. It attaches the signatures with SignTool `/di` and obtains
   a SHA-256 RFC 3161 timestamp from SSL.com. It verifies the signatures and compares the executable bytes with the original build. The public
   manifest records the signed EXE's hash and size, the original record in `unsigned_tmr_exe`, and the matching build's PDB.
   Inno embeds the signed application and uses the signed uninstaller template. The second private request signs the installer's digest.
4. Another hosted Windows job attaches and timestamps the installer signature, verifies both batches, silently installs setup, and compares the
   installed app, manifest and uninstaller with the signed inputs. It calculates `SHA256SUMS.txt` and keeps the seven final downloads in a workflow artifact.
   A tag push publishes them and enables the existing downstream crates.io and winget jobs.

### One-time GitHub setup

- Register the GitHub App under the owner's account, disable its webhook, grant repository **Actions: read and write** and
  **Contents: read**, and install it only on `jlpetz/release-signing`. Its short-lived installation token dispatches/cancels the
  private job, retrieves the result, and reads the expected leaf SHA-256 fingerprint from the private workflow's exact commit.
  [Open the prefilled App registration](https://github.com/settings/apps/new?name=jlpetz-release-signing&url=https%3A%2F%2Fgithub.com%2Fjlpetz%2Frelease-signing&public=false&webhook_active=false&actions=write&contents=read).
- Under the public TMR repository's **Settings → Environments → signing**, allow branch `main` and release tags `v*.*.*`.
  Set the environment variable `SIGNING_APP_CLIENT_ID` and the environment secret `SIGNING_APP_PRIVATE_KEY` (the App's PEM).
  Keep main, release tags and this environment under the release owner's control. The crates.io and winget environment is `release`.
- In the private signing repository configure the hosted intake's `SIGNING_SOURCE_READ_TOKEN` with read access to TMR's Actions
  artifacts. Match the configured SHA-256 fingerprint to the certificate in the Windows signing account and follow the worker
  setup guide. Set the TMR repository variable `SIGNING_CERTIFICATE_REPOSITORY` to `jlpetz/release-signing-certificates` once.
  Renew the certificate from the queue in SignBouncer. Each new build fetches the current public leaf once and uses it through final verification.
  Enter the PIN through Windows on the machine with the key. A new host can use the same policy and runner label.

The worker displays the certificate's age and remaining validity. The private policy defaults to a renewal reminder at
12 calendar months after the certificate's start date or 75 days before expiry, whichever comes first. The operator acknowledges
the reminder locally before signing. Certificate validity is checked for every batch. SSL.com currently limits new issuances to
458 days. Eligibility to reuse earlier EV identity checks depends on the CA's validation dates and what it needs to verify.
[SSL.com certificate lifetime](https://www.ssl.com/article/reminder-reduced-code-signing-certificate-lifecycles/) and
[CA/Browser Forum Code Signing Requirements](https://cabforum.org/working-groups/code-signing/requirements/).

### Rehearse, release or recover

For an optional rehearsal, choose **Actions → Release Build → Run workflow → main**, or use
`gh workflow run release.yml --ref main --repo jlpetz/Test-Memory-R`. On the signing PC, open **Waiting** in SignBouncer,
select the TMR build and approve it. Confirm use of the key for each signing round. The workflow verifies the installed
files and leaves the downloads in the run's `verified-…` artifact. Signed-in GitHub users with read access to this public repository
can download its rehearsal artifacts during the 30-day retention period. Creating a GitHub Release requires a version tag push.
[Rehearsal #8](https://github.com/jlpetz/Test-Memory-R/actions/runs/48946297986) passed both hardware signing batches and installed-file
verification on 12 December 2026 using the original full-file transport. The owner observed two PIN entries and no touch. Each batch
starts its own SignTool process. The detached-signature transport was tested with temporary credentials and an SSL.com timestamp.
Subsequent version tags follow “Each release, in order” above.

Each signing request defaults to a 45-minute deadline from private dispatch. The public job links its private run. To adjust the
deadline, set `SIGNING_WAIT_MINUTES` (5–50) to the same value in both repositories. To retry, use **Re-run failed jobs** on the
public release run, or `gh run rerun RUN_ID --failed --repo jlpetz/Test-Memory-R`. A failure during the second signing request
reuses the packaged installer from the successful job. Inputs are retained for 30 days. For a cancelled run you can rerun the
specific signing job. Cancel the public run with **Cancel workflow** or `gh run cancel RUN_ID --repo jlpetz/Test-Memory-R`.
The bridge requests cancellation of an outstanding private run. Its link also allows direct cancellation if the hosted runner
disconnects. If the dispatch response was lost, find the private run titled `jlpetz/Test-Memory-R <public run ID>/<attempt> <batch>`.
Only successful verified outputs reach the publishing job.

Rehearsal #7 attempts 1 and 3 stopped on the first read of the dispatched private run. Its recorded identity later matched.
Attempt 3 cancelled both private jobs before either received a runner. The bridge now polls that same ID up to six more times
at five-second intervals for its initial identity. It reports the differing fields and requires the complete match before using
a result. A later change to a confirmed identity stops the bridge immediately. A rerun uses its original bridge revision.
[Attempt 3 log](https://github.com/jlpetz/Test-Memory-R/actions/runs/48837923175/job/150539740495)

## Runtime versions at startup and on upgrade

Both frontends capture the file version of the loaded `vcruntime140.dll` at startup. When Reactor creates the window, the GUI
also reads the active Windows App Runtime's `RuntimeInfo.AsString`. Test runs include the cached versions beside the build type
in the startup transcript. About and **Copy version/build info** use the same values, including before the first run.

Call out the GUI minimum change from x64 Windows App Runtime 2.4 to 2.6.4 in the 0.1.4 release notes. The interactive installer
checks for VC++, and Reactor offers Microsoft's download page when it cannot resolve the GUI runtime. winget can handle the
declared dependencies once TMR is in the catalog.

Deferred option for the in-app update check: publish per-release runtime requirements in `tmr.build.json`. A client that reads
them could compare installed and required versions before opening the GitHub release. The shipped 0.1.3 client reads only the tag.

## Why

- **crates.io** is for tracking and discovery, not installing: each page says where the app is (the
  GitHub releases), shows TMR's dependency chain (`windows-reactor` among it, so TMR is listed on
  its dependencies' pages), and lets someone build on the engine (a new frontend, say). The owner:
  all four crates, not the engine alone, so the chain shows Reactor (the window's dependency).
- **winget** is how TMR's users install on Windows. A manifest can name the two runtimes TMR needs
  as dependencies, so `winget install` brings them, and TMR still bundles neither (the README's
  Requirements: users keep shared runtimes current).

What other Rust apps do (crates.io, 2026-10-24): command-line tools publish (ripgrep, bat, fd,
starship, tokei, hyperfine, uv, ruff), beside their GitHub releases. Apps with a reusable core
publish it too, and the core is downloaded more than the app: Nushell's `nu` 456k and `nu-engine`
1.3M, Alacritty 266k and `alacritty_terminal` 2.2M, ripgrep's `grep` 6.5M and `ignore` 197M (a
dependent's builds count). Big GUI apps often don't (WezTerm and Zed aren't on crates.io; Helix
holds only a 2021 placeholder, the name-holding crates.io's policy now forbids).

## crates.io

**Names.** `tmr` and `tmr-cli` are taken (two CLI timers). Free on 2026-10-24: `test-memory-r`,
`test-memory-r-engine`, `test-memory-r-cli`, `test-memory-r-gui`, `tmr-engine`, `tmr-gui`,
`tmr-app`. The proposal, one family after the repo: the app `test-memory-r` (bin `tmr`), the engine
`test-memory-r-engine`, the console `test-memory-r-cli`, the window `test-memory-r-gui`. Each keeps
its lib name (`[lib] name = "tmr"`, `tmr_cli`, `tmr_gui`), so no code changes. The owner took it
(2026-10-25).

**The baseline check, first.** `cargo install` doesn't read the package's `.cargo/config.toml`, so
a crates.io build compiles at the default x86-64 level, and the kernels that take their 256-bit
width from the x86-64-v3 baseline come out as pairs of 128-bit instructions: slower, and not TMR
as tested, with no warning. A `RUSTFLAGS` in the repo does the same today (it replaces the config's
flags). So the engine stops the build: a `compile_error!` at its root unless the whole x86-64-v3
set is on (AVX2 alone would let `-C target-feature=+avx2` past without BMI, FMA, LZCNT, MOVBE,
POPCNT, XSAVE),
naming the fix (`RUSTFLAGS="-C target-cpu=x86-64-v3" cargo +nightly install test-memory-r`). Docs
builds are exempt: rustdoc never gets `build.rustflags`, and docs.rs builds a dependent's docs
with the engine as a plain dependency, so the engine's build script exempts a docs.rs build
(`DOCS_RS`) rather than each dependent setting `rustc-args`. CLFLUSHOPT stays the startup gate's:
it isn't in any baseline; the gate moves into the engine, so a frontend built on it has it too.

**Each crate's package (built in stage 2, 2b41455).**
- Names, version 0.1.0 and the exact pins (`=0.1.0`) between the four: the Decided list above.
- The engine is the root package, so an `include` list (`src/`, `build.rs`, its crates.io README,
  the licences and `testdata/`); each member carries copies of the licence texts and a README.
- docs.rs: `default-target = "x86_64-pc-windows-msvc"`, `targets = []`.
- The app's release profile doesn't travel with its package, so tmr.exe's release build stops
  without `panic = "abort"` (the part the code can see); its README gives the
  `CARGO_PROFILE_RELEASE_*` settings for `cargo install`.

**Publishing (the owner).** From a fresh clone of the tag in a new folder (`git clone --branch
v0.1.0 https://github.com/jlpetz/Test-Memory-R tmr-publish`), at its root: with `--manifest-path`
from elsewhere `.cargo/config.toml` is left out, and the baseline check stops the build. A fresh
folder matters: `cargo publish --workspace` checks each member against the members it packaged,
from a local registry built out of `target\package\*.crate` and unpacked under
`%USERPROFILE%\.cargo\registry\src\-<hash>\`, and cargo never rebuilds a registry crate it
built before. In the working tree an earlier package's `.crate` files or build made the CLI check
against the engine as it was the day before (2026-10-26); clearing them took `target\package`,
those `-<hash>` folders (never crates.io's `index.crates.io-*`) and a new `--target-dir`. Then
`cargo +nightly publish --workspace --dry-run`, `cargo login` with a crates.io token (an account
with a verified email), and `cargo +nightly publish --workspace`, which publishes the engine, the
CLI, the window and the app in that order, waiting for each (four new crates is within crates.io's
burst of five). Checked 2026-10-26 at dd106e4: the dry run packages and verifies all four. A
version can never be replaced, only yanked; a crate another depends on can't be deleted, so once
the app is out the others stay. Trusted publishing (`release.yml`, no stored token) can follow once
the crates exist.

## winget

- A manifest per release in `microsoft/winget-pkgs` (a pull request), `Petz.TMR`, schema 1.28 (1.12 until the 0.1.1 submission, moved because winget-pkgs' template asks for the current one):
  three files (version, defaultLocale, installer). `InstallerType: inno`, the release's
  `tmr-<version>-setup.exe` and its SHA-256 (`SHA256SUMS.txt` in the release), listed twice, `Scope:
  machine` with `InstallerSwitches: Custom: /ALLUSERS` and `Scope: user` with `/CURRENTUSER`, and
  `ElevationRequirement: elevatesSelf` on the machine one only (Inno asks UAC itself for all users; at the top level it
  made winget promise a prompt for the user one too, which never elevates, 2026-11-06). winget's silent
  switches for Inno are its defaults. `Commands: [tmr]`, `Moniker: tmr`, `MinimumOSVersion:
  10.0.20348.0`, `ProductCode` the installer's AppId (`{A1BC7167-67F4-461D-BE00-B57FBAF0B53C}_is1`).
- `Dependencies: PackageDependencies`: `Microsoft.VCRedist.2015+.x64`, and
  `Microsoft.WindowsAppRuntime.2` with `MinimumVersion` 2.4 (Reactor 0.100's minimum; not
  `Microsoft.WindowsAppRuntime.2.0`, an older 2.0 release).
- The first: `wingetcreate new <the installer's URL>`, then the fields above by hand, `winget
  validate`, a test in Windows Sandbox (`Tools\SandboxTest.ps1` in winget-pkgs), the pull request,
  and the Microsoft CLA. Its checks run the installed exe: `tmr --version` exits 0 and leaves no file.
- Each later release: `wingetcreate update Petz.TMR --version <v> --urls <url>` (it keeps the
  dependencies and scopes), or a job in `release.yml` (`needs: build`, winget-releaser or Komac, a
  classic PAT as a secret), which can only start once the first version is merged.
- The first submission is Microsoft's to approve: their checks install the package on a test
  machine and scan it, then a moderator merges it. That is slow for a new package: of the
  new-package pull requests opened in September 2026, 483 had merged by 2026-10-25 (median 27.5
  days) and 725 were still open, so four weeks at best. Updates to a package merge in hours.

## The release (stage 4)

`release.yml`, on a `v*.*.*` tag: refuses a tag that isn't the workspace's version or has no
`dist/release-notes/<version>.md` (from 2026-11-29), runs CI's clippy
and tests (CI doesn't run on tags), builds with `--locked`, stages the installer's files (`tmr.exe`;
`docs\`: `dist/docs/guide.md`, the licences, `THIRD-PARTY-NOTICES.html` from `cargo about` with
`dist/about.toml` and `about.hbs`; `configs\`: `dist/configs/README.txt` and the two demo configs,
which `tools/demo_configs.py` has the release `tmr.exe` make in a throwaway home, in Program Files on
the elevated runner, TODO 137; the installer puts them in `examples\`; `sounds\` holds the reference
FLAC and AAC clips and their notices), builds `dist/tmr.iss` with
Inno Setup 7.1 (a 64-bit setup, `SetupArchitecture=x64`, the owner 2026-10-26; the runners have only
6.7, so the job takes 7.1.0's release, pinned by its SHA-256), and uploads the installer, `tmr.exe`,
`tmr.pdb`, the build manifest, the optional `tmr-<version>-sounds.zip` for portable users, the notices
and `SHA256SUMS.txt`. A tag with a `-` is a pre-release. For all users,
`{app}\configs`, `results`, `logs` and a `{}` `tmr-cfg.json` (`dist/tmr-cfg.json`, which TMR reads
as no settings) get `users-modify`; `{app}` and `tmr.exe` keep Program Files' ACL.

Since TODO 137 (2026-11-24) the two paragraphs below are history: the installer gives the four folders `users-modify` only when
it makes them for all users, installs no settings files and moves none (the first normal run copies old ones in), and the demo
configs go to `examples\`; TMR run as administrator keeps its files in a home of its own (`doc/todo/137-elevated-runs.md`).

Since 2026-11-23 (the owner): `tmr-cfg.json` and `window.json` are in `{app}\settings\`, made
`users-modify` as `logs\` is, so a user's TMR can make a save's temp beside them and every save is
written whole; beside tmr.exe it could only write them in place. An upgrade moves the old two into
`settings\` when it has none (the `[Dirs]` entry's `AfterInstall`, before `[Files]` puts the `{}`
defaults there), and TMR copies one it still finds beside the exe (`src/settings_file.rs`).

Review of that (2026-11-23): both take a file once, into a `settings\` with neither it nor its
`.bak` (TMR's copy writes the `.bak` too), so a file deleted there to start again isn't brought
back from beside the exe. The move then runs `icacls /reset` on the file, which gives it
`settings\`'s ACL: a move keeps the file's own, and one 0.1.x's installer didn't make (an elevated
TMR made it again) has only Program Files' Users RX. TMR run elevated takes no copy: over an old
all-users install by hand, without the installer, a `settings\` it made (for the copy, or a save of
the other file) would be Users RX, and no user's TMR could save there; it reads and saves the old
file where it is, as before, until an unelevated TMR copies it or the installer moves it.

## An installer? (weighed 2026-10-24; Inno Setup chosen 2026-10-25, above)

A portable package (the bare `tmr.exe`) puts `tmr` on the PATH, which serves a console user, but
makes no Start menu shortcut, which a double-click user wants. The options, smallest first:

- **Portable only**: no work; the shortcut is the user's to make.
- **An MSI**, with `cargo-wix` (the Rust ecosystem's: it writes a WiX source from `Cargo.toml` and
  builds `tmr-<version>-x86_64.msi`): an entry in Settings > Apps and a clean uninstall; winget
  takes it as `InstallerType: wix`. But its release uses WiX v3, which is out of support, installs
  per machine only (Program Files), makes no Start menu shortcut without a hand-edited template,
  and its workspace support is an open issue.
- **Inno Setup**: a small script, a common choice for Windows tools; winget's `inno` type.
- **MSIX**: Windows' modern package, but it must be signed with a certificate the PC trusts (a
  paid one, or the Store's), and a packaged app runs with restrictions (a virtualised file system,
  among them) that TMR's large-page setup would need checking against. The least suited.

Code signing is its own question, whichever the package: an unsigned download gets SmartScreen's
"Windows protected your PC" until it builds a reputation, and a signed one does too until its
certificate has one (Microsoft's SmartScreen page); Smart App Control blocks unsigned apps however
they arrive.

## Inno Setup 7.1.1: not yet (checked 2026-11-01)

The owner asked whether release.yml should move from 7.1.0 to 7.1.1 (released 2026-10-28; its x64
setup's SHA-256 `8a5a6711...b3f0`, GitHub's digest and winget-pkgs' manifest agreeing). Not yet:
- An installer carries its setup data's version (`SetupID` in issrc's `Projects/Src/Shared.Struct.pas`):
  7.1.0 writes `7.0.0.3`, 7.1.1 writes `7.1.1`, with the data's format changed.
- Komac reads our installer for the winget manifest through the `inno` crate, whose
  `MAX_SUPPORTED_VERSION` is 7.0.x in 0.7.0 (Komac 2.17.1's), 0.7.2 and its main on 2026-11-01. So
  a 7.1.1-built installer would fail the winget step (`UnsupportedVersion`).
- Nothing in 7.1.1 matters to our installer: a Sign Tool path change (we don't sign), a screen-reader
  fix for checkbox lists, a download error's message (we download nothing), long button captions in
  some languages, and the Compiler IDE's own fixes.

The trigger: an `inno` release that raises `MAX_SUPPORTED_VERSION` past 7.0.x, and a Komac release
on it. Then bump both pins together (their SHA-256s from winget-pkgs' manifest and Komac's
SHA256SUMS), and the note beside the winget step.

## Release toolchain and Cargo caches (2026-12-03)

Switching between plain `cargo build --release` and the shared release builder replaced Cargo's dependency
fingerprints in `target`. The builder supplies the absolute MSVC linker path, which Cargo fingerprints for
every crate. Pinned builds now keep intermediates under `target/ci-build`. Both commands still publish
`target/release/tmr.exe` and its PDB.

The local release and the last successful hosted build used SDK `10.0.28000.2957`, MSVC `14.52.37025`
and x64 `link.exe` `14.52.37029.0` with identical linker bytes. `tools/windows_sdk.json` now pins the
toolset and linker alongside the SDK. Both workflows and the local release builder select that same
toolchain. Rust nightly continues to roll. [GitHub build 46323373920](https://github.com/jlpetz/Test-Memory-R/actions/runs/46323373920)

On December 11, 2026, the release toolchain moved to Visual Studio 18.13.0's x64 linker `14.52.37032.0`.
MSVC uses the same `14.52.37025` toolset directory and Windows SDK `10.0.28000.2957`. The December 7
`windows-latest` image lists Visual Studio 18.12. Both build workflows install the verified, fixed-version Build Tools
bootstrapper when the matching linker is missing. [Microsoft's fixed downloads](https://learn.microsoft.com/en-us/visualstudio/releases/2026/release-history)
· [December 7 runner inventory](https://github.com/actions/runner-images/blob/releases/win25-vs2026/20261207/images/windows/Windows2025-VS2026-Readme.md)

On December 21, 2026, the fixed Build Tools bootstrapper moved to Visual Studio 18.13.2 and the Windows SDK to
`10.0.28000.3231` (kit directory `10.0.28000.0`). The 18.13.2 x64 linker's version and SHA-256 match the 18.13.0
build. Both CI workflows and the local setup read the updated installer URLs and hashes from `tools/windows_sdk.json`.
[Visual Studio release history](https://learn.microsoft.com/en-us/visualstudio/releases/2026/release-history)
· [Windows SDK release notes](https://learn.microsoft.com/en-us/windows/apps/windows-sdk/release-notes#build-100280003231)
