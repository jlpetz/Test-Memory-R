<#
Select the same serviced Windows SDK, MSVC toolset and linker locally and in CI. -InstallSdk and -InstallMsvc provision missing tools.
-Output writes the selected environment for build_release.py; -GitHub exports it to subsequent job steps.
Both fixed-version Microsoft installers are verified by SHA-256 and Authenticode signature.
Only named build variables are exported; never dump the process environment (CI can contain credentials).
#>
param([string]$Output, [switch]$InstallSdk, [switch]$InstallMsvc, [switch]$GitHub)
$ErrorActionPreference = 'Stop'
# A PowerShell 7 parent can pass its PSModulePath to Windows PowerShell. Load the host's own modules.
Import-Module (Join-Path $PSHOME 'Modules\Microsoft.PowerShell.Utility\Microsoft.PowerShell.Utility.psd1')
Import-Module (Join-Path $PSHOME 'Modules\Microsoft.PowerShell.Security\Microsoft.PowerShell.Security.psd1')
$sdk = Get-Content -LiteralPath (Join-Path $PSScriptRoot 'windows_sdk.json') -Raw | ConvertFrom-Json
$msvc = $sdk.msvc
$rcRelative = "bin\$($sdk.directory_version)\x64\rc.exe"
$linkerRelative = "VC\Tools\MSVC\$($msvc.toolset_version)\bin\Hostx64\x64\link.exe"

function Find-SdkRoot {
    $root = Get-ItemPropertyValue -LiteralPath 'HKLM:\SOFTWARE\Microsoft\Windows Kits\Installed Roots' -Name KitsRoot10 -ErrorAction SilentlyContinue
    if (-not $root) { return }
    $compiler = Get-Item -LiteralPath (Join-Path $root $rcRelative) -ErrorAction SilentlyContinue
    if ($compiler -and $compiler.VersionInfo.FileVersion.Split(' ')[0] -eq $sdk.file_version -and
        (Test-Path -LiteralPath (Join-Path $root "Lib\$($sdk.directory_version)\um\x64\kernel32.lib")) -and
        (Test-Path -LiteralPath (Join-Path $root "Lib\$($sdk.directory_version)\ucrt\x64\ucrt.lib"))) {
        return $root
    }
}

function Install-PinnedTool($pin, [string[]]$arguments) {
    $download = Join-Path ([IO.Path]::GetTempPath()) ("tmr-installer-" + [guid]::NewGuid().ToString('N') + '.exe')
    try {
        Invoke-WebRequest -UseBasicParsing -Uri $pin.installer_url -OutFile $download
        if ((Get-FileHash -LiteralPath $download -Algorithm SHA256).Hash -ne $pin.installer_sha256) {
            throw 'Installer checksum does not match tools/windows_sdk.json.'
        }
        $signature = Get-AuthenticodeSignature -LiteralPath $download
        if ($signature.Status -ne 'Valid' -or $signature.SignerCertificate.Subject -notmatch '(^|, )O=Microsoft Corporation(,|$)') {
            throw 'The installer does not have a valid Microsoft signature.'
        }
        $installed = Start-Process -FilePath $download -ArgumentList $arguments -WindowStyle Hidden -Wait -PassThru
        if ($installed.ExitCode -notin 0, 3010) { throw "Installation failed (exit $($installed.ExitCode)). See doc/dev_setup.md." }
    } finally {
        if (Test-Path -LiteralPath $download) { Remove-Item -LiteralPath $download }
    }
}

function Find-PinnedVisualStudio {
    $vswhere = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio\Installer\vswhere.exe'
    if (-not (Test-Path -LiteralPath $vswhere)) { return }
    $installations = & $vswhere -sort -products '*' -format json | ConvertFrom-Json
    if ($LASTEXITCODE -ne 0) { throw 'Visual Studio installations could not be queried.' }
    foreach ($candidate in $installations) {
        $file = Get-Item -LiteralPath (Join-Path $candidate.installationPath $linkerRelative) -ErrorAction SilentlyContinue
        if ($file -and $file.VersionInfo.FileVersion -eq $msvc.linker_version -and
            (Get-FileHash -LiteralPath $file.FullName -Algorithm SHA256).Hash -eq $msvc.linker_sha256) {
            return $candidate
        }
    }
}

