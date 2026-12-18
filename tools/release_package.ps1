#Requires -Version 7.6
# Hosted release jobs own the executable files, prepare Authenticode templates, attach the signatures and verify the installed result.
[CmdletBinding()]
param(
    [Parameter(Mandatory)][ValidateSet('Prepare', 'Package', 'Verify')][string]$Mode,
    [Parameter(Mandatory)][ValidatePattern('^\d+\.\d+\.\d+(?:-[A-Za-z0-9.-]+)?(?:\+[A-Za-z0-9.-]+)?$')][string]$Version,
    [ValidatePattern('\A[A-Fa-f0-9]{64}\z')][string]$CertificateSha256
)

$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'authenticode_files.ps1')
. (Join-Path $PSScriptRoot 'queue_release_certificate.ps1')
# ISCC intentionally returns 2 when it emits the external signing template. Inspect every native exit code ourselves.
$PSNativeCommandUseErrorActionPreference = $false
$root = Split-Path -Parent $PSScriptRoot
$target = Join-Path $root 'target'
$release = Join-Path $target 'release'
$stage = Join-Path $target 'stage'
$templateDir = Join-Path $target 'signing-template'
$installerDir = Join-Path $target 'installer'
$installerName = "tmr-$Version-setup.exe"
$inputApp = Join-Path $target 'input-app'
$signedApp = Join-Path $target 'signed-app'
$inputSetup = Join-Path $target 'input-setup'
$signedSetup = Join-Path $target 'signed-setup/setup.exe'
$certificateDir = Join-Path $target 'signing-certificate'
$leafPath = Join-Path $certificateDir 'public.cer'
$appNames = @('tmr.exe', 'uninstaller.exe')

function Get-Sha256([string]$File) {
    (Get-FileHash -LiteralPath $File -Algorithm SHA256).Hash.ToLowerInvariant()
}

function Assert-SameFile([string]$Left, [string]$Right) {
    if ((Get-Sha256 $Left) -ne (Get-Sha256 $Right)) {
        throw "File contents differ: $Left and $Right"
    }
}

function Assert-BuildArtifacts($Manifest) {
    foreach ($name in 'tmr.exe', 'tmr.pdb') {
        $file = Get-Item -LiteralPath (Join-Path $release $name)
        $record = $Manifest.artifacts[$name]
        if ($record.sha256 -ne (Get-Sha256 $file.FullName) -or $record.bytes -ne $file.Length) {
            throw "$name differs from the hash or size in its build manifest."
        }
    }
}

function Install-Inno([string]$WorkDir) {
    # 7.1.0's setup-data format is supported by release.yml's pinned version of Komac.
    $uri = 'https://github.com/jrsoftware/issrc/releases/download/is-7_1_0/innosetup-7.1.0-x64.exe'
    $setup = Join-Path $WorkDir 'innosetup-7.1.0-x64.exe'
    Invoke-WebRequest -Uri $uri -OutFile $setup
    if ((Get-Sha256 $setup) -ne '0362a383ed217d4c4239b5933866dd96d3eb2102737da92f80f6057a4b40df2f') {
        throw 'The downloaded Inno Setup installer differs from the pinned 7.1.0 x64 release.'
    }
    $inno = Join-Path $WorkDir 'InnoSetup7'
    $argsInno = @('/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART', '/SP-', '/CURRENTUSER', '/PORTABLE=1', "/DIR=""$inno""")
    $process = Start-Process -FilePath $setup -ArgumentList $argsInno -WindowStyle Hidden -Wait -PassThru
    if ($process.ExitCode -ne 0) { throw "Inno Setup installation failed with exit code $($process.ExitCode)." }
    (Get-Item -LiteralPath (Join-Path $inno 'ISCC.exe')).FullName
}

