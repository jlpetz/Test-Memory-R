#Requires -Version 7.6
# Use the installed SDK and a temporary RSA certificate. Pass -Timestamp to exercise SSL.com's live RFC 3161 service.
param([switch]$Timestamp)
$ErrorActionPreference = 'Stop'
. "$PSScriptRoot/authenticode_files.ps1"
. "$PSScriptRoot/queue_release_certificate.ps1"
$pin = Get-Content "$PSScriptRoot/windows_sdk.json" -Raw | ConvertFrom-Json
$kits = Get-ItemPropertyValue 'HKLM:\SOFTWARE\Microsoft\Windows Kits\Installed Roots' -Name KitsRoot10
$tool = (Get-Item (Join-Path $kits "bin/$($pin.directory_version)/x64/signtool.exe")).FullName
function Invoke-TestSignTool {
    if ($args[0] -eq 'timestamp' -and !$Timestamp) { $global:LASTEXITCODE = 0; return }
    & $tool @args
}

$root = [IO.Directory]::CreateTempSubdirectory('tmr-signing-fixture-').FullName
$rsa = [Security.Cryptography.RSA]::Create(4096)
$cert = $null
try {
    $request = [Security.Cryptography.X509Certificates.CertificateRequest]::new('CN=TMR signing fixture', $rsa, 'SHA256',
        [Security.Cryptography.RSASignaturePadding]::Pkcs1)
    $eku = [Security.Cryptography.OidCollection]::new()
    $null = $eku.Add([Security.Cryptography.Oid]::new('1.3.6.1.5.5.7.3.3'))
    $request.CertificateExtensions.Add([Security.Cryptography.X509Certificates.X509EnhancedKeyUsageExtension]::new($eku, $false))
    $cert = $request.CreateSelfSigned([DateTimeOffset]::UtcNow.AddDays(-1), [DateTimeOffset]::UtcNow.AddDays(1))
    $revision = 'a' * 40
    $publication = @{
        schema = 1; queueId = 'c' * 32; certificateSha256 = $cert.GetCertHashString('SHA256')
        certificateBase64 = [Convert]::ToBase64String($cert.RawData)
    }
    function Invoke-RestMethod([string]$Uri, $MaximumRedirection, $ConnectionTimeoutSeconds, $OperationTimeoutSeconds, $ErrorAction) {
        switch ($Uri) {
            'https://api.github.com/repos/example/certificates/git/ref/heads/main' {
                return @{ref='refs/heads/main'; object=@{type='commit'; sha=$revision}}
            }
            "https://raw.githubusercontent.com/example/certificates/$revision/signbouncer/certificate.json" {
                return ($publication | ConvertTo-Json)
            }
            default { throw "Unexpected certificate request $Uri" }
        }
    }
    $certDir = Join-Path $root 'signing-certificate'
    Save-QueueReleaseCertificate 'example/certificates' $certDir
    $cer = Join-Path $certDir 'public.cer'
    $source = Get-Content -LiteralPath (Join-Path $certDir 'source.json') -Raw | ConvertFrom-Json
    if ($source.revision -cne $revision -or $source.queueId -cne $publication.queueId -or
        $source.certificateSha256 -cne (Get-FileHash -LiteralPath $cer).Hash) { throw 'Incorrect retained signing certificate or revision.' }
    $publication.certificateSha256 = '0' * 64
    $invalidDir = Join-Path $root 'invalid-cert'
    $rejected = $false
    try { Save-QueueReleaseCertificate 'example/certificates' $invalidDir } catch { $rejected = $_.Exception.Message -like '*fingerprint*' }
    if (!$rejected -or (Test-Path -LiteralPath $invalidDir)) { throw 'Accepted an inconsistent queue certificate.' }
    $names = 'first.exe', 'second.exe'
    $templates = Join-Path $root 'templates'
    $signatures = [IO.Directory]::CreateDirectory((Join-Path $root 'signatures')).FullName
    $destination = Join-Path $root 'finished'
    foreach ($name in $names) {
        $type = [IO.Path]::GetFileNameWithoutExtension($name)
        Add-Type -TypeDefinition "public class $type {}" -CompilerOptions '/platform:x64' -OutputAssembly (Join-Path $root $name)
    }
    # Inno can place data past the PE sections. Exercise a non-aligned overlay.
    $overlay = [IO.File]::Open((Join-Path $root $names[0]), [IO.FileMode]::Append)
    try { $overlay.Write([byte[]](1, 2, 3)) } finally { $overlay.Dispose() }
    $originalHashes = @{}
    foreach ($name in $names) { $originalHashes[$name] = (Get-FileHash -LiteralPath (Join-Path $root $name)).Hash }
    New-ReleaseSigningTemplates -SignTool $tool -Names $names -Originals $root -Templates $templates -Certificate $cer
    foreach ($name in $names) {
        $hash = Read-ReleaseBase64 (Join-Path $templates "$name.dig") 32
        $signature = $rsa.SignHash($hash, 'SHA256', [Security.Cryptography.RSASignaturePadding]::Pkcs1)
        [IO.File]::WriteAllText((Join-Path $signatures "$name.dig.signed"), [Convert]::ToBase64String($signature))
    }
    $parameters = @{
        SignTool = 'Invoke-TestSignTool'; Names = $names; Originals = $root; Templates = $templates
        Signatures = $signatures; Destination = $destination; Certificate = $cer
        CertificateSha256 = $cert.GetCertHashString([Security.Cryptography.HashAlgorithmName]::SHA256)
    }
    $first = Join-Path $signatures 'first.exe.dig.signed'
    $correct = [IO.File]::ReadAllBytes($first)
    [IO.File]::Copy((Join-Path $signatures 'second.exe.dig.signed'), $first, $true)
    $errorText = ''
    try { Complete-ReleaseSigningBatch @parameters } catch { $errorText = $_.Exception.Message }
    if ($errorText -notlike '*does not match the original signing request*' -or [IO.Directory]::Exists($destination)) {
        throw 'A signature from a different executable was not rejected before attachment.'
    }
    [IO.File]::WriteAllBytes($first, $correct)
    $differentInputs = [IO.Directory]::CreateDirectory((Join-Path $root 'different')).FullName
    foreach ($name in $names) { [IO.File]::Copy((Join-Path $root 'second.exe'), (Join-Path $differentInputs $name)) }
    $parameters.Originals = $differentInputs
    $errorText = ''
    try { Complete-ReleaseSigningBatch @parameters } catch { $errorText = $_.Exception.Message }
    if ($errorText -notlike '*no longer matches the approved signing request*' -or [IO.Directory]::Exists($destination)) {
        throw 'A changed input executable was not rejected before attachment.'
    }
    $parameters.Originals = $root
    Complete-ReleaseSigningBatch @parameters
    foreach ($name in $names) {
        if ((Get-FileHash -LiteralPath (Join-Path $root $name)).Hash -cne $originalHashes[$name]) { throw "Source bytes changed for $name." }
        $signed = Get-AuthenticodeSignature -LiteralPath (Join-Path $destination $name)
        if ($signed.SignerCertificate.Thumbprint -cne $cert.Thumbprint -or ($Timestamp -and !$signed.TimeStamperCertificate)) {
            throw "Missing fixture signature or requested timestamp on $name."
        }
    }
    Write-Host "Authenticode attachment, original preservation, and rejection of swapped signatures and changed inputs passed (live timestamp: $([bool]$Timestamp))."
} finally {
    if ($cert) { $cert.Dispose() }
    $rsa.Dispose()
    $resolved = [IO.Path]::GetFullPath($root)
    if ([IO.Path]::GetDirectoryName($resolved) -ne [IO.Path]::TrimEndingDirectorySeparator([IO.Path]::GetTempPath()) -or
        [IO.Path]::GetFileName($resolved) -notlike 'tmr-signing-fixture-*') { throw 'Unexpected fixture directory.' }
    Remove-Item -LiteralPath $resolved -Recurse -Force
}
