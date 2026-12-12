#Requires -Version 7.6
# Application-repository jobs retain the unsigned executables and SignTool's templates between build, package and verification.
function Invoke-ReleaseDigestGeneration([string]$SignTool, [string]$Directory, [string]$Certificate, [string[]]$Files) {
    & $SignTool sign /dg $Directory /nph /fd SHA256 /f $Certificate @Files
    if ($LASTEXITCODE -ne 0) { throw "Failed to create Authenticode signing requests (SignTool exit $LASTEXITCODE)." }
}

function New-ReleaseSigningTemplates([string]$SignTool, [string[]]$Names, [string]$Originals, [string]$Templates, [string]$Certificate) {
    $null = New-Item -ItemType Directory -Path $Templates -ErrorAction Stop
    # SignTool /dg can write to the PE while preparing a request. Preserve the exact unsigned bytes for later verification.
    $work = [IO.Directory]::CreateTempSubdirectory('tmr-request-')
    try {
        $files = @(foreach ($name in $Names) {
            $original = Join-Path $Originals $name
            if ((Get-AuthenticodeSignature -LiteralPath $original).Status -ne 'NotSigned') { throw "Expected an unsigned executable for $name." }
            $copy = Join-Path $work.FullName $name
            [IO.File]::Copy($original, $copy)
            $copy
        })
        Invoke-ReleaseDigestGeneration $SignTool $Templates $Certificate $files
    } finally {
        foreach ($name in $Names) { [IO.File]::Delete((Join-Path $work.FullName $name)) }
        $work.Delete()
    }
    foreach ($name in $Names) {
        foreach ($suffix in '.p7u', '.dig') {
            $part = Get-Item -LiteralPath (Join-Path $Templates "$name$suffix") -ErrorAction Stop
            if (!$part.Length) { throw "Empty SignTool output for $name$suffix." }
        }
    }
}

function Read-ReleaseBase64([string]$Path, [int]$Bytes) {
    $file = Get-Item -LiteralPath $Path -Force -ErrorAction Stop
    if ($file -isnot [IO.FileInfo] -or $file.LinkType -or ($file.Attributes -band [IO.FileAttributes]::ReparsePoint) -or
        $file.Length -ne (4 * [Math]::Ceiling($Bytes / 3.0))) { throw "Unexpected size or type for $($file.Name)." }
    $encoded = [IO.File]::ReadAllText($file.FullName, [Text.Encoding]::ASCII)
    $decoded = [Convert]::FromBase64String($encoded)
    if ($decoded.Length -ne $Bytes -or [Convert]::ToBase64String($decoded) -cne $encoded) { throw "Invalid base64 in $($file.Name)." }
    return ,$decoded
}

function Complete-ReleaseSigningBatch([string]$SignTool, [string[]]$Names, [string]$Originals, [string]$Templates,
    [string]$Signatures, [string]$Destination, [string]$Certificate, [string]$CertificateSha256) {
    $expected = @($Names | ForEach-Object { "$_.dig.signed" })
    $items = @(Get-ChildItem -LiteralPath $Signatures -Force -ErrorAction Stop)
    if ($items.Count -ne $expected.Count -or ($items | Where-Object { $_.Name -cnotin $expected })) {
        throw 'The signer returned an unexpected set of signature files.'
    }
    $leaf = [Security.Cryptography.X509Certificates.X509CertificateLoader]::LoadCertificateFromFile($Certificate)
    try {
        if ($leaf.GetCertHashString([Security.Cryptography.HashAlgorithmName]::SHA256) -cne $CertificateSha256) {
            throw 'The request certificate differs from the leaf approved by the signing policy.'
        }
        $rsa = [Security.Cryptography.X509Certificates.RSACertificateExtensions]::GetRSAPublicKey($leaf)
        if (!$rsa) { throw 'This signing protocol requires an RSA code-signing certificate.' }
        try {
            foreach ($name in $Names) {
                $digest = Read-ReleaseBase64 (Join-Path $Templates "$name.dig") 32
                $signature = Read-ReleaseBase64 (Join-Path $Signatures "$name.dig.signed") ($rsa.KeySize / 8)
                if (!$rsa.VerifyHash($digest, $signature, 'SHA256', [Security.Cryptography.RSASignaturePadding]::Pkcs1)) {
                    throw "The returned signature does not match the original signing request for $name."
                }
            }
        } finally { $rsa.Dispose() }
    } finally { $leaf.Dispose() }

    # /di reads the archived .p7u and the detached signature using the executable's basename.
    # Work on fresh copies. Publish the batch to downstream steps only after every timestamp succeeds.
    $work = [IO.Directory]::CreateTempSubdirectory('tmr-attach-')
    $staging = [IO.DirectoryInfo]::new("$Destination-$([guid]::NewGuid().ToString('N'))")
    try {
        $staging.Create()
        $files = @(foreach ($name in $Names) {
            $path = Join-Path $staging.FullName $name
            [IO.File]::Copy((Join-Path $Originals $name), $path)
            $path
        })
        # /di needs /dg's placeholder in each PE. Recreate it on the fresh copies and bind them to the archived request.
        Invoke-ReleaseDigestGeneration $SignTool $work.FullName $Certificate $files
        foreach ($name in $Names) {
            if ([IO.File]::ReadAllText((Join-Path $work.FullName "$name.dig")) -cne [IO.File]::ReadAllText((Join-Path $Templates "$name.dig"))) {
                throw "The executable no longer matches the approved signing request for $name."
            }
            [IO.File]::Copy((Join-Path $Templates "$name.p7u"), (Join-Path $work.FullName "$name.p7u"), $true)
            [IO.File]::Copy((Join-Path $Signatures "$name.dig.signed"), (Join-Path $work.FullName "$name.dig.signed"))
        }
        & $SignTool sign /di $work.FullName @files
        if ($LASTEXITCODE -ne 0) { throw "Failed to attach the Authenticode signatures (SignTool exit $LASTEXITCODE)." }
        & $SignTool timestamp /tr http://ts.ssl.com /td SHA256 @files
        if ($LASTEXITCODE -ne 0) { throw "RFC 3161 timestamping failed (SignTool exit $LASTEXITCODE)." }
        [IO.Directory]::Move($staging.FullName, $Destination)
    } finally {
        # These new directories contain only the fixed filenames copied above. Leave unexpected entries for inspection.
        foreach ($name in $Names) {
            [IO.File]::Delete((Join-Path $work.FullName "$name.dig"))
            [IO.File]::Delete((Join-Path $work.FullName "$name.p7u"))
            [IO.File]::Delete((Join-Path $work.FullName "$name.dig.signed"))
            if ([IO.Directory]::Exists($staging.FullName)) { [IO.File]::Delete((Join-Path $staging.FullName $name)) }
        }
        $work.Delete()
        if ([IO.Directory]::Exists($staging.FullName)) { $staging.Delete() }
    }
}
