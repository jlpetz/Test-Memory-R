#Requires -Version 7.6
[CmdletBinding()]
param(
    [Parameter(Mandatory)][ValidateSet('Dispatch', 'Wait', 'Cancel')][string]$Mode,
    [Parameter(Mandatory)][ValidateSet('app', 'setup')][string]$Batch,
    [long]$ArtifactId,
    [long]$SigningRun
)

$ErrorActionPreference = 'Stop'
$api = 'https://api.github.com/repos/jlpetz/release-signing'
$headers = @{
    Authorization = "Bearer $env:SIGNING_TOKEN"
    Accept = 'application/vnd.github+json'
    'X-GitHub-Api-Version' = '2026-03-10'
}
function Get-Api([string]$Path) {
    Invoke-RestMethod "$api/$Path" -Headers $headers -MaximumRetryCount 3 -RetryIntervalSec 2 -ConnectionTimeoutSeconds 15 -OperationTimeoutSeconds 30
}
function Set-Output([string]$Name, [string]$Value) {
    Add-Content -LiteralPath $env:GITHUB_OUTPUT -Value "$Name=$Value"
}

if ($Mode -eq 'Dispatch') {
    if ($ArtifactId -le 0) { throw 'Missing signing input artifact ID.' }
    $request = @{
        ref = 'main'
        inputs = @{
            source_repository = $env:GITHUB_REPOSITORY
            source_run = $env:GITHUB_RUN_ID
            source_attempt = $env:GITHUB_RUN_ATTEMPT
            artifact_id = "$ArtifactId"
            batch = $Batch
            format = 'digest-v1'
        }
    } | ConvertTo-Json
    # A dispatch is non-idempotent. GETs may be retried, but never submit a second signing request automatically.
    $reply = Invoke-RestMethod "$api/actions/workflows/sign.yml/dispatches" -Method Post -Headers $headers -ContentType 'application/json' -Body $request
    $id = [long]$reply.workflow_run_id
    if ($id -le 0) { throw 'GitHub accepted no identifiable private signing run.' }
    Set-Output run $id
    $link = "https://github.com/jlpetz/release-signing/actions/runs/$id"
    Write-Host "Signing $Batch for $env:GITHUB_SHA at $link"
    Add-Content -LiteralPath $env:GITHUB_STEP_SUMMARY -Value "[Signing $Batch for this attempt]($link)"
    return
}
if ($SigningRun -le 0) { throw 'Missing private signing run ID.' }
$path = "actions/runs/$SigningRun"
if ($Mode -eq 'Cancel') {
    if ((Get-Api $path).status -ne 'completed') {
        try { Invoke-RestMethod "$api/$path/cancel" -Method Post -Headers $headers | Out-Null }
        catch { if ((Get-Api $path).status -ne 'completed') { throw } }
    }
    return
}

$minutes = $env:SIGNING_WAIT_MINUTES ? [int]$env:SIGNING_WAIT_MINUTES : 45
if ($minutes -lt 5 -or $minutes -gt 50) { throw 'SIGNING_WAIT_MINUTES must be between 5 and 50.' }
$runDescription = "$env:GITHUB_RUN_ID/$env:GITHUB_RUN_ATTEMPT $Batch"
$titles = @("$env:GITHUB_REPOSITORY $runDescription")
# Older private coordinator revisions use a short title for this specific source.
if ($env:GITHUB_REPOSITORY -ceq 'jlpetz/Test-Memory-R') { $titles += "TMR $runDescription" }
$expectedIdentity = [ordered]@{
    id = [string]$SigningRun
    event = 'workflow_dispatch'
    head_branch = 'main'
    path = '.github/workflows/sign.yml'
    run_attempt = '1'
}
$identityConfirmed = $false
$initialRetries = 0
do {
    $run = Get-Api $path
    $mismatch = @(foreach ($field in $expectedIdentity.Keys) {
        if ([string]$run.$field -cne $expectedIdentity[$field]) { $field }
    })
    if ([string]$run.display_title -cnotin $titles) { $mismatch += 'display_title' }
    if ($mismatch.Count) {
        # The dispatch response can precede the complete run metadata. Poll only the ID it returned.
        # Once its identity matches, any subsequent change immediately invalidates this signing request.
        if ($identityConfirmed -or $initialRetries -ge 6 -or ($run.id -and 'id' -in $mismatch)) {
            throw "Private signing run $SigningRun does not match this request. Mismatched fields: $($mismatch -join ', ')."
        }
        if ($run.created_at -and [DateTimeOffset]::UtcNow -ge ([DateTimeOffset]$run.created_at).AddMinutes($minutes)) {
            throw "Signing exceeded the $minutes-minute window."
        }
        if (!$initialRetries) { Write-Host "Waiting for GitHub to confirm private run $SigningRun. Pending fields: $($mismatch -join ', ')." }
        $initialRetries++
        Start-Sleep -Seconds 5
        continue
    }
    if (!$identityConfirmed) {
        $identityConfirmed = $true
        $titles = @($run.display_title)
    }
    $deadline = ([DateTimeOffset]$run.created_at).AddMinutes($minutes)
    if ($run.status -eq 'completed' -and $run.updated_at -and ([DateTimeOffset]$run.updated_at) -le $deadline) { break }
    if ([DateTimeOffset]::UtcNow -ge $deadline) {
        throw "Signing exceeded the $minutes-minute window."
    }
    Start-Sleep -Seconds 10
} while ($true)
if ($run.conclusion -ne 'success') { throw "Private signing run $SigningRun ended with $($run.conclusion)." }

$expected = "signed-$Batch-$SigningRun-1"
$artifacts = @((Get-Api "$path/artifacts?per_page=100").artifacts | Where-Object { $_.name -ceq $expected -and !$_.expired })
if ($artifacts.Count -ne 1 -or $artifacts[0].digest -cnotmatch '^sha256:[a-f0-9]{64}$') { throw "Missing unique signed result $expected." }
if ($run.head_sha -cnotmatch '^[0-9a-f]{40}$') { throw 'Invalid signing policy revision.' }
$file = Get-Api "contents/signing-policy.json?ref=$($run.head_sha)"
$policy = [Text.Encoding]::UTF8.GetString([Convert]::FromBase64String($file.content)) | ConvertFrom-Json
if ($policy.certificateSha256 -notmatch '\A[A-Fa-f0-9]{64}\z') { throw 'Invalid leaf SHA-256 fingerprint in the approved signing policy.' }
Set-Output artifact $artifacts[0].id
Set-Output certificate-sha256 $policy.certificateSha256.ToUpperInvariant()