function Get-SignTool {
    $pin = Get-Content -LiteralPath (Join-Path $PSScriptRoot 'windows_sdk.json') -Raw | ConvertFrom-Json
    $installedRoots = 'HKLM:\SOFTWARE\Microsoft\Windows Kits\Installed Roots'
    $relative = "bin/$($pin.directory_version)/x64/signtool.exe"
    $kitsRoot = Get-ItemPropertyValue -LiteralPath $installedRoots -Name KitsRoot10 -ErrorAction SilentlyContinue
    if (-not $kitsRoot -or -not (Test-Path -LiteralPath (Join-Path $kitsRoot $relative) -PathType Leaf)) {
        $sdk = Join-Path ([IO.Directory]::CreateTempSubdirectory('tmr-sdk-').FullName) 'winsdksetup.exe'
        Invoke-WebRequest -Uri $pin.installer_url -OutFile $sdk
        $source = Get-AuthenticodeSignature -LiteralPath $sdk
        if ((Get-Sha256 $sdk) -ne $pin.installer_sha256 -or $source.Status -ne 'Valid' -or
            $source.SignerCertificate.Subject -notmatch '(^|, )O=Microsoft Corporation(,|$)') {
            throw 'The downloaded Windows SDK installer failed the project pin or Microsoft signature check.'
        }
        $install = Start-Process -FilePath $sdk -ArgumentList '/quiet /norestart /features OptionId.SigningTools' -WindowStyle Hidden -Wait -PassThru
        if ($install.ExitCode -notin 0, 3010) { throw "SDK signing tools install failed with exit code $($install.ExitCode)." }
        $kitsRoot = Get-ItemPropertyValue -LiteralPath $installedRoots -Name KitsRoot10
    }
    $file = Join-Path $kitsRoot $relative
    $toolSignature = Get-AuthenticodeSignature -LiteralPath $file
    if ($toolSignature.Status -ne 'Valid' -or $toolSignature.SignerCertificate.Subject -notmatch '(^|, )O=Microsoft Corporation(,|$)') {
        throw "Expected a Microsoft-signed SDK SignTool at $file."
    }
    $file
}

function Assert-SigningOnlyChange([string]$Original, [string]$Signed) {
    # Authenticode may change only CheckSum and the security directory and append zero alignment padding and WIN_CERTIFICATE.
    # Comparing all original bytes also covers overlays, including Inno's compressed installer data.
    [byte[]]$before = [IO.File]::ReadAllBytes($Original)
    [byte[]]$after = [IO.File]::ReadAllBytes($Signed)
    if ([BitConverter]::ToUInt16($before, 0) -ne 0x5a4d) { throw "Missing MZ header: $Original" }
    $pe = [BitConverter]::ToInt32($before, 0x3c)
    $optional = $pe + 24
    if ($pe -lt 0x40 -or [BitConverter]::ToUInt32($before, $pe) -ne 0x4550 -or
        [BitConverter]::ToUInt16($before, $pe + 4) -ne 0x8664 -or [BitConverter]::ToUInt16($before, $optional) -ne 0x20b -or
        [BitConverter]::ToUInt16($before, $pe + 20) -lt 152 -or [BitConverter]::ToUInt32($before, $optional + 108) -lt 5) {
        throw "Expected an x64 PE32+ file with a certificate directory: $Original"
    }
    $checksum = $optional + 64
    $security = $optional + 112 + 4 * 8
    if ([BitConverter]::ToUInt64($before, $security) -ne 0) { throw "Expected unsigned input: $Original" }
    $start = [BitConverter]::ToUInt32($after, $security)
    $size = [BitConverter]::ToUInt32($after, $security + 4)
    $alignedSize = ($before.LongLength + 7) -band -8L
    if ($start -ne $alignedSize -or $size -lt 8 -or ([long]$start + $size) -ne $after.LongLength) {
        throw "Unexpected Authenticode directory or file length in $Signed."
    }
    for ($i = $before.Length; $i -lt $start; $i++) {
        if ($after[$i] -ne 0) { throw "Unexpected pre-signature padding in $Signed." }
    }
    [Array]::Copy($before, $checksum, $after, $checksum, 4)
    [Array]::Copy($before, $security, $after, $security, 8)
    $hash = [Security.Cryptography.SHA256]::Create()
    try {
        if ([Convert]::ToHexString($hash.ComputeHash($before)) -ne [Convert]::ToHexString($hash.ComputeHash($after, 0, $before.Length))) {
            throw "The signing result contains changes to the original PE: $Signed"
        }
    } finally {
        $hash.Dispose()
    }
}

