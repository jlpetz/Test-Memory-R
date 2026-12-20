# From an elevated local or WinRM shell, dispatch a staged GUI bundle to its account's existing desktop.
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string] $BundleDirectory,
    [Parameter(Mandatory)][ValidateRange(1, 2147483647)][int] $SessionId,
    [ValidatePattern('\Adesktop_[a-z0-9_]+\z')][string[]] $Test = @(),
    [switch] $CheckOnly,
    [ValidateRange(1, 240)][int] $TimeoutMinutes = 30
)
$ErrorActionPreference = 'Stop'
if ($SessionId -eq [Diagnostics.Process]::GetCurrentProcess().SessionId) {
    throw 'Choose the dedicated test session, which must differ from the dispatching session.'
}
$identity = [Security.Principal.WindowsIdentity]::GetCurrent()
$principal = [Security.Principal.WindowsPrincipal]::new($identity)
if (!$principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) { throw 'Dispatch requires an elevated shell.' }

. (Join-Path $PSScriptRoot 'gui_test_bundle_acl.ps1')
$bundle = Resolve-GuiTestBundlePath $BundleDirectory
Assert-GuiTestStagingPath $bundle
# The loader may resolve DLLs beside the staged executable. Check each existing item before descending.
$dirs = [Collections.Generic.Stack[string]]::new()
$dirs.Push($bundle)
while ($dirs.Count) {
    foreach ($item in (Get-ChildItem -LiteralPath $dirs.Pop() -Force)) {
        Assert-GuiTestBundleItem $item
        if ($item.PSIsContainer) { $dirs.Push($item.FullName) }
    }
}

