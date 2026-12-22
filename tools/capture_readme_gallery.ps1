# Loaded by the native UI driver. The fixture owns its temporary result files, isolated TMR home and output directory.
if (!$env:TMR_GUI_GALLERY -or ![IO.Path]::IsPathRooted($env:TMR_GUI_GALLERY)) { throw 'Set an absolute TMR_GUI_GALLERY directory.' }
$readmeOut = $env:TMR_GUI_GALLERY
[void][IO.Directory]::CreateDirectory($readmeOut)
$galleryClock = [Diagnostics.Stopwatch]::StartNew()
$hwnd = [TmrFixtureLayout]::GetAncestor($hwnd, 2)
$work = [TmrFixtureLayout]::WorkArea($hwnd)
$scale = [TmrFixtureLayout]::GetDpiForWindow($hwnd) / 96.0
$presenter = $window.GetCurrentPattern([System.Windows.Automation.WindowPattern]::Pattern)
if ($presenter.Current.WindowVisualState -ne 'Normal') {
    $presenter.SetWindowVisualState('Normal')
    $null = Wait-For 'restored screenshot fixture' { $presenter.Current.WindowVisualState -eq 'Normal' }
}
$outer = [TmrFixtureLayout]::OuterBounds($hwnd)
$client = Client-Frame
$workWidth = $work.Right - $work.Left
$workHeight = $work.Bottom - $work.Top
$chromeWidth = $outer.Right - $outer.Left - $client.Width
$chromeHeight = $outer.Bottom - $outer.Top - $client.Height
$clientWidth = [int][Math]::Min(1000 * $scale, $workWidth - $chromeWidth)
$clientHeight = [int][Math]::Min(840 * $scale, $workHeight - $chromeHeight)
$maximize = $clientWidth -lt 720 * $scale -or $clientHeight -lt 680 * $scale
Write-Host "Gallery work area ${workWidth}x${workHeight}, scale $scale, window trim ${chromeWidth}x${chromeHeight}, requested client ${clientWidth}x${clientHeight}, maximize=$maximize"
if ($maximize) {
    # The normal window cannot shrink below its 720 x 680 DIP client minimum.
    $presenter.SetWindowVisualState('Maximized')
} else {
    [TmrFixtureLayout]::Move($hwnd, $work.Left, $work.Top)
    [TmrFixtureLayout]::ResizeClient($hwnd, $clientWidth, $clientHeight)
}
$viewport = Wait-For 'sized screenshot fixture within its monitor work area' {
    $frame = Client-Frame
    if ($frame.IsEmpty -or $frame.Width -le 0 -or $frame.Height -le 0 -or $frame.Left -lt $work.Left -or $frame.Top -lt $work.Top -or
        $frame.Right -gt $work.Right -or $frame.Bottom -gt $work.Bottom) { return }
    if ($maximize) {
        if ($presenter.Current.WindowVisualState -eq 'Maximized') { return $frame }
    } elseif ([Math]::Abs($frame.Width - $clientWidth) -le 1 -and [Math]::Abs($frame.Height - $clientHeight) -le 1) { return $frame }
}
Write-Host "Gallery uses client $viewport"

function Save-ReadmeWindow($name) {
    Add-Type -AssemblyName System.Drawing
    Initialize-ResultInput
    [TmrResultInput]::MovePointer($work.Right - 4, $work.Bottom - 4)
    Start-Sleep -Milliseconds 600
    Check-ResultWindow
    $frame = Client-Frame
    $image = [Drawing.Bitmap]::new([int]$frame.Width, [int]$frame.Height, [Drawing.Imaging.PixelFormat]::Format24bppRgb)
    try {
        $g = [Drawing.Graphics]::FromImage($image)
        try {
            $g.CopyFromScreen([int]$frame.X, [int]$frame.Y, 0, 0, $image.Size, [Drawing.CopyPixelOperation]::SourceCopy)
        } finally { $g.Dispose() }
        Check-ResultWindow
        $path = Join-Path $readmeOut $name
        $image.Save($path, [Drawing.Imaging.ImageFormat]::Png)
        Write-Host "Captured $name ($($image.Width) x $($image.Height))"
    } finally { $image.Dispose() }
}

