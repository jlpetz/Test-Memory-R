# Compile without opening a window, then stage only the files the dedicated local test account needs.
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string] $TestAccount,
    [Parameter(Mandatory)][string] $BundleDirectory
)
$ErrorActionPreference = 'Stop'
$repo = Split-Path -Parent $PSScriptRoot
$account = [Security.Principal.NTAccount]::new($TestAccount)
$sid = $account.Translate([Security.Principal.SecurityIdentifier])
$user = Get-LocalUser -SID $sid
$preparer = [Security.Principal.WindowsIdentity]::GetCurrent().User
if (!$user.Enabled -or $sid -eq $preparer) { throw 'Choose an enabled local test account other than your development account.' }
. (Join-Path $PSScriptRoot 'gui_test_bundle_acl.ps1')
$bundle = Resolve-GuiTestBundlePath $BundleDirectory
$parent = Split-Path -Parent $bundle
Assert-GuiTestStagingPath $parent
if (Test-Path -LiteralPath $bundle) { throw "Bundle destination already exists: $bundle" }

Push-Location -LiteralPath $repo
try {
    $build = & cargo +nightly test --locked -p test-memory-r-gui --lib --no-run --message-format=json-render-diagnostics
    if ($LASTEXITCODE) { throw "Cargo fixture build failed ($LASTEXITCODE)." }
    $exe = @($build | ForEach-Object {
        $message = $_ | ConvertFrom-Json
        if ($message.reason -eq 'compiler-artifact' -and $message.target.name -eq 'tmr_gui' -and $message.executable) {
            (Get-Item -LiteralPath $message.executable).FullName
        }
    })
    if ($exe.Count -ne 1) { throw 'Cargo did not identify exactly one GUI test executable.' }
    $commit = & git rev-parse HEAD
    if ($LASTEXITCODE) { throw 'Could not read the checkout revision.' }
    $changes = & git status --porcelain
    if ($LASTEXITCODE) { throw 'Could not read the checkout status.' }
} finally {
    Pop-Location
}
# Refuse an existing folder even if another preparation created it during compilation.
Assert-GuiTestStagingPath $parent
$bundleAcl = [Security.AccessControl.DirectorySecurity]::new()
$bundleAcl.SetAccessRuleProtection($true, $false)
foreach ($writer in @('S-1-5-18', 'S-1-5-32-544', $preparer.Value)) {
    $identity = [Security.Principal.SecurityIdentifier]::new($writer)
    $bundleAcl.AddAccessRule([Security.AccessControl.FileSystemAccessRule]::new(
        $identity, 'FullControl', 'ContainerInherit, ObjectInherit', 'None', 'Allow'))
}
$bundleAcl.AddAccessRule([Security.AccessControl.FileSystemAccessRule]::new(
    $sid, 'ReadAndExecute', 'ContainerInherit, ObjectInherit', 'None', 'Allow'))
# Create the directory and its protected DACL together. An existing directory must fail, including one created during the build.
if (!('TmrGuiStaging' -as [type])) {
Add-Type -TypeDefinition @'
using System;
using System.ComponentModel;
using System.Runtime.InteropServices;
public static class TmrGuiStaging {
    [StructLayout(LayoutKind.Sequential)]
    struct SecurityAttributes { public int size; public IntPtr descriptor; public int inherit; }
    [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
    static extern bool CreateDirectory(string path, ref SecurityAttributes attributes);
    public static void Create(string path, byte[] descriptor) {
        var pinned = GCHandle.Alloc(descriptor, GCHandleType.Pinned);
        try {
            var attributes = new SecurityAttributes { size = Marshal.SizeOf(typeof(SecurityAttributes)), descriptor = pinned.AddrOfPinnedObject() };
            if (!CreateDirectory(path, ref attributes)) throw new Win32Exception();
        } finally { pinned.Free(); }
    }
}
'@
}
[TmrGuiStaging]::Create($bundle, $bundleAcl.GetSecurityDescriptorBinaryForm())
Assert-GuiTestBundleItem (Get-Item -LiteralPath $bundle)
$dirs = @('tools', 'dist\configs')
foreach ($dir in $dirs) { $null = [IO.Directory]::CreateDirectory((Join-Path $bundle $dir)) }
Copy-Item -LiteralPath $exe[0] -Destination (Join-Path $bundle 'tmr-gui-tests.exe')
Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'run_gui_test_session.ps1') -Destination $bundle
foreach ($file in @('tools\test_reactor_ui.ps1', 'tools\capture_readme_gallery.ps1', 'dist\configs\access_geometry.json')) {
    Copy-Item -LiteralPath (Join-Path $repo $file) -Destination (Join-Path $bundle $file)
}
$runAs = $sid.Translate([Security.Principal.NTAccount]).Value
$manifest = [ordered]@{
    schema = 1
    commit = $commit
    dirty = [bool]$changes
    testAccount = $runAs
    testSid = $sid.Value
    preparedBySid = $preparer.Value
}
# Publish the manifest last. A partially copied kit cannot be run.
[IO.File]::WriteAllText((Join-Path $bundle 'bundle.json'), ($manifest | ConvertTo-Json))
Write-Output "Prepared $bundle for $runAs at $commit."