function Assert-TrustedSignature([string]$File) {
    & $signTool verify /pa /all /tw $File
    if ($LASTEXITCODE -ne 0) { throw "SignTool verification failed or warned for $File (exit $LASTEXITCODE)." }
    $signature = Get-AuthenticodeSignature -LiteralPath $File
    $hashAlgorithm = [Security.Cryptography.HashAlgorithmName]::SHA256
    if ($signature.SignatureType -ne 'Authenticode' -or $signature.Status -ne 'Valid' -or
        $signature.SignerCertificate.GetCertHashString($hashAlgorithm) -ne $CertificateSha256 -or -not $signature.TimeStamperCertificate) {
        throw "Expected a valid, timestamped Authenticode signature from certificate SHA-256 $CertificateSha256 on $File."
    }
    # /tw requires a timestamp but accepts the older Authenticode countersignature too. Read the embedded RFC 3161 token
    # and its message-imprint algorithm after Windows has verified both chains.
    $stream = [IO.File]::OpenRead($File)
    $peReader = [Reflection.PortableExecutable.PEReader]::new($stream)
    try {
        $directory = $peReader.PEHeaders.PEHeader.CertificateTableDirectory
        $stream.Position = $directory.RelativeVirtualAddress
        $binary = [IO.BinaryReader]::new($stream)
        $length = $binary.ReadUInt32()
        if ($length -lt 8 -or (([long]$length + 7) -band -8L) -ne $directory.Size -or
            $binary.ReadUInt16() -ne 0x200 -or $binary.ReadUInt16() -ne 2) {
            throw "Expected one embedded PKCS#7 certificate record on $File."
        }
        $cms = [Security.Cryptography.Pkcs.SignedCms]::new()
        $cms.Decode($binary.ReadBytes($length - 8))
    } finally {
        $peReader.Dispose()
        $stream.Dispose()
    }
    $sha256 = '2.16.840.1.101.3.4.2.1'
    $info = $cms.SignerInfos[0]
    $timestamps = @($info.UnsignedAttributes | Where-Object { $_.Oid.Value -eq '1.3.6.1.4.1.311.3.3.1' })
    $token = $null
    $consumed = 0
    if ($cms.SignerInfos.Count -ne 1 -or $info.Certificate.GetCertHashString($hashAlgorithm) -ne $CertificateSha256 -or
        $info.DigestAlgorithm.Value -ne $sha256 -or
        $timestamps.Count -ne 1 -or $timestamps[0].Values.Count -ne 1 -or
        -not [Security.Cryptography.Pkcs.Rfc3161TimestampToken]::TryDecode($timestamps[0].Values[0].RawData, [ref]$token, [ref]$consumed) -or
        $consumed -ne $timestamps[0].Values[0].RawData.Length -or $token.TokenInfo.HashAlgorithmId.Value -ne $sha256) {
        throw "Expected one SHA-256 signature with an RFC 3161 SHA-256 timestamp on $File."
    }
}

function Get-Template([string]$Directory) {
    $templates = @(Get-ChildItem -LiteralPath $Directory -File -Force)
    if ($templates.Count -ne 1 -or $templates[0].Name -cnotmatch '^uninst-7\.1\.0-[0-9a-fA-F]{10}\.e64$') {
        throw "Expected exactly one 7.1.0 x64 Inno uninstaller template in $Directory."
    }
    $templates[0]
}