function Set-ReadmeTheme($skin, $mode) {
    Choose-MainMenu 'Settings'
    Select-MainTab 'Appearance'
    Select-ComboItem (Id 'tmr-appearance-skin') $skin
    Select-ComboItem (Id 'tmr-appearance-display-mode') $mode
    Close-MainDialog
}

function Save-ReadmeResult($src, $name, [int]$index) {
    $r = Get-Content -Raw -Encoding UTF8 -LiteralPath $src | ConvertFrom-Json
    $ryzen = @('AMD Ryzen 7 5700X', 'AMD Ryzen 5 8600G')[$index - 1]
    $cores = @(8, 6)[$index - 1]
    $r.identity.machine = @{cpu_brand=$ryzen; cpu_vendor='AuthenticAMD'; physical_cores=$cores}
    $r.identity.machine_id = "demo-system-$index"
    $r.identity.memory_id = @('demo-ddr4', 'demo-ddr5')[$index - 1]
    $r.identity.system_uuid = $null
    $r.identity.memory_modules = @()
    $r.identity.memory_modules_reported = 2
    $r.identity.physical_cores = $cores
    $r.identity.logical_cores = 2 * $cores
    $r.identity.installed_memory_gib = 32
    $r.identity.os_visible_memory_gib = 32
    $r.identity.virtualized = $false
    $r.identity.hypervisor = $null
    $r.identity.memory_identity_is_physical = $true
    $r.metadata.filename = "$name.json"
    $r.metadata.start_time_utc = "2026-12-01 10:0$($index):00 UTC"
    $r.metadata.start_time_local = "2026-12-01 10:0$($index):00 +00:00"
    $r.metadata.run_id = "demo-$index"
    $verdict = if ($name -eq 'Stability') { 'failed' } else { 'passed' }
    $r.overall_stats | Add-Member -Force NoteProperty outcome 'completed'
    $r.overall_stats | Add-Member -Force NoteProperty status $verdict
    if ($name -eq 'Stability') {
        $r.overall_stats.total_errors = 2
    }
    $sizes = @{ L1 = 16KB; L2 = 512KB; L3 = 2MB; DRAMSmall = 128MB; DRAMFull = 512MB }
    foreach ($test in $r.run_config.tests) {
        if ($test.test -match '^Spd-(L[123]|DRAMSmall|DRAMFull)-') {
            $test | Add-Member -Force NoteProperty extent_bytes ([int]$sizes[$Matches[1]])
        }
    }
    if ($index -eq 2) {
        $dram = $r.overall_stats.perf.grid.tiers | Where-Object tier -eq 'Memory'
        $dram.read_mib_s = 66662
        $dram.write_mib_s = 64184
        $dram.copy_mib_s = 77859
    }
    $path = Join-Path ([IO.Path]::GetDirectoryName($src)) "$name.json"
    [IO.File]::WriteAllText($path, ($r | ConvertTo-Json -Depth 100 -Compress))
    return $path
}

