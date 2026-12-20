# Trust only the staging root provisioned by the administrator and its checked descendants.
function Resolve-GuiTestBundlePath([string] $Directory) {
    $staging = Join-Path ([Environment]::GetFolderPath('CommonApplicationData')) 'TMR GUI Tests'
    $resolved = [IO.Path]::GetFullPath($Directory).TrimEnd('\')
    if (!$resolved.StartsWith("$staging\", [StringComparison]::OrdinalIgnoreCase)) { throw "Stage the bundle beneath $staging." }
    foreach ($part in $resolved.Substring($staging.Length + 1).Split('\')) {
        if (!$part -or $part.Contains(':') -or $part -match '[ .]$') { throw "Invalid staging path component: $part" }
    }
    $resolved
}

function Assert-GuiTestBundleItem($Item, [switch] $MachineOwned) {
    if ($Item.Attributes -band [IO.FileAttributes]::ReparsePoint) { throw "Staging cannot contain links: $($Item.FullName)" }
    $acl = Get-Acl -LiteralPath $Item.FullName
    $trusted = @('S-1-5-18', 'S-1-5-32-544')
    if (!$MachineOwned) { $trusted += [Security.Principal.WindowsIdentity]::GetCurrent().User.Value }
    if ($acl.GetOwner([Security.Principal.SecurityIdentifier]).Value -notin $trusted) { throw "Untrusted staging owner: $($Item.FullName)" }
    $writes = [int][Security.AccessControl.FileSystemRights]'Write, Delete, DeleteSubdirectoriesAndFiles, ChangePermissions, TakeOwnership'
    # GenericWrite and GenericAll can appear on explicit ACEs.
    $writes = $writes -bor 0x50000000
    foreach ($rule in $acl.GetAccessRules($true, $true, [Security.Principal.SecurityIdentifier])) {
        if ($rule.AccessControlType -eq 'Allow' -and !($rule.PropagationFlags -band [Security.AccessControl.PropagationFlags]::InheritOnly) -and
            $rule.IdentityReference.Value -notin $trusted -and ([int]$rule.FileSystemRights -band $writes)) {
            throw "Staging is writable by $($rule.IdentityReference) at $($Item.FullName)."
        }
    }
    $raw = [Security.AccessControl.RawSecurityDescriptor]::new($acl.GetSecurityDescriptorBinaryForm(), 0)
    if (!$raw.DiscretionaryAcl) { throw "Staging needs an explicit access control list: $($Item.FullName)" }
}

function Assert-GuiTestStagingPath([string] $Directory) {
    $root = Join-Path ([Environment]::GetFolderPath('CommonApplicationData')) 'TMR GUI Tests'
    $path = $root
    Assert-GuiTestBundleItem (Get-Item -LiteralPath $path -Force -ErrorAction Stop)
    if (![string]::Equals($path, $Directory, [StringComparison]::OrdinalIgnoreCase)) {
        $resolved = Resolve-GuiTestBundlePath $Directory
        foreach ($component in $resolved.Substring($root.Length + 1).Split('\')) {
            $path = Join-Path $path $component
            Assert-GuiTestBundleItem (Get-Item -LiteralPath $path -Force -ErrorAction Stop)
        }
    }
}