function Copy-AppSigningInputs([IO.FileInfo]$Template) {
    [void][IO.Directory]::CreateDirectory($inputApp)
    Copy-Item -LiteralPath (Join-Path $release 'tmr.exe') -Destination $inputApp -Force
    Copy-Item -LiteralPath $Template.FullName -Destination (Join-Path $inputApp 'uninstaller.exe') -Force
}

function Invoke-Inno([string]$Compiler, [string]$Templates, [string]$Output, [switch]$Prepare) {
    $arguments = @('--no-ide-signtools', "/DAppVersion=$Version", "/DStage=$stage", "/DUninstallerTemplates=$Templates",
        "/O$Output", (Join-Path $root 'dist/tmr.iss'))
    $messages = & $Compiler @arguments 2>&1
    $code = $LASTEXITCODE
    $log = $messages -join [Environment]::NewLine
    Write-Host $log
    if ($Prepare) {
        if ($code -ne 2 -or $log -notmatch 'Signed uninstaller mode is enabled\. Using an external code-signing tool, please attach your digital signature') {
            throw "The first Inno pass did not request the external uninstaller signature (exit $code)."
        }
        $template = Get-Template $Templates
        if (-not $log.Contains($template.FullName, [StringComparison]::OrdinalIgnoreCase) -or
            $log -notmatch 'and compile again' -or (Test-Path -LiteralPath (Join-Path $Output $installerName))) {
            throw 'Unexpected result from the Inno external-signature preparation pass.'
        }
    } elseif ($code -ne 0) {
        throw "Inno Setup compilation failed with exit code $code."
    }
}

$manifestPath = Join-Path $release 'tmr.build.json'
$manifest = Get-Content -LiteralPath $manifestPath -Raw | ConvertFrom-Json -AsHashtable -DateKind String
Assert-BuildArtifacts $manifest
if ($Mode -ne 'Prepare' -and !$CertificateSha256) { throw 'Package and Verify require the approved SHA-256 certificate fingerprint.' }
if ($Mode -eq 'Prepare') {
    Save-QueueReleaseCertificate $env:SIGNING_CERTIFICATE_REPOSITORY $certificateDir
} elseif ((Get-FileHash -LiteralPath $leafPath -Algorithm SHA256).Hash -ne $CertificateSha256) {
    throw 'The public certificate retained by this build does not match the approved signer.'
}
$signTool = Get-SignTool
if ($Mode -in 'Prepare', 'Package') {
    $work = [IO.Directory]::CreateTempSubdirectory('tmr-package-').FullName
    $compiler = Install-Inno $work
    $templates = [IO.Directory]::CreateDirectory((Join-Path $work 'templates')).FullName
    $output = [IO.Directory]::CreateDirectory((Join-Path $work 'output')).FullName
}

