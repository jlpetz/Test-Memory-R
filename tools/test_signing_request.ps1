#Requires -Version 7.6
# Exercise the release bridge with recorded shapes of GitHub responses and no network or wall-clock waits.
$ErrorActionPreference = 'Stop'
$bridge = Join-Path $PSScriptRoot 'signing_request.ps1'
$fixtureApi = 'https://api.github.com/repos/jlpetz/release-signing'
$privateSha = 'b' * 40
$pin = 'C' * 64
$now = [DateTimeOffset]::UtcNow
$goodRun = @{
    id = 702; event = 'workflow_dispatch'; head_branch = 'main'; path = '.github/workflows/sign.yml'
    display_title = 'TMR 600/3 app'; head_sha = $privateSha; run_attempt = 1
    status = 'completed'; conclusion = 'success'; created_at = $now.AddMinutes(-1); updated_at = $now
}

function New-RunObservation([hashtable]$Changes) {
    $observation = $goodRun.Clone()
    foreach ($key in $Changes.Keys) { $observation[$key] = $Changes[$key] }
    return $observation
}

function Invoke-RestMethod([string]$Uri, $Headers, [string]$Method = 'GET', [string]$ContentType, [string]$Body) {
    if ($Method -ieq 'POST' -and $Uri -ceq "$fixtureApi/actions/workflows/sign.yml/dispatches") {
        $payload = $Body | ConvertFrom-Json
        if ($payload.inputs.source_repository -cne $env:GITHUB_REPOSITORY -or $payload.inputs.format -cne 'digest-v1' -or
            $payload.inputs.artifact_id -cne '92') { throw 'The dispatch did not identify the exact source and signing inputs.' }
        return @{workflow_run_id=702}
    }
    if ($Method -ne 'GET') { throw "Fixture received an unexpected HTTP method: $Method" }
    switch -CaseSensitive -Exact ($Uri) {
        "$fixtureApi/actions/runs/702" {
            if (!$bridgeFixture.Runs.Count) { throw 'Fixture received an extra run poll.' }
            return $bridgeFixture.Runs.Dequeue()
        }
        "$fixtureApi/actions/runs/702/artifacts?per_page=100" {
            $bridgeFixture.Results.Add('artifacts')
            return @{ artifacts = @(@{ name = 'signed-app-702-1'; id = 92; expired = $false; digest = 'sha256:' + ('e' * 64) }) }
        }
        "$fixtureApi/contents/signing-policy.json?ref=$privateSha" {
            $bridgeFixture.Results.Add('policy')
            $policy = @{ certificateSha256 = $pin } | ConvertTo-Json
            return @{ content = [Convert]::ToBase64String([Text.Encoding]::UTF8.GetBytes($policy)) }
        }
        default { throw "Fixture received an unexpected URL: $Uri" }
    }
}

function Start-Sleep([int]$Seconds) { $bridgeFixture.Sleeps.Add($Seconds) }

function Test-BridgeCase([string]$Name, [array]$Observations, [int[]]$Sleeps, [string]$ExpectedError) {
    $bridgeFixture = @{
        Runs = [Collections.Generic.Queue[object]]::new()
        Results = [Collections.Generic.List[string]]::new()
        Sleeps = [Collections.Generic.List[int]]::new()
    }
    foreach ($observation in $Observations) { $bridgeFixture.Runs.Enqueue($observation) }
    [IO.File]::WriteAllText($env:GITHUB_OUTPUT, '')
    $failure = ''
    try { & $bridge -Mode Wait -Batch app -SigningRun 702 } catch { $failure = $_.Exception.Message }
    if ($bridgeFixture.Runs.Count -or ($bridgeFixture.Sleeps -join ',') -ne ($Sleeps -join ',')) {
        throw "$Name consumed an unexpected number of observations or sleeps ($($bridgeFixture.Sleeps -join ', ')). Error: $failure"
    }
    $lines = [IO.File]::ReadAllLines($env:GITHUB_OUTPUT)
    if ($ExpectedError) {
        if ($failure -notmatch $ExpectedError -or $failure -like 'Fixture*' -or $lines.Count -or $bridgeFixture.Results.Count) {
            throw "$Name should refuse all results with a $ExpectedError diagnostic. Actual error: $failure"
        }
    } elseif ($failure -or ($bridgeFixture.Results -join ',') -cne 'artifacts,policy' -or
        ($lines -join ',') -cne "artifact=92,certificate-sha256=$pin") {
        throw "$Name failed to return the verified result. Error: $failure"
    }
    Write-Host "Passed $Name"
}

$outputFile = [IO.Path]::GetTempFileName()
$fixtureEnvironment = @{
    GITHUB_REPOSITORY = 'jlpetz/Test-Memory-R'; GITHUB_STEP_SUMMARY = $outputFile
    GITHUB_RUN_ID = '600'; GITHUB_RUN_ATTEMPT = '3'; SIGNING_WAIT_MINUTES = '5'; GITHUB_OUTPUT = $outputFile; SIGNING_TOKEN = 'fixture'
}
$saved = @{}
try {
    foreach ($key in $fixtureEnvironment.Keys) {
        $saved[$key] = [Environment]::GetEnvironmentVariable($key)
        [Environment]::SetEnvironmentVariable($key, $fixtureEnvironment[$key])
    }
    & $bridge -Mode Dispatch -Batch app -ArtifactId 92
    $canonical = New-RunObservation @{ display_title = 'jlpetz/Test-Memory-R 600/3 app' }
    Test-BridgeCase 'canonical source repository title' @($canonical) @()
    $inFlightLegacy = New-RunObservation @{status='in_progress';conclusion=$null}
    Test-BridgeCase 'the title cannot switch after identity confirmation' @($inFlightLegacy,$canonical) @(10) 'display_title'
    $queued = New-RunObservation @{ display_title = '.github/workflows/sign.yml'; status = 'queued'; conclusion = $null }
    $missing = $queued.Clone()
    $missing.Remove('display_title')
    Test-BridgeCase 'run metadata appears after dispatch' @($missing, $queued, $goodRun) @(5, 5)
    $wrongTitle = New-RunObservation @{ display_title = 'TMR 600/2 app' }
    Test-BridgeCase 'persistent mismatch exhausts grace even when GitHub says success' (@($wrongTitle) * 7) (@(5) * 6) 'display_title'
    $wrongId = New-RunObservation @{ id = 701 }
    Test-BridgeCase 'a different returned ID fails immediately' @($wrongId) @() 'Mismatched fields: id'
    $inProgress = New-RunObservation @{ status = 'in_progress'; conclusion = $null }
    $wrongBranch = New-RunObservation @{ head_branch = 'other' }
    Test-BridgeCase 'identity changes after a confirmed match' @($inProgress, $wrongBranch) @(10) 'match|identity|metadata'
    $late = New-RunObservation @{ created_at = $now.AddMinutes(-6); updated_at = $now }
    Test-BridgeCase 'late completion respects the original creation time' @($late) @() 'exceed|expir|deadline|window'
    $late.display_title = $null
    Test-BridgeCase 'metadata grace cannot extend an expired signing deadline' @($late) @() 'exceed|expir|deadline|window'
    $onTime = New-RunObservation @{ created_at = $now.AddMinutes(-6); updated_at = $now.AddMinutes(-2) }
    Test-BridgeCase 'timely completion observed after deadline' @($onTime) @()
} finally {
    foreach ($key in $saved.Keys) { [Environment]::SetEnvironmentVariable($key, $saved[$key]) }
    [IO.File]::Delete($outputFile)
}
