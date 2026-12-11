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
            source_run = $env:GITHUB_RUN_ID
            source_attempt = $env:GITHUB_RUN_ATTEMPT
            artifact_id = "$ArtifactId"
            batch = $Batch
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
do {
    $run = Get-Api $path
    if ($run.event -ne 'workflow_dispatch' -or $run.head_branch -ne 'main' -or $run.path -ne '.github/workflows/sign.yml' -or
        $run.display_title -cne "TMR $env:GITHUB_RUN_ID/$env:GITHUB_RUN_ATTEMPT $Batch" -or $run.run_attempt -ne 1) {
        throw 'The private run does not match this signing request. Retry from the public workflow.'
    }
    $deadline = ([DateTimeOffset]$run.created_at).AddMinutes($minutes)
    if ($run.status -eq 'completed' -and ([DateTimeOffset]$run.updated_at) -le $deadline) { break }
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
