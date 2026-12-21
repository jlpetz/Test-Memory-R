# Embedded in the executable. File paths are data supplied through the process environment.
$ErrorActionPreference = 'Stop'
# Only the Rust test build passes a counter origin through its cleared child environment.
function Write-TimingMark([string]$phase) {
    if ($env:TMR_BUNDLE_TIMING_ORIGIN) {
        $ticks = [Diagnostics.Stopwatch]::GetTimestamp() - [long]$env:TMR_BUNDLE_TIMING_ORIGIN
        $ms = [Math]::Round($ticks * 1000.0 / [Diagnostics.Stopwatch]::Frequency)
        [Console]::Out.WriteLine("$phase $ms")
    }
}
Write-TimingMark 'script entry'
try {
    Add-Type -AssemblyName System.IO.Compression
    Write-TimingMark 'assembly loaded'
    $utf8 = [Text.UTF8Encoding]::new($false, $true)
    [Console]::OutputEncoding = $utf8
    $stage = $env:TMR_BUNDLE_STAGE
    $names = [ordered]@{ result = 'run.json'; log = 'run.log'; recording = 'run.live.jsonl'; calibration = 'calibration.json' }
    $limits = @{ 'manifest.json' = 64KB; 'run.json' = 64MB; 'run.log' = 64MB; 'run.live.jsonl' = 1GB; 'calibration.json' = 32MB }

    function Get-Digest($file) {
        $stream = [IO.File]::OpenRead($file)
        $hash = [Security.Cryptography.SHA256]::Create()
        try { return [BitConverter]::ToString($hash.ComputeHash($stream)).Replace('-', '').ToLowerInvariant() }
        finally { $hash.Dispose(); $stream.Dispose() }
    }

    function Assert-DirectorySize($file) {
        # The writer emits a regular, single-disk ZIP without an archive comment. Bound the central directory
        # before ZipArchive materialises its entries, including for a small payload with millions of empty names.
        if ($file.Length -lt 22 -or $file.Length -gt (1GB + 2MB)) { throw 'Invalid ZIP size.' }
        $null = $file.Seek(-22, [IO.SeekOrigin]::End)
        $reader = [IO.BinaryReader]::new($file, $utf8, $true)
        try {
            if ($reader.ReadUInt32() -ne 0x06054b50 -or $reader.ReadUInt32() -ne 0) { throw 'Expected a single-disk TMR run ZIP.' }
            $count = $reader.ReadUInt16()
            if ($count -lt 2 -or $count -gt 5 -or $reader.ReadUInt16() -ne $count) { throw 'Unexpected number of ZIP members.' }
            $size = $reader.ReadUInt32()
            $start = $reader.ReadUInt32()
            if ($size -gt 64KB -or ([long]$start + $size + 22) -ne $file.Length -or $reader.ReadUInt16() -ne 0) {
                throw 'Invalid ZIP directory.'
            }
        } finally { $reader.Dispose() }
        $file.Position = 0
    }

    if ($env:TMR_BUNDLE_OP -eq 'write') {
        $artifacts = [ordered]@{}
        $total = 0L
        foreach ($role in $names.Keys) {
            $name = $names[$role]
            $path = [IO.Path]::Combine($stage, $name)
            if ([IO.File]::Exists($path)) {
                $length = [IO.FileInfo]::new($path).Length
                $total += $length
                if ($length -gt $limits[$name] -or $total -gt 1GB) { throw 'Run files exceed the bundle size limit.' }
                $artifacts[$role] = [ordered]@{ file = $name; sha256 = (Get-Digest $path) }
            }
        }
        $manifest = [ordered]@{ format = 'tmr.run-bundle'; version = 1; run_id = $env:TMR_BUNDLE_ID
            sanitized = ($env:TMR_BUNDLE_SANITIZED -eq '1'); artifacts = $artifacts }
        [IO.File]::WriteAllText([IO.Path]::Combine($stage, 'manifest.json'), ($manifest | ConvertTo-Json -Depth 5 -Compress), $utf8)
        Write-TimingMark 'hashes and manifest written'
        $file = [IO.File]::Open($env:TMR_BUNDLE_ARCHIVE, [IO.FileMode]::CreateNew, [IO.FileAccess]::Write, [IO.FileShare]::None)
        try {
            $zip = [IO.Compression.ZipArchive]::new($file, [IO.Compression.ZipArchiveMode]::Create, $true)
            try {
                foreach ($name in (@('manifest.json') + @($artifacts.Values | ForEach-Object { $_.file }))) {
                    $source = [IO.File]::OpenRead([IO.Path]::Combine($stage, $name))
                    try {
                        $entry = $zip.CreateEntry($name, [IO.Compression.CompressionLevel]::Fastest).Open()
                        try { $source.CopyTo($entry) } finally { $entry.Dispose() }
                    } finally { $source.Dispose() }
                }
            } finally { $zip.Dispose() }
        } finally { $file.Dispose() }
    } else {
        $file = [IO.File]::OpenRead($env:TMR_BUNDLE_ARCHIVE)
        try {
            Assert-DirectorySize $file
            $zip = [IO.Compression.ZipArchive]::new($file, [IO.Compression.ZipArchiveMode]::Read, $true)
            try {
                $seen = [Collections.Generic.HashSet[string]]::new([StringComparer]::Ordinal)
                $total = 0L
                $buffer = [byte[]]::new(64KB)
                foreach ($entry in $zip.Entries) {
                    $name = $entry.FullName
                    if ($name -cnotin $limits.Keys -or !$seen.Add($name)) { throw 'Unexpected or duplicate ZIP member.' }
                    $length = $entry.Length
                    $total += $length
                    if ($length -lt 1 -or $length -gt $limits[$name] -or $total -gt (1GB + 64KB)) { throw 'ZIP member exceeds its limit.' }
                    # Always create a plain local file. Archive attributes, symlinks and user-supplied extraction paths have no effect.
                    $out = [IO.File]::Open([IO.Path]::Combine($stage, $name), [IO.FileMode]::CreateNew)
                    try {
                        $src = $entry.Open()
                        try {
                            while (($read = $src.Read($buffer, 0, $buffer.Length)) -gt 0) {
                                if (($read + $out.Position) -gt $length) { throw 'ZIP member exceeds its declared size.' }
                                $out.Write($buffer, 0, $read)
                            }
                            if ($out.Position -ne $length) { throw 'Incomplete ZIP member.' }
                        } finally { $src.Dispose() }
                    } finally { $out.Dispose() }
                }
            } finally { $zip.Dispose() }
        } finally { $file.Dispose() }
        Write-TimingMark 'members extracted'
        if (!$seen.Contains('manifest.json') -or !$seen.Contains('run.json')) { throw 'Missing run manifest or result.' }
        $manifest = [IO.File]::ReadAllText([IO.Path]::Combine($stage, 'manifest.json'), $utf8) | ConvertFrom-Json
        if ($manifest.format -isnot [string] -or $manifest.format -cne 'tmr.run-bundle' -or
            ($manifest.version -isnot [int] -and $manifest.version -isnot [long]) -or $manifest.version -ne 1 -or
            $manifest.artifacts -isnot [pscustomobject] -or $manifest.run_id -isnot [string] -or
            $manifest.run_id.Length -lt 1 -or $manifest.run_id.Length -gt 128 -or $manifest.sanitized -isnot [bool]) {
            throw 'Unsupported run bundle manifest.'
        }
        foreach ($member in $manifest.artifacts.PSObject.Properties) {
            $name = $names[$member.Name]
            if ($member.Name -cnotin $names.Keys -or $member.Value.file -isnot [string] -or $member.Value.file -cne $name -or !$seen.Remove($name)) {
                throw 'The ZIP and its manifest list different run files.'
            }
            if ($member.Value.sha256 -isnot [string] -or $member.Value.sha256 -cne (Get-Digest ([IO.Path]::Combine($stage, $name)))) {
                throw "Damaged run bundle member: $name"
            }
        }
        if ($seen.Count -ne 1) { throw 'A ZIP member is missing from the manifest.' }
    }
} catch {
    [Console]::Error.WriteLine($_.Exception.Message)
    exit 1
} finally {
    Write-TimingMark 'script exit'
}