$vs = Find-PinnedVisualStudio
if (-not $vs -and $InstallMsvc) {
    Install-PinnedTool $msvc @('--quiet', '--wait', '--norestart', '--add', 'Microsoft.VisualStudio.Workload.VCTools',
        '--add', $msvc.component_id)
    $vs = Find-PinnedVisualStudio
}
if (-not $vs) {
    throw "MSVC $($msvc.toolset_version) with x64 link.exe $($msvc.linker_version) is required. Use -InstallMsvc elevated. See doc/dev_setup.md."
}
$linker = Join-Path $vs.installationPath $linkerRelative
$kits = Find-SdkRoot
if (-not $kits -and $InstallSdk) {
    Install-PinnedTool $sdk @('/quiet', '/norestart')
    $kits = Find-SdkRoot
}
if (-not $kits) { throw "Windows SDK $($sdk.file_version) is required. Use -InstallSdk elevated. See doc/dev_setup.md." }
$rc = Join-Path $kits $rcRelative

Import-Module (Join-Path $vs.installationPath 'Common7\Tools\Microsoft.VisualStudio.DevShell.dll')
Enter-VsDevShell -VsInstallPath $vs.installationPath -SkipAutomaticLocation `
    -DevCmdArguments "-arch=x64 -host_arch=x64 -vcvars_ver=$($msvc.toolset_version) -winsdk=$($sdk.directory_version)" | Out-Null
if ($env:WindowsSDKVersion.TrimEnd('\') -ne $sdk.directory_version) { throw 'Visual Studio selected the wrong SDK.' }
if ($env:VCToolsVersion -ne $msvc.toolset_version -or
    (Get-Command link.exe -CommandType Application | Select-Object -First 1).Source -ne $linker) {
    throw 'Visual Studio selected a different MSVC toolset or linker from the pin.'
}
$libPaths = @($env:LIB.Split(';') | Where-Object { $_ } | ForEach-Object { [IO.Path]::GetFullPath($_).TrimEnd('\') })
foreach ($part in 'um', 'ucrt') {
    $requiredLib = [IO.Path]::GetFullPath((Join-Path $kits "Lib\$($sdk.directory_version)\$part\x64")).TrimEnd('\')
    if ($requiredLib -notin $libPaths) { throw "The selected LIB path does not contain $requiredLib." }
}

$env:CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_LINKER = $linker
$names = @('Path', 'LIB', 'LIBPATH', 'INCLUDE', 'VSINSTALLDIR', 'VCINSTALLDIR', 'VCToolsInstallDir', 'VCToolsVersion',
    'WindowsSdkDir', 'WindowsSDKVersion', 'WindowsSdkBinPath', 'WindowsSdkVerBinPath', 'UniversalCRTSdkDir', 'UCRTVersion',
    'VSCMD_ARG_TGT_ARCH', 'VSCMD_ARG_HOST_ARCH', 'CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_LINKER')
# Cargo fingerprints the target-wide linker. Keep pinned intermediates apart from a plain shell's, including build scripts and proc macros.
$cache = "{workspace-root}/target/ci-build/$($sdk.file_version)-$($msvc.linker_sha256.Substring(0, 12))"
$selected = [ordered]@{ CARGO_BUILD_BUILD_DIR = $cache }
foreach ($name in $names) {
    $value = [Environment]::GetEnvironmentVariable($name)
    if ($null -ne $value) { $selected[$name] = $value }
}

function FileRecord([string]$path) {
    $file = Get-Item -LiteralPath $path
    return [ordered]@{ path = $file.FullName; version = $file.VersionInfo.FileVersion;
        sha256 = (Get-FileHash -LiteralPath $path -Algorithm SHA256).Hash.ToLowerInvariant() }
}
$native = [ordered]@{
    visual_studio = [ordered]@{ version = $vs.installationVersion; path = $vs.installationPath }
    linker = (FileRecord $linker)
    msvc_version = $env:VCToolsVersion
    sdk = [ordered]@{ directory_version = $sdk.directory_version; file_version = $sdk.file_version; resource_compiler = (FileRecord $rc) }
    libraries = @(
        (FileRecord (Join-Path $env:VCToolsInstallDir 'lib\x64\delayimp.lib')),
        (FileRecord (Join-Path $env:VCToolsInstallDir 'lib\x64\msvcrt.lib')),
        (FileRecord (Join-Path $kits "Lib\$($sdk.directory_version)\um\x64\kernel32.lib")),
        (FileRecord (Join-Path $kits "Lib\$($sdk.directory_version)\ucrt\x64\ucrt.lib"))
    )
    library_search_paths = $libPaths
}
if ($Output) {
    $json = [ordered]@{ native = $native; environment = $selected } | ConvertTo-Json -Depth 8
    [IO.File]::WriteAllText($Output, $json, (New-Object Text.UTF8Encoding($false)))
}
if ($GitHub) {
    . (Join-Path $PSScriptRoot 'github_environment.ps1')
    Export-GitHubBuildEnvironment -Environment $selected -EnvironmentFile $env:GITHUB_ENV -PathFile $env:GITHUB_PATH
}
Write-Host "Build tools: MSVC $($env:VCToolsVersion), Windows SDK $($sdk.file_version) ($($sdk.directory_version))"