$manifest = Get-Content -Raw -LiteralPath (Join-Path $bundle 'bundle.json') | ConvertFrom-Json
$worker = (Get-Item -LiteralPath (Join-Path $bundle 'run_gui_test_session.ps1')).FullName
$sid = [Security.Principal.SecurityIdentifier]::new([string]$manifest.testSid)
$user = Get-LocalUser -SID $sid
$account = $sid.Translate([Security.Principal.NTAccount]).Value
if ($manifest.schema -ne 1 -or !$manifest.preparedBySid -or $manifest.preparedBySid -eq $sid.Value -or
    !$user.Enabled -or $user.Name -ne 'TMRGuiTest' -or $sid.Value -eq $identity.User.Value -or $manifest.testAccount -ne $account) {
    throw 'The bundle must designate the separate, enabled local TMRGuiTest account.'
}
if ($sid.Value -in (Get-LocalGroupMember -SID 'S-1-5-32-544').SID.Value) {
    throw 'The dedicated test account must be a standard user.'
}
if (!('TmrGuiDispatchSession' -as [type])) {
    Add-Type -TypeDefinition @'
using System;
using System.ComponentModel;
using System.Runtime.InteropServices;
public static class TmrGuiDispatchSession {
    [DllImport("wtsapi32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
    static extern bool WTSQuerySessionInformation(IntPtr server, int id, int kind, out IntPtr buffer, out int bytes);
    [DllImport("wtsapi32.dll")] static extern void WTSFreeMemory(IntPtr buffer);
    static string Read(int id, int kind) {
        IntPtr buffer;
        int bytes;
        if (!WTSQuerySessionInformation(IntPtr.Zero, id, kind, out buffer, out bytes)) throw new Win32Exception();
        try {
            if (kind == 8) { // WTSConnectState
                if (bytes < 4 || Marshal.ReadInt32(buffer) != 0) throw new InvalidOperationException("The target session must be active.");
                return null;
            }
            return bytes > 2 ? Marshal.PtrToStringUni(buffer) : String.Empty;
        } finally { WTSFreeMemory(buffer); }
    }
    public static string ActiveAccount(int id) {
        Read(id, 8);
        return Read(id, 7) + "\\" + Read(id, 5); // WTSDomainName and WTSUserName
    }
}
'@
}
$sessionAccount = [Security.Principal.NTAccount]::new([TmrGuiDispatchSession]::ActiveAccount($SessionId))
if ($sessionAccount.Translate([Security.Principal.SecurityIdentifier]).Value -ne $sid.Value) {
    throw "Session $SessionId belongs to $sessionAccount. Choose the desktop signed in as $account."
}

$runId = [guid]::NewGuid().ToString('D')
$taskName = "TMR GUI test $runId"
$profileKey = "HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion\ProfileList\$($sid.Value)"
$profileRoot = (Get-ItemProperty -LiteralPath $profileKey -Name ProfileImagePath).ProfileImagePath
$logs = Join-Path ([Environment]::ExpandEnvironmentVariables($profileRoot)) "AppData\Local\TMR GUI Tests\runs\$runId"
$receipt = Join-Path $logs 'result.json'

# -File cannot forward an array to Windows PowerShell. Encode only the generated command, quoting each literal.
$command = "& '" + $worker.Replace("'", "''") + "' -SessionId $SessionId -RunId '$runId'"
if ($Test.Count) { $command += " -Test @('" + ($Test -join "','") + "')" }
if ($CheckOnly) { $command += ' -CheckOnly' }
$command += '; exit $LASTEXITCODE'
$encoded = [Convert]::ToBase64String([Text.Encoding]::Unicode.GetBytes($command))
$service = New-Object -ComObject Schedule.Service
$service.Connect()
$folder = $service.GetFolder('\')
$definition = $service.NewTask(0)
$definition.Principal.UserId = $sid.Value
$definition.Principal.LogonType = 3 # TASK_LOGON_INTERACTIVE_TOKEN
$definition.Principal.RunLevel = 0 # TASK_RUNLEVEL_LUA
$definition.Settings.Volatile = $true
$definition.Settings.DisallowStartIfOnBatteries = $false
$definition.Settings.StopIfGoingOnBatteries = $false
$definition.Settings.ExecutionTimeLimit = "PT${TimeoutMinutes}M"
$action = $definition.Actions.Create(0) # TASK_ACTION_EXEC
$action.Path = Join-Path ([Environment]::SystemDirectory) 'WindowsPowerShell\v1.0\powershell.exe'
$action.Arguments = "-NoLogo -NoProfile -NonInteractive -WindowStyle Hidden -ExecutionPolicy Bypass -EncodedCommand $encoded"
$action.WorkingDirectory = $bundle
$registered = $null
$running = $null
try {
    # TASK_CREATE | TASK_DONT_ADD_PRINCIPAL_ACE. Only SYSTEM and administrators can change or start this temporary task.
    $registered = $folder.RegisterTaskDefinition($taskName, $definition, 0x12, $sid.Value, $null, 3, 'D:P(A;;GA;;;SY)(A;;GA;;;BA)')
    $running = $registered.RunEx($null, 4, $SessionId, $null) # TASK_RUN_USE_SESSION_ID
    Write-Information "Dispatched run $runId to $account in session $SessionId. Logs: $logs" -InformationAction Continue
    $timer = [Diagnostics.Stopwatch]::StartNew()
    do {
        $current = $folder.GetTask($taskName)
        # This task has a unique name, no triggers and exactly one RunEx. SCHED_S_TASK_HAS_NOT_RUN can briefly precede dispatch.
        if ($current.State -notin @(2, 4) -and $current.LastTaskResult -ne 0x41303) { break }
        if ($timer.Elapsed.TotalMinutes -ge $TimeoutMinutes) { throw "Timed out waiting for run $runId. Logs: $logs" }
        Start-Sleep -Milliseconds 300
    } while ($true)
    $result = $current.LastTaskResult
    [pscustomobject]@{ RunId = $runId; Account = $account; SessionId = $SessionId; ExitCode = $result; Receipt = $receipt; Logs = $logs }
    if ($result -ne 0) { throw "GUI worker returned $result. See $receipt and $logs." }
} finally {
    if ($registered) {
        try { if ($running -and $folder.GetTask($taskName).State -in @(2, 4)) { $registered.Stop(0) } }
        finally { $folder.DeleteTask($taskName, 0) }
    }
}