switch ($Mode) {
    'Prepare' {
        Invoke-Inno $compiler $templates $output -Prepare
        $template = Get-Template $templates
        [void][IO.Directory]::CreateDirectory($templateDir)
        Copy-Item -LiteralPath $template.FullName -Destination $templateDir
        $null = Get-Template $templateDir
        Copy-AppSigningInputs $template
        New-ReleaseSigningTemplates -SignTool $signTool -Names $appNames -Originals $inputApp -Templates (Join-Path $target 'request-app') -Certificate $leafPath
    }
    'Package' {
        $template = Get-Template $templateDir
        Copy-AppSigningInputs $template
        Complete-ReleaseSigningBatch -SignTool $signTool -Names $appNames -Originals $inputApp -Templates (Join-Path $target 'request-app') `
            -Signatures (Join-Path $target 'signatures-app') -Destination $signedApp -Certificate $leafPath -CertificateSha256 $CertificateSha256
        foreach ($name in $appNames) {
            $signed = Join-Path $signedApp $name
            Assert-SigningOnlyChange (Join-Path $inputApp $name) $signed
            Assert-TrustedSignature $signed
        }
        Copy-Item -LiteralPath (Join-Path $signedApp 'uninstaller.exe') -Destination (Join-Path $templates $template.Name)
        $signedExe = Get-Item -LiteralPath (Join-Path $signedApp 'tmr.exe')
        $manifest['unsigned_tmr_exe'] = $manifest.artifacts['tmr.exe']
        $manifest.artifacts['tmr.exe'] = [ordered]@{ sha256 = Get-Sha256 $signedExe.FullName; bytes = $signedExe.Length }
        $manifest | ConvertTo-Json -Depth 100 | Set-Content -LiteralPath (Join-Path $stage 'tmr.build.json') -Encoding utf8NoBOM
        Copy-Item -LiteralPath $signedExe.FullName -Destination $stage -Force
        Invoke-Inno $compiler $templates $output
        [void][IO.Directory]::CreateDirectory($inputSetup)
        Copy-Item -LiteralPath (Join-Path $output $installerName) -Destination (Join-Path $inputSetup 'setup.exe')
        New-ReleaseSigningTemplates -SignTool $signTool -Names @('setup.exe') -Originals $inputSetup -Templates (Join-Path $target 'request-setup') -Certificate $leafPath
        Copy-Item -LiteralPath (Join-Path $stage 'tmr.exe'), (Join-Path $stage 'tmr.build.json') -Destination $release -Force
    }
    'Verify' {
        Complete-ReleaseSigningBatch -SignTool $signTool -Names @('setup.exe') -Originals $inputSetup -Templates (Join-Path $target 'request-setup') `
            -Signatures (Join-Path $target 'signatures-setup') -Destination (Split-Path -Parent $signedSetup) -Certificate $leafPath -CertificateSha256 $CertificateSha256
        Assert-SigningOnlyChange (Join-Path $inputSetup 'setup.exe') $signedSetup
        Assert-TrustedSignature $signedSetup
        $originalApp = Get-Item -LiteralPath (Join-Path $inputApp 'tmr.exe')
        if ($manifest.unsigned_tmr_exe.sha256 -ne (Get-Sha256 $originalApp.FullName) -or
            $manifest.unsigned_tmr_exe.bytes -ne $originalApp.Length) {
            throw 'The release manifest does not identify the original unsigned executable.'
        }
        Assert-SigningOnlyChange $originalApp.FullName (Join-Path $release 'tmr.exe')
        Assert-TrustedSignature (Join-Path $release 'tmr.exe')
        Assert-SigningOnlyChange (Join-Path $inputApp 'uninstaller.exe') (Join-Path $signedApp 'uninstaller.exe')
        $installDir = Join-Path ([IO.Directory]::CreateTempSubdirectory('tmr-installed-').FullName) 'TMR'
        $installArgs = @('/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART', '/SP-', '/CURRENTUSER', '/TASKS=""', "/DIR=""$installDir""")
        $installed = Start-Process -FilePath $signedSetup -ArgumentList $installArgs -WindowStyle Hidden -Wait -PassThru
        if ($installed.ExitCode -ne 0) { throw "The verified installer exited with code $($installed.ExitCode)." }
        foreach ($name in 'tmr.exe', 'tmr.build.json') { Assert-SameFile (Join-Path $release $name) (Join-Path $installDir $name) }
        $uninstallers = @(Get-ChildItem -LiteralPath $installDir -File -Filter 'unins???.exe')
        if ($uninstallers.Count -ne 1) { throw 'The installed payload did not contain exactly one Inno uninstaller.' }
        Assert-SameFile (Join-Path $signedApp 'uninstaller.exe') $uninstallers[0].FullName
        Assert-TrustedSignature $uninstallers[0].FullName
        [void][IO.Directory]::CreateDirectory($installerDir)
        Copy-Item -LiteralPath $signedSetup -Destination (Join-Path $installerDir $installerName) -Force
    }
}
# GitHub's pwsh wrapper forwards the last native exit code. A validated external-signing preparation intentionally returns 2 from ISCC.
exit 0
