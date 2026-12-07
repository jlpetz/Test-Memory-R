<#
.SYNOPSIS
    Sets up a Windows machine to build, test and check TMR as CI does (doc/dev_setup.md).

.DESCRIPTION
    Installs missing Git, GitHub CLI, Python 3.11+, C++ Build Tools, Windows SDK, rustup nightly with rustfmt and clippy,
    and CI's cargo-nextest, cargo-audit and cargo-about. MSVC and the SDK use the fixed Microsoft installers in windows_sdk.json.
    Other system tools come from winget and Cargo tools from crates.io (--locked). -Check only reports missing tools.

.PARAMETER Check
    Report only: list what is there and what is missing, install nothing. Exits 1 when something is missing.
.PARAMETER Window
    Also Windows App Runtime 2, x64 version 2.6.4 or later, for running the window.
.PARAMETER Installer
    Also Inno Setup 7.1.0, the version release.yml pins, to build dist\tmr.iss.
.PARAMETER Debugger
    Also WinDbg, for crash dumps.

.EXAMPLE
    powershell -ExecutionPolicy Bypass -File tools\setup_dev.ps1 -Check
.EXAMPLE
    powershell -ExecutionPolicy Bypass -File tools\setup_dev.ps1 -Window -Debugger
#>
param([switch]$Check, [switch]$Window, [switch]$Installer, [switch]$Debugger)

$ErrorActionPreference = 'Stop'
$missing = New-Object System.Collections.Generic.List[string]

function Report([string]$what, [bool]$there, [string]$detail) {
    $mark = if ($there) { 'ok     ' } else { 'MISSING' }
    Write-Host ("  {0}  {1}{2}" -f $mark, $what, $(if ($detail) { "  ($detail)" } else { '' }))
    if (-not $there) { $missing.Add($what) }
}

function Have([string]$command) { [bool](Get-Command $command -ErrorAction SilentlyContinue) }

function ToolReady([string]$command) {
    if (-not (Have $command)) { return $false }
    if ($command -ne 'python') { return $true }
    & python -c "import sys; sys.exit(sys.version_info < (3, 11))" *> $null
    return $LASTEXITCODE -eq 0
}

# A winget package installed, by its id: `winget list` exits non-zero when it finds none
function WingetHas([string]$id) {
    & winget list --id $id --exact --accept-source-agreements --disable-interactivity *> $null
    return $LASTEXITCODE -eq 0
}

function WingetInstall([string]$id, [string[]]$extra) {
    Write-Host "  installing $id"
    $wingetArgs = @('install', '--id', $id, '--exact', '--source', 'winget', '--accept-package-agreements', '--accept-source-agreements',
        '--disable-interactivity') + $extra
    & winget @wingetArgs
    if ($LASTEXITCODE -ne 0) { throw "winget couldn't install $id (exit $LASTEXITCODE)" }
}

# Reactor resolves the framework registered to the current account for the x64 TMR process.
function WindowRuntimeVersion {
    Get-AppxPackage -Name Microsoft.WindowsAppRuntime.2 |
        Where-Object { $_.Architecture -eq 'X64' } |
        ForEach-Object { [version]$_.Version } | Sort-Object -Descending | Select-Object -First 1
}

# A new install's folders aren't on this session's PATH yet: add the usual ones
function RefreshPath {
    $machine = [Environment]::GetEnvironmentVariable('Path', 'Machine')
    $user = [Environment]::GetEnvironmentVariable('Path', 'User')
    $env:Path = "$machine;$user;$env:USERPROFILE\.cargo\bin"
}

if (-not (Have 'winget')) {
    throw "winget isn't here: install App Installer (Windows Server: see doc/dev_setup.md), or install the tools by hand from that list"
}

Write-Host 'TMR development machine'
Write-Host 'Needed:'

# Git, the GitHub CLI, Python: by command, so a copy installed another way counts
foreach ($tool in @(@('git', 'Git.Git'), @('gh', 'GitHub.cli'), @('python', 'Python.Python.3.13'))) {
    $command, $id = $tool
    $there = ToolReady $command
    if (-not $there -and -not $Check) { WingetInstall $id @(); RefreshPath; $there = ToolReady $command }
    Report $command $there $(if ($there) { (Get-Command $command).Source } else { "winget $id" })
}

# Use the same checks and fixed-version installers as both GitHub workflows.
$sdk = Get-Content -LiteralPath (Join-Path $PSScriptRoot 'windows_sdk.json') -Raw | ConvertFrom-Json
$nativeArgs = @()
if (-not $Check) { $nativeArgs += '-InstallSdk', '-InstallMsvc' }
& powershell.exe -NoProfile -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot 'build_environment.ps1') @nativeArgs
Report 'CI native tools' ($LASTEXITCODE -eq 0) "MSVC $($sdk.msvc.toolset_version), linker $($sdk.msvc.linker_version), SDK $($sdk.file_version)"

# rustup and the nightly, the default toolchain: CLAUDE.md's commands call plain cargo, and the engine needs nightly features
if (-not (Have 'rustup') -and -not $Check) { WingetInstall 'Rustlang.Rustup' @(); RefreshPath }
$rustup = Have 'rustup'
Report 'rustup' $rustup ''
if ($rustup) {
    if (-not $Check) {
        & rustup toolchain install nightly --profile minimal --component rustfmt clippy
        & rustup default nightly
    }
    $components = (& rustup component list --installed --toolchain nightly 2>$null) -join ' '
    $default = (& rustup default 2>$null) -join ' '
    Report 'nightly (the default)' ($default -like 'nightly*') $default
    Report 'rustfmt, clippy' (($components -like '*rustfmt*') -and ($components -like '*clippy*')) ''
}

# The cargo tools CI installs, built from crates.io
foreach ($tool in @(@('nextest', 'cargo-nextest'), @('audit', 'cargo-audit'), @('about', 'cargo-about'))) {
    $sub, $crate = $tool
    $version = if ($rustup) { & cargo $sub --version 2>$null | Select-Object -First 1 } else { '' }
    if (-not $version -and $rustup -and -not $Check) {
        & cargo install --locked $crate
        $version = & cargo $sub --version 2>$null | Select-Object -First 1
    }
    Report $crate ([bool]$version) $version
}

if ($Window -or $Installer -or $Debugger) { Write-Host 'Asked for:' }
if ($Window) {
    $runtimeId = 'Microsoft.WindowsAppRuntime.2'
    $minimum = [version]'2.6.4'
    $installed = WindowRuntimeVersion
    if ($installed -lt $minimum -and -not $Check) {
        WingetInstall $runtimeId @('--architecture', 'x64')
        $installed = WindowRuntimeVersion
    }
    $detail = if ($installed) { "installed $installed" } else { "winget $runtimeId" }
    Report "Windows App Runtime 2 x64 >= $minimum" ($installed -ge $minimum) $detail
}
$optional = @()
if ($Installer) { $optional += , @('Inno Setup 7 (release.yml pins 7.1.0)', 'JRSoftware.InnoSetup.7', @('--version', '7.1.0')) }
if ($Debugger) { $optional += , @('WinDbg', 'Microsoft.WinDbg', @()) }
foreach ($package in $optional) {
    $what, $id, $extra = $package
    $there = WingetHas $id
    if (-not $there -and -not $Check) { WingetInstall $id $extra; $there = WingetHas $id }
    Report $what $there "winget $id"
}

if ($missing.Count -gt 0) {
    Write-Host ("Missing: {0}" -f ($missing -join ', '))
    exit 1
}
Write-Host 'Ready. Next: python tools\ci_local.py (the checks CI runs); doc/dev_setup.md has the rest.'
