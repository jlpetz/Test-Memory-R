# TODO 137: elevated runs, a home of their own and a question before testing

Found 2026-11-24 in Astra's cross-review of the 0.1.3 batch. Run as administrator, TMR read and wrote its settings, results and logs in
folders other accounts can change: an install for all users makes its four folders writable by users, and a portable copy is often in
such a folder too. The owner chose the full change over narrower fixes to each file operation (2026-11-24). Astra built it; reviewed here.

## Decided (the owner, with Astra, 2026-11-24)

- **Administrator rights are for the large-page grant and removal only.** `--setup-large-pages`, `--remove-large-pages` and the
  session's own grant question keep their prompts and need no flag. When the admin home can't be used they still run, with no log file.
- **An elevated run has a home only administrators can change.** By default `%ProgramFiles%\TMR Admin`, which TMR makes with its own
  permissions (SYSTEM and Administrators full control, owner rights read-only, nothing inherited) and checks at every start; changed
  permissions stop it, and the message says to rename the folder. Or a `TMR_HOME`: an absolute path on a fixed local drive that only
  administrators can change, under folders nobody else can move or replace; TMR makes its four folders with its own permissions. A
  folder in the user's profile fails, as the account itself can change it. On the dev box the checkout also gives Modify to
  `CodexSandboxUsers` and three other accounts (checked 2026-11-24), so its elevated runs take `$env:ProgramFiles\TMR Dev`.
- **What differs there.** No settings file is taken from an older version's place; a damaged one is reported and left, not set aside
  as `.unreadable`. Window settings are one file for each account (`window-<SID>.json`); `tmr-cfg.json` is shared by its
  administrators. A config is found by name in the current folder and the home's `configs\`, not in `examples\`.
- **The question comes last**, after the large-page check, before anything is allocated: "Run memory tests as Administrator using
  <folder>? [y/N]" on the console (on stderr when stdout is piped), a dialog in the window. Only yes runs. `--allow-admin`, on the
  command line only (a config can't set it), skips it; a run with no console to answer from exits 2 without it. The window's Settings
  switch, "Allow administrator runs without asking", keeps the yes for the account in that home, as a file of its own in the protected
  `settings\`, written only by the switch. Calibrations ask too; `--startup-debug`, which tests nothing, doesn't.
- **The installer** gives the four folders users-modify only when it makes them in an install for all users (a per-user install's are
  plain, and an upgrade keeps a folder's permissions). The demo configs go to `examples\`, which only administrators can write. The
  installer moves no settings: the first normal run copies them in.
- **Tests** take a throwaway home per process, removed at exit: under `%TEMP%` normally; elevated,
  `%ProgramFiles%\TMR Tests\tmr-test-home-<GUID>` (the parent made with TMR's permissions and left in place), since the elevated check
  refuses a folder in the profile and the tests are to run the elevated code as it runs. First `C:\Windows\Temp`, which passes on the
  dev box, but GitHub's runner gives other accounts the right to change it: CI failed 121 tests on it (2026-11-25), fixed in the commit
  after 41218f7. `tools/demo_configs.py` makes the installer's demo configs in such a home (Program Files, elevated), for
  `release.yml`'s staging and on every push, so a tag finds that step proven.
- **The hardware kit** (`hw-pass\`, the test-host skill's scripts) adds `--allow-admin` and fetches from the admin home.

## Unprotected locations (the owner, 2026-12-23)

A tester's elevated start stopped because `C:\` gave Modify to another tool's sandbox group (`CodexSandboxUsers`).

- **One waiver for every check, off by default.** `--allow-unprotected` (one launch) or the account's switch **Allow unprotected
  locations** (`settings\allow-unprotected-<SID>.consent`, directly under the administrator switch) skips the owner and permission
  checks for the whole process: the home, companions, notification commands and the folders above them. The path's shape, the fixed
  drive and the refusal of links still apply. tmr.exe takes the flag before it picks the frontend; the companion helper never does.
- **The switch is read before the home opens.** The home, its `settings\` and the record are checked with nothing waived; only the
  folders above are skipped, as an account that can change one still can't make a folder owned by Administrators.
- **First start in the window.** An elevated window refused only for this asks Yes/No (No the default) before the home opens; Yes
  waives for the launch, opens the home and saves the switch. A preferences reset turns it off.
- **A standard TMR's companion helper** reads the switch of the account that approved its UAC prompt and, when its own install, a
  companion's or the home is refused only for this, asks the same Yes/No before it connects (the parent waits up to 5 minutes). No
  exits 10, which the parent reports. The parent's own check leaves these refusals to the helper: at a standard process's rights it
  protects nothing. Only the elevated side asks, so a program without administrator rights can't answer for it.
- **A window that isn't elevated** greys the switch; its link starts `tmr.exe --tmr-unprotected-switch` as administrator, which shows
  the state, offers the change and returns the state as its exit code. The window never says which state to set.
- **The flag does nothing without elevation**: only the helper's checks would see it, and they follow the switch alone.
- **Hidden start.** Both elevated modes start with `SW_HIDE` (no console flash on older builds), which Windows applies to a process's
  first window; the box shows a throwaway window first to take it (tmr.exe's `fatal_box::ask`). Proven only on a desktop.
- **Rejected:** a switch per area (TMR, companions, scripts): more ways to give away administrator rights, and the error names the fix.
- **Review (2026-12-23), fixed before 0.1.7:** a startup Yes set the launch waiver, so turning the switch off didn't end it; the helper
  read and saved the switch in `TMR_HOME`'s home but checked the default one (it keeps to the default home now); the helper asked before
  checking its parent's identity; reading the switch skipped the link check on the folders above the home.
- **Review, open:** (a) where the home itself fails its own check the switch is saved and shown on but never honoured, so every start
  asks again (fails safe); (b) an elevated `--allow-unprotected` launch asks nothing, so a standard program that gets an administrator
  to approve its UAC prompt for TMR gets the waiver (the helper refuses arguments for that reason); (c) the Settings check elevates the
  running exe, which may be a portable copy, where the helper insists on `Program Files\TMR\tmr.exe`; (d) closing the window while the
  helper's question is open can hold companion shutdown for up to its 5-minute connect wait.
- **Open:** refuse on a folder above only the grants that can move or replace what is in it (Delete subfolders and files, change
  permissions, take ownership, and Delete except on a drive root). Modify on `C:\` would then pass with no switch.
- **Under Git Bash** the token's default owner is the account, not Administrators, and Backup and Restore are enabled (Astra's
  side-by-side, 2026-12-23, same account and test binary as PowerShell). Four elevated tests fail there and pass under PowerShell, as
  local CI now runs. Three of them, the in-place saves, show a real gap under such a token (`atomic_file.rs`'s `temp_contended`).

## Commits

6ce46dc (the home, the question, the switch, the installer), 99628fc (the question with stdout piped), f85a3e5 (a protected
`TMR_HOME`, the setup without a home, the test homes), 4bb9e46 (every test's scratch files in its home), and the docs after them.
Alongside, from the same review: 5865311, 1f45f17, ec2bb7f, 92b7aaf and 325e7ea.

## Not verified

By hand: the window's question and switch, a save from a standard account, an installer upgrade over 0.1.2. The release workflow's
elevated step runs only on GitHub, at the next tag.