function Write-ReadmeTrace($path) {
    $tempUnit = [string][char]0xB0 + 'C'
    $sensors = @(
        @{source='ZenTimings'; id='cpu/tdie'; unit=$tempUnit; label='CPU Tctl/Tdie'},
        @{source='LibreHardwareMonitor'; id='/memory/dimm/0/temperature/0'; unit=$tempUnit; label='DIMM A2'},
        @{source='LibreHardwareMonitor'; id='/memory/dimm/1/temperature/0'; unit=$tempUnit; label='DIMM B2'}
    )
    $epoch = [DateTimeOffset]::Parse('2026-12-01T10:01:00Z').ToUnixTimeMilliseconds()
    $rows = [Collections.Generic.List[string]]::new()
    $rows.Add((@{format='tmr.live';version=3;run_id='demo-1';sample_period_ms=2000;sources=@('ZenTimings','LibreHardwareMonitor');sensors=$sensors} | ConvertTo-Json -Depth 8 -Compress))
    $steps = @('Mem-StuckBit256','Mem-SimpleV2-256','Mem-Random')
    foreach ($i in 0..90) {
        $ms = $i * 2000
        $n = [int][Math]::Min(2, [Math]::Floor($i / 30))
        $heat = [Math]::Min(1.0, $i / 24.0)
        $mode = @(1, 3, -4)[[int]$n]
        $cpu = [Math]::Round(40 + 14 * $heat + $mode + 1.9 * [Math]::Sin($i * 0.32) + 0.8 * [Math]::Sin($i * 1.3), 1)
        $dimmA = [Math]::Round(33.5 + 8.5 * (1-[Math]::Exp(-$i / 34)) + 0.35 * [Math]::Sin($i * 0.27), 1)
        $dimmB = [Math]::Round($dimmA + 1.8 + 0.35 * [Math]::Cos($i * 0.2), 1)
        $utc = $epoch + $ms
        $f = @($ms, $utc, $utc)
        $row = @{kind='sample';run_id='demo-1';run_ms=$ms;at_unix_ms=$utc;seq=$i+1;cycle=1;step=[int]$n+1;name=$steps[[int]$n];step_ms=$ms-$n*60000;
            feeds=@($f,$f);values=@($cpu,$dimmA,$dimmB);test_errors=([int]($i -ge 56) + [int]($i -ge 70));ended=($i -eq 90)}
        $rows.Add(($row | ConvertTo-Json -Depth 8 -Compress))
    }
    [IO.File]::WriteAllLines([IO.Path]::ChangeExtension($path, 'live.jsonl'), $rows)
    $log = @(
        ("# TMR {0} {1} run started 2026-12-01 10:01:00 +00:00 (UTC 2026-12-01 10:01:00); all timestamps below are local time" -f 'demo', [char]0x2014),
        '# run id: demo-1',
        "[2026-12-01 10:02:51.850 ERROR tmr::tests] Error found by Test in step 2 (Mem-SimpleV2-256), cycle 1, thread 0: the check's differences, ORed: 0x80",
        "[2026-12-01 10:03:19.920 ERROR tmr::tests] Error found by Test in step 3 (Mem-Random), cycle 1, thread 0: the check's differences, ORed: 0x04"
    )
    [IO.File]::WriteAllLines([IO.Path]::ChangeExtension($path, 'log'), $log)
}

Set-ReadmeTheme 'TMR default (narrow)' 'Dark'
Choose-MainMenu 'Demo'
$null = Named 'Exit demo' $type::Button
$null = Wait-For 'the second completed demo step' { Find $element::AutomationIdProperty 'tmr-result-step-1' } 60
$null = Wait-For 'simulated resource readings' { (Id 'tmr-resource-meters').Current.Name -like '*Free 75%  24.0 GiB*' }
Save-ReadmeWindow 'tmr_gui.PNG'
Click (Named 'Exit demo' $type::Button)
$null = Named 'Start' $type::Button

Set-ReadmeTheme 'Mint' 'Light'
$a = Save-ReadmeResult $Baseline 'Baseline' 1
$b = Save-ReadmeResult $Baseline 'Tuned' 2
Select-MainTab 'Compare'
Open-FileControls
Open-FixtureFile $a -trigger (Id 'tmr-compare-choose-a')
Close-ComparedFiles 1
Open-FileControls
Open-FixtureFile $b -trigger (Id 'tmr-compare-choose-b')
Close-ComparedFiles 2
Select-ComboItem (Id 'tmr-performance-metric') 'Bandwidth'
$null = Text-Matching '^DRAM . sequential bandwidth$'
$null = Text-Matching '5700X'
$null = Text-Matching '8600G'
Save-ReadmeWindow 'tmr-compare.png'

Set-ReadmeTheme ('PC' + $dot + 'ASUS ROG') 'Dark'
$stability = Save-ReadmeResult $Baseline 'Stability' 1
Write-ReadmeTrace $stability
Open-FileControls
Open-FixtureFile $stability -trigger (Id 'tmr-compare-choose-a')
Close-ComparedFiles 2
Open-FileControls
Click (Id 'tmr-compare-recording-a')
$null = Id 'tmr-recording-overview'
$null = Named 'Run start' $type::Text
$null = Text-Matching '91 samples'
Save-ReadmeWindow 'tmr-flight-recorder.png'
Click (Named 'First error' $type::Button)
$null = Text-Matching 'Run log . Log . Error found by Test in step 2'
Write-Host ('Captured the README gallery in {0:N2} s' -f $galleryClock.Elapsed.TotalSeconds)
