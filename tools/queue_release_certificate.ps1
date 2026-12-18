#Requires -Version 7.6
# Read the SignBouncer queue publication once per build and retain its exact certificate for both signing rounds.
function Get-PublishedSigningCertificate([string]$Repository) {
    if ($Repository -cnotmatch '\A[A-Za-z0-9][A-Za-z0-9-]*/[A-Za-z0-9][A-Za-z0-9_.-]*\z') {
        throw 'Set SIGNING_CERTIFICATE_REPOSITORY to the public certificate repository as owner/name.'
    }
    # Resolve the mutable ref once. All signing rounds use the DER retained with this build.
    $http = @{ MaximumRedirection=0; ConnectionTimeoutSeconds=10; OperationTimeoutSeconds=30; ErrorAction='Stop' }
    $ref = Invoke-RestMethod "https://api.github.com/repos/$Repository/git/ref/heads/main" @http
    if ($ref.ref -cne 'refs/heads/main' -or $ref.object.type -cne 'commit' -or $ref.object.sha -cnotmatch '\A[0-9a-f]{40}\z') {
        throw 'Could not resolve the certificate repository main revision.'
    }
    $revision = $ref.object.sha
    $doc = Invoke-RestMethod "https://raw.githubusercontent.com/$Repository/$revision/signbouncer/certificate.json" @http
    # raw.githubusercontent.com can return plain text for a JSON file.
    if ($doc -is [string]) { $doc = $doc | ConvertFrom-Json -Depth 4 -ErrorAction Stop }
    if (($doc.schema -isnot [int] -and $doc.schema -isnot [long]) -or $doc.schema -ne 1 -or
        $doc.queueId -isnot [string] -or $doc.queueId -cnotmatch '\A[0-9a-f]{32}\z' -or
        $doc.certificateSha256 -isnot [string] -or $doc.certificateSha256 -cnotmatch '\A[0-9A-F]{64}\z' -or
        $doc.certificateBase64 -isnot [string] -or $doc.certificateBase64.Length -gt 87384) {
        throw 'The published queue certificate document is invalid.'
    }
    [pscustomobject]@{ CertificateBase64=$doc.certificateBase64; Sha256=$doc.certificateSha256; Revision=$revision; QueueId=$doc.queueId }
}

function ConvertFrom-ReleaseCertificate([string]$Encoded, [string]$ExpectedSha256) {
    if (!$Encoded -or $Encoded.Trim().Length -gt 87384) { throw 'Expected one public certificate of up to 64 KiB.' }
    $bytes = [Convert]::FromBase64String($Encoded)
    if ($bytes.Length -gt 64KB) { throw 'The public certificate exceeds 64 KiB.' }
    $leaf = [Security.Cryptography.X509Certificates.X509CertificateLoader]::LoadCertificate($bytes)
    try {
        if ([Convert]::ToBase64String($leaf.RawData) -cne [Convert]::ToBase64String($bytes)) { throw 'Expected exactly one DER certificate.' }
        $eku = $leaf.Extensions['2.5.29.37']
        $rsa = [Security.Cryptography.X509Certificates.RSACertificateExtensions]::GetRSAPublicKey($leaf)
        try {
            if (!$rsa -or $rsa.KeySize -lt 2048 -or $leaf.Extensions['2.5.29.19'].CertificateAuthority -or
                '1.3.6.1.5.5.7.3.3' -cnotin @($eku.EnhancedKeyUsages.Value)) {
                throw 'Expected an RSA code-signing leaf certificate with a key of at least 2048 bits.'
            }
        } finally { if ($rsa) { $rsa.Dispose() } }
        if ($ExpectedSha256 -and $leaf.GetCertHashString('SHA256') -cne $ExpectedSha256) { throw 'The published certificate does not match its fingerprint.' }
        return $leaf
    } catch { $leaf.Dispose(); throw }
}

function Save-QueueReleaseCertificate([string]$Repository, [string]$Directory) {
    $published = Get-PublishedSigningCertificate $Repository
    $leaf = ConvertFrom-ReleaseCertificate $published.CertificateBase64 $published.Sha256
    try {
        [void][IO.Directory]::CreateDirectory($Directory)
        [IO.File]::WriteAllBytes((Join-Path $Directory 'public.cer'), $leaf.RawData)
        $source = [ordered]@{
            repository = $Repository; revision = $published.Revision
            queueId = $published.QueueId; certificateSha256 = $published.Sha256
        }
        [IO.File]::WriteAllText((Join-Path $Directory 'source.json'), ($source | ConvertTo-Json))
    } finally { $leaf.Dispose() }
}
