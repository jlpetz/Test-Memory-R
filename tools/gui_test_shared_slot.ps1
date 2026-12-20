# The provisioned development server uses English quser output and has two administrative RDP slots.
function Get-GuiHostLogins {
    $lines = @(& "$env:SystemRoot\System32\quser.exe")
    if ($LASTEXITCODE -ne 0) { throw 'Cannot verify interactive logins on the shared host.' }
    foreach ($line in ($lines | Select-Object -Skip 1)) {
        if ($line -notmatch '^\s*>?\s*(\S+)\s+(?:\S+\s+)?(\d+)\s+(\S+)\s+') {
            throw "Unrecognised quser row: $line"
        }
        [pscustomobject]@{ User = $Matches[1]; Id = [int]$Matches[2] }
    }
}

function Invoke-SharedGuiTestBatch {
    param([string] $Opener, [Security.Principal.SecurityIdentifier] $ExpectedSid, [int] $RequestedId, [scriptblock] $Dispatch)
    $root = Join-Path ([Environment]::GetFolderPath('CommonApplicationData')) 'TMR GUI Tests'
    $controllerDir = Split-Path -Parent $Opener
    Assert-GuiTestBundleItem (Get-Item -LiteralPath $root) -MachineOwned
    Assert-GuiTestBundleItem (Get-Item -LiteralPath $controllerDir) -MachineOwned
    # The provisioned controller is flat. Its PowerShell, native helper and RDP interop assemblies all run as administrator.
    foreach ($item in (Get-ChildItem -Force -LiteralPath $controllerDir)) {
        Assert-GuiTestBundleItem $item -MachineOwned
        if ($item.PSIsContainer) { throw "Unexpected subdirectory in the GUI controller: $($item.FullName)" }
    }
    $developerSid = [Security.Principal.SecurityIdentifier]::new([IO.File]::ReadAllText((Join-Path $controllerDir 'developer.sid')).Trim())
    $identity = [Security.Principal.WindowsIdentity]::GetCurrent()
    if ($identity.User -ne $developerSid) { throw 'Run the shared-slot controller from its provisioned development account.' }
    if (!(Test-Path -LiteralPath $Opener -PathType Leaf)) { throw "The shared-slot controller is missing $Opener." }
    # This administrator-owned lock covers sign-in and sign-out as well as the worker's use of the desktop.
    $lockPath = Join-Path $root 'batch.lock'
    if (Test-Path -LiteralPath $lockPath) { Assert-GuiTestBundleItem (Get-Item -LiteralPath $lockPath) }
    try { $lock = [IO.File]::Open($lockPath, 'OpenOrCreate', 'ReadWrite', 'None') }
    catch [IO.IOException] { throw "Cannot claim the GUI test slot. Another batch may own it. $($_.Exception.Message)" }
    try {
        $logins = @(Get-GuiHostLogins)
        $controller = $identity.Name.Split('\')[-1]
        $other = @($logins | Where-Object { $_.User -notin @('TMRGuiTest', $controller) })
        if ($other.Count) { throw "The shared slot belongs to $($other.User -join ', '). Resume GUI testing after sign-out." }
        $desktop = @($logins | Where-Object User -eq 'TMRGuiTest')
        if ($desktop.Count -gt 1 -or ($RequestedId -and $RequestedId -notin $desktop.Id)) {
            throw 'The requested session does not uniquely identify the current TMRGuiTest login.'
        }
        if ($desktop.Count) {
            # A previous controller may have exited, or a human may still be running a fixture in this account.
            $busy = Get-Process | Where-Object { $_.SessionId -eq $desktop[0].Id -and $_.ProcessName -match '^(tmr.*|powershell|pwsh)$' }
            $tasks = Get-ScheduledTask -TaskName 'TMR GUI test *' -ErrorAction SilentlyContinue | Where-Object State -in 'Queued', 'Running'
            if ($busy -or $tasks) { throw 'The existing test desktop has an active runner or shell. Let that batch finish.' }
        }
        $ownedId = $desktop.Id
        try {
            & $Opener | Write-Verbose
            $active = @(Get-GuiHostLogins | Where-Object User -eq 'TMRGuiTest')
            if ($active.Count -ne 1 -or ($ownedId -and $active[0].Id -ne $ownedId)) { throw 'Cannot identify the test login after sign-in.' }
            $ownedId = $active[0].Id
            & $Dispatch $ownedId
        } finally {
            # Also clean up a completed login if the opener failed while reporting its result.
            $remaining = @(Get-GuiHostLogins | Where-Object User -eq 'TMRGuiTest')
            if ($remaining.Count) {
                if ($remaining.Count -ne 1 -or ($ownedId -and $remaining[0].Id -ne $ownedId)) { throw 'Test login changed before sign-out.' }
                $id = $remaining[0].Id
                [TmrGuiTestDesktop]::LogOff($id, $ExpectedSid)
                $timer = [Diagnostics.Stopwatch]::StartNew()
                while (@(Get-GuiHostLogins | Where-Object User -eq 'TMRGuiTest').Count) {
                    if ($timer.Elapsed.TotalSeconds -ge 20) { throw "Windows has not released test session $id." }
                    Start-Sleep -Milliseconds 200
                }
                Write-Information "Signed out TMRGuiTest from session $id and verified the slot is free." -InformationAction Continue
            }
        }
    } finally { $lock.Dispose() }
}
