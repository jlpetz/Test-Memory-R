# Runs from the staged bundle, inside the local account and interactive session reserved for UI tests.
[CmdletBinding()]
param(
    [Parameter(Mandatory)][ValidateRange(1, 2147483647)][int] $SessionId,
    [ValidatePattern('^desktop_[a-z0-9_]+$')][string[]] $Test = @(),
    [guid] $RunId = [guid]::NewGuid(),
    [switch] $CheckOnly
)
$ErrorActionPreference = 'Stop'
$root = $PSScriptRoot
$manifest = Get-Content -Raw -LiteralPath (Join-Path $root 'bundle.json') | ConvertFrom-Json
$identity = [Security.Principal.WindowsIdentity]::GetCurrent()
$actualSession = [Diagnostics.Process]::GetCurrentProcess().SessionId
if ($manifest.schema -ne 1 -or !$manifest.testSid -or !$manifest.preparedBySid -or
    $manifest.testSid -eq $manifest.preparedBySid -or $identity.User.Value -ne $manifest.testSid -or $actualSession -ne $SessionId) {
    throw "This bundle requires $($manifest.testAccount) in session $SessionId. Current identity: $($identity.Name), session $actualSession."
}
$principal = [Security.Principal.WindowsPrincipal]::new($identity)
if ($principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
    throw 'Open the test runner with the designated account in a non-elevated shell.'
}
if (!('TmrGuiSession' -as [type])) {
Add-Type -TypeDefinition @'
using System;
using System.ComponentModel;
using System.Runtime.InteropServices;
public static class TmrGuiSession {
    [DllImport("wtsapi32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
    static extern bool WTSQuerySessionInformation(IntPtr server, int sessionId, int kind, out IntPtr data, out int length);
    [DllImport("wtsapi32.dll")] static extern void WTSFreeMemory(IntPtr data);
    [DllImport("user32.dll", SetLastError = true)]
    static extern IntPtr OpenInputDesktop(uint flags, bool inherit, uint access);
    [DllImport("user32.dll")] static extern bool CloseDesktop(IntPtr desktop);
    [DllImport("user32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
    static extern bool GetUserObjectInformation(IntPtr obj, int index, [Out] System.Text.StringBuilder text, int size, out int needed);
    public static void Check(int id) {
        IntPtr data;
        int length;
        if (!WTSQuerySessionInformation(IntPtr.Zero, id, 8, out data, out length)) // WTSConnectState
            throw new Win32Exception();
        try {
            if (length < 4 || Marshal.ReadInt32(data) != 0) // WTSActive
                throw new InvalidOperationException("The target session must remain connected and active.");
        } finally { WTSFreeMemory(data); }
        IntPtr desktop = OpenInputDesktop(0, false, 1); // DESKTOP_READOBJECTS
        if (desktop == IntPtr.Zero) throw new Win32Exception();
        try {
            var name = new System.Text.StringBuilder(256);
            int needed;
            if (!GetUserObjectInformation(desktop, 2, name, name.Capacity * 2, out needed)) // UOI_NAME
                throw new Win32Exception();
            if (!String.Equals(name.ToString(), "Default", StringComparison.OrdinalIgnoreCase))
                throw new InvalidOperationException("Unlock the dedicated test desktop before running GUI tests.");
        } finally { CloseDesktop(desktop); }
    }
}
'@
}
$runs = Join-Path $env:LOCALAPPDATA 'TMR GUI Tests\runs'
$null = [IO.Directory]::CreateDirectory($runs)
$dir = (New-Item -ItemType Directory -Path (Join-Path $runs $RunId.ToString('D'))).FullName
$receipt = [ordered]@{ runId = $RunId.ToString('D'); commit = $manifest.commit; dirty = $manifest.dirty
    account = $identity.Name; sid = $identity.User.Value; sessionId = $actualSession; checkOnly = [bool]$CheckOnly
    status = 'starting'; exitCode = 1; tests = [ordered]@{} }
$record = Join-Path $dir 'result.json'
Write-Output "GUI test receipt: $record"
$lock = $null
try {
    # A file lock is released by Windows if the worker exits. Parallel desktop input would invalidate the fixtures.
    $lock = [IO.File]::Open((Join-Path $runs 'desktop.lock'), 'OpenOrCreate', 'ReadWrite', 'None')
    [TmrGuiSession]::Check($actualSession)
    $runtime = Get-AppxPackage -Name Microsoft.WindowsAppRuntime.2 | Where-Object {
        $_.Architecture -eq 'X64' -and [version]$_.Version -ge [version]'2.6.4.0'
    }
    if (!$runtime) { throw 'Install Windows App Runtime 2.6.4 or later (x64) for this test account.' }
    $driver = (Get-Item -LiteralPath (Join-Path $root 'tools\test_reactor_ui.ps1')).FullName
    $exe = (Get-Item -LiteralPath (Join-Path $root 'tmr-gui-tests.exe')).FullName
    $null = Get-Item -LiteralPath (Join-Path $root 'dist\configs\access_geometry.json')
    $listed = & $exe --list --ignored
    if ($LASTEXITCODE) { throw "Could not enumerate staged tests ($LASTEXITCODE)." }
    $names = @($listed | ForEach-Object { if ($_ -cmatch '^window::ui_fixture::(desktop_[a-z0-9_]+): test$') { $Matches[1] } })
    if (!$names.Count) { throw 'The bundle did not list any interactive desktop tests.' }
    if (!$Test.Count) { $Test = @($names | Where-Object { $_ -cne 'desktop_readme_gallery' }) }
    foreach ($name in $Test) { if ($name -cnotin $names) { throw "Unknown desktop test: $name" } }
    $receipt.selected = @($Test)
    $receipt.status = 'ready'
    if (!$CheckOnly) {
        # Scope the runner's environment to the native fixture processes and restore it even after failure.
        $priorDriver = $env:TMR_GUI_TEST_DRIVER
        $priorChild = $env:TMR_TEST_REACTOR_WINDOW
        $priorGallery = $env:TMR_GUI_GALLERY
        try {
            $env:TMR_GUI_TEST_DRIVER = $driver
            $env:TMR_TEST_REACTOR_WINDOW = $null
            $env:TMR_GUI_GALLERY = Join-Path $dir 'readme-gallery'
            foreach ($name in $Test) {
                [TmrGuiSession]::Check($actualSession)
                $log = Join-Path $dir "$name.log"
                $arguments = @('--exact', "window::ui_fixture::$name", '--ignored', '--nocapture', '--test-threads=1')
                # Individual libtest processes keep synthetic TMR homes and global state isolated, as in nextest.
                $child = Start-Process -FilePath $exe -ArgumentList $arguments -WorkingDirectory $root -WindowStyle Hidden -PassThru -Wait `
                    -RedirectStandardOutput $log -RedirectStandardError (Join-Path $dir "$name.stderr.log")
                $receipt.tests[$name] = $child.ExitCode
                Write-Output "$name returned $($child.ExitCode)"
            }
        } finally {
            $env:TMR_GUI_TEST_DRIVER = $priorDriver
            $env:TMR_TEST_REACTOR_WINDOW = $priorChild
            $env:TMR_GUI_GALLERY = $priorGallery
        }
        if (@($receipt.tests.Values | Where-Object { $_ -ne 0 }).Count) { throw 'One or more GUI fixtures failed. See their logs.' }
        $receipt.status = 'passed'
    }
    $receipt.exitCode = 0
} catch {
    $receipt.status = 'failed'
    $receipt.error = $_.Exception.Message
    [Console]::Error.WriteLine($receipt.error)
} finally {
    if ($lock) { $lock.Dispose() }
    [IO.File]::WriteAllText($record, ($receipt | ConvertTo-Json -Depth 5))
}
exit $receipt.exitCode
