# Drives isolated WinUI windows in the Rust test binary on an interactive Windows desktop.
param([Parameter(Mandatory)][int]$FixturePid, [switch]$ProductionRoot, [switch]$ThemePicker, [switch]$SettingsLayout, [switch]$RunPriorities,
    [switch]$Placement, [switch]$CompareCharts, [switch]$CompareBars, [switch]$ResultsFollow, [switch]$ThroughputBar, [switch]$ResultDisclosure, [switch]$FlightRecorder,
    [string]$Baseline, [string]$Compared, [string]$Checkpoint, [string]$CompareFolder, [switch]$PlanBuilder, [switch]$ReadmeGallery,
    [switch]$TemperatureBanner, [switch]$OutputScrollRanges)
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName UIAutomationClient, UIAutomationTypes
$element = [System.Windows.Automation.AutomationElement]
$scope = [System.Windows.Automation.TreeScope]::Descendants
$type = [System.Windows.Automation.ControlType]
$dot = " $([char]0x00b7) "

trap {
    [Console]::Error.WriteLine($_.ScriptStackTrace)
    break
}

function Wait-For($why, [scriptblock]$read, [int]$timeoutSeconds = 12) {
    $timer = [Diagnostics.Stopwatch]::StartNew()
    do {
        try {
            $observed = & $read
            if ($observed) { return $observed }
        } catch [System.Windows.Automation.ElementNotAvailableException] {
            # The component can replace an element between FindFirst and the following pattern read.
        }
        Start-Sleep -Milliseconds 75
    } while ($timer.Elapsed.TotalSeconds -lt $timeoutSeconds)
    if ($window) {
        if ($OutputScrollRanges) {
            foreach ($presenter in $window.FindAll($scope, (Condition $element::AutomationIdProperty 'PART_ScrollPresenter'))) {
                try {
                    $role = if (Find $element::NameProperty 'First report row' $type::Text $presenter) { 'text' } else { 'bars' }
                    $p = $presenter.GetCurrentPattern([System.Windows.Automation.ScrollPattern]::Pattern).Current
                    Write-Host ("$role bounds=$($presenter.Current.BoundingRectangle) horizontal=$($p.HorizontallyScrollable) " +
                        "position=$($p.HorizontalScrollPercent)% view=$($p.HorizontalViewSize)% vertical=$($p.VerticallyScrollable) " +
                        "position=$($p.VerticalScrollPercent)% view=$($p.VerticalViewSize)%")
                } catch [System.Windows.Automation.ElementNotAvailableException] { Write-Host 'Report presenter retired during timeout diagnostics' }
            }
        }
        $focus = $element::FocusedElement
        if ($focus) { Write-Host "Focus at timeout: PID $($focus.Current.ProcessId) [$($focus.Current.AutomationId)] $($focus.Current.Name)" }
        $window.FindAll($scope, [System.Windows.Automation.Condition]::TrueCondition) | Select-Object -First 55 | ForEach-Object {
            $c = $_.Current
            Write-Host "$($c.ControlType.ProgrammaticName) [$($c.AutomationId)] $($c.Name)"
        }
    }
    throw "Timed out waiting for $why"
}

function Condition($property, $value) {
    [System.Windows.Automation.PropertyCondition]::new($property, $value)
}
function Find($property, $value, $control = $null, $root = $window) {
    $condition = Condition $property $value
    if ($control) {
        $condition = [System.Windows.Automation.AndCondition]::new($condition, (Condition $element::ControlTypeProperty $control))
    }
    $root.FindFirst($scope, $condition)
}
function Id($value) {
    Wait-For "automation ID '$value'" { Find $element::AutomationIdProperty $value }
}
function Named($value, $control = $null) {
    Wait-For "name '$value'" { Find $element::NameProperty $value $control }
}
function Click($node) {
    $node.GetCurrentPattern([System.Windows.Automation.InvokePattern]::Pattern).Invoke()
}
function Open-Page($name) {
    Click (Id "test-$name")
    if ($name -ne 'Log') { $null = Named 'Close fixture' $type::Button }
}
function Close-Page {
    Click (Named 'Close fixture' $type::Button)
    $null = Wait-For 'dialog to close' { -not (Find $element::NameProperty 'Close fixture' $type::Button) }
}
function Assert-Toggle($name, [bool]$on, [bool]$enabled) {
    $null = Wait-For "'$name' toggle on=$on enabled=$enabled" {
        $nodes = $window.FindAll($scope, (Condition $element::NameProperty $name))
        foreach ($node in $nodes) {
            $pattern = $null
            if ($node.TryGetCurrentPattern([System.Windows.Automation.TogglePattern]::Pattern, [ref]$pattern)) {
                if (($pattern.Current.ToggleState -eq 'On') -eq $on -and $node.Current.IsEnabled -eq $enabled) { return $true }
            }
        }
        return $false
    }
}
function Toggle($name) {
    $nodes = $window.FindAll($scope, (Condition $element::NameProperty $name))
    foreach ($node in $nodes) {
        $pattern = $null
        if ($node.TryGetCurrentPattern([System.Windows.Automation.TogglePattern]::Pattern, [ref]$pattern)) {
            $pattern.Toggle()
            return
        }
    }
    throw "No Toggle pattern for '$name'"
}
function Text-Matching($regex, $root = $window, [int]$timeoutSeconds = 12) {
    Wait-For "text matching '$regex'" {
        foreach ($node in $root.FindAll($scope, (Condition $element::ControlTypeProperty $type::Text))) {
            if ($node.Current.Name -match $regex) { return $node }
        }
    } -timeoutSeconds $timeoutSeconds
}
function Text-Value($node) {
    $pattern = $node.GetCurrentPattern([System.Windows.Automation.TextPattern]::Pattern)
    return (($pattern.DocumentRange.GetText(-1) -replace '\r\n?', "`n").TrimEnd())
}
function Assert-OutputActions($copyId, $modeId, $modeLabel) {
    $null = Wait-For "visible Copy and $modeLabel buttons" {
        $copy = Find $element::AutomationIdProperty $copyId $type::Button
        $mode = Find $element::AutomationIdProperty $modeId $type::Button
        if (!$copy -or !$mode -or $copy.Current.Name -cne 'Copy' -or $mode.Current.Name -cne $modeLabel) { return $false }
        $frame = $window.Current.BoundingRectangle
        foreach ($button in $copy, $mode) {
            $info = $button.Current
            $r = $info.BoundingRectangle
            if (!$info.IsEnabled -or $info.IsOffscreen -or $r.IsEmpty -or $r.Width -le 0 -or $r.Height -le 0 -or !$frame.Contains($r)) {
                return $false
            }
        }
        return $true
    }
}
function Copy-Receipt($copyId, $receiptId) {
    Click (Id $copyId)
    return (Wait-For "Copy payload on $receiptId" { (Id $receiptId).Current.Name }) -replace '\r\n?', "`n"
}
function Selected-Text($pattern) {
    $ranges = $pattern.GetSelection()
    if ($ranges.Count -eq 1) { return ($ranges[0].GetText(-1) -replace '\r\n?', "`n") }
}
function Prefix-Range($pattern, $length) {
    $range = $pattern.DocumentRange
    $end = [System.Windows.Automation.Text.TextPatternRangeEndpoint]::End
    $range.MoveEndpointByRange($end, $range, [System.Windows.Automation.Text.TextPatternRangeEndpoint]::Start)
    # WinUI normalizes some native line endings and exposes a Unicode grapheme as one character for movement.
    for ($i = 0; $i -lt 12; $i++) {
        $delta = $length - $range.GetText(-1).Length
        if (!$delta) { return $range }
        $null = $range.MoveEndpointByUnit($end, [System.Windows.Automation.Text.TextUnit]::Character, $delta)
    }
    throw "Could not move the native text range to offset $length"
}
function Select-Lines($node, $first, $last) {
    $pattern = $node.GetCurrentPattern([System.Windows.Automation.TextPattern]::Pattern)
    if ($pattern.SupportedTextSelection -eq 'None') { throw 'No native text selection' }
    $range = $pattern.DocumentRange
    $doc = $range.GetText(-1)
    $start = $doc.IndexOf($first, [StringComparison]::Ordinal)
    if ($start -lt 0) { throw "Could not locate '$first' in the text control" }
    $lastStart = $doc.IndexOf($last, $start + $first.Length, [StringComparison]::Ordinal)
    if ($lastStart -lt 0) { throw "Could not locate '$last' after '$first' in the text control" }
    $endpoint = [System.Windows.Automation.Text.TextPatternRangeEndpoint]::End
    $range = Prefix-Range $pattern ($lastStart + $last.Length)
    $startRange = Prefix-Range $pattern $start
    $range.MoveEndpointByRange([System.Windows.Automation.Text.TextPatternRangeEndpoint]::Start, $startRange, $endpoint)
    $expected = $range.GetText(-1) -replace '\r\n?', "`n"
    if (!$expected.StartsWith($first) -or !$expected.EndsWith($last) -or !$expected.Contains("`n")) { throw "Range did not span '$first' through '$last': '$expected'" }
    $range.Select()
    if ((Selected-Text $pattern) -cne $expected) { throw "WinUI selection did not span '$first' through '$last'" }
    return $expected
}

# Send physical input only to the known test window. Recheck the foreground window before each key or click.
function Initialize-ResultInput {
    if (!('TmrResultInput' -as [type])) {
        Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
public static class TmrResultInput {
    [StructLayout(LayoutKind.Sequential)] public struct Point { public int X, Y; }
    [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr hwnd);
    [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
    [DllImport("user32.dll")] public static extern bool GetPhysicalCursorPos(out Point p);
    [DllImport("user32.dll")] public static extern bool SetPhysicalCursorPos(int x, int y);
    [DllImport("user32.dll")] public static extern void mouse_event(uint flags, uint dx, uint dy, uint data, UIntPtr extra);
    [DllImport("user32.dll")] public static extern void keybd_event(byte key, byte scan, uint flags, UIntPtr extra);
    [DllImport("user32.dll")] static extern int GetSystemMetrics(int index);
    [DllImport("user32.dll")] static extern IntPtr SetThreadDpiAwarenessContext(IntPtr context);
    public static void MovePointer(int x, int y) {
        // SetPhysicalCursorPos warps the cursor but can leave XAML PointerMoved reporting the last actual input position.
        IntPtr old = SetThreadDpiAwarenessContext(new IntPtr(-4));
        try {
            int left = GetSystemMetrics(76), top = GetSystemMetrics(77);
            int width = GetSystemMetrics(78), height = GetSystemMetrics(79);
            uint dx = (uint)Math.Round((x - left) * 65535.0 / (width - 1));
            uint dy = (uint)Math.Round((y - top) * 65535.0 / (height - 1));
            mouse_event(0xc001, dx, dy, 0, UIntPtr.Zero); // move in absolute virtual-desktop coordinates
        } finally { SetThreadDpiAwarenessContext(old); }
    }
}
'@
    }
    Add-Type -AssemblyName System.Windows.Forms
    $hwnd = [IntPtr]$window.Current.NativeWindowHandle
    $null = [TmrResultInput]::SetForegroundWindow($hwnd)
    $null = Wait-For 'foreground fixture before result keys' { [TmrResultInput]::GetForegroundWindow() -eq $hwnd }
}
function Check-ResultWindow {
    if ([TmrResultInput]::GetForegroundWindow() -ne [IntPtr]$window.Current.NativeWindowHandle) {
        throw 'Fixture lost foreground before input'
    }
}
function Result-Key($key) {
    Check-ResultWindow
    [System.Windows.Forms.SendKeys]::SendWait($key)
}
function Scroll-Presenter($node) {
    # ScrollView exposes its native presenter as the scrolling peer. A split report has two independent scrollers.
    $walker = [System.Windows.Automation.TreeWalker]::RawViewWalker
    while ($node) {
        if ($node.Current.AutomationId -eq 'PART_ScrollPresenter') { return $node }
        $node = $walker.GetParent($node)
    }
}

function Output-Tracks($text) {
    $inside = $text.Current.BoundingRectangle
    foreach ($presenter in $window.FindAll($scope, (Condition $element::AutomationIdProperty 'PART_ScrollPresenter'))) {
        if ([System.Windows.Automation.Automation]::Compare($presenter, $text)) { continue }
        $outside = $presenter.Current.BoundingRectangle
        $right = $outside.Right - $inside.Right
        $bottom = $outside.Bottom - $inside.Bottom
        if ([Math]::Abs($outside.Left - $inside.Left) -le 1 -and [Math]::Abs($outside.Top - $inside.Top) -le 1 -and
            $right -ge 12 -and $bottom -ge 12) {
            return $presenter
        }
    }
}

$desktop = $element::RootElement
$pidCondition = Condition $element::ProcessIdProperty $FixturePid
if ($OutputScrollRanges) {
    $window = Wait-For 'the report range fixture' {
        foreach ($frame in $desktop.FindAll([System.Windows.Automation.TreeScope]::Children, $pidCondition)) {
            if (Find $element::AutomationIdProperty 'test-output-change' $null $frame) { return $frame }
        }
    }
    $change = Id 'test-output-change'
    $firstRow = Named 'First report row' $type::Text
    $text = Scroll-Presenter $firstRow
    $scrollPattern = [System.Windows.Automation.ScrollPattern]::Pattern
    function Matching-ReportRange($textPixels, $textViewPercent, $barsPixels, $barsViewPercent) {
        if ($textPixels -le 0 -or $barsPixels -le 0 -or $textViewPercent -le 0 -or $barsViewPercent -le 0) { return $false }
        # UIA gives the visible percentage of each extent. The larger controller viewport should allow the same pixel travel as the text.
        $textRange = $textPixels * (100 / $textViewPercent - 1)
        $barsRange = $barsPixels * (100 / $barsViewPercent - 1)
        [Math]::Abs($textRange - $barsRange) -le 2
    }
    function Report-Ranges([bool]$horizontal, [bool]$vertical) {
        Wait-For "report scrolling horizontal=$horizontal vertical=$vertical" {
            $scroll = $text.GetCurrentPattern($scrollPattern).Current
            if ($scroll.HorizontallyScrollable -ne $horizontal -or $scroll.VerticallyScrollable -ne $vertical) { return }
            foreach ($other in $window.FindAll($scope, (Condition $element::AutomationIdProperty 'PART_ScrollPresenter'))) {
                if ([System.Windows.Automation.Automation]::Compare($other, $text)) { continue }
                $bars = $other.GetCurrentPattern($scrollPattern)
                if ($bars.Current.HorizontallyScrollable -ne $horizontal -or $bars.Current.VerticallyScrollable -ne $vertical) { continue }
                $inner = $text.Current.BoundingRectangle
                $outer = $other.Current.BoundingRectangle
                $right = $outer.Right - $inner.Right
                $bottom = $outer.Bottom - $inner.Bottom
                if ([Math]::Abs($inner.Left - $outer.Left) -le 1 -and [Math]::Abs($inner.Top - $outer.Top) -le 1 -and
                    $right -ge 12 -and $bottom -ge 12 -and [Math]::Abs($right - $bottom) -le 2 -and
                    (Matching-ReportRange $inner.Width $scroll.HorizontalViewSize $outer.Width $bars.Current.HorizontalViewSize) -and
                    (Matching-ReportRange $inner.Height $scroll.VerticalViewSize $outer.Height $bars.Current.VerticalViewSize)) { return $bars }
            }
        }
    }
    function At-ReportPosition($pattern, $x, $y) {
        $position = $pattern.Current
        [Math]::Abs($position.HorizontalScrollPercent - $x) -lt 1 -and [Math]::Abs($position.VerticalScrollPercent - $y) -lt 1
    }
    $body = $text.GetCurrentPattern($scrollPattern)
    $bars = Report-Ranges $true $true
    $null = Wait-For 'the initial report to open at its first row' {
        !$firstRow.Current.IsOffscreen -and (At-ReportPosition $body 0 0) -and (At-ReportPosition $bars 0 0)
    }
    $bars.SetScrollPercent(70, 80)
    $null = Wait-For 'both report axes to follow the native scrollbars' { At-ReportPosition $body 70 80 }
    Click $change
    $null = Report-Ranges $false $false
    Click $change
    $bars = Report-Ranges $false $true
    $bars.SetScrollPercent(-1, 40)
    $null = Wait-For 'a narrow report to scroll vertically' { At-ReportPosition $body -1 40 }
    Click $change
    $bars = Report-Ranges $true $true
    $body.SetScrollPercent(30, 60)
    $null = Wait-For 'native scrollbars to follow both axes of the widened report' { At-ReportPosition $bars 30 60 }
    Click $change
    $null = Report-Ranges $false $false
    Click $change
    $bars = Report-Ranges $true $true
    $null = Wait-For 'the same overflowing report to reopen at the head after its contents fit' {
        !$firstRow.Current.IsOffscreen -and (At-ReportPosition $body 0 0) -and (At-ReportPosition $bars 0 0)
    }
    $window.GetCurrentPattern([System.Windows.Automation.WindowPattern]::Pattern).Close()
    return
}
if ($TemperatureBanner) {
    $window = Wait-For 'the isolated temperature banner fixture' {
        foreach ($frame in $desktop.FindAll([System.Windows.Automation.TreeScope]::Children, $pidCondition)) {
            if (Find $element::AutomationIdProperty 'test-temperature-update' $null $frame) { return $frame }
        }
    }
    Initialize-ResultInput
    # Check the displayed text at the left edge regardless of how the presenter reports its layout bounds to UIA.
    # The pointer stays outside the banner and the changing reading is at its far end.
    Add-Type -ReferencedAssemblies System.Drawing -TypeDefinition @'
using System;
using System.Drawing;
using System.Runtime.InteropServices;
public static class TmrBannerPixels {
    [DllImport("user32.dll")] static extern IntPtr SetThreadDpiAwarenessContext(IntPtr context);
    public static uint Read(int x, int y, int width, int height) {
        IntPtr prior = SetThreadDpiAwarenessContext(new IntPtr(-4));
        try {
            using (var image = new Bitmap(width, height)) {
                using (var screen = Graphics.FromImage(image)) screen.CopyFromScreen(x, y, 0, 0, image.Size);
                uint hash = 2166136261U;
                for (int row = 0; row < height; ++row)
                    for (int col = 0; col < width; ++col)
                        hash = unchecked((hash ^ (uint)image.GetPixel(col, row).ToArgb()) * 16777619U);
                return hash;
            }
        } finally { SetThreadDpiAwarenessContext(prior); }
    }
}
'@
    $bannerId = 'tmr-temperature-banner'
    function Banner-Pixels {
        Check-ResultWindow
        $r = (Id $bannerId).Current.BoundingRectangle
        [TmrBannerPixels]::Read([int]$r.Left + 8, [int]$r.Top + 3, 100, [int]$r.Height - 6)
    }
    function Assert-Feeds($state, [bool]$zen, [bool]$libre, $gesture) {
        $null = Wait-For "temperature banner showing $state, right-click to turn scrolling $gesture" {
            $current = (Find $element::AutomationIdProperty $bannerId).Current
            $help = $current.HelpText
            $current.Name.Contains('ZT  ') -eq $zen -and $current.Name.Contains('LHM  ') -eq $libre -and
                $current.Name -notmatch '[\r\n]' -and $help.Contains("Showing $state.") -and
                $help.Contains("Right-click to turn scrolling $gesture.") -and $help.Contains('ZT DIMM B2 43.0') -and
                $help.Contains('LHM DIMM #2 41.') -and $help.Contains('ZenTimings') -and $help.Contains('LibreHardwareMonitor')
        }
    }
    function Move-ToBanner([bool]$rightClick) {
        $r = (Id $bannerId).Current.BoundingRectangle
        $x = [int]($r.Left + $r.Width / 2)
        $y = [int]($r.Top + $r.Height / 2)
        Check-ResultWindow
        if ($element::FromPoint([Windows.Point]::new($x, $y)).Current.ProcessId -ne $FixturePid) { throw 'Banner is obscured' }
        [TmrResultInput]::MovePointer($x, $y)
        if ($rightClick) {
            [TmrResultInput]::mouse_event(8, 0, 0, 0, [UIntPtr]::Zero)
            [TmrResultInput]::mouse_event(16, 0, 0, 0, [UIntPtr]::Zero)
        }
    }
    function Leave-Banner {
        Check-ResultWindow
        $r = $window.Current.BoundingRectangle
        [TmrResultInput]::MovePointer([int]($r.Left + $r.Width / 2), [int]($r.Top + $r.Height / 2))
    }
    $original = New-Object TmrResultInput+Point
    if (![TmrResultInput]::GetPhysicalCursorPos([ref]$original)) { throw 'Could not save cursor position' }
    try {
        Assert-Feeds 'Both feeds' $true $true 'off'
        $narrow = (Id $bannerId).Current.BoundingRectangle
        $scale = $narrow.Width / 395.
        if ($narrow.Height -lt 12 * $scale -or $narrow.Height -gt 31 * $scale) { throw "Expected one line at minimum width, got $narrow" }
        Move-ToBanner $false
        $null = Wait-For 'visible tooltip with the last readings of both feeds' {
            $tip = Find $element::ControlTypeProperty $type::ToolTip
            if (!$tip) { return }
            $labels = @($tip.Current.Name) + @($tip.FindAll($scope, (Condition $element::ControlTypeProperty $type::Text)) |
                ForEach-Object { $_.Current.Name })
            ($labels -join ' ') -match 'ZT DIMM B2 43\.0[\s\S]*LHM DIMM #2 41\.0'
        }
        Leave-Banner
        $width = Id 'test-temperature-width'
        Click $width
        $null = Wait-For 'wide viewport for the complete caption' { (Id $bannerId).Current.BoundingRectangle.Width -gt $narrow.Width * 1.7 }
        # Both and Zen have the same first reading. Capture its leading pixels when the whole combined caption fits.
        Start-Sleep -Milliseconds 400
        $origin = Banner-Pixels
        Click $width
        $null = Wait-For 'narrow viewport for the scrolling caption' { (Id $bannerId).Current.BoundingRectangle.Width -eq $narrow.Width }
        $first = Banner-Pixels
        $null = Wait-For 'the combined caption to scroll away from its first reading before pausing' {
            $pixels = Banner-Pixels
            $pixels -ne $first -and $pixels -ne $origin
        }
        Move-ToBanner $true
        Assert-Feeds 'Both feeds' $true $true 'on'
        Leave-Banner
        Start-Sleep -Milliseconds 400
        $paused = Banner-Pixels
        if ($paused -eq $origin) { throw 'Right-click rewound the overflowing caption' }
        Start-Sleep -Milliseconds 450
        if ((Banner-Pixels) -ne $paused) { throw 'Right-click left the banner moving' }
        Click (Id $bannerId)
        Assert-Feeds 'ZenTimings' $true $false 'on'
        $null = Wait-For 'the shorter Zen caption to show its first reading after switching feeds while paused' { (Banner-Pixels) -eq $origin }
        Click (Id $bannerId)
        Assert-Feeds 'LibreHardwareMonitor' $false $true 'on'
        Click (Id $bannerId)
        Assert-Feeds 'Both feeds' $true $true 'on'
        Move-ToBanner $true
        Assert-Feeds 'Both feeds' $true $true 'off'
        Leave-Banner
        Start-Sleep -Milliseconds 340
        $first = Banner-Pixels
        $update = Id 'test-temperature-update'
        $null = Wait-For 'visible scrolling while repeated new readings arrive' {
            Click $update
            (Banner-Pixels) -ne $first
        }
        Click $width
        $null = Wait-For 'wide temperature viewport' { (Id $bannerId).Current.BoundingRectangle.Width -gt $narrow.Width * 1.7 }
        $null = Wait-For 'the combined caption to return to its first reading when it fits' { (Banner-Pixels) -eq $origin }
        Click $update
        Start-Sleep -Milliseconds 1100
        if ((Banner-Pixels) -ne $origin) { throw 'A caption that fits the wide viewport moved' }
        Click (Id 'test-quit')
    } finally { [void][TmrResultInput]::SetPhysicalCursorPos($original.X, $original.Y) }
    return
}
function Close-FixtureWindow {
    # The Rust harness waits for a clean exit. Target the original frame even while a WinUI flyout owns focus.
    if (![TmrFixtureDialog]::IsFixtureWindow($fixtureFrame, $FixturePid) -or
        ![TmrFixtureDialog]::PostMessage($fixtureFrame, 0x0010, [IntPtr]::Zero, [IntPtr]::Zero)) {
        throw "Could not close the window belonging to fixture $FixturePid"
    }
}
if ($ResultsFollow -or $ProductionRoot) {
    Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
public static class TmrFixtureDialog {
    [DllImport("user32.dll", CharSet = CharSet.Unicode)]
    public static extern IntPtr SendMessageTimeout(IntPtr hwnd, uint message, IntPtr wparam, string text, uint flags, uint timeout, out IntPtr result);
    [DllImport("user32.dll", EntryPoint = "SendMessageTimeoutW")]
    public static extern IntPtr SendEditMessage(IntPtr hwnd, uint message, IntPtr wparam, IntPtr lparam, uint flags, uint timeout, out IntPtr result);
    [DllImport("user32.dll", EntryPoint = "SendMessageW", CharSet = CharSet.Unicode)]
    public static extern IntPtr ReadCombo(IntPtr hwnd, uint message, IntPtr index, System.Text.StringBuilder text);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)]
    public static extern bool PostMessage(IntPtr hwnd, uint message, IntPtr wparam, IntPtr lparam);
    [DllImport("user32.dll")] public static extern IntPtr GetWindow(IntPtr hwnd, uint command);
    [DllImport("user32.dll")] public static extern IntPtr GetAncestor(IntPtr hwnd, uint flags);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern IntPtr FindWindowEx(IntPtr parent, IntPtr after, string windowClass, string title);
    [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr hwnd, out uint processId);
    [DllImport("user32.dll")] static extern bool IsWindowVisible(IntPtr hwnd);
    [DllImport("user32.dll")] public static extern IntPtr GetDlgItem(IntPtr dialog, int controlId);
    [DllImport("user32.dll")] public static extern bool IsWindowEnabled(IntPtr hwnd);

    public static System.Collections.Generic.IEnumerable<IntPtr> Dialogs(int processId) {
        IntPtr dialog = IntPtr.Zero;
        while ((dialog = FindWindowEx(IntPtr.Zero, dialog, "#32770", null)) != IntPtr.Zero) {
            if (IsFixtureWindow(dialog, processId) && IsWindowVisible(dialog)) yield return dialog;
        }
    }

    public static bool IsFixtureWindow(IntPtr hwnd, int processId) {
        uint pid;
        return hwnd != IntPtr.Zero && GetWindowThreadProcessId(hwnd, out pid) != 0 && pid == processId;
    }

    public static bool IsOwnedBy(IntPtr dialog, IntPtr owner) {
        for (IntPtr parent = GetWindow(dialog, 4); parent != IntPtr.Zero; parent = GetWindow(parent, 4)) {
            if (parent == owner) return true;
        }
        return false;
    }
}
'@
    $identity = if ($ResultsFollow) { Condition $element::AutomationIdProperty 'fixture-results-append' }
                else { Condition $element::NameProperty 'Menu' }
    $button = [System.Windows.Automation.AndCondition]::new($identity, (Condition $element::ControlTypeProperty $type::Button))
    $window = Wait-For 'the fixture main window' {
        foreach ($candidate in $desktop.FindAll([System.Windows.Automation.TreeScope]::Children, $pidCondition)) {
            if ($candidate.FindFirst($scope, $button)) { return $candidate }
        }
    }
    $fixtureFrame = [TmrFixtureDialog]::GetAncestor([IntPtr]$window.Current.NativeWindowHandle, 2)  # GA_ROOT
}
if ($ResultsFollow) {
    function ResultsPresenter {
        Scroll-Presenter (Id 'tmr-result-step-179')
    }
    function ResultsScroll {
        (ResultsPresenter).GetCurrentPattern([System.Windows.Automation.ScrollPattern]::Pattern)
    }
    function Visible-Step($index) {
        $row = Find $element::AutomationIdProperty "tmr-result-step-$index" $type::Button
        if ($row -and !$row.Current.IsOffscreen -and !$row.Current.BoundingRectangle.IsEmpty) { return $row }
    }
    function Last-StepVisible($index) {
        (ResultsScroll).Current.VerticalScrollPercent -ge 99.9 -and (Visible-Step $index)
    }
    $append = Id 'fixture-results-append'
    Click $append
    $null = Wait-For 'latest of 180 steps at the bottom' { Last-StepVisible 179 }
    function Wait-ResultFocus($id) {
        $null = Wait-For "keyboard focus on $id" {
            $focused = $element::FocusedElement
            $focused.Current.ProcessId -eq $FixturePid -and $focused.Current.AutomationId -ceq $id
        }
    }
    $expand = Id 'tmr-expand-results'
    Initialize-ResultInput
    $expand.SetFocus()
    Wait-ResultFocus 'tmr-expand-results'
    Result-Key '{ENTER}'
    $null = Id 'tmr-live-results-heading'
    $null = Named 'Stop' $type::Button
    $null = Wait-For 'expanded run retains the latest step' { Last-StepVisible 179 }
    Wait-ResultFocus 'tmr-result-step-179'
    if (Find $element::AutomationIdProperty 'tmr-report-copy') { throw 'Focusing the list opened a report' }
    # The dashboard can show just one row on a short desktop. Measure adjacent rows while the full list is open.
    $pair = Wait-For 'two complete adjacent rows and their caption in expanded results' {
        $previous = Visible-Step 178
        $current = Visible-Step 179
        if (!$previous -or !$current) { return }
        $caption = Find $element::NameProperty 'Fixture step 180' $type::Text $current
        if (!$caption -or $caption.Current.IsOffscreen) { return }
        $box = (ResultsPresenter).Current.BoundingRectangle
        $a = $previous.Current.BoundingRectangle
        $b = $current.Current.BoundingRectangle
        $height = $caption.Current.BoundingRectangle.Height
        if ($a.Height -gt 0 -and $b.Height -gt 0 -and $height -gt 0 -and
            [Math]::Min($a.Top, $b.Top) -ge $box.Top - 1 -and [Math]::Max($a.Bottom, $b.Bottom) -le $box.Bottom + 1) {
            [pscustomobject]@{ Pitch = $b.Top - $a.Top; TextHeight = $height }
        }
    }
    $rowPitch = $pair.Pitch
    if ($rowPitch -lt $pair.TextHeight -or $rowPitch -ge 1.9 * $pair.TextHeight) {
        throw "Expected compact chronological rows, with text height $($pair.TextHeight) and row pitch $rowPitch"
    }
    Click (Id 'tmr-results-dashboard')
    $null = Wait-For 'dashboard retains the latest step' { Last-StepVisible 179 }
    $append.SetFocus()
    Click $append
    $null = Wait-For 'newer steps appended after the earlier rows' { Last-StepVisible 191 }
    Wait-ResultFocus 'fixture-results-append'
    Click (Id 'tmr-expand-results')
    $null = Id 'tmr-live-results-heading'
    $null = Wait-For 'expanded result list follows the dashboard append' { Last-StepVisible 191 }
    $null = Wait-For 'focus restored to a row of the expanded list' {
        $focused = $element::FocusedElement
        $focused.Current.ProcessId -eq $FixturePid -and $focused.Current.AutomationId -match '^tmr-result-step-\d+$'
    }
    $append.SetFocus()
    Wait-ResultFocus 'fixture-results-append'
    (ResultsScroll).SetScrollPercent(-1, 50)
    $anchor = Wait-For 'a complete visible step near the middle of the scrolled list' {
        if ([Math]::Abs((ResultsScroll).Current.VerticalScrollPercent - 50) -gt 1) { return }
        $box = (ResultsPresenter).Current.BoundingRectangle
        foreach ($button in $window.FindAll($scope, (Condition $element::ControlTypeProperty $type::Button))) {
            $c = $button.Current
            if ($c.AutomationId -match '^tmr-result-step-\d+$' -and !$c.IsOffscreen -and $box.Contains($c.BoundingRectangle) -and
                [Math]::Abs(($c.BoundingRectangle.Top + $c.BoundingRectangle.Height / 2) - ($box.Top + $box.Height / 2)) -le $rowPitch) {
                return $button
            }
        }
    }
    $anchorId = $anchor.Current.AutomationId
    $anchorTop = $anchor.Current.BoundingRectangle.Top
    foreach ($count in 204, 216) {
        Click $append
        $null = Wait-For "step under the reader to stay put as the 200-row list rolls over at $count" {
            $row = Id $anchorId
            $newest = Find $element::AutomationIdProperty "tmr-result-step-$($count - 1)" $type::Button
            $newest -and !$row.Current.IsOffscreen -and [Math]::Abs($row.Current.BoundingRectangle.Top - $anchorTop) -le 2
        }
    }
    (ResultsScroll).SetScrollPercent(-1, 100)
    $null = Wait-For 'return to latest step' { Last-StepVisible 215 }
    Click $append
    $null = Wait-For 'follow resumes through another rollover' { Last-StepVisible 227 }
    Click (Visible-Step 226)
    $null = Text-Matching 'step 227 .*Fixture step 227'
    Click (Id 'tmr-results-dashboard')
    Wait-ResultFocus 'tmr-result-step-226'
    $expand = Id 'tmr-expand-results'
    $expand.SetFocus()
    Click $expand
    Wait-ResultFocus 'tmr-result-step-226'
    Result-Key '{UP}'
    $null = Text-Matching 'step 226 .*Fixture step 226'
    Result-Key '{DOWN}'
    $null = Text-Matching 'step 227 .*Fixture step 227'
    Wait-ResultFocus 'tmr-result-step-226'
    Click (Id 'tmr-result-toggle-steps')
    Wait-ResultFocus 'tmr-result-toggle-steps'
    Result-Key '{UP}'
    $null = Text-Matching 'step 226 .*Fixture step 226'
    Wait-ResultFocus 'tmr-result-toggle-steps'
    Result-Key '{ENTER}'
    Wait-ResultFocus 'tmr-result-step-225'
    Result-Key '{DOWN}'
    $null = Text-Matching 'step 227 .*Fixture step 227'
    Wait-ResultFocus 'tmr-result-step-226'
    Click (Id 'fixture-results-finish')
    $null = Id 'tmr-result-summary'
    $null = Text-Matching 'step 227 .*Fixture step 227'
    (ResultsScroll).SetScrollPercent(-1, 100)
    Click (Id 'tmr-result-summary')
    Click (Id 'tmr-report-chart')
    $null = Id 'tmr-live-results-heading'
    Wait-ResultFocus 'tmr-result-toggle-steps'
    Result-Key '{UP}'
    $null = Text-Matching 'step 228 .*Fixture step 228'
    Wait-ResultFocus 'tmr-result-toggle-steps'
    Result-Key '{DOWN}'
    $metric = Id 'tmr-performance-metric'
    $metric.SetFocus()
    Wait-ResultFocus 'tmr-performance-metric'
    Result-Key '{DOWN}'
    $null = Wait-For 'focused metric selector handles Down and keeps the summary open' {
        $combo = Find $element::AutomationIdProperty 'tmr-performance-metric'
        if (!$combo) { return }
        $selection = $combo.GetCurrentPattern([System.Windows.Automation.SelectionPattern]::Pattern).Current.GetSelection()
        $selection.Count -eq 1 -and $selection[0].Current.Name -ceq 'Bandwidth'
    }
    Click (Id 'tmr-results-dashboard')
    $null = Id 'tmr-expand-results'
    $null = Id 'tmr-performance-metric'
    Click (Id 'tmr-expand-results')
    Click (Id 'tmr-results-setup')
    $null = Wait-For 'Run setup replaces the compact live chart' {
        (Find $element::AutomationIdProperty 'tmr-memory-mode') -and
            !(Find $element::AutomationIdProperty 'tmr-live-results-heading') -and !(Find $element::AutomationIdProperty 'tmr-performance-metric')
    }
    Click (Id 'fixture-results-reset')
    Click $append
    Click (Id 'tmr-expand-results')
    $null = Wait-For 'second run starts at the latest step' { Last-StepVisible 179 }
    Click (Id 'fixture-results-finish')
    $null = Wait-For 'final summary is visible at the end of the chronological list' {
        $summary = Find $element::AutomationIdProperty 'tmr-result-summary'
        $summary -and !$summary.Current.IsOffscreen -and (ResultsPresenter).Current.BoundingRectangle.Contains($summary.Current.BoundingRectangle)
    }
    Click (Id 'tmr-results-setup')
    $null = Id 'tmr-memory-mode'
    Click (Id 'fixture-results-reset')
    Click $append
    Click (Id 'tmr-expand-results')
    $null = Wait-For 'latest row before reading older steps' { Last-StepVisible 179 }
    (ResultsScroll).SetScrollPercent(-1, 50)
    $null = Wait-For 'middle step before the run finishes' { Visible-Step 89 }
    Click (Id 'fixture-results-finish')
    $null = Wait-For 'reader to keep the middle step in view after the summary arrives' {
        $summary = Find $element::AutomationIdProperty 'tmr-result-summary'
        $row = Visible-Step 89
        $summary -and $summary.Current.IsOffscreen -and $row -and (ResultsPresenter).Current.BoundingRectangle.Contains($row.Current.BoundingRectangle)
    }
    Close-FixtureWindow
    return
}
if ($ProductionRoot) {
    function Choose-MainMenu($label) {
        Click (Named 'Menu' $type::Button)
        $item = Wait-For "main menu item '$label'" {
            foreach ($top in $desktop.FindAll([System.Windows.Automation.TreeScope]::Children, $pidCondition)) {
                $found = Find $element::NameProperty $label $type::MenuItem $top
                if ($found) { return $found }
            }
        }
        Click $item
    }
    function Close-MainDialog {
        $close = Wait-For 'the dialog or Settings Close button' {
            $native = Find $element::AutomationIdProperty 'CloseButton'
            if ($native) { return $native }
            Find $element::AutomationIdProperty 'tmr-panel-close'
        }
        $id = $close.Current.AutomationId
        Click $close
        $null = Wait-For 'main dialog to close' { -not (Find $element::AutomationIdProperty $id) }
    }
    function Select-MainTab($name) {
        $selection = Wait-For "selectable '$name' tab" {
            foreach ($node in $window.FindAll($scope, (Condition $element::NameProperty $name))) {
                $pattern = $null
                if ($node.TryGetCurrentPattern([System.Windows.Automation.SelectionItemPattern]::Pattern, [ref]$pattern)) { return $pattern }
            }
        }
        $selection.Select()
    }
    if ($ThroughputBar) {
        function Assert-ThroughputBar($action) {
            Wait-For "full-width progress track with centred percentage and left $action button" {
                # The track Border has no UIA peer. These dashboard controls share its outer left and right margins.
                $heading = Find $element::AutomationIdProperty 'tmr-app-heading'
                $menu = Find $element::NameProperty 'Menu' $type::Button
                $percent = Find $element::AutomationIdProperty 'tmr-progress-percent' $type::Text
                $button = Find $element::AutomationIdProperty 'tmr-throughput-toggle' $type::Button
                if (!$heading -or !$menu -or !$percent -or !$button) { return }
                $left = $heading.Current.BoundingRectangle.Left
                $right = $menu.Current.BoundingRectangle.Right
                $label = $percent.Current.BoundingRectangle
                $control = $button.Current.BoundingRectangle
                if ($right - $left -lt 0.9 * $window.Current.BoundingRectangle.Width -or $label.Width -le 0 -or $control.Width -le 0) { return }
                if ($button.Current.IsOffscreen -or !$button.Current.IsKeyboardFocusable -or !$button.Current.IsEnabled) { return }
                if ($button.Current.Name -notlike "$action throughput chart*" -or $percent.Current.Name -notmatch '^\d+%$') { return }
                if ($control.Left -lt $left - 1 -or $control.Left - $left -gt $control.Height -or $control.Right -gt $label.Left) { return }
                if ($control.Top -gt $label.Top -or $control.Bottom -lt $label.Bottom -or [Math]::Abs(($label.Left - $left) - ($right - $label.Right)) -gt 3) { return }
                return [pscustomobject]@{ Button = $control; Percent = $label }
            }
        }
        $opened = Assert-ThroughputBar 'Hide'
        $null = Id 'tmr-throughput-chart'
        Click (Id 'tmr-throughput-toggle')
        $closed = Assert-ThroughputBar 'Show'
        $null = Wait-For 'collapsed chart releases its chart and title row' {
            if (Find $element::AutomationIdProperty 'tmr-throughput-chart') { return }
            foreach ($node in $window.FindAll($scope, (Condition $element::ControlTypeProperty $type::Text))) {
                if (!$node.Current.IsOffscreen -and $node.Current.Name -like 'Throughput*' -and !$closed.Button.Contains($node.Current.BoundingRectangle)) { return }
            }
            return $true
        }
        if ([Math]::Abs($opened.Button.Left - $closed.Button.Left) -gt 1 -or [Math]::Abs($opened.Percent.Left - $closed.Percent.Left) -gt 1) {
            throw 'Hiding the throughput chart moved the bar control or percentage'
        }
        Choose-MainMenu 'Demo'
        $null = Wait-For 'recent chart rate available in the collapsed button beside the live step figures' {
            $button = Find $element::AutomationIdProperty 'tmr-throughput-toggle'
            $step = Find $element::AutomationIdProperty 'tmr-step-throughput'
            $button -and $button.Current.Name -match '^Show throughput chart.*\d[\d,]* MiB/s' -and
                $step -and $step.Current.Name -match '\d+\.\d+ MiB/s'
        }
        Click (Id 'tmr-throughput-toggle')
        $null = Assert-ThroughputBar 'Hide'
        $null = Id 'tmr-throughput-chart'
        Click (Named 'Exit demo' $type::Button)
        $null = Named 'Start' $type::Button
        Close-FixtureWindow
        return
    }
    # Exercise actual mouse and arrow input in the Run list. Guard the active window to keep input inside the fixture.
    function Assert-ResultKeyboard {
        Initialize-ResultInput
        function Click-ResultSummary {
            $reportOpen = [bool](Find $element::AutomationIdProperty 'tmr-report-copy')
            $point = Wait-For "visible summary button hit inside the fixture (detail open $reportOpen)" {
                $caption = Find $element::AutomationIdProperty 'tmr-result-summary'
                if (!$caption -or $caption.Current.IsOffscreen) { return }
                $box = $caption.Current.BoundingRectangle
                if ($box.IsEmpty -or $box.Width -le 0 -or $box.Height -le 0) { return }
                $p = [Windows.Point]::new($box.Left + $box.Width / 2, $box.Top + $box.Height / 2)
                if ($window.Current.BoundingRectangle.Contains($p) -and $element::FromPoint($p).Current.ProcessId -eq $FixturePid) { return $p }
            }
            Check-ResultWindow
            if (![TmrResultInput]::SetPhysicalCursorPos([int]$point.X, [int]$point.Y)) { throw 'Could not position the fixture pointer' }
            [TmrResultInput]::mouse_event(2, 0, 0, 0, [UIntPtr]::Zero)
            [TmrResultInput]::mouse_event(4, 0, 0, 0, [UIntPtr]::Zero)
        }
        function Wait-ResultClosed {
            $null = Wait-For 'result closed with the list retained' {
                (Find $element::AutomationIdProperty 'tmr-result-summary') -and !(Find $element::AutomationIdProperty 'tmr-report-copy')
            }
        }
        $cursor = New-Object TmrResultInput+Point
        if (![TmrResultInput]::GetPhysicalCursorPos([ref]$cursor)) { throw 'Could not save the cursor position' }
        try {
            # Opening a history report normally selects its summary. A click on the selected summary closes it.
            if (Find $element::AutomationIdProperty 'tmr-report-copy') {
                Click-ResultSummary
                Wait-ResultClosed
            }
            Click-ResultSummary
            $null = Id 'tmr-report-copy'
            # The final summary follows the last completed step in chronological order.
            Result-Key '{UP}'
            $null = Text-Matching '^Cycle \d+ . step \d+ . '
            Result-Key '{DOWN}'
            $null = Id 'tmr-report-chart'
            Result-Key '{ESC}'
            Wait-ResultClosed
            Click-ResultSummary
            Click (Id 'tmr-report-chart')
            $null = Id 'tmr-performance-metric'
            (Id 'tmr-report-mode').SetFocus()
            Result-Key '{ESC}'
            $null = Id 'tmr-result-summary'
            $null = Wait-For 'Escape restored the summary table beside its steps' {
                (Find $element::AutomationIdProperty 'tmr-report-chart').Current.Name -ceq 'As chart'
            }
        } finally {
            $null = [TmrResultInput]::SetPhysicalCursorPos($cursor.X, $cursor.Y)
        }
    }
    function Margin-Range {
        (Id 'outer_margin').GetCurrentPattern([System.Windows.Automation.RangeValuePattern]::Pattern)
    }
    function Assert-MemoryTarget {
        function Choose-SetupItem($id, $name) {
            Click (Id $id)
            $item = Wait-For "'$name' in $id" {
                foreach ($top in $desktop.FindAll([System.Windows.Automation.TreeScope]::Children, $pidCondition)) {
                    $found = Find $element::NameProperty $name $type::MenuItem $top
                    if ($found -and !$found.Current.IsOffscreen) { return $found }
                }
            }
            Click $item
        }
        function Estimate-Text {
            (Find $element::AutomationIdProperty 'tmr-memory-estimate').Current.Name -replace '[\u2068\u2069]', ''
        }
        $arguments = (Named 'Command-line parameters' $type::Edit).GetCurrentPattern([System.Windows.Automation.ValuePattern]::Pattern)
        $before = $arguments.Current.Value
        try {
            Choose-SetupItem 'tmr-memory-mode' 'Target GiB'
            $quantity = Wait-For 'absolute allocation slider' {
                $node = Find $element::AutomationIdProperty 'tmr-memory-amount' $type::Slider
                if ($node -and $node.Current.Name -ceq 'Target GiB') {
                    return $node.GetCurrentPattern([System.Windows.Automation.RangeValuePattern]::Pattern)
                }
            }
            $quantity.SetValue(12)
            $null = Wait-For 'quantity writes an absolute target' { $arguments.Current.Value -match '(?:^| )memory=12GiB-target(?: |$)' }
            $quantity.SetValue(8)
            $null = Wait-For '8 GiB total target' { $arguments.Current.Value -match '(?:^| )memory=8GiB-target(?: |$)' -and
                (Find $element::AutomationIdProperty 'tmr-memory-value').Current.Name -ceq '8 GiB' }
            $maximum = $quantity.Current.Maximum
            if ($quantity.Current.Minimum -ne 0 -or $maximum -lt 8) { throw "Unexpected GiB slider range 0..$maximum" }
            $quantity.SetValue(0)
            $null = Wait-For 'zero leaves nothing to test' {
                (Find $element::AutomationIdProperty 'tmr-memory-estimate').Current.Name -like '*Zero allocation*'
            }
            # Loading a fractional CLI target above the slider maximum must not silently rewrite the parameter.
            $custom = ($maximum + 2.125).ToString('R', [cultureinfo]::InvariantCulture)
            $argsWithCustom = $arguments.Current.Value -replace 'memory=0GiB-target', "memory=${custom}GiB-target"
            $arguments.SetValue($argsWithCustom)
            $null = Wait-For 'custom CLI target retained beyond slider maximum' {
                $arguments.Current.Value -ceq $argsWithCustom -and
                    (Find $element::AutomationIdProperty 'tmr-memory-value').Current.Name -ceq "$custom GiB" -and
                    (Find $element::AutomationIdProperty 'tmr-memory-estimate').Current.Name -like '*Target exceeds installed RAM*'
            }
            # One worker keeps these estimates reproducible on desktops with different CPU counts.
            $arguments.SetValue('cputype=cores cpus=1 skip-cores=0 memory=4.5GiB-target')
            $null = Wait-For '4.5 GiB fits the native rounding step exactly' {
                $estimate = Estimate-Text
                $estimate -match 'Test 4\.5 GiB' -and $estimate -notmatch 'Rounding'
            }
            Click (Id 'tmr-rounding-toggle')
            $null = Wait-For 'expanded calculation shows requested amount and effective rule' {
                $details = (Find $element::AutomationIdProperty 'tmr-rounding-details').Current.Name -replace '[\u2068\u2069]', ''
                $details -match 'Before rounding 4\.5 GiB' -and $details -match 'blkround=up.*blkroundtarget=16 MiB'
            }
            Choose-SetupItem 'tmr-rounding-step' '1 GiB'
            $null = Wait-For 'explicit whole-GiB step rounds the estimate up' {
                $arguments.Current.Value -match '(?:^| )blkroundtarget=1GiB(?: |$)' -and
                    (Estimate-Text) -match 'Test 5\.0 GiB.*Rounding \+512 MiB'
            }
            Choose-SetupItem 'tmr-rounding-direction' 'Down'
            $null = Wait-For 'direction override rounds the estimate down' {
                $arguments.Current.Value -match '(?:^| )blkround=down(?: |$)' -and
                    (Estimate-Text) -match 'Test 4\.0 GiB.*Rounding [-\u2212]512 MiB'
            }
            Choose-SetupItem 'tmr-rounding-direction' 'Use run default'
            $null = Wait-For 'inheriting direction preserves the explicit step' {
                $arguments.Current.Value -notmatch '(?:^| )blkround=' -and $arguments.Current.Value -match '(?:^| )blkroundtarget=1GiB(?: |$)' -and
                    (Estimate-Text) -match 'Test 5\.0 GiB.*Rounding \+512 MiB'
            }
            Choose-SetupItem 'tmr-rounding-step' 'Use run default'
            $null = Wait-For 'inheriting the step restores the original estimate' {
                $estimate = Estimate-Text
                $arguments.Current.Value -notmatch '(?:^| )blkroundtarget=' -and $estimate -match 'Test 4\.5 GiB' -and $estimate -notmatch 'Rounding'
            }
            Click (Id 'tmr-rounding-toggle')
        } finally {
            $arguments.SetValue($before)
        }
    }
    function Expand-AppearanceSection($id) {
        (Id $id).GetCurrentPattern([System.Windows.Automation.ExpandCollapsePattern]::Pattern).Expand()
    }
    function Select-ComboItem($combo, $name) {
        $id = $combo.Current.AutomationId
        $label = $combo.Current.Name
        $null = Wait-For "list item '$name' on '$label'" {
            # A chart or appearance change can replace a ComboBox before the native popup is laid out.
            $current = if ($id) { Find $element::AutomationIdProperty $id $type::ComboBox } else { Find $element::NameProperty $label $type::ComboBox }
            if (!$current -or $current.Current.IsOffscreen) { return }
            $selected = $null
            $expand = $null
            if (!$current.TryGetCurrentPattern([System.Windows.Automation.SelectionPattern]::Pattern, [ref]$selected) -or
                !$current.TryGetCurrentPattern([System.Windows.Automation.ExpandCollapsePattern]::Pattern, [ref]$expand)) { return }
            $selection = $selected.Current.GetSelection()
            if ($selection.Count -eq 1 -and $selection[0].Current.Name -ceq $name) {
                if ($expand.Current.ExpandCollapseState -eq 'Expanded') { $expand.Collapse() }
                return $true
            }
            if ($expand.Current.ExpandCollapseState -eq 'Collapsed') { $expand.Expand() }
            $match = [System.Windows.Automation.AndCondition]::new((Condition $element::NameProperty $name), (Condition $element::ControlTypeProperty $type::ListItem))
            # SelectionItemPattern can select a realized child above the visible part of a long dropdown.
            $item = $current.FindFirst($scope, $match)
            if (!$item) {
                # A separate popup peer can report the popup List as its container. Disambiguate by owner or a single visible match.
                $visible = @(foreach ($top in $desktop.FindAll([System.Windows.Automation.TreeScope]::Children, $pidCondition)) {
                    $top.FindAll($scope, $match) | Where-Object { !$_.Current.IsOffscreen }
                })
                if ($visible.Count -eq 1) { $item = $visible[0] }
                else {
                    $item = $visible | Where-Object {
                        $selectable = $null
                        if ($_.TryGetCurrentPattern([System.Windows.Automation.SelectionItemPattern]::Pattern, [ref]$selectable)) {
                            $owner = $selectable.Current.SelectionContainer
                            $owner -and [System.Windows.Automation.Automation]::Compare($owner, $current)
                        }
                    } | Select-Object -First 1
                }
            }
            $selectable = $null
            if ($item -and $item.TryGetCurrentPattern([System.Windows.Automation.SelectionItemPattern]::Pattern, [ref]$selectable)) {
                $selectable.Select()
            }
            # Next poll verifies that this particular combo has the requested value.
        }
    }
    function Assert-ComboSelection($id, $name) {
        $null = Wait-For "'$name' selected in $id" {
            $combo = Find $element::AutomationIdProperty $id $type::ComboBox
            if (!$combo) { return $false }
            $selection = $combo.GetCurrentPattern([System.Windows.Automation.SelectionPattern]::Pattern).Current.GetSelection()
            $selection.Count -eq 1 -and $selection[0].Current.Name -ceq $name
        }
    }
    if ($RunPriorities) {
        Choose-MainMenu 'Settings'
        Select-MainTab 'General'
        Assert-ComboSelection 'tmr-worker-priority' 'Above normal'
        Assert-ComboSelection 'tmr-window-priority' 'Follow workers (default)'
        Select-ComboItem (Id 'tmr-worker-priority') 'High'
        Assert-ComboSelection 'tmr-window-priority' 'Follow workers (default)'
        Select-ComboItem (Id 'tmr-window-priority') 'Normal'
        Select-MainTab 'Integrations'
        $null = Id 'tmr-integrations-priority-hint'
        Close-MainDialog
        Choose-MainMenu 'Settings'
        Select-MainTab 'General'
        Assert-ComboSelection 'tmr-worker-priority' 'High'
        Assert-ComboSelection 'tmr-window-priority' 'Normal'
        Close-MainDialog
        Close-FixtureWindow
        return
    }
    if ($ResultDisclosure) {
        function Assert-StepGutter {
            $null = Wait-For 'striped step button to end before the vertical scrollbar' {
                $row = Find $element::AutomationIdProperty 'tmr-result-step-179'
                $view = Scroll-Presenter $row
                if (!$view -or $row.Current.IsOffscreen) { return }
                $bounds = $row.Current.BoundingRectangle
                $pane = $view.Current.BoundingRectangle
                $scroll = $view.GetCurrentPattern([System.Windows.Automation.ScrollPattern]::Pattern).Current
                $scroll.VerticallyScrollable -and !$scroll.HorizontallyScrollable -and $bounds.Width -gt 0 -and
                    [Math]::Abs($bounds.Left - $pane.Left) -le 1 -and $pane.Right - $bounds.Right -ge 12
            }
        }
        function Assert-ReportGutters($content, $description) {
            $null = Wait-For "fixed gutters to the right and below $description" { Output-Tracks (Scroll-Presenter $content) }
        }
        function Assert-StepPosition($state) {
            $null = Wait-For "column heading and step row to keep their vertical positions with the report $state" {
                $column = Find $element::NameProperty 'C#' $type::Text
                $row = Find $element::AutomationIdProperty 'tmr-result-step-179'
                if (!$column -or !$row -or $row.Current.IsOffscreen) { return }
                $bounds = $row.Current.BoundingRectangle
                [Math]::Abs($column.Current.BoundingRectangle.Top - $columnTop) -le 1 -and
                    [Math]::Abs($bounds.Top - $rowBefore.Top) -le 1 -and [Math]::Abs($bounds.Height - $rowBefore.Height) -le 1
            }
        }
        function Assert-StepsPane($action) {
            $null = Wait-For "'$action steps' with the corresponding list visibility" {
                $button = Find $element::AutomationIdProperty 'tmr-result-toggle-steps' $type::Button
                $row = Find $element::AutomationIdProperty 'tmr-result-step-179'
                if (!$button) { return }
                $bounds = $button.Current.BoundingRectangle
                $bounds.Width -gt 0 -and $bounds.Height -gt 0 -and $window.Current.BoundingRectangle.Contains($bounds) -and
                    $bounds.Top -ge $titleBefore.Top - 1 -and $bounds.Bottom -le $titleBefore.Bottom + 1 -and
                    $button.Current.Name -ceq "$action steps" -and $button.Current.IsEnabled -and
                    $button.Current.IsKeyboardFocusable -and !$button.Current.IsOffscreen -and
                    (($action -eq 'Show' -and !$row) -or ($action -eq 'Hide' -and $row))
            }
        }
        Click (Id 'fixture-results-append')
        Assert-StepGutter
        Click (Id 'tmr-result-step-179')
        Assert-ReportGutters (Text-Matching '^Test: ') 'the dashboard step table'
        Assert-StepGutter
        Click (Id 'tmr-result-close')
        $null = Wait-For 'dashboard to return to the full step list' { !(Find $element::AutomationIdProperty 'tmr-result-close') }
        Click (Id 'tmr-expand-results')
        $null = Id 'tmr-live-results-heading'
        $viewport = Scroll-Presenter (Id 'tmr-result-step-179')
        $viewport.GetCurrentPattern([System.Windows.Automation.ScrollPattern]::Pattern).SetScrollPercent(-1, 100)
        $rowBefore = Wait-For 'last step fully in view before opening a report' {
            $row = Find $element::AutomationIdProperty 'tmr-result-step-179'
            $view = Scroll-Presenter $row
            if ($view -and !$row.Current.IsOffscreen -and $row.Current.BoundingRectangle.Top -ge $view.Current.BoundingRectangle.Top - 1 -and
                $row.Current.BoundingRectangle.Bottom -le $view.Current.BoundingRectangle.Bottom + 1) {
                return $row.Current.BoundingRectangle
            }
        }
        $titleBefore = (Text-Matching '^Results .+ Steps:').Current.BoundingRectangle
        $columnTop = (Named 'C#' $type::Text).Current.BoundingRectangle.Top
        Click (Id 'tmr-result-step-179')
        Assert-StepsPane 'Hide'
        Assert-StepPosition 'open'
        $stepTitle = 'step 180 .*Fixture step 180'
        $beside = (Text-Matching $stepTitle).Current.BoundingRectangle
        Click (Id 'tmr-result-toggle-steps')
        Assert-StepsPane 'Show'
        $full = (Text-Matching $stepTitle).Current.BoundingRectangle
        if ($full.Left -ge $beside.Left - $window.Current.BoundingRectangle.Width / 5) { throw 'Hiding steps did not widen the report' }
        Click (Id 'tmr-report-mode')
        if ((Text-Value (Id 'tmr-report-text')) -notmatch $stepTitle) { throw 'As text lost the selected step' }
        Assert-ReportGutters (Id 'tmr-report-text') 'the full-width step text'
        Click (Id 'tmr-report-mode')
        Assert-StepsPane 'Show'
        Click (Id 'tmr-result-toggle-steps')
        Assert-StepsPane 'Hide'
        $null = Wait-For 'the selected step revealed in the restored list' {
            $row = Find $element::AutomationIdProperty 'tmr-result-step-179'
            $viewport = Scroll-Presenter $row
            $viewport -and !$row.Current.IsOffscreen -and $viewport.Current.BoundingRectangle.Contains($row.Current.BoundingRectangle)
        }
        Click (Id 'tmr-result-close')
        $null = Wait-For 'step report to close' { !(Find $element::AutomationIdProperty 'tmr-result-toggle-steps') }
        Assert-StepPosition 'closed'
        Click (Id 'tmr-result-step-179')
        Click (Id 'fixture-results-finish')
        Click (Id 'tmr-result-summary')
        Assert-ReportGutters (Named 'Final Test Summary - Overview' $type::Text) 'the split Final summary table'
        Click (Id 'tmr-report-chart')
        Assert-StepsPane 'Show'
        Select-ComboItem (Id 'tmr-performance-metric') 'Turnaround'
        $label = 'Read latency under competing writes minus under competing reads'
        function Tick-Spacing {
            $chart = Find $element::NameProperty $label $type::Text
            $plot = Scroll-Presenter $chart
            if (!$plot) { return }
            $first = Find $element::NameProperty '25' $type::Text $plot
            $second = Find $element::NameProperty '50' $type::Text $plot
            if (!$first -or !$second -or $first.Current.IsOffscreen -or $second.Current.IsOffscreen) { return }
            $a = $first.Current.BoundingRectangle
            $b = $second.Current.BoundingRectangle
            if ($plot.Current.BoundingRectangle.Contains($a) -and $plot.Current.BoundingRectangle.Contains($b) -and $b.Left -gt $a.Right) {
                return $b.Left - $a.Left
            }
        }
        $wideChart = (Named $label $type::Text).Current.BoundingRectangle
        $wideSpacing = Wait-For 'Turnaround ticks for the 25% and 50% measurements' { Tick-Spacing }
        Click (Id 'tmr-result-toggle-steps')
        Assert-StepsPane 'Hide'
        $null = Wait-For 'visible steps on the left and filtered chart on the right' {
            $row = Find $element::AutomationIdProperty 'tmr-result-summary'
            $list = Scroll-Presenter $row
            $chart = Find $element::NameProperty $label $type::Text
            $row -and !$row.Current.IsOffscreen -and $list -and $chart -and !$chart.Current.IsOffscreen -and
                $list.Current.BoundingRectangle.Right -le $chart.Current.BoundingRectangle.Left -and
                $chart.Current.BoundingRectangle.Left - $wideChart.Left -gt $window.Current.BoundingRectangle.Width / 5
        }
        $null = Wait-For 'Turnaround plot rescaled to the narrower report pane' {
            $spacing = Tick-Spacing
            $spacing -gt 0 -and $spacing -lt 0.85 * $wideSpacing
        }
        Click (Id 'tmr-result-step-179')
        $null = Text-Matching $stepTitle
        if (Find $element::AutomationIdProperty 'tmr-performance-metric') { throw 'Step selection left the summary chart in the report pane' }
        Click (Id 'tmr-result-summary')
        Assert-StepsPane 'Hide'
        $null = Wait-For 'returning to the summary restores the chart and its Turnaround filter' {
            $combo = Find $element::AutomationIdProperty 'tmr-performance-metric'
            if (!$combo) { return }
            $selection = $combo.GetCurrentPattern([System.Windows.Automation.SelectionPattern]::Pattern).Current.GetSelection()
            $selection.Count -eq 1 -and $selection[0].Current.Name -ceq 'Turnaround' -and (Find $element::NameProperty $label $type::Text)
        }
        Click (Id 'tmr-result-toggle-steps')
        Assert-StepsPane 'Show'
        Click (Id 'tmr-result-close')
        $null = Wait-For 'closing the full-width chart returns to the summary row' {
            $row = Find $element::AutomationIdProperty 'tmr-result-summary'
            $row -and !$row.Current.IsOffscreen -and !(Find $element::AutomationIdProperty 'tmr-performance-metric') -and
                !(Find $element::AutomationIdProperty 'tmr-result-toggle-steps')
        }
        Close-FixtureWindow
        return
    }
    function Assert-Skin($name, $margin) {
        $null = Wait-For "skin '$name' with margin $margin" {
            $combo = Find $element::AutomationIdProperty 'tmr-appearance-skin'
            if (!$combo) { return $false }
            $selected = $combo.GetCurrentPattern([System.Windows.Automation.SelectionPattern]::Pattern).Current.GetSelection()
            $slider = Find $element::AutomationIdProperty 'outer_margin'
            $slider -and $selected.Count -eq 1 -and $selected[0].Current.Name -ceq $name -and
                $slider.GetCurrentPattern([System.Windows.Automation.RangeValuePattern]::Pattern).Current.Value -eq $margin
        }
    }
    function Open-FixtureFile($path, [switch]$CloseOwner, $trigger = $null, [switch]$SaveSuggested, [switch]$ConfirmOverwrite,
        [string[]]$ExpectedTypes) {
        if ($ConfirmOverwrite -and !$SaveSuggested) { throw 'Overwrite confirmation requires an isolated test-home Save picker.' }
        if (!$trigger) { $trigger = Id 'tmr-appearance-load' }
        # Recheck candidates until the Shell opens a modal picker owned by the original frame.
        $owner = $fixtureFrame
        if (![TmrFixtureDialog]::IsFixtureWindow($owner, $FixturePid) -or ![TmrFixtureDialog]::IsWindowEnabled($owner)) {
            throw 'Expected an enabled fixture frame before opening the picker'
        }
        Click $trigger
        try {
            $picker = Wait-For 'an owned file picker with its fixture disabled' {
                if ([TmrFixtureDialog]::IsWindowEnabled($owner)) { return }
                foreach ($candidate in [TmrFixtureDialog]::Dialogs($FixturePid)) {
                    if (![TmrFixtureDialog]::IsOwnedBy($candidate, $owner) -or ![TmrFixtureDialog]::IsWindowEnabled($candidate)) { continue }
                    $peer = $element::FromHandle($candidate)
                    if ((Find $element::AutomationIdProperty 'FileNameControlHost' $null $peer) -or
                        (Find $element::AutomationIdProperty '1148' $null $peer)) { return $candidate }
                }
            }
        } catch {
            Write-Host "Fixture PID $FixturePid frame $owner enabled=$([TmrFixtureDialog]::IsWindowEnabled($owner))"
            foreach ($candidate in [TmrFixtureDialog]::Dialogs($FixturePid)) {
                Write-Host "Dialog $candidate owner=$([TmrFixtureDialog]::GetWindow($candidate, 4)) enabled=$([TmrFixtureDialog]::IsWindowEnabled($candidate))"
            }
            throw
        }
        $dialog = $element::FromHandle($picker)
        if ($ExpectedTypes) {
            $combo = Wait-For 'the native file-type combo' {
                $control = Find $element::AutomationIdProperty '1136' $null $dialog  # cmb1 in the common dialog
                if ($control -and $control.Current.NativeWindowHandle) { return [IntPtr]$control.Current.NativeWindowHandle }
            }
            # CB_GETCOUNT, CB_GETLBTEXTLEN and CB_GETLBTEXT read the options without opening a global popup.
            $count = [TmrFixtureDialog]::ReadCombo($combo, 0x0146, [IntPtr]::Zero, $null).ToInt32()
            $items = @(for ($i = 0; $i -lt $count; $i++) {
                $length = [TmrFixtureDialog]::ReadCombo($combo, 0x0149, [IntPtr]$i, $null).ToInt32()
                $name = [Text.StringBuilder]::new($length + 1)
                [void][TmrFixtureDialog]::ReadCombo($combo, 0x0148, [IntPtr]$i, $name)
                $name.ToString()
            })
            $selected = [TmrFixtureDialog]::ReadCombo($combo, 0x0147, [IntPtr]::Zero, $null).ToInt32()  # CB_GETCURSEL
            if ($selected -ne 0 -or ($items -join '|') -cne ($ExpectedTypes -join '|')) {
                throw "File-type choices [$($items -join ', ')] with selection $selected; expected [$($ExpectedTypes -join ', ')] with selection 0."
            }
        }
        # On Server, UIA reports the native file picker buttons and edit as plain panes without Value or Invoke patterns.
        # Address the fixture's real Win32 controls directly to avoid sending keystrokes to another desktop window.
        $buttonId = '2'
        if ($SaveSuggested) {
            # Only the disposable fixture home may receive the suggested export. Fail before pressing Save if the picker opened elsewhere.
            $null = Wait-For 'the isolated test-home folder in the Save picker' {
                foreach ($item in $dialog.FindAll($scope, (Condition $element::ClassNameProperty 'ToolbarWindow32'))) {
                    if ($item.Current.Name -match '\\tmr-test-home-[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}$') { return $true }
                }
            }
            $buttonId = '1'
        }
        if ($path) {
            $field = Wait-For 'the file name edit' {
                $nameHost = Find $element::AutomationIdProperty 'FileNameControlHost' $null $dialog
                if ($nameHost) {
                    $edit = Find $element::ControlTypeProperty $type::Edit $null $nameHost
                    if ($edit) { return $edit }
                    # Server can expose the native filename Edit as a Pane with its Win32 control ID.
                    $edit = Find $element::AutomationIdProperty '1001' $null $nameHost
                    if ($edit -and $edit.Current.NativeWindowHandle -and $edit.Current.ClassName -eq 'Edit') { return $edit }
                }
                foreach ($entry in $dialog.FindAll($scope, (Condition $element::AutomationIdProperty '1148'))) {
                    if ($entry.Current.ClassName -eq 'Edit' -and $entry.Current.NativeWindowHandle) { return $entry }
                }
            }
            $setText = $null
            if ($field.TryGetCurrentPattern([System.Windows.Automation.ValuePattern]::Pattern, [ref]$setText) -and !$setText.Current.IsReadOnly) {
                $setText.SetValue($path)
            } else {
                $result = [IntPtr]::Zero
                # EM_SETSEL + EM_REPLACESEL lets the Common Item Dialog observe an edit even when it preselected an existing filename.
                $editHandle = [IntPtr]$field.Current.NativeWindowHandle
                # The Shell caps typed input at 259 characters on Server. The fixture types multiple quoted paths to simulate a selection.
                if ($path.Length -gt 259) {
                    [void][TmrFixtureDialog]::SendEditMessage($editHandle, 0x00C5, [IntPtr]$path.Length, [IntPtr]::Zero, 2, 3000, [ref]$result)
                }
                $selected = [TmrFixtureDialog]::SendEditMessage($editHandle, 0x00B1, [IntPtr]::Zero, [IntPtr](-1), 2, 3000, [ref]$result)
                $set = [TmrFixtureDialog]::SendMessageTimeout($editHandle, 0x00C2, [IntPtr]::Zero, $path, 2, 3000, [ref]$result)
                if ($selected -eq [IntPtr]::Zero -or $set -eq [IntPtr]::Zero) { throw 'Could not edit the file name for the fixture' }
                $actual = [IntPtr]::Zero
                [void][TmrFixtureDialog]::SendEditMessage($editHandle, 0x000E, [IntPtr]::Zero, [IntPtr]::Zero, 2, 3000, [ref]$actual)
                if ($actual.ToInt32() -ne $path.Length) { throw "Picker file name contains $actual of $($path.Length) characters" }
            }
            $buttonId = '1'
        }
        $button = Wait-For "file picker button $buttonId on its owned dialog" {
            $child = [TmrFixtureDialog]::GetDlgItem($picker, [int]$buttonId)
            if ($child -ne [IntPtr]::Zero) { return $child }
            $match = Find $element::AutomationIdProperty $buttonId $null $dialog
            if ($match -and $match.Current.NativeWindowHandle) { return [IntPtr]$match.Current.NativeWindowHandle }
        }
        if (![TmrFixtureDialog]::PostMessage($button, 0x00F5, [IntPtr]::Zero, [IntPtr]::Zero)) {
            throw "Could not press file picker button $buttonId"
        }
        if ($ConfirmOverwrite) {
            $yes = Wait-For 'overwrite confirmation owned by the isolated Save picker' {
                if ([TmrFixtureDialog]::IsWindowEnabled($picker)) { return }
                foreach ($hwnd in [TmrFixtureDialog]::Dialogs($FixturePid)) {
                    if (![TmrFixtureDialog]::IsOwnedBy($hwnd, $picker) -or ![TmrFixtureDialog]::IsWindowEnabled($hwnd)) { continue }
                    $prompt = $element::FromHandle($hwnd)
                    # This Shell exposes the TaskDialog Yes/No as nested native controls.
                    $accept = Find $element::AutomationIdProperty 'CommandButton_6' $null $prompt
                    $decline = Find $element::AutomationIdProperty 'CommandButton_7' $null $prompt
                    if ($accept -and $decline -and $accept.Current.NativeWindowHandle) { return [IntPtr]$accept.Current.NativeWindowHandle }
                }
            }
            if (![TmrFixtureDialog]::PostMessage($yes, 0x00F5, [IntPtr]::Zero, [IntPtr]::Zero)) {
                throw 'Could not approve overwrite of the isolated fixture plan'
            }
        }
        if ($CloseOwner) {
            $null = Wait-For 'the missing-file prompt to disable its picker' { ![TmrFixtureDialog]::IsWindowEnabled($picker) }
            if (![TmrFixtureDialog]::PostMessage($owner, 0x0010, [IntPtr]::Zero, [IntPtr]::Zero)) { throw 'Could not close the fixture' }
            $null = Wait-For 'the fixture, its picker and the missing-file prompt to close' {
                $desktop.FindAll([System.Windows.Automation.TreeScope]::Children, $pidCondition).Count -eq 0
            }
            return
        }
        $null = Wait-For 'the picker to release the fixture window' { [TmrFixtureDialog]::IsWindowEnabled($owner) }
    }
    if ($PlanBuilder) {
        if (!(Find $element::AutomationIdProperty 'tmr-plan-builder')) { Click (Id 'tmr-run-setup') }
        Click (Id 'tmr-plan-builder')
        if ((Named 'Start' $type::Button).Current.IsEnabled) { throw 'Start can launch the previous plan while editing.' }
        $planType = 'TMR plans (*.tmrplan.json)'
        $loadTypes = 'All supported files', $planType, 'TMR configs (*.json)', 'TM5 configs (*.cfg)', 'All files'
        Open-FixtureFile $null -trigger (Named ('Open' + [char]0x2026) $type::Button) -ExpectedTypes @($planType, 'All files')
        Open-FixtureFile $null -trigger (Named ('Add config' + [char]0x2026) $type::Button) -ExpectedTypes @(
            'All supported files', 'TMR configs (*.json)', 'TM5 configs (*.cfg)', 'All files')
        $label = (Id 'tmr-plan-overrides-label').Current.BoundingRectangle
        $inputBox = (Id 'tmr-plan-overrides').Current.BoundingRectangle
        if ($inputBox.IsEmpty -or $label.IsEmpty -or [Math]::Abs($label.Left - $inputBox.Left) -gt 4 -or $inputBox.Top -lt $label.Bottom - 1) {
            throw "Run overrides label ($label) and input ($inputBox) should line up vertically."
        }
        Select-ComboItem (Named 'Memory allocation' $type::ComboBox) 'Each block pass'
        Click (Named 'Add size sweep' $type::Button)
        if (!(Id 'tmr-plan-all-charts').Current.HelpText.StartsWith('Selected.')) { throw 'All charts should start selected.' }
        # Move focus off Add size sweep so the scroller doesn't immediately bring that button back into view.
        (Id 'tmr-plan-all-charts').SetFocus()
        $walker = [System.Windows.Automation.TreeWalker]::ControlViewWalker
        $parent = $walker.GetParent((Id 'tmr-plan-all-charts'))
        while ($parent -and $parent.Current.ProcessId -eq $FixturePid) {
            $scroll = $null
            if ($parent.TryGetCurrentPattern([System.Windows.Automation.ScrollPattern]::Pattern, [ref]$scroll) -and $scroll.Current.VerticallyScrollable) {
                $scroll.SetScrollPercent(-1, 100)
                break
            }
            $parent = $walker.GetParent($parent)
        }
        # Wrapped captions give the same row different button heights. Test its shared vertical centre and horizontal gaps.
        $null = Wait-For 'the report choices to have consistent compact spacing' {
            if ($scroll -and $scroll.Current.VerticallyScrollable -and $scroll.Current.VerticalScrollPercent -lt 99) {
                $scroll.SetScrollPercent(-1, 100)
                return
            }
            $all = (Find $element::AutomationIdProperty 'tmr-plan-all-charts').Current.BoundingRectangle
            $latency = (Find $element::NameProperty 'Latency by size' $type::Button).Current.BoundingRectangle
            $bandwidth = (Find $element::NameProperty 'Bandwidth by size' $type::Button).Current.BoundingRectangle
            if (!$all -or !$latency -or !$bandwidth -or $all.IsEmpty -or $latency.IsEmpty -or $bandwidth.IsEmpty) { return }
            $firstGap = $latency.Left - $all.Right
            $secondGap = $bandwidth.Left - $latency.Right
            $rowCentre = $all.Top + $all.Height / 2
            [Math]::Abs($latency.Top + $latency.Height / 2 - $rowCentre) -le 1 -and
                [Math]::Abs($bandwidth.Top + $bandwidth.Height / 2 - $rowCentre) -le 1 -and
                $firstGap -gt 0 -and $secondGap -gt 0 -and [Math]::Max($firstGap, $secondGap) -lt $all.Height / 3 -and
                [Math]::Abs($firstGap - $secondGap) -le 1
        }
        Click (Named 'Bandwidth by size' $type::Button)
        $null = Wait-For 'All charts to clear after choosing a chart' {
            $all = Find $element::AutomationIdProperty 'tmr-plan-all-charts'
            $all -and !$all.Current.HelpText.StartsWith('Selected.')
        }
        Click (Id 'tmr-plan-all-charts')
        $null = Wait-For 'All charts to become selected again' {
            $all = Find $element::AutomationIdProperty 'tmr-plan-all-charts'
            $all -and $all.Current.HelpText.StartsWith('Selected.')
        }
        Click (Named 'Duplicate' $type::Button)
        Click (Named 'Remove' $type::Button)
        $saveLabel = 'Save' + [char]0x2026
        $saveAs = 'Save as' + [char]0x2026
        function Save-FixturePlan($button, $entered, $expected) {
            Open-FixtureFile $entered -trigger (Named $button $type::Button) -SaveSuggested
            $pattern = '^Saved .+[\\/]' + [regex]::Escape($expected) + '$'
            $path = (Text-Matching $pattern).Current.Name.Substring(6)
            if (!(Test-Path -LiteralPath $path -PathType Leaf) -or [IO.Path]::GetFileName($path) -cne $expected) {
                throw "Expected saved plan '$expected', got '$path'"
            }
            return $path
        }
        $null = Save-FixturePlan $saveLabel $null 'experiment.tmrplan.json'
        $complete = Save-FixturePlan $saveAs 'explicit.tmrplan.json' 'explicit.tmrplan.json'
        # A bare basename and the full suffix must resolve to the same Shell overwrite prompt and target.
        [IO.File]::WriteAllText($complete, 'fixture overwrite sentinel')
        Open-FixtureFile 'explicit' -trigger (Named $saveAs $type::Button) -SaveSuggested -ConfirmOverwrite
        $null = Wait-For 'the approved overwrite to replace the sentinel at the original filename' {
            (Get-Content -LiteralPath $complete -Raw) -match '"blocks"'
        }
        $saved = Save-FixturePlan $saveAs 'builder-test' 'builder-test.tmrplan.json'
        $recipe = Get-Content -LiteralPath $saved -Raw | ConvertFrom-Json
        if ($recipe.run.allocation -cne 'per_plan') { throw 'The saved allocation should be per block pass.' }
        function Assert-SetupFile($path, [bool]$experiment) {
            $null = Wait-For "Run setup to select '$path' with active experiment=$experiment" {
                $builder = Find $element::AutomationIdProperty 'tmr-plan-builder' $type::Button
                $argsBox = Find $element::NameProperty 'Command-line parameters' $type::Edit
                if (!$builder -or !$argsBox) { return }
                $parameters = $argsBox.GetCurrentPattern([System.Windows.Automation.ValuePattern]::Pattern).Current.Value
                $help = $builder.Current.HelpText
                $resolved = if ($experiment) { $help.StartsWith('Active experiment') } else { $help -ceq 'Build an experiment plan.' }
                $configs = [regex]::Matches($parameters, '(?:^|\s)"?config=')
                $selection = if ($null -eq $path) {
                    $configs.Count -eq 0
                } else {
                    $configs.Count -eq 1 -and $parameters -imatch ('(?:^|\s)"?config=' + [regex]::Escape($path) + '"?(?:\s|$)')
                }
                $resolved -and $selection -and (Find $element::NameProperty 'Start' $type::Button).Current.IsEnabled
            }
        }
        $folder = Split-Path -Parent $saved
        $configFolder = [IO.Directory]::CreateDirectory((Join-Path $folder 'configs'))
        $userPlan = Join-Path $configFolder.FullName 'run-draft.tmrplan.json'
        Copy-Item -LiteralPath $saved -Destination $userPlan
        $userPlanText = [IO.File]::ReadAllText($userPlan)
        function Assert-NoGeneratedPlans {
            $planDirs = (Join-Path $folder 'configs'), (Join-Path $folder 'settings')
            $files = @(Get-ChildItem -LiteralPath $planDirs -Filter '*.tmrplan.json' -File -Recurse)
            if ($files.Count -ne 1 -or $files[0].FullName -ine $userPlan -or [IO.File]::ReadAllText($userPlan) -cne $userPlanText) {
                throw 'Expected only the original user plan in configs and settings after Use in Run setup.'
            }
        }
        Click (Named 'Use in Run setup' $type::Button)
        Assert-SetupFile $saved $true
        Assert-NoGeneratedPlans
        $previousLabel = $recipe.blocks[0].label
        foreach ($newLabel in 'Trial only', 'Revised trial') {
            Click (Id 'tmr-plan-builder')
            $labelBox = Named 'Block label' $type::Edit
            $labelBox.SetFocus()
            $label = $labelBox.GetCurrentPattern([System.Windows.Automation.ValuePattern]::Pattern)
            if ($label.Current.Value -cne $previousLabel) { throw "Reopened builder did not retain '$previousLabel'." }
            $label.SetValue($newLabel)
            # SetValue updates the edit control before the builder necessarily receives TextChanged.
            $null = Wait-For "the selected block to show '$newLabel' before applying the plan" {
                $block = Find $element::HelpTextProperty 'Selected block.' $type::Button
                $block -and $block.Current.Name.Contains($newLabel)
            }
            Click (Named 'Use in Run setup' $type::Button)
            Assert-SetupFile $null $true
            $expectedCaption = "Memory experiment${dot}Unsaved plan${dot}cycles=1"
            $null = Wait-For 'the unsaved plan name and effective cycles in the Run setup caption' {
                (Find $element::AutomationIdProperty 'tmr-run-config-caption').Current.Name -ceq $expectedCaption
            }
            $null = Wait-For 'the active unsaved plan in the Plan menu' {
                foreach ($button in $window.FindAll($scope, (Condition $element::ControlTypeProperty $type::Button))) {
                    if ($button.Current.Name -like 'Plan: unsaved*') { return $true }
                }
            }
            Assert-NoGeneratedPlans
            $previousLabel = $newLabel
        }
        $savedAgain = Get-Content -LiteralPath $saved -Raw | ConvertFrom-Json
        if ($savedAgain.blocks[0].label -cne $recipe.blocks[0].label) { throw 'Using the edited draft overwrote the named plan.' }
        $plain = Join-Path $folder 'renamed experiment.json'
        Copy-Item -LiteralPath $saved -Destination $plain
        $native = Join-Path $folder 'native v2.json'
        Copy-Item -LiteralPath (Join-Path $PSScriptRoot '../dist/configs/access_geometry.json') -Destination $native
        $tm5 = Join-Path $folder 'legacy.cfg'
        [IO.File]::WriteAllLines($tm5, [string[]]@('[Main Section]', 'Test Sequence=1', '[Global Memory Setup]', '[Test1]', 'Function=SimpleTest'))
        foreach ($file in $saved, $native, $plain, $tm5) {
            Open-FixtureFile $file -trigger (Id 'tmr-load-config') -ExpectedTypes $loadTypes
            Assert-SetupFile $file ($file -eq $saved -or $file -eq $plain)
            if ((Id 'tmr-run-config-caption').Current.Name.Contains('Unsaved plan')) { throw 'Loading a file retained the unsaved plan caption.' }
        }
        Close-FixtureWindow
        return
    }
    function Read-ChartClipboard {
        # UI Automation runs in MTA; Windows clipboard access needs an STA thread.
        $read = [PowerShell]::Create()
        $space = [RunspaceFactory]::CreateRunspace()
        try {
            $space.ApartmentState = 'STA'
            $space.Open()
            $read.Runspace = $space
            $read.AddScript('Get-Clipboard -Raw').Invoke() -join "`n"
        } finally {
            $read.Dispose()
            $space.Dispose()
        }
    }
    function Preview-Foreground {
        $text = (Named '00:12:48' $type::Text).GetCurrentPattern([System.Windows.Automation.TextPattern]::Pattern)
        $text.DocumentRange.GetAttributeValue([System.Windows.Automation.TextPattern]::ForegroundColorAttribute)
    }
    function Restore-ButtonForeground {
        $button = Id 'tmr-appearance-restore'
        $caption = Find $element::ControlTypeProperty $type::Text $null $button
        $text = $caption.GetCurrentPattern([System.Windows.Automation.TextPattern]::Pattern)
        $text.DocumentRange.GetAttributeValue([System.Windows.Automation.TextPattern]::ForegroundColorAttribute)
    }
    if ($SettingsLayout -or $Placement -or $CompareCharts -or $CompareBars -or $CompareFolder -or $FlightRecorder -or $ReadmeGallery) {
        # Compare with the client area in the same physical screen coordinates as UIA, including on a scaled display.
        Add-Type -AssemblyName WindowsBase
        Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
public static class TmrFixtureLayout {
    [StructLayout(LayoutKind.Sequential)] public struct Rect { public int Left, Top, Right, Bottom; }
    [StructLayout(LayoutKind.Sequential)] struct MonitorInfo { public int Size; public Rect Monitor, Work; public uint Flags; }
    [DllImport("user32.dll")] static extern IntPtr MonitorFromWindow(IntPtr hwnd, uint flags);
    [DllImport("user32.dll")] static extern bool GetMonitorInfo(IntPtr monitor, ref MonitorInfo info);
    [DllImport("user32.dll")] public static extern IntPtr GetAncestor(IntPtr hwnd, uint flags);
    [DllImport("user32.dll")] static extern IntPtr SetThreadDpiAwarenessContext(IntPtr context);
    [DllImport("user32.dll")] static extern bool GetClientRect(IntPtr hwnd, out Rect rect);
    [DllImport("user32.dll")] static extern bool GetWindowRect(IntPtr hwnd, out Rect rect);
    [DllImport("user32.dll")] static extern int MapWindowPoints(IntPtr from, IntPtr to, ref Rect rect, uint points);
    [DllImport("user32.dll")] static extern bool SetWindowPos(IntPtr hwnd, IntPtr after, int x, int y, int w, int h, uint flags);
    [DllImport("user32.dll")] public static extern uint GetDpiForWindow(IntPtr hwnd);
    [DllImport("user32.dll")] static extern IntPtr GetDC(IntPtr hwnd);
    [DllImport("user32.dll")] static extern int ReleaseDC(IntPtr hwnd, IntPtr dc);
    [DllImport("gdi32.dll")] static extern uint GetPixel(IntPtr dc, int x, int y);
    public static uint ScreenPixel(int x, int y) {
        IntPtr old = SetThreadDpiAwarenessContext(new IntPtr(-4));
        IntPtr dc = GetDC(IntPtr.Zero);
        try {
            uint colour = GetPixel(dc, x, y);
            if (colour == 0xffffffff) throw new InvalidOperationException("Could not sample the fixture display");
            return colour;
        } finally { ReleaseDC(IntPtr.Zero, dc); SetThreadDpiAwarenessContext(old); }
    }
    public static Rect OuterBounds(IntPtr hwnd) {
        IntPtr old = SetThreadDpiAwarenessContext(new IntPtr(-4));
        try {
            Rect rect;
            if (!GetWindowRect(hwnd, out rect)) throw new InvalidOperationException("Could not measure the fixture frame");
            return rect;
        } finally { SetThreadDpiAwarenessContext(old); }
    }
    public static Rect WorkArea(IntPtr hwnd) {
        IntPtr old = SetThreadDpiAwarenessContext(new IntPtr(-4));
        try {
            MonitorInfo info = new MonitorInfo { Size = Marshal.SizeOf(typeof(MonitorInfo)) };
            if (!GetMonitorInfo(MonitorFromWindow(hwnd, 2), ref info)) throw new InvalidOperationException("Could not measure the fixture monitor");
            return info.Work;
        } finally { SetThreadDpiAwarenessContext(old); }
    }
    public static void Move(IntPtr hwnd, int x, int y) {
        IntPtr old = SetThreadDpiAwarenessContext(new IntPtr(-4));
        try {
            if (!SetWindowPos(hwnd, IntPtr.Zero, x, y, 0, 0, 0x15)) throw new InvalidOperationException("Could not move the fixture");
        } finally { SetThreadDpiAwarenessContext(old); }
    }
    public static Rect ClientBounds(IntPtr hwnd) {
        IntPtr old = SetThreadDpiAwarenessContext(new IntPtr(-4));
        try {
            Rect rect;
            if (!GetClientRect(hwnd, out rect)) throw new InvalidOperationException("Could not measure the fixture window");
            MapWindowPoints(hwnd, IntPtr.Zero, ref rect, 2);
            return rect;
        } finally { SetThreadDpiAwarenessContext(old); }
    }
    public static void ResizeClient(IntPtr hwnd, int w, int h) {
        IntPtr old = SetThreadDpiAwarenessContext(new IntPtr(-4));
        try {
            Rect frame, client;
            if (!GetWindowRect(hwnd, out frame) || !GetClientRect(hwnd, out client) ||
                !SetWindowPos(hwnd, IntPtr.Zero, 0, 0, w + frame.Right - frame.Left - client.Right,
                              h + frame.Bottom - frame.Top - client.Bottom, 0x16)) // keep position, Z-order and activation
                throw new InvalidOperationException("Could not resize the fixture window");
        } finally { SetThreadDpiAwarenessContext(old); }
    }
}
'@
        $hwnd = [IntPtr]$window.Current.NativeWindowHandle
        if ($Placement) {
            $presenter = $window.GetCurrentPattern([System.Windows.Automation.WindowPattern]::Pattern)
            $null = Wait-For 'the saved maximized state' { $presenter.Current.WindowVisualState -eq 'Maximized' }
            $presenter.SetWindowVisualState('Normal')
            $null = Wait-For 'restored position and legacy client size' {
                $frame = [TmrFixtureLayout]::OuterBounds($hwnd)
                $client = [TmrFixtureLayout]::ClientBounds($hwnd)
                $scale = [TmrFixtureLayout]::GetDpiForWindow($hwnd) / 96.0
                $frame.Left -eq 40 -and $frame.Top -eq 40 -and
                    [Math]::Abs(($client.Right - $client.Left) - 800 * $scale) -le 1 -and
                    [Math]::Abs(($client.Bottom - $client.Top) - 720 * $scale) -le 1
            }
            [TmrFixtureLayout]::Move($hwnd, 64, 72)
            $null = Wait-For 'the moved window' {
                $frame = [TmrFixtureLayout]::OuterBounds($hwnd)
                $frame.Left -eq 64 -and $frame.Top -eq 72
            }
            $presenter.SetWindowVisualState('Maximized')
            $null = Wait-For 'the maximized window before closing' { $presenter.Current.WindowVisualState -eq 'Maximized' }
            Close-FixtureWindow
            return
        }
        function Client-Frame {
            $r = [TmrFixtureLayout]::ClientBounds($hwnd)
            [Windows.Rect]::new($r.Left, $r.Top, $r.Right - $r.Left, $r.Bottom - $r.Top)
        }
        function Assert-FilesCollapsed {
            $null = Wait-For 'Selected files collapsed with the bulk picker available' {
                (Find $element::AutomationIdProperty 'tmr-compare-files-toggle') -and
                    (Find $element::AutomationIdProperty 'tmr-compare-select-files').Current.IsEnabled -and
                    !(Find $element::AutomationIdProperty 'tmr-compare-path-a') -and
                    !(Find $element::AutomationIdProperty 'tmr-compare-promote-h') -and
                    !(Find $element::AutomationIdProperty 'tmr-compare-share-a')
            }
        }
        function Open-FileControls {
            if (!(Find $element::AutomationIdProperty 'tmr-compare-path-a')) { Click (Id 'tmr-compare-files-toggle') }
            $null = Id 'tmr-compare-path-a'
        }
        function Close-ComparedFiles([int]$count) {
            # Loading results replaces the heading after the picker closes. Use the button in the completed chart.
            $null = Wait-For "the completed $count-file chart and its Selected files button" {
                $toggle = Find $element::AutomationIdProperty 'tmr-compare-files-toggle' $type::Button
                if (!$toggle -or $toggle.Current.Name -cne "Selected files ($count/8)" -or
                    !(Find $element::AutomationIdProperty 'tmr-performance-metric' $type::ComboBox)) { return }
                if (!(Find $element::AutomationIdProperty 'tmr-compare-path-a' $type::Button)) { return $true }
                $invoke = $null
                if (!$toggle.Current.IsEnabled -or !$toggle.TryGetCurrentPattern([System.Windows.Automation.InvokePattern]::Pattern, [ref]$invoke)) { return }
                $invoke.Invoke()
                $true
            }
            Assert-FilesCollapsed
        }
        if ($ReadmeGallery) {
            . (Join-Path $PSScriptRoot 'capture_readme_gallery.ps1')
            Close-FixtureWindow
            return
        }
        if ($FlightRecorder) {
            $ztCpu = "ZT${dot}CPU Tctl/Tdie"
            $lhmCpu = "LHM${dot}CPU Tctl/Tdie"
            Select-MainTab 'Compare'
            Open-FileControls
            Open-FixtureFile $Baseline -trigger (Id 'tmr-compare-choose-a')
            Close-ComparedFiles 1
            Open-FileControls
            Click (Id 'tmr-compare-share-a')
            $saveZip = Named ('Save ZIP' + [char]0x2026) $type::Button
            Open-FixtureFile 'fixture.tmrrun.zip' -trigger $saveZip -SaveSuggested
            # The picker closes before the background archive helper finishes. Slow Windows runners can take longer than a UI render.
            $bundle = (Text-Matching '^Saved .+[\\/]fixture\.tmrrun\.zip$' -timeoutSeconds 60).Current.Name.Substring(6)
            if (!(Test-Path -LiteralPath $bundle -PathType Leaf)) { throw "Missing saved run bundle: $bundle" }
            Click (Named 'Close' $type::Button)
            Open-FixtureFile $bundle -trigger (Id 'tmr-compare-choose-a')
            # The previous baseline is still visible during extraction. Wait for the actual archive to replace it.
            $null = Wait-For 'the saved bundle in Compare slot A' {
                $badge = Find $element::AutomationIdProperty 'tmr-compare-path-a' $type::Button
                $badge -and (($badge.Current.HelpText -split '\r?\n') -contains $bundle)
            } -timeoutSeconds 60
            Close-ComparedFiles 1
            Open-FileControls
            Click (Id 'tmr-compare-recording-a')
            Assert-Toggle 'Test transitions' $true $true
            $null = Named 'Run start' $type::Text
            Toggle 'Test transitions'
            Assert-Toggle 'Test transitions' $false $true
            $null = Wait-For 'the hidden test transition labels' { !(Find $element::NameProperty 'Run start' $type::Text) }
            $first = Named 'First error' $type::Button
            Click $first
            $null = Text-Matching '^Counter interval'
            $overview = Named 'Full run' $type::Button
            if (!$overview.Current.IsEnabled) { throw 'First error did not zoom the recording' }
            Click $overview
            Toggle 'Test transitions'
            Assert-Toggle 'Test transitions' $true $true
            $null = Named 'Run start' $type::Text
            $presenter = $window.GetCurrentPattern([System.Windows.Automation.WindowPattern]::Pattern)
            $presenter.SetWindowVisualState('Maximized')
            $null = Wait-For 'the overview and close control on the maximized analyser' {
                $overview = Find $element::AutomationIdProperty 'tmr-recording-overview'
                $close = Find $element::AutomationIdProperty 'tmr-panel-close'
                $presenter.Current.WindowVisualState -eq 'Maximized' -and $overview -and
                    !$overview.Current.IsOffscreen -and $overview.Current.BoundingRectangle.Width -gt (Client-Frame).Width * 0.7 -and $close
            }
            function Drag-Recording($id, $from, $to, [switch]$CheckPreview) {
                $bounds = (Id $id).Current.BoundingRectangle
                $point = New-Object TmrResultInput+Point
                if (![TmrResultInput]::GetPhysicalCursorPos([ref]$point)) { throw 'Could not save cursor position' }
                $y = [int]($bounds.Top + $bounds.Height / 2)
                try {
                    Check-ResultWindow
                    if ($CheckPreview) {
                        # Sample the actual plot above the trace, away from the pointer and the grid.
                        $sampleY = [int]($bounds.Top + $bounds.Height * 0.13)
                        $nearX = [int]($bounds.Left + $bounds.Width * ($from + ($to - $from) / 3))
                        $farX = [int]($bounds.Left + $bounds.Width * ($from + ($to - $from) * 0.75))
                        $nearBefore = [TmrFixtureLayout]::ScreenPixel($nearX, $sampleY)
                        $farBefore = [TmrFixtureLayout]::ScreenPixel($farX, $sampleY)
                    }
                    [TmrResultInput]::MovePointer([int]($bounds.Left + $from * $bounds.Width), $y)
                    [TmrResultInput]::mouse_event(2, 0, 0, 0, [UIntPtr]::Zero)
                    foreach ($part in 1..4) {
                        Check-ResultWindow
                        $at = $from + ($to - $from) * $part / 4
                        [TmrResultInput]::MovePointer([int]($bounds.Left + $at * $bounds.Width), $y)
                        Start-Sleep -Milliseconds 45
                        if ($CheckPreview -and $part -eq 2) {
                            $null = Wait-For 'a visible band covering only the first half of the drag while held' {
                                [TmrFixtureLayout]::ScreenPixel($nearX, $sampleY) -ne $nearBefore -and
                                    [TmrFixtureLayout]::ScreenPixel($farX, $sampleY) -eq $farBefore
                            }
                        }
                    }
                    if ($CheckPreview) {
                        $null = Wait-For 'the band to extend with the pointer before release' {
                            [TmrFixtureLayout]::ScreenPixel($farX, $sampleY) -ne $farBefore
                        }
                    }
                } finally {
                    [TmrResultInput]::mouse_event(4, 0, 0, 0, [UIntPtr]::Zero)
                    $null = [TmrResultInput]::SetPhysicalCursorPos($point.X, $point.Y)
                }
                if ($CheckPreview) {
                    $null = Wait-For 'the released range to zoom and its highlight to clear' {
                        (Find $element::NameProperty 'Full run' $type::Button).Current.IsEnabled -and
                            [TmrFixtureLayout]::ScreenPixel($nearX, $sampleY) -eq $nearBefore -and
                            [TmrFixtureLayout]::ScreenPixel($farX, $sampleY) -eq $farBefore
                    }
                }
            }
            Initialize-ResultInput
            $bounds = (Id 'tmr-recording-selection').Current.BoundingRectangle
            $previous = New-Object TmrResultInput+Point
            if (![TmrResultInput]::GetPhysicalCursorPos([ref]$previous)) { throw 'Could not save the recorder test cursor' }
            try {
                Check-ResultWindow
                $stepLabel = "Cycle 1${dot}Step 2${dot}Second step with a long recorded name"
                $stepBounds = (Named $stepLabel $type::Text).Current.BoundingRectangle
                [TmrResultInput]::MovePointer([int]($stepBounds.Left + 12), [int]($stepBounds.Top + $stepBounds.Height / 2))
                $null = Wait-For 'hover to show the full clipped step name' {
                    $tip = Find $element::ControlTypeProperty $type::ToolTip
                    $tip -and ($tip.Current.Name -eq $stepLabel -or (Find $element::NameProperty $stepLabel $type::Text $tip))
                }
                $x = [int]($bounds.Left + $bounds.Width * 0.7)
                $y = [int]($bounds.Top + $bounds.Height / 2)
                if (![TmrResultInput]::SetPhysicalCursorPos($x, $y)) { throw "Could not position recorder cursor at $x,$y" }
                [TmrResultInput]::mouse_event(0x0800, 0, 0, 120, [UIntPtr]::Zero)
                Start-Sleep -Milliseconds 150
                if ((Named 'Full run' $type::Button).Current.IsEnabled) { throw 'An ordinary wheel changed the recorder zoom' }
                Check-ResultWindow
                [TmrResultInput]::keybd_event(0x11, 0, 0, [UIntPtr]::Zero)
                $outside = (Id 'tmr-recording-traces').Current.BoundingRectangle
                $null = [TmrResultInput]::SetPhysicalCursorPos([int]($outside.Left + $outside.Width / 2), [int]($outside.Top + $outside.Height / 2))
                [TmrResultInput]::mouse_event(0x0800, 0, 0, 120, [UIntPtr]::Zero)
                Start-Sleep -Milliseconds 250
                if ((Named 'Full run' $type::Button).Current.IsEnabled) { throw 'Ctrl+wheel over trace settings changed the chart range' }
                Check-ResultWindow
                $null = [TmrResultInput]::SetPhysicalCursorPos($x, $y)
                [TmrResultInput]::mouse_event(0x0800, 0, 0, 120, [UIntPtr]::Zero)
                $null = Wait-For 'Ctrl+wheel to zoom the plot under the pointer' { (Find $element::NameProperty 'Full run' $type::Button).Current.IsEnabled }
                $zoom = (Text-Matching '^Overview ').Current.Name
                $over = (Id 'tmr-overview-selection').Current.BoundingRectangle
                Check-ResultWindow
                $null = [TmrResultInput]::SetPhysicalCursorPos([int]($over.Left + $over.Width / 2), [int]($over.Top + $over.Height / 2))
                [TmrResultInput]::mouse_event(0x0800, 0, 0, 120, [UIntPtr]::Zero)
                $null = Wait-For 'Ctrl+wheel over the overview to zoom its selection' { (Text-Matching '^Overview ').Current.Name -ne $zoom }
            } finally {
                [TmrResultInput]::keybd_event(0x11, 0, 2, [UIntPtr]::Zero)
                $null = [TmrResultInput]::SetPhysicalCursorPos($previous.X, $previous.Y)
            }
            Click (Named 'Full run' $type::Button)
            $null = Wait-For 'full range before the drag' { !(Find $element::NameProperty 'Full run' $type::Button).Current.IsEnabled }
            Drag-Recording 'tmr-recording-selection' 0.15 0.45 -CheckPreview
            $zoom = (Text-Matching '^Overview ').Current.Name
            Drag-Recording 'tmr-overview-selection' 0.30 0.55
            $null = Wait-For 'the selected interval to move in the overview' {
                (Text-Matching '^Overview ').Current.Name -ne $zoom
            }
            $moved = (Text-Matching '^Overview ').Current.Name
            Drag-Recording 'tmr-overview-selection' 0.70 0.80
            $null = Wait-For 'the right edge of the overview selection to extend' {
                (Text-Matching '^Overview ').Current.Name -ne $moved
            }
            $plot = (Id 'tmr-recording-selection').Current.BoundingRectangle
            try {
                Check-ResultWindow
                $null = [TmrResultInput]::SetPhysicalCursorPos([int]($plot.Left + $plot.Width / 2), [int]($plot.Top + $plot.Height / 2))
                [TmrResultInput]::mouse_event(8, 0, 0, 0, [UIntPtr]::Zero)
                [TmrResultInput]::mouse_event(16, 0, 0, 0, [UIntPtr]::Zero)
                $null = Wait-For 'right-click to restore the range before resizing' { (Text-Matching '^Overview ').Current.Name -eq $moved }
            } finally { $null = [TmrResultInput]::SetPhysicalCursorPos($previous.X, $previous.Y) }
            Click (Named 'Full run' $type::Button)
            $null = Wait-For 'full range before hovering a measured reading' { !(Find $element::NameProperty 'Full run' $type::Button).Current.IsEnabled }
            try {
                Check-ResultWindow
                $bounds = (Id 'tmr-recording-selection').Current.BoundingRectangle
                # This fixture records 44 degrees at 24 s on a 40-50 degree axis over 60 s.
                $hoverX = [int]($bounds.Left + $bounds.Width * 0.40)
                $hoverY = [int]($bounds.Top + $bounds.Height * 0.60)
                [TmrResultInput]::MovePointer($hoverX, $hoverY)
                $null = Wait-For 'hover to identify the CPU reading at 24 seconds' {
                    $tip = Find $element::AutomationIdProperty 'tmr-recording-reading-tooltip'
                    $tip -and $tip.Current.Name.StartsWith($ztCpu) -and $tip.Current.Name -match '44\.0.*00:00:24'
                }
                [TmrResultInput]::MovePointer($hoverX, [int]($bounds.Top + $bounds.Height * 0.10))
                $null = Wait-For 'the tooltip to clear away from the reading' {
                    !(Find $element::AutomationIdProperty 'tmr-recording-reading-tooltip')
                }
                # The one recorded counter increase is at 30 s. Hover high on the stroke, clear of the temperature traces.
                [TmrResultInput]::MovePointer([int]($bounds.Left + $bounds.Width / 2), [int]($bounds.Top + $bounds.Height * 0.10))
                $null = Wait-For 'hover to identify the sampled error increase at 30 seconds' {
                    $tip = Find $element::AutomationIdProperty 'tmr-recording-event-tooltip'
                    $tip -and $tip.Current.Name -match '00:00:30' -and $tip.Current.Name -match 'Test error count \+1'
                }
            } finally { $null = [TmrResultInput]::SetPhysicalCursorPos($previous.X, $previous.Y) }
            Click (Id 'tmr-panel-close')
            Click (Id 'tmr-baseline-inspect')
            Click (Id 'tmr-run-recording')
            $null = Named 'First error' $type::Button
            $null = Named 'Zoom in' $type::Button
            $null = Named $ztCpu $type::Text
            $null = Named $lhmCpu $type::Text
            Click (Id 'tmr-recording-sensors')
            Assert-Toggle "ZenTimings${dot}CPU Tctl/Tdie${dot}cpu/tdie" $true $true
            Assert-Toggle "LibreHardwareMonitor${dot}CPU Tctl/Tdie${dot}cpu/tdie" $true $true
            $voltageGroup = 'tmr-recording-group-voltage'
            $temperatureGroup = 'tmr-recording-group-temperature'
            $null = Wait-For 'short unit labels with temperature selected and voltage hidden' {
                $temp = Find $element::AutomationIdProperty $temperatureGroup
                $volt = Find $element::AutomationIdProperty $voltageGroup
                $temp.Current.Name -ceq 'Temperature' -and $volt.Current.Name -ceq 'Voltage' -and
                    $temp.Current.HelpText.StartsWith('Shown. Editing') -and $volt.Current.HelpText.StartsWith('Hidden.')
            }
            $rail = "LibreHardwareMonitor${dot}CPU Vcore${dot}/amdcpu/0/voltage/0"
            Click (Id $voltageGroup)
            $null = Id 'tmr-recording-voltage-selection'
            $null = Id 'tmr-recording-selection'
            $null = Wait-For 'temperature shown in the background while editing voltage' {
                $temp = Find $element::AutomationIdProperty $temperatureGroup
                $volt = Find $element::AutomationIdProperty $voltageGroup
                $temp.Current.HelpText.StartsWith('Shown. Edit this') -and $volt.Current.HelpText.StartsWith('Shown. Editing')
            }
            Assert-Toggle $rail $true $true
            $null = Wait-For 'alphabetical rail checkboxes on separate left-aligned rows' {
                $ccd = Find $element::NameProperty "ZenTimings${dot}CLDO_VDDG_CCD${dot}power_table/cldo_vddg_ccd_v" $type::CheckBox
                $iod = Find $element::NameProperty "ZenTimings${dot}CLDO_VDDG_IOD${dot}power_table/cldo_vddg_iod_v" $type::CheckBox
                if (!$ccd -or !$iod -or $ccd.Current.IsOffscreen -or $iod.Current.IsOffscreen) { return }
                $upper = $ccd.Current.BoundingRectangle
                $lower = $iod.Current.BoundingRectangle
                $upper.Height -gt 0 -and $lower.Height -gt 0 -and [Math]::Abs($upper.Left - $lower.Left) -le 1 -and
                    $upper.Bottom -le $lower.Top + 1
            }
            Toggle $rail
            Assert-Toggle $rail $false $true
            Click (Id $voltageGroup)
            $null = Wait-For 'voltage chart to hide with its picker still open' {
                !(Find $element::AutomationIdProperty 'tmr-recording-voltage-selection') -and (Find $element::NameProperty $rail $type::CheckBox)
            }
            Click (Id $voltageGroup)
            $null = Id 'tmr-recording-voltage-selection'
            Assert-Toggle $rail $false $true
            Toggle $rail
            (Id 'tmr-recording-chart-height').GetCurrentPattern([System.Windows.Automation.RangeValuePattern]::Pattern).SetValue(100)
            Click (Id 'tmr-recording-expand-voltage')
            $null = Wait-For 'expanded voltage chart and pinned overview' {
                (Find $element::AutomationIdProperty 'tmr-recording-voltage-selection') -and
                    !(Find $element::AutomationIdProperty 'tmr-recording-selection') -and (Find $element::AutomationIdProperty 'tmr-recording-overview')
            }
            Click (Id 'tmr-recording-expand-voltage')
            $null = Id 'tmr-recording-selection'
            $null = Wait-For 'restored chart height' {
                (Id 'tmr-recording-chart-height').GetCurrentPattern([System.Windows.Automation.RangeValuePattern]::Pattern).Current.Value -eq 100
            }
            $feed = 'Show LHM channels'
            Toggle $feed
            Assert-Toggle $feed $false $true
            Assert-Toggle $rail $true $false
            Click (Id 'tmr-recording-sensors')
            $null = Wait-For 'only ZenTimings CPU and voltage labels, without prefixes, in the legend' {
                (Find $element::NameProperty 'CPU Tctl/Tdie' $type::Text) -and (Find $element::NameProperty 'CLDO_VDDG_CCD' $type::Text) -and
                    !(Find $element::NameProperty $ztCpu $type::Text) -and !(Find $element::NameProperty $lhmCpu $type::Text)
            }
            Click (Id 'tmr-recording-sensors')
            Toggle $feed
            Assert-Toggle $feed $true $true
            Click (Id 'tmr-recording-sensors')
            $null = Named $ztCpu $type::Text
            $null = Named $lhmCpu $type::Text
            $null = Named "LHM${dot}CPU Vcore" $type::Text
            Open-FixtureFile $Compared -trigger (Id 'tmr-recording-locate')
            $null = Text-Matching 'belongs to another run'
            $null = Id 'tmr-recording-voltage-selection'
            if ((Id 'tmr-recording-chart-height').GetCurrentPattern([System.Windows.Automation.RangeValuePattern]::Pattern).Current.Value -ne 100) {
                throw 'An unsuccessful Locate changed the previous chart height'
            }
            Open-FixtureFile $Compared -trigger (Id 'tmr-recording-open')
            $null = Text-Matching '^standalone\.live\.jsonl'
            $null = Id 'tmr-recording-latest'
            Click (Id 'tmr-recording-sensors')
            Click (Id 'tmr-recording-group-fan')
            $list = Id 'tmr-recording-channel-list'
            $scroll = $list.GetCurrentPattern([System.Windows.Automation.ScrollPattern]::Pattern)
            $lastFan = "ZenTimings${dot}Fan #32${dot}fan/32"
            $null = Wait-For 'the last sensor in the same scrolling checklist' {
                $scroll.SetScrollPercent(-1, 100)
                $row = Find $element::NameProperty $lastFan $type::CheckBox
                $row -and !$row.Current.IsOffscreen -and $list.Current.BoundingRectangle.Contains($row.Current.BoundingRectangle)
            }
            (Named $lastFan $type::CheckBox).SetFocus()
            Result-Key ' '
            Assert-Toggle $lastFan $false $true
            if ($scroll.Current.VerticalScrollPercent -lt 95) { throw 'Toggling a sensor moved the list away from the selected row' }
            $scroll.SetScrollPercent(-1, 0)
            $null = Wait-For 'the first sensor after scrolling back up' {
                $row = Find $element::NameProperty "ZenTimings${dot}Fan #1${dot}fan/1" $type::CheckBox
                $row -and !$row.Current.IsOffscreen
            }
            $scroll.SetScrollPercent(-1, 100)
            Assert-Toggle $lastFan $false $true
            Click (Id 'tmr-panel-close')
            $null = Id 'tmr-history-heading'
            Close-FixtureWindow
            return
        }
        if ($CompareFolder) {
            $scale = [TmrFixtureLayout]::GetDpiForWindow($hwnd) / 96.0
            [TmrFixtureLayout]::ResizeClient($hwnd, [Math]::Round(720 * $scale), [Math]::Round(680 * $scale))
            Select-MainTab 'Compare'
            Assert-FilesCollapsed
            $null = Id 'tmr-app-heading'
            Click (Id 'fixture-results-append')
            $null = Wait-For 'a live simulated run before opening comparison files' { (Id 'tmr-run-status').Current.Name -eq 'Running' }
            # The Shell returns long paths even when Windows gives this test account an 8.3 TEMP path.
            $folder = [IO.Path]::GetFullPath($CompareFolder)
            $files = 1..9 | ForEach-Object { Join-Path $folder "run-$_.json" }
            # The file-name field supplies an explicit ordered list. Its first eight are the expected A-H assignments.
            $names = ($files | ForEach-Object { '"' + $_ + '"' }) -join ' '
            Open-FixtureFile $names -trigger (Id 'tmr-compare-select-files')
            $letters = 'ABCDEFGH'
            $arrow = [char]0x2192
            function Assert-EditableFiles($order) {
                $null = Wait-For "expanded file paths in A-H order: $order" {
                    for ($i = 0; $i -lt $order.Count; $i++) {
                        $letter = $letters.ToLowerInvariant()[$i]
                        $node = Find $element::AutomationIdProperty "tmr-compare-path-$letter"
                        if (!$node -or $node.Current.HelpText.Split([char]10) -cnotcontains $files[$order[$i]-1]) { return }
                    }
                    $true
                }
            }
            function Assert-ChartOrder($expected) {
                $null = Wait-For "DRAM bars ordered $expected, with the chart accessible at minimum size" {
                    $first = Find $element::AutomationIdProperty 'tmr-bar-row-0'
                    # Eight legends and recorded timings can occupy the first viewport. Scroll the chart to the first data group.
                    if ($first -and ($first.Current.IsOffscreen -or !(Client-Frame).Contains($first.Current.BoundingRectangle))) {
                        $bring = $null
                        if ($first.TryGetCurrentPattern([System.Windows.Automation.ScrollItemPattern]::Pattern, [ref]$bring)) {
                            $bring.ScrollIntoView()
                        } else {
                            $plot = Scroll-Presenter $first
                            if ($plot) {
                                $advance = [System.Windows.Automation.ScrollAmount]::SmallIncrement
                                $plot.GetCurrentPattern([System.Windows.Automation.ScrollPattern]::Pattern).Scroll(
                                    [System.Windows.Automation.ScrollAmount]::NoAmount, $advance)
                            }
                        }
                        return
                    }
                    if (!$first -or $first.Current.IsOffscreen -or !(Client-Frame).Contains($first.Current.BoundingRectangle)) { return }
                    for ($i = 0; $i -lt $expected.Length; $i++) {
                        $row = Find $element::AutomationIdProperty "tmr-bar-row-$i"
                        if (!$row -or $row.Current.Name -notmatch "^$($expected[$i]) . DRAM Small . Read") { return }
                    }
                    $true
                }
            }
            function Assert-CopiedComparisons($order) {
                Click (Id 'tmr-report-copy')
                $null = Wait-For 'eight runs and seven correctly attributed timing differences in Copy' {
                    $copy = Read-ChartClipboard
                    if ($copy -match 'Fixture CPU 9') { return }
                    for ($i = 1; $i -lt $order.Count; $i++) {
                        if (!$copy.Contains("A $arrow $($letters[$i])") -or
                            !$copy.Contains("$(30+$order[0]) $arrow $(30+$order[$i])") -or !$copy.Contains("Fixture CPU $($order[$i])")) { return }
                    }
                    $copy.Contains("Fixture CPU $($order[0])") -and $copy.Contains('ZenTimings DCT 0 CL')
                }
            }
            $null = Wait-For 'the eight-of-nine picker limit notice' {
                (Find $element::AutomationIdProperty 'tmr-compare-limit-note').Current.Name -match '8.*9'
            }
            Assert-FilesCollapsed
            if ((Id 'tmr-compare-files-toggle').Current.Name -cne 'Selected files (8/8)') { throw 'The collapsed disclosure did not count eight runs' }
            $null = Id 'tmr-live-results-heading'
            $null = Named 'Stop' $type::Button
            if (Find $element::AutomationIdProperty 'tmr-app-heading') { throw 'Loading files kept the live gauges in Compare' }
            Select-ComboItem (Id 'tmr-performance-metric') 'Bandwidth'
            Assert-ChartOrder $letters
            Assert-CopiedComparisons (1..8)
            Select-ComboItem (Id 'tmr-compare-sort') 'Descending'
            Assert-ChartOrder 'HGFEDCBA'
            Click (Id 'tmr-results-dashboard')
            $null = Id 'tmr-app-heading'
            $null = Id 'tmr-compare-select-files'
            Assert-ChartOrder 'HGFEDCBA'
            Open-FileControls
            Assert-EditableFiles (1..8)
            $badge = Id 'tmr-compare-path-a'
            $share = Id 'tmr-compare-share-a'
            if (!$share.Current.IsEnabled -or !(Client-Frame).Contains($share.Current.BoundingRectangle)) {
                throw 'Share run must be visible at minimum width'
            }
            Click $badge
            $command = Wait-For 'Copy folder path in the letter menu' {
                foreach ($top in $desktop.FindAll([System.Windows.Automation.TreeScope]::Children, $pidCondition)) {
                    $item = Find $element::NameProperty 'Copy folder path' $type::MenuItem $top
                    if ($item) { return $item }
                }
            }
            Click $command
            $null = Wait-For 'the selected file folder on the clipboard' { (Read-ChartClipboard) -eq $folder }
            Click (Id 'tmr-compare-files-toggle')
            Assert-FilesCollapsed
            Select-MainTab 'System'
            Select-MainTab 'Compare'
            Assert-FilesCollapsed
            $null = Id 'tmr-app-heading'
            Click (Id 'tmr-expand-results')
            $null = Id 'tmr-live-results-heading'
            Assert-ChartOrder 'HGFEDCBA'
            Select-ComboItem (Id 'tmr-compare-sort') 'Ascending'
            Assert-ChartOrder $letters
            Select-ComboItem (Id 'tmr-compare-sort') 'Legend'
            Open-FileControls
            $fileScroller = Find $element::AutomationIdProperty 'tmr-compare-files'
            if ($fileScroller) {
                $pattern = $fileScroller.GetCurrentPattern([System.Windows.Automation.ScrollPattern]::Pattern)
                if ($pattern.Current.VerticallyScrollable) { $pattern.SetScrollPercent(-1, 100) }
            }
            $null = Wait-For 'the last selected file can be edited' {
                $promote = Find $element::AutomationIdProperty 'tmr-compare-promote-h'
                $promote -and $promote.Current.IsEnabled -and !$promote.Current.IsOffscreen
            }
            Click (Id 'tmr-compare-promote-h')
            Open-FileControls
            Assert-EditableFiles @(8, 2, 3, 4, 5, 6, 7, 1)
            Close-ComparedFiles 8
            Assert-ChartOrder $letters
            Assert-CopiedComparisons @(8, 2, 3, 4, 5, 6, 7, 1)
            Click (Id 'tmr-report-mode')
            $content = Text-Value (Id 'tmr-report-text')
            foreach ($letter in $letters.Substring(1).ToCharArray()) {
                if (!$content.Contains("A $arrow $letter")) { throw "Missing A $arrow $letter in the text report" }
            }
            Open-FileControls
            Click (Id 'tmr-compare-clear-b')
            Close-ComparedFiles 7
            Assert-ChartOrder 'ACDEFGH'
            Open-FileControls
            Click (Id 'tmr-baseline-inspect')
            $saved = (Id 'tmr-history-heading').Current.Name
            $null = Named 'Stop live run' $type::Button
            Click (Id 'fixture-results-append')
            if ((Id 'tmr-history-heading').Current.Name -ne $saved) { throw 'Live steps replaced the saved result header' }
            Click (Id 'tmr-history-back')
            $null = Text-Matching '^Results .+ Steps: 192\b'
            $null = Named 'Stop' $type::Button
            Click (Id 'fixture-results-finish')
            Close-FixtureWindow
            return
        }
        if ($CompareCharts -or $CompareBars) {
            foreach ($path in $Baseline, $Compared) {
                if (!(Test-Path -LiteralPath $path -PathType Leaf)) { throw "Missing Performance result: $path" }
            }
            # UIA returns physical screen coordinates. Keep both test sizes fully on the fixture's own monitor.
            $hwnd = [TmrFixtureLayout]::GetAncestor($hwnd, 2)
            $work = [TmrFixtureLayout]::WorkArea($hwnd)
            [TmrFixtureLayout]::Move($hwnd, $work.Left, $work.Top)
            $scale = [TmrFixtureLayout]::GetDpiForWindow($hwnd) / 96.0
            $width = [Math]::Round(720 * $scale)
            $height = [Math]::Round(680 * $scale)
            [TmrFixtureLayout]::ResizeClient($hwnd, $width, $height)
            $null = Wait-For 'the minimum client size for Compare' {
                $frame = Client-Frame
                [Math]::Abs($frame.Width - $width) -le 1 -and [Math]::Abs($frame.Height - $height) -le 1
            }
            Select-MainTab 'Compare'
            function Get-ChartPanel($heading) {
                $titleNode = Find $element::NameProperty $heading $type::Text
                if (!$titleNode) { return }
                # Every chart reuses its axis/row IDs. Start at this heading and locate their nearest common parent.
                $walker = [System.Windows.Automation.TreeWalker]::RawViewWalker
                $parent = $walker.GetParent($titleNode)
                while ($parent) {
                    if (Find $element::AutomationIdProperty 'tmr-bar-row-0' $type::Button $parent) { return $parent }
                    $parent = $walker.GetParent($parent)
                }
            }
            function Show-ChartRow($row) {
                if (!$row) { return $false }
                $viewport = Scroll-Presenter $row
                if (!$viewport) { return $false }
                $area = $viewport.Current.BoundingRectangle
                $box = $row.Current.BoundingRectangle
                if (!$row.Current.IsOffscreen -and !$box.IsEmpty -and $area.Contains($box) -and (Client-Frame).Contains($box)) { return $true }
                $bring = $null
                if ($row.TryGetCurrentPattern([System.Windows.Automation.ScrollItemPattern]::Pattern, [ref]$bring)) {
                    $bring.ScrollIntoView()
                } else {
                    # These native row buttons are focusable. Focus brings them into their own ScrollView even without ScrollItemPattern.
                    $row.SetFocus()
                }
                return $false
            }
            function Assert-BarLayout([bool]$outside, [bool]$pair) {
                $geometry = @{}
                try { $null = Wait-For "visible DRAM read bars, labels outside=$outside, paired=$pair" {
                    $panel = Get-ChartPanel "DRAM${dot}sequential bandwidth"
                    if (!$panel) { return }
                    $first = Find $element::AutomationIdProperty 'tmr-bar-row-0' $type::Button $panel
                    $second = if ($pair) { Find $element::AutomationIdProperty 'tmr-bar-row-1' $type::Button $panel }
                    $start = (Find $element::AutomationIdProperty 'tmr-bar-axis-start' $type::Text $panel).Current.BoundingRectangle
                    $end = (Find $element::AutomationIdProperty 'tmr-bar-axis-end' $type::Text $panel).Current.BoundingRectangle
                    $label = (Find $element::AutomationIdProperty 'tmr-bar-label-0' $type::Text $panel).Current.BoundingRectangle
                    $value = (Find $element::AutomationIdProperty 'tmr-bar-value-0' $type::Text $panel).Current.BoundingRectangle
                    $geometry.last = "frame=$(Client-Frame) row=$($first.Current.BoundingRectangle) axis=($start) to ($end) label=$label value=$value"
                    if (!(Show-ChartRow $first) -or ($pair -and !(Show-ChartRow $second)) -or !$start -or !$end -or
                        $end.Right -le $start.Left -or !$label -or !$value) { return }
                    # UIA can expose glyph ink or padded cells. The chart uses three DIPs of horizontal text padding per side.
                    $inset = [Math]::Ceiling(3 * $scale) + 1
                    if ($label.Width -le 0 -or $value.Width -le 0) { return }
                    if ($outside) {
                        if ($label.Right -gt $start.Left + $inset -or $value.Left -lt $end.Right - $inset) { return }
                    } elseif ($label.Left -lt $start.Left - $inset -or $value.Right -gt $end.Right + $inset) { return }
                    if (!$pair) { return $first.Current.Name -match 'DRAM (Small|Full) . Read' }
                    if ($first.Current.Name -notmatch '^A . DRAM (Small|Full) . Read' -or $second.Current.Name -notmatch '^B . DRAM (Small|Full) . Read') { return }
                    # Use the full, unit-bearing accessible description to check the abbreviated visible columns on that same row.
                    $help = $second.Current.HelpText
                    if ($help -match 'vs Baseline ([-+][\d.]+) GiB/s \(([-+][\d.]+%)\)') {
                        $expected = @($Matches[2], $Matches[1])
                        if ($help -match 'Test conditions differ') { $expected += [string][char]0x26A0 }
                        $bounds = $second.Current.BoundingRectangle
                        $last = $bounds.Left
                        foreach ($caption in $expected) {
                            $nodes = $panel.FindAll($scope, (Condition $element::NameProperty $caption))
                            $cell = $nodes | Where-Object {
                                $_.Current.ControlType -eq $type::Text -and !$_.Current.IsOffscreen -and
                                    $bounds.Contains($_.Current.BoundingRectangle)
                            } | Select-Object -First 1
                            if (!$cell -or $cell.Current.BoundingRectangle.Left -lt $last - 1) { return }
                            $last = $cell.Current.BoundingRectangle.Right
                        }
                    }
                    $true
                } } catch { Write-Host $geometry.last; throw }
            }
            function Assert-LatencyColumns($clientWidth, $rowCount) {
                $null = Wait-For "aligned DRAM percentile headings and values at client width $clientWidth" {
                    $frame = Client-Frame
                    if ([Math]::Abs($frame.Width - $clientWidth) -gt 1) { return }
                    $headingText = "DRAM${dot}latency"
                    $panel = Get-ChartPanel $headingText
                    if (!$panel) { return }
                    $title = (Find $element::NameProperty $headingText $type::Text $panel).Current.BoundingRectangle
                    if (!$title -or $title.IsEmpty) { return }
                    $first = Find $element::AutomationIdProperty 'tmr-bar-column-heading-0' $type::Text $panel
                    # A P50-only DRAM capture can still have percentile headings in the Cache panel below it.
                    $hasColumns = $first -and $first.Current.BoundingRectangle.Top -lt $title.Bottom -and
                        $first.Current.BoundingRectangle.Bottom -gt $title.Top
                    $headings = @('P5', 'P95', 'P99', 'P50')
                    for ($index = 0; $index -lt $rowCount; $index++) {
                        $row = Find $element::AutomationIdProperty "tmr-bar-row-$index" $type::Button $panel
                        if (!(Show-ChartRow $row) -or $row.Current.Name -notmatch 'DRAM') { return }
                        $bounds = $row.Current.BoundingRectangle
                        $help = $row.Current.HelpText
                        if (!$hasColumns) {
                            if ($help -match 'P(5|95|99) [\d.]+ ns') { return }
                            continue
                        }
                        $right = $bounds.Left
                        for ($col = 0; $col -lt $headings.Count; $col++) {
                            $heading = Find $element::AutomationIdProperty "tmr-bar-column-heading-$col" $type::Text $panel
                            if (!$heading -or $heading.Current.Name -cne $headings[$col]) { return }
                            $h = $heading.Current.BoundingRectangle
                            if ($h.Top -ge $title.Bottom -or $h.Bottom -le $title.Top) { return }
                            $cell = if ($col -eq 3) { Find $element::AutomationIdProperty "tmr-bar-value-$index" $type::Text $panel }
                                else { Find $element::AutomationIdProperty "tmr-bar-column-$index-$col" $type::Text $panel }
                            if (!$cell -or $cell.Current.IsOffscreen) { return }
                            $b = $cell.Current.BoundingRectangle
                            if ($b.Width -le 0 -or !$bounds.Contains($b) -or !$frame.Contains($b) -or
                                $b.Left -lt $right - 1 -or [Math]::Abs($b.Right - $h.Right) -gt 1) { return }
                            if ($col -lt 3) {
                                $expected = if ($help -match "$($headings[$col]) ([\d.]+) ns") { $Matches[1] } else { [string][char]0x2013 }
                                if ($cell.Current.Name -cne $expected) { return }
                            }
                            $right = $b.Right
                        }
                    }
                    $true
                }
            }
            function Open-CompareResult($path, $slot) {
                Open-FileControls
                $letter = 'ab'[$slot]
                Open-FixtureFile $path -trigger (Id "tmr-compare-choose-$letter")
                $expected = (Get-Item -LiteralPath $path).FullName
                $null = Wait-For "selected file $letter to show $expected" {
                    $badge = Find $element::AutomationIdProperty "tmr-compare-path-$letter" $type::Button
                    $badge -and $badge.Current.HelpText.Split([char]10) -contains $expected
                }
                Close-ComparedFiles ($slot + 1)
            }
            function Assert-CompareHeading($count) {
                $null = Wait-For "Choose files and Files ($count/8) beside the Compare title" {
                    $title = Find $element::AutomationIdProperty 'tmr-compare-title' $type::Text
                    $choose = Find $element::AutomationIdProperty 'tmr-compare-select-files' $type::Button
                    if ($choose.Current.Name -cne "Choose files$([char]0x2026)") { return }
                    $toggle = Find $element::AutomationIdProperty 'tmr-compare-files-toggle' $type::Button
                    if (!$title -or !$choose.Current.IsEnabled -or !$toggle -or !$toggle.Current.IsEnabled -or $toggle.Current.Name -cne "Selected files ($count/8)") { return }
                    $caption = Find $element::NameProperty "$([char]0x25b8) Files ($count/8)" $type::Text $toggle
                    if (!$caption -or $caption.Current.IsOffscreen) { return }
                    $frame = Client-Frame
                    $line = $title.Current.BoundingRectangle
                    if ($title.Current.IsOffscreen -or $line.Width -le 0 -or $line.Height -le 0 -or !$frame.Contains($line)) { return }
                    $right = $line.Right
                    foreach ($button in $choose, $toggle) {
                        $box = $button.Current.BoundingRectangle
                        if ($button.Current.IsOffscreen -or $box.Width -le 0 -or !$frame.Contains($box) -or
                            [Math]::Abs($box.Top - $line.Top) -gt 1 -or [Math]::Abs($box.Bottom - $line.Bottom) -gt 1 -or
                            $box.Left -lt $right - 1 -or $box.Left -gt $right + $line.Height) { return }
                        $right = $box.Right
                    }
                    $copy = Find $element::AutomationIdProperty 'tmr-report-copy'
                    !$copy -or $right -le $copy.Current.BoundingRectangle.Left + 1
                }
            }
            Assert-FilesCollapsed
            Assert-CompareHeading 0
            if ($Checkpoint) {
                Open-FileControls
                Open-FixtureFile $Checkpoint -trigger (Id 'tmr-compare-choose-a')
                $null = Text-Matching '^This checkpoint has no performance measurements to plot\.$'
                $null = Id 'tmr-report-copy'
                if (Find $element::AutomationIdProperty 'tmr-performance-metric') { throw 'Checkpoint opened an empty chart' }
            }
            Open-CompareResult $Baseline 0
            $null = Id 'tmr-performance-metric'
            Assert-CompareHeading 1
            $null = Wait-For 'All metrics initially selected in the chart heading beside Copy' {
                $combo = Find $element::AutomationIdProperty 'tmr-performance-metric' $type::ComboBox
                $copy = Find $element::AutomationIdProperty 'tmr-report-copy'
                if (!$combo -or !$copy) { return $false }
                $selected = $null
                if (!$combo.TryGetCurrentPattern([System.Windows.Automation.SelectionPattern]::Pattern, [ref]$selected)) { return $false }
                $selection = $selected.Current.GetSelection()
                $a = $combo.Current.BoundingRectangle
                $b = $copy.Current.BoundingRectangle
                $selection.Count -eq 1 -and $selection[0].Current.Name -ceq 'All' -and
                    $a.Left -ge $b.Right -and $a.Top -le $b.Bottom -and $b.Top -le $a.Bottom
            }
            $null = Text-Matching '^DRAM . sequential bandwidth$'
            $null = Text-Matching '^DRAM . latency$'
            $null = Text-Matching '^Read latency under competing writes'
            foreach ($operation in 'Read', 'Write', 'Copy') {
                $null = Text-Matching "^DRAM (Small|Full) . $operation$"
            }
            Assert-BarLayout $false $false
            Assert-OutputActions 'tmr-report-copy' 'tmr-report-mode' 'As text'
            Select-ComboItem (Id 'tmr-performance-metric') 'Latency'
            $null = Text-Matching '^DRAM . Read P50$'
            if ($CompareBars) { Assert-LatencyColumns $width 1 }
            Select-ComboItem (Id 'tmr-performance-metric') 'Turnaround'
            $null = Text-Matching '^Read latency under competing writes'
            Select-MainTab 'System'
            Select-MainTab 'Compare'
            $null = Text-Matching '^Read latency under competing writes'
            if (Find $element::NameProperty "DRAM${dot}sequential bandwidth" $type::Text) { throw 'Compare lost the Turnaround filter' }
            Click (Id 'tmr-report-chart')
            $null = Wait-For 'return to the single-file report table' {
                (Find $element::AutomationIdProperty 'tmr-report-chart').Current.Name -ceq 'As chart' -and
                    !(Find $element::AutomationIdProperty 'tmr-performance-metric')
            }
            Click (Id 'tmr-report-chart')
            Open-CompareResult $Compared 1
            Select-ComboItem (Id 'tmr-performance-metric') 'Bandwidth'
            Assert-BarLayout $false $true
            Assert-CompareHeading 2
            Click (Id 'tmr-report-copy')
            $null = Named 'Copied to clipboard' $type::Text
            $null = Wait-For 'both saved runs and DRAM rates in the chart copy' {
                $copied = Read-ChartClipboard
                $copied -match 'Baseline . DRAM (Small|Full) . Read  [\d.]+ GiB/s' -and
                    $copied -match 'Compared . DRAM (Small|Full) . Read  [\d.]+ GiB/s'
            }
            Click (Id 'tmr-report-chart')
            $null = Wait-For 'return to the two-file comparison table' {
                (Find $element::AutomationIdProperty 'tmr-report-chart').Current.Name -ceq 'As chart' -and
                    !(Find $element::AutomationIdProperty 'tmr-performance-metric')
            }
            Assert-CompareHeading 2
            Choose-MainMenu 'Settings'
            Select-MainTab 'Appearance'
            Select-ComboItem (Id 'tmr-appearance-skin') 'Ember'
            Expand-AppearanceSection 'tmr-appearance-colours'
            $null = Named 'Example chart' $type::Text
            $null = Named 'Reference 1' $type::Text
            $null = Named 'Reference 2' $type::Text
            $null = Named 'Reference 6' $type::Text
            Assert-ComboSelection 'tmr-appearance-bar-edge-highlight' 'Follow skin (Off)'
            Select-ComboItem (Id 'tmr-appearance-bar-edge-highlight') 'On'
            Select-ComboItem (Id 'tmr-appearance-bar-labels-outside') 'On'
            Close-MainDialog
            foreach ($scheme in 'Light', 'Dark') {
                Choose-MainMenu 'Settings'
                Select-MainTab 'Appearance'
                Select-ComboItem (Id 'tmr-appearance-display-mode') $scheme
                Close-MainDialog
                if ($scheme -eq 'Light') { Click (Id 'tmr-report-chart') }
                Assert-BarLayout $true $true
            }
            if ($CompareBars) {
                Select-ComboItem (Id 'tmr-performance-metric') 'Latency'
                $null = Text-Matching '^DRAM . Read P50$'
                Assert-LatencyColumns $width 2
                $outer = [TmrFixtureLayout]::OuterBounds($hwnd)
                $chrome = $outer.Right - $outer.Left - (Client-Frame).Width
                $wide = [Math]::Min([Math]::Round(1200 * $scale), $work.Right - $work.Left - $chrome)
                if ($wide -le $width + 100 * $scale) { throw "Monitor cannot exercise a wider layout: $width to $wide" }
                [TmrFixtureLayout]::ResizeClient($hwnd, $wide, $height)
                Assert-LatencyColumns $wide 2
                [TmrFixtureLayout]::ResizeClient($hwnd, $width, $height)
                Assert-LatencyColumns $width 2
                $details = (Id 'tmr-bar-row-0').Current.HelpText
                Click (Id 'tmr-bar-row-0')
                $detailText = Id 'tmr-bar-detail'
                if ($detailText.Current.Name -ne $details -or $detailText.Current.BoundingRectangle.Width -gt 441 * $scale) {
                    throw 'Expanded measurement details lost text or exceeded their wrapping width'
                }
                Close-FixtureWindow
                return
            }
            $stats = (Get-Content -LiteralPath $Baseline -Raw -Encoding UTF8 | ConvertFrom-Json).overall_stats
            $verdict = @{passed = 'Passed'; failed = 'Failed'; interrupted = 'Interrupted'; not_run = 'Not run'}[[string]$stats.status]
            if ($stats.in_progress) { $verdict = 'Saved mid-run' }
            elseif (!$verdict -or $stats.outcome -notin ('completed', 'time_limit', 'interrupted', 'halted')) { $verdict = 'No final verdict' }
            $duration = [TimeSpan]::FromSeconds($stats.total_runtime_secs)
            $clock = '{0:00}:{1:00}:{2:00}' -f [Math]::Floor($duration.TotalHours), $duration.Minutes, $duration.Seconds
            $errors = [long]$stats.total_errors + [long]$stats.whea_total
            Open-FileControls
            Click (Id 'tmr-baseline-inspect')
            $null = Wait-For 'recorded verdict, elapsed time and error count in the saved Run header' {
                $heading = Find $element::AutomationIdProperty 'tmr-history-heading'
                $badge = Find $element::AutomationIdProperty 'tmr-run-status'
                $heading -and $badge -and $badge.Current.Name -ceq $verdict -and
                    $heading.Current.Name -match "^$clock .+?\b$errors errors? \(" -and
                    !$heading.Current.Name.Contains([IO.Path]::GetFileName($Baseline))
            }
            Assert-ResultKeyboard
            Click (Id 'tmr-report-chart')
            $null = Wait-For 'stable full-width Run chart before opening its metric menu' {
                $combo = Find $element::AutomationIdProperty 'tmr-performance-metric'
                $combo -and !$combo.Current.IsOffscreen -and $combo.Current.BoundingRectangle.Width -gt 0 -and
                    (Client-Frame).Contains($combo.Current.BoundingRectangle) -and !(Find $element::AutomationIdProperty 'tmr-result-summary')
            }
            Select-ComboItem (Id 'tmr-performance-metric') 'Latency'
            Select-MainTab 'Log'
            Select-MainTab 'Run'
            $null = Text-Matching '^DRAM . latency$'
            if (Find $element::NameProperty "DRAM${dot}sequential bandwidth" $type::Text) { throw 'Run lost the Latency filter' }
            Click (Named 'Run setup' $type::Button)
            $null = Id 'tmr-memory-mode'
            if ((Find $element::AutomationIdProperty 'tmr-history-heading') -or (Find $element::AutomationIdProperty 'tmr-performance-metric')) {
                throw 'Run setup left the saved chart open'
            }
            Assert-MemoryTarget
            Select-MainTab 'Compare'
            Assert-BarLayout $true $true
            Close-FixtureWindow
            return
        }
        function Assert-PanelBounds($at, $id = 'tmr-settings-layout') {
            $geometry = @{}
            $layoutReady = {
                $frame = Client-Frame
                $geometry.last = "Client=$frame; panel $id missing"
                $panel = Find $element::AutomationIdProperty $id
                if (!$panel) { return $false }
                $surface = $panel.Current
                $geometry.last = "Client=$frame; $id='$($surface.Name)' bounds=$($surface.BoundingRectangle) offscreen=$($surface.IsOffscreen)"
                # The UIA group can include scrolled descendants outside the viewport. Its fixed heading and footer bound the visible page.
                $title = (Find $element::NameProperty $surface.Name $type::Text $panel).Current
                $close = (Find $element::AutomationIdProperty 'tmr-panel-close' $type::Button $panel).Current
                $heading = $title.BoundingRectangle
                $button = $close.BoundingRectangle
                $geometry.last += "; heading present=$([bool]$title) bounds=$heading offscreen=$($title.IsOffscreen)"
                $geometry.last += "; Close present=$([bool]$close) bounds=$button offscreen=$($close.IsOffscreen) enabled=$($close.IsEnabled)"
                if (!$title -or $title.IsOffscreen -or !$close -or $close.IsOffscreen -or !$close.IsEnabled) { return $false }
                $tolerance = 6 * $scale
                !$heading.IsEmpty -and !$button.IsEmpty -and $button.Width -gt 0 -and $button.Height -gt 0 -and
                    $frame.Contains($heading) -and $frame.Contains($button) -and
                    $button.Right - $heading.Left -ge 0.8 * $frame.Width -and $button.Bottom - $heading.Top -ge 0.75 * $frame.Height -and
                    [Math]::Abs(($heading.Left - $frame.Left) - ($frame.Right - $button.Right)) -le $tolerance -and
                    [Math]::Abs(($heading.Top - $frame.Top) - ($frame.Bottom - $button.Bottom)) -le $tolerance
            }
            try {
                $null = Wait-For "large centered $id with its Close button in view $at" $layoutReady
            } catch {
                Write-Host $geometry.last
                throw
            }
        }
        function Assert-SkinRow {
            $null = Wait-For 'the visible skin picker and theme file buttons to use the wider editor' {
                $skin = (Find $element::AutomationIdProperty 'tmr-appearance-skin').Current
                $load = (Find $element::AutomationIdProperty 'tmr-appearance-load').Current
                $save = (Find $element::AutomationIdProperty 'tmr-appearance-save').Current
                $frame = Client-Frame
                $skin -and $load -and $save -and !$skin.IsOffscreen -and !$load.IsOffscreen -and !$save.IsOffscreen -and
                    $frame.Contains($skin.BoundingRectangle) -and $frame.Contains($load.BoundingRectangle) -and
                    $frame.Contains($save.BoundingRectangle) -and $load.BoundingRectangle.Right -le $save.BoundingRectangle.Left -and
                    $save.BoundingRectangle.Right - $skin.BoundingRectangle.Left -ge 0.7 * $frame.Width
            }
        }
        function Assert-SettingsOrder([string[]]$names) {
            $null = Wait-For "Settings entries in order: $($names -join ', ')" {
                $page = Find $element::AutomationIdProperty 'tmr-settings-layout'
                if (!$page) { return $false }
                $next = 0
                foreach ($node in $page.FindAll($scope, (Condition $element::ControlTypeProperty $type::Text))) {
                    if ($node.Current.Name -ceq $names[$next]) {
                        $next++
                        if ($next -eq $names.Count) { return $true }
                    }
                }
                return $false
            }
        }
        function On-SameRow($label, $action) {
            if (!$label -or !$action -or $label.Current.IsOffscreen -or $action.Current.IsOffscreen) { return $false }
            $left = $label.Current.BoundingRectangle
            $right = $action.Current.BoundingRectangle
            $frame = Client-Frame
            return !$left.IsEmpty -and !$right.IsEmpty -and $left.Width -gt 0 -and $right.Width -gt 0 -and
                $frame.Contains($left) -and $frame.Contains($right) -and $left.Right -le $right.Left + 1 -and
                $left.Top -lt $right.Bottom -and $right.Top -lt $left.Bottom
        }
        function Set-SettingsScroll($percent) {
            $page = Id 'tmr-settings-layout'
            foreach ($node in $page.FindAll($scope, (Condition $element::IsScrollPatternAvailableProperty $true))) {
                $scroll = $node.GetCurrentPattern([System.Windows.Automation.ScrollPattern]::Pattern)
                if ($scroll.Current.VerticallyScrollable) {
                    $scroll.SetScrollPercent(-1, $percent)
                    return
                }
            }
        }
        # The normal launch size is 860 x 960 DIPs and can extend below a hosted desktop. Maximize to its actual work area.
        $presenter = $window.GetCurrentPattern([System.Windows.Automation.WindowPattern]::Pattern)
        $presenter.SetWindowVisualState('Maximized')
        $null = Wait-For 'the maximized fixture' { $presenter.Current.WindowVisualState -eq 'Maximized' }
        $scale = [TmrFixtureLayout]::GetDpiForWindow($hwnd) / 96.0
        Choose-MainMenu 'Settings'
        $null = Wait-For 'keyboard focus on the Settings Close button' {
            (Find $element::AutomationIdProperty 'tmr-panel-close').Current.HasKeyboardFocus
        }
        Select-MainTab 'Appearance'
        Assert-PanelBounds 'at the maximized size'
        Assert-SkinRow
        Assert-Skin 'TMR default (spaced)' 8
        foreach ($skin in 'TMR default (narrow)', "PC $([char]0xB7) ASUS ROG", 'Dracula', 'Black', 'Custom 1') {
            Select-ComboItem (Id 'tmr-appearance-skin') $skin
            Assert-Skin $skin 8
        }
        $client = Client-Frame
        $minWidth = [Math]::Round(720 * $scale)
        $minHeight = [Math]::Round(680 * $scale)
        $presenter.SetWindowVisualState('Normal')
        $null = Wait-For 'the resizable fixture' { $presenter.Current.WindowVisualState -eq 'Normal' }
        [TmrFixtureLayout]::ResizeClient($hwnd, $minWidth, $minHeight)
        $null = Wait-For 'the minimum client size while Settings is open' {
            $r = Client-Frame
            [Math]::Abs($r.Width - $minWidth) -le 1 -and [Math]::Abs($r.Height - $minHeight) -le 1
        }
        Assert-PanelBounds 'at the minimum size'
        Assert-SkinRow
        Select-MainTab 'General'
        Assert-SettingsOrder @('Startup', 'Add TMR to Windows Startup apps', "Start the run as the window opens, with the parameters given or the last run's",
            'Display', 'Language', 'Run preferences', 'Recording', 'Updates', 'Restore defaults')
        $null = Wait-For 'the Windows sign-in switch fully visible above Language at the minimum size, before scrolling' {
            $panel = Find $element::AutomationIdProperty 'tmr-settings-layout'
            if (!$panel) { return $false }
            foreach ($scroller in $panel.FindAll($scope, (Condition $element::IsScrollPatternAvailableProperty $true))) {
                $startup = Find $element::AutomationIdProperty 'tmr-windows-startup' $null $scroller
                if (!$startup) { continue }
                $label = Find $element::NameProperty 'Add TMR to Windows Startup apps' $type::Text $scroller
                $language = Find $element::NameProperty 'Language' $type::Text $scroller
                $toggle = $null
                if (!$label -or !$language -or !$startup.TryGetCurrentPattern([System.Windows.Automation.TogglePattern]::Pattern, [ref]$toggle)) {
                    return $false
                }
                $bounds = $startup.Current.BoundingRectangle
                return $toggle.Current.ToggleState -eq 'Off' -and $startup.Current.Name -eq $label.Current.Name -and
                    !$label.Current.IsOffscreen -and $scroller.Current.BoundingRectangle.Contains($label.Current.BoundingRectangle) -and
                    !$startup.Current.IsOffscreen -and !$language.Current.IsOffscreen -and
                    $bounds.Width -gt 0 -and $bounds.Height -gt 0 -and $scroller.Current.BoundingRectangle.Contains($bounds) -and
                    (Client-Frame).Contains($bounds) -and $bounds.Bottom -le $language.Current.BoundingRectangle.Top
            }
            return $false
        }
        $null = Wait-For 'all three meter choices alongside their label at the minimum window width' {
            $label = Find $element::NameProperty 'CPU and memory' $type::Text
            $both = Find $element::NameProperty 'Gauges and text' $type::RadioButton
            $textOnly = Find $element::NameProperty 'Text only' $type::RadioButton
            $gauges = Find $element::NameProperty 'Gauges only' $type::RadioButton
            (On-SameRow $label $both) -and (On-SameRow $both $textOnly) -and (On-SameRow $textOnly $gauges)
        }
        # The confirmation names this child process's disposable window settings file. Cancel without resetting it.
        Click (Named "Restore defaults$([char]0x2026)" $type::Button)
        $resetText = Text-Value (Text-Matching 'Restore the default appearance, language')
        $fixtureHomes = '\\tmr-test-home-\{?[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}\}?\\settings\\'
        $settingsFiles = @($resetText -split '\r?\n' | Where-Object { $_ -match ($fixtureHomes + 'window(?:-S-1-[\d-]+)?\.json$') })
        if ($settingsFiles.Count -ne 1) { throw 'The fixture did not identify its disposable window settings file' }
        $settingsFile = $settingsFiles[0]
        Click (Named 'Cancel' $type::Button)
        $null = Wait-For 'the cancelled confirmation to close Settings' { !(Find $element::AutomationIdProperty 'tmr-settings-layout') }
        Choose-MainMenu 'Settings'
        Select-MainTab 'Integrations'
        Assert-SettingsOrder @('Sensor feeds', 'Auto-detect companions', "ZenTimings${dot}timings at run start", "ZenTimings${dot}live sensors",
            "LibreHardwareMonitor${dot}live sensors", 'Recording', 'Flight recorder', 'Keep a dated recording for each run', 'Sensor collection', 'Sensor and recorder interval',
            'Run startup', 'Wait for enabled feeds before starting', 'Maximum wait (seconds)', 'Fail startup if a feed times out or the recording cannot start',
            'ZenTimings', 'ZenTimings connection', "ZenTimings snapshot file${dot}Use standard locations", 'Expected ZenTimings export interval',
            'LibreHardwareMonitor', 'LibreHardwareMonitor connection')
        Set-SettingsScroll 50
        $null = Wait-For 'the shared interval label and selector side by side' {
            $name = 'Sensor and recorder interval'
            On-SameRow (Find $element::NameProperty $name $type::Text) (Find $element::NameProperty $name $type::ComboBox)
        }
        Set-SettingsScroll 100
        $null = Wait-For 'the snapshot path, file actions and provider intervals to fit their rows at minimum size' {
            $path = Find $element::NameProperty "ZenTimings snapshot file${dot}Use standard locations" $type::Text
            $choose = Find $element::NameProperty "Choose$([char]0x2026)" $type::Button
            $standard = Find $element::NameProperty 'Use standard locations' $type::Button
            $name = 'Expected ZenTimings export interval'
            (On-SameRow $path $choose) -and (On-SameRow $choose $standard) -and
                (On-SameRow (Find $element::NameProperty $name $type::Text) (Find $element::NameProperty $name $type::ComboBox))
        }
        # Change both recording preferences here, then read and restore the same controls on General.
        Assert-Toggle 'Flight recorder' $true $true
        Assert-Toggle 'Keep a dated recording for each run' $false $true
        Toggle 'Keep a dated recording for each run'
        Assert-Toggle 'Keep a dated recording for each run' $true $true
        Toggle 'Flight recorder'
        Assert-Toggle 'Flight recorder' $false $true
        $sensorScope = 'tmr-sensor-collection'
        Assert-ComboSelection $sensorScope 'Light'
        Set-SettingsScroll 50
        $scopeCombo = Id $sensorScope
        $scopeCombo.SetFocus()
        if (!$scopeCombo.Current.IsEnabled -or $scopeCombo.Current.HelpText -notmatch '120 MiB.*280 MiB') {
            throw 'Sensor collection must stay editable with recording off and explain the example sizes'
        }
        Select-ComboItem $scopeCombo 'Full'
        Select-MainTab 'General'
        Assert-Toggle 'Flight recorder' $false $true
        Toggle 'Flight recorder'
        Assert-Toggle 'Keep a dated recording for each run' $true $true
        Toggle 'Keep a dated recording for each run'
        Select-MainTab 'Integrations'
        Assert-Toggle 'Flight recorder' $true $true
        Assert-Toggle 'Keep a dated recording for each run' $false $true
        Assert-ComboSelection $sensorScope 'Full'
        (Id $sensorScope).SetFocus()
        Select-ComboItem (Id $sensorScope) 'Light'
        function Assert-SavedStartup([bool]$on) {
            $null = Wait-For "wait_for_feeds, zen_start and lhm_start saved as $on" {
                $saved = ([IO.File]::ReadAllText($settingsFile) | ConvertFrom-Json).integrations
                foreach ($key in 'wait_for_feeds', 'zen_start', 'lhm_start') {
                    if ($saved.$key -isnot [bool] -or $saved.$key -ne $on) { return $false }
                }
                return $true
            }
        }
        function Toggle-CompanionStarts([bool]$on) {
            foreach ($id in 'tmr-zen-start', 'tmr-lhm-start') {
                $node = Id $id
                $pattern = $node.GetCurrentPattern([System.Windows.Automation.TogglePattern]::Pattern)
                if (!$node.Current.IsEnabled -or ($pattern.Current.ToggleState -eq 'On') -eq $on) { throw "Unexpected starting state for $id" }
                $pattern.Toggle()
                $null = Wait-For "$id on=$on" {
                    $switch = Find $element::AutomationIdProperty $id
                    $switch -and ($switch.GetCurrentPattern([System.Windows.Automation.TogglePattern]::Pattern).Current.ToggleState -eq 'On') -eq $on
                }
            }
        }
        $auto = 'Auto-detect companions'
        $waitForFeeds = 'Wait for enabled feeds before starting'
        Assert-Toggle $auto $false $true
        Toggle $auto
        Assert-Toggle $auto $true $true
        $null = Wait-For 'saved auto-detection to enable the companion controls' { (Find $element::AutomationIdProperty 'tmr-zen-start').Current.IsEnabled }
        Assert-Toggle $waitForFeeds $false $true
        # A competing settings transaction leaves the JSON readable and refuses the update until we release the sidecar.
        $held = [IO.File]::Open("$settingsFile.lock", [IO.FileMode]::Open, [IO.FileAccess]::Read, [IO.FileShare]::None)
        try {
            Toggle $waitForFeeds
            $null = Wait-For 'a visible save error identifying the settings file' {
                $failure = Find $element::AutomationIdProperty 'tmr-settings-save-error'
                $failure -and !$failure.Current.IsOffscreen -and $failure.Current.BoundingRectangle.Height -gt 0 -and
                    (Client-Frame).Contains($failure.Current.BoundingRectangle) -and $failure.Current.Name.Contains([IO.Path]::GetFileName($settingsFile))
            }
            Assert-Toggle $waitForFeeds $false $true
            Assert-SavedStartup $false
        } finally {
            $held.Dispose()
        }
        Toggle $waitForFeeds
        Assert-Toggle $waitForFeeds $true $true
        $null = Wait-For 'a successful retry to clear the settings error' { !(Find $element::AutomationIdProperty 'tmr-settings-save-error') }
        Toggle-CompanionStarts $true
        Assert-SavedStartup $true
        Close-MainDialog
        Choose-MainMenu 'Settings'
        Select-MainTab 'Integrations'
        Assert-Toggle $waitForFeeds $true $true
        Toggle-CompanionStarts $false
        Toggle $waitForFeeds
        Assert-Toggle $waitForFeeds $false $true
        Toggle $auto
        Assert-Toggle $auto $false $true
        Assert-SavedStartup $false
        Select-MainTab 'Run notifications'
        Assert-SettingsOrder @('When TMR starts', 'When a test plan starts', 'First error', 'End of run', 'Passed', 'Failed')
        $null = Wait-For 'sound selector, Choose and Play sharing one compact row at the minimum width' {
            $combo = Find $element::NameProperty "When TMR starts${dot}Sound" $type::ComboBox
            $choose = Find $element::NameProperty "When TMR starts${dot}Select audio file$([char]0x2026)" $type::Button
            $play = Find $element::NameProperty "When TMR starts${dot}Play sound" $type::Button
            $maxActionWidth = (Client-Frame).Width / 5
            (On-SameRow $combo $choose) -and (On-SameRow $choose $play) -and
                $choose.Current.BoundingRectangle.Width -le $maxActionWidth -and $play.Current.BoundingRectangle.Width -le $maxActionWidth
        }
        Select-MainTab 'Appearance'
        $null = Named 'Skin and display' $type::Text
        Assert-SkinRow
        $titleBounds = (Named 'Settings' $type::Text).Current.BoundingRectangle
        $footerBounds = (Id 'tmr-panel-close').Current.BoundingRectangle
        Expand-AppearanceSection 'tmr-appearance-fonts'
        Expand-AppearanceSection 'tmr-appearance-colours'
        $scroller = Wait-For 'a scrollable Appearance editor' {
            $surface = Find $element::AutomationIdProperty 'tmr-settings-layout'
            foreach ($node in $surface.FindAll($scope, (Condition $element::IsScrollPatternAvailableProperty $true))) {
                $scroll = $node.GetCurrentPattern([System.Windows.Automation.ScrollPattern]::Pattern)
                if ($scroll.Current.VerticallyScrollable) { return $scroll }
            }
        }
        $null = Wait-For 'the last Appearance control onscreen at minimum size' {
            # Expanding Fonts and Colours changes the scroll extent during their animations.
            if ($scroller.Current.VerticalScrollPercent -lt 100) { $scroller.SetScrollPercent(-1, 100) }
            $restore = (Find $element::AutomationIdProperty 'tmr-appearance-restore').Current
            $restore -and !$restore.IsOffscreen -and (Client-Frame).Contains($restore.BoundingRectangle)
        }
        $null = Wait-For 'the Settings heading and Close button to stay fixed while the editor scrolls' {
            $title = (Find $element::NameProperty 'Settings' $type::Text).Current
            $footer = (Find $element::AutomationIdProperty 'tmr-panel-close').Current
            !$title.IsOffscreen -and !$footer.IsOffscreen -and $title.BoundingRectangle -eq $titleBounds -and $footer.BoundingRectangle -eq $footerBounds
        }
        # Return to the skin controls to check that the editor uses the available width again.
        $scroller.SetScrollPercent(-1, 0)
        foreach ($section in 'tmr-appearance-colours', 'tmr-appearance-fonts') {
            (Id $section).GetCurrentPattern([System.Windows.Automation.ExpandCollapsePattern]::Pattern).Collapse()
        }
        $presenter.SetWindowVisualState('Maximized')
        $null = Wait-For 'the restored maximized size' { $presenter.Current.WindowVisualState -eq 'Maximized' -and (Client-Frame).Size -eq $client.Size }
        Assert-PanelBounds 'after resizing back'
        Assert-SkinRow
        Close-MainDialog
        $null = Wait-For 'keyboard focus back on Menu' { (Find $element::NameProperty 'Menu' $type::Button).Current.HasKeyboardFocus }
        # The button's accessible name always includes readings. Check the captions inside it as the user cycles the display.
        foreach ($mode in 'Gauges and text', 'Text only', 'Gauges only') {
            $meters = Id 'tmr-resource-meters'
            $null = Wait-For "visible CPU and Free captions in $mode" {
                $captions = @($meters.FindAll($scope, (Condition $element::ControlTypeProperty $type::Text)) |
                    Where-Object { !$_.Current.IsOffscreen } | ForEach-Object { $_.Current.Name })
                if ($captions.Count -ne 2) { return $false }
                if ($mode -eq 'Gauges only') { return $captions[0] -ceq 'CPU' -and $captions[1] -ceq 'Free' }
                $missing = [char]0x2014
                return $captions[0] -cmatch "^CPU (?:\d+%|$missing)$" -and $captions[1] -cmatch "^Free (?:\d+%  (?:<1|\d+(?:\.\d+)?) [MGTPE]iB|$missing)$"
            }
            Click $meters
        }
        Choose-MainMenu 'About TMR'
        $presenter.SetWindowVisualState('Normal')
        $null = Wait-For 'About restored to the minimum client size' {
            $r = Client-Frame
            [Math]::Abs($r.Width - $minWidth) -le 1 -and [Math]::Abs($r.Height - $minHeight) -le 1
        }
        Assert-PanelBounds 'when reading build details' 'tmr-about-layout'
        $build = Id 'tmr-about-build'
        $null = Wait-For 'the build heading and Copy action sharing a row in About' {
            On-SameRow (Find $element::NameProperty 'Build information' $type::Text $build) (Find $element::NameProperty 'Copy version/build info' $type::Button $build)
        }
        $null = Text-Matching '(?s)Version .+Licence:' $build
        Close-MainDialog
        $null = Wait-For 'keyboard focus back on Menu after About' { (Find $element::NameProperty 'Menu' $type::Button).Current.HasKeyboardFocus }
        # Auto-detection is off in this fixture. Exercise both an editable recorder dot and a read-only feed at minimum width.
        Initialize-ResultInput
        $previous = New-Object TmrResultInput+Point
        if (![TmrResultInput]::GetPhysicalCursorPos([ref]$previous)) { throw 'Could not save the dashboard test cursor' }
        try {
            foreach ($title in "Notifications${dot}", 'Flight recorder', "LibreHardwareMonitor${dot}live sensors") {
                $short = $title.StartsWith('Notifications')
                $control = if ($title -eq 'Flight recorder') { $type::Button } else { $type::Text }
                $statusDot = Wait-For "dashboard dot for $title" {
                    foreach ($node in $window.FindAll($scope, (Condition $element::ControlTypeProperty $control))) {
                        if (!$node.Current.IsOffscreen -and $node.Current.Name.StartsWith($title) -and ($short -or $node.Current.Name.Contains('Preview before the run.'))) {
                            return $node
                        }
                    }
                }
                $expected = $statusDot.Current.Name -replace '\r\n?', "`n"
                $bounds = $statusDot.Current.BoundingRectangle
                Check-ResultWindow
                [TmrResultInput]::MovePointer([int]($bounds.Left + $bounds.Width / 2), [int]($bounds.Top + $bounds.Height / 2))
                $textBounds = Wait-For "complete $title tooltip" {
                    $tip = Find $element::ControlTypeProperty $type::ToolTip
                    if (!$tip) { return }
                    $text = Find $element::ControlTypeProperty $type::Text $null $tip
                    if (!$text -or (Text-Value $text) -cne $expected) { return }
                    $rect = $text.Current.BoundingRectangle
                    if ($rect.Height -gt 0 -and $tip.Current.BoundingRectangle.Contains($rect)) { return $rect }
                }
                # Measure a single line with the same native text style and DPI; the long tips must add lines beyond their explicit breaks.
                if ($short) { $lineHeight = $textBounds.Height; continue }
                $lines = $expected.Split("`n").Count
                if ($textBounds.Height -le ($lines + 0.5) * $lineHeight -or $textBounds.Width -gt 271 * $scale) {
                    throw "$title tooltip did not wrap: $textBounds, $lines explicit lines, $lineHeight px per line"
                }
            }
        } finally { $null = [TmrResultInput]::SetPhysicalCursorPos($previous.X, $previous.Y) }
        $presenter.SetWindowVisualState('Maximized')
        $strip = Wait-For 'the visible Word bits button on the restored maximized dashboard' {
            $frame = Client-Frame
            if ($presenter.Current.WindowVisualState -ne 'Maximized' -or $frame.Size -ne $client.Size) { return }
            $node = Find $element::AutomationIdProperty 'tmr-word-bits' $type::Button
            if (!$node -or !$node.Current.IsEnabled -or $node.Current.IsOffscreen) { return }
            $bounds = $node.Current.BoundingRectangle
            if ($bounds.Width -gt 0 -and $bounds.Height -gt 0 -and $frame.Contains($bounds)) { return $node }
        }
        Click $strip
        Assert-PanelBounds 'when reading the bit report' 'tmr-word-bits-layout'
        $null = Wait-For 'keyboard focus on the bit report Close button with the dashboard hidden' {
            $close = Find $element::AutomationIdProperty 'tmr-panel-close' $type::Button
            $dashboardButton = Find $element::AutomationIdProperty 'tmr-word-bits' $type::Button
            $close -and $close.Current.HasKeyboardFocus -and
                (!$dashboardButton -or $dashboardButton.Current.IsOffscreen -or $dashboardButton.Current.BoundingRectangle.IsEmpty)
        }
        $null = Text-Matching '^No word bits reported'
        Close-MainDialog
        $null = Wait-For 'focus back on the Word bits strip' { (Find $element::AutomationIdProperty 'tmr-word-bits').Current.HasKeyboardFocus }
        Close-FixtureWindow
        return
    }
    $null = Named 'Start' $type::Button
    $originalHeading = (Id 'tmr-app-heading').Current.BoundingRectangle
    Choose-MainMenu 'Settings'
    Assert-Toggle 'Flight recorder' $true $true
    Toggle 'Flight recorder'
    Assert-Toggle 'Flight recorder' $false $true
    Select-MainTab 'Appearance'
    if ((Margin-Range).Current.Value -ne 8) { throw 'The fresh window did not start with the compact margin' }
    (Margin-Range).SetValue(24)
    if ($ThemePicker) {
        Add-Type -AssemblyName PresentationFramework, System.Drawing
        Add-Type -ReferencedAssemblies System.Drawing -TypeDefinition @'
using System;
using System.Drawing;
using System.Runtime.InteropServices;
public static class TmrFixtureCaption {
    [DllImport("user32.dll")] static extern bool PrintWindow(IntPtr hwnd, IntPtr dc, uint flags);
    public static int Background(IntPtr hwnd, int width) {
        // The rendered native caption is available even when the fixture is behind another window.
        using (var image = new Bitmap(width, 32)) {
            using (var graphics = Graphics.FromImage(image)) {
                var dc = graphics.GetHdc();
                try { if (!PrintWindow(hwnd, dc, 2)) throw new InvalidOperationException("Could not render the fixture"); }
                finally { graphics.ReleaseHdc(dc); }
            }
            return image.GetPixel(width / 2, 15).ToArgb() & 0xFFFFFF;
        }
    }
}
'@
        $captionOwner = [IntPtr]$window.Current.NativeWindowHandle
        Select-ComboItem (Id 'tmr-appearance-skin') 'Mint'
        Assert-Skin 'Mint' 8
        Select-ComboItem (Id 'tmr-appearance-bar-edge-highlight') 'Off'
        Select-ComboItem (Id 'tmr-appearance-bar-labels-outside') 'On'
        Assert-Skin 'Mint' 8
        foreach ($mode in 'Dark', 'Light') {
            Select-ComboItem (Id 'tmr-appearance-display-mode') $mode
            $expected = if ($mode -eq 'Dark') { 0xC9D4D1 } else { 0x303A19 }
            $null = Wait-For "Mint $mode text on the preview and the window button" {
                (Preview-Foreground) -eq $expected -and (Restore-ButtonForeground) -eq $expected
            }
        }
        Select-ComboItem (Id 'tmr-appearance-display-mode') 'As Windows'
        $rangePattern = [System.Windows.Automation.RangeValuePattern]::Pattern
        (Id 'tmr-appearance-vibrance').GetCurrentPattern($rangePattern).SetValue(75)
        Assert-Skin 'Mint' 8
        Select-ComboItem (Id 'tmr-appearance-skin') 'Ember'
        Assert-Skin 'Ember' 8
        Assert-ComboSelection 'tmr-appearance-bar-edge-highlight' 'Off'
        Assert-ComboSelection 'tmr-appearance-bar-labels-outside' 'On'
        if ((Id 'tmr-appearance-vibrance').GetCurrentPattern($rangePattern).Current.Value -ne 75) {
            throw 'Switching skins lost the vibrance preference'
        }
        (Id 'tmr-appearance-vibrance').GetCurrentPattern($rangePattern).SetValue(0)
        # Windows 11 build 22000 introduced native caption colours. TMR leaves high-contrast colours to Windows.
        $windowsBuild = Get-ItemPropertyValue 'HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion' -Name CurrentBuildNumber
        if ([int]$windowsBuild -ge 22000 -and ![System.Windows.SystemParameters]::HighContrast) {
            $null = Wait-For 'the rendered Ember title bar' {
                [TmrFixtureCaption]::Background($captionOwner, [int]$window.Current.BoundingRectangle.Width) -in 0xF5EBE3, 0x25171E
            }
        }
        Select-ComboItem (Id 'tmr-appearance-skin') 'Custom 1'
        Assert-Skin 'Custom 1' 24
        Select-ComboItem (Id 'tmr-appearance-skin') 'Retro'
        Assert-Skin 'Retro' 8
        (Margin-Range).SetValue(12)
        Assert-Skin 'Custom 1' 12
        Select-ComboItem (Id 'tmr-appearance-skin') 'Retro'
        Assert-Skin 'Retro' 8
        Close-MainDialog
        Choose-MainMenu 'Settings'
        Assert-Skin 'Retro' 8
        Select-ComboItem (Id 'tmr-appearance-skin') 'Custom 1'
        Assert-Skin 'Custom 1' 12

        $themePath = Join-Path ([IO.Path]::GetTempPath()) ("tmr-test-theme-$([guid]::NewGuid().ToString('N')).json")
        try {
            Open-FixtureFile $null -trigger (Id 'tmr-appearance-save')
            Assert-Skin 'Custom 1' 12
            Open-FixtureFile $null -trigger (Id 'tmr-appearance-save') -SaveSuggested
            $exported = Wait-For 'the suggested theme in the disposable fixture folder' {
                $status = (Find $element::AutomationIdProperty 'tmr-appearance-theme-status').Current.Name
                if ($status) {
                    if (!$status.StartsWith("Theme saved${dot}")) {throw "Unexpected export status: '$status'"}
                    $file = $status.Substring("Theme saved${dot}".Length)
                    if ([IO.Path]::GetFileName($file) -cne 'tmr-custom-1.theme.json' -or
                        [IO.Path]::GetFileName([IO.Path]::GetDirectoryName($file)) -notmatch '^tmr-test-home-[{(]?[0-9A-Fa-f]{8}-' -or
                        ![IO.File]::Exists($file)) {
                        throw "Unexpected fixture export path: '$file'"
                    }
                    return $file
                }
            }
            Assert-Skin 'Custom 1' 12
            Select-ComboItem (Id 'tmr-appearance-skin') 'Mint'
            Assert-Skin 'Mint' 8
            Open-FixtureFile $exported
            Assert-Skin 'Custom 1' 12
            Assert-ComboSelection 'tmr-appearance-bar-edge-highlight' 'Off'
            Select-ComboItem (Id 'tmr-appearance-skin') 'Custom 2'
            Open-FixtureFile $null
            Assert-Skin 'Custom 2' 8
            [IO.File]::WriteAllText($themePath, '{broken')
            Open-FixtureFile $themePath
            $null = Wait-For 'a theme parse error' { (Find $element::AutomationIdProperty 'tmr-appearance-theme-status').Current.Name -like 'Couldn*load theme*' }
            Assert-Skin 'Custom 2' 8
            [IO.File]::WriteAllText($themePath, '{"appearance":{"outer_margin":17,"bar_edge_highlight":true},"live_history":true}')
            Open-FixtureFile $themePath
            $null = Wait-For 'the name of the successfully loaded theme' {
                $status = (Find $element::AutomationIdProperty 'tmr-appearance-theme-status').Current.Name
                $status -match 'Theme loaded' -and $status.Contains([IO.Path]::GetFileName($themePath))
            }
            Assert-Skin 'Custom 2' 17
            Assert-ComboSelection 'tmr-appearance-bar-edge-highlight' 'Off'
            Select-ComboItem (Id 'tmr-appearance-bar-edge-highlight') 'Follow skin (On)'
            Assert-ComboSelection 'tmr-appearance-bar-edge-highlight' 'Follow skin (On)'
            (Margin-Range).SetValue(18)
            Assert-Skin 'Custom 2' 18
            Select-ComboItem (Id 'tmr-appearance-skin') 'Custom 1'
            Assert-Skin 'Custom 1' 12
            Select-ComboItem (Id 'tmr-appearance-skin') 'Custom 3'
            Assert-Skin 'Custom 3' 8
            Select-ComboItem (Id 'tmr-appearance-skin') 'Custom 2'
            Assert-Skin 'Custom 2' 18
        } finally {
            [IO.File]::Delete($themePath)
        }
        Select-MainTab 'General'
        Assert-Toggle 'Flight recorder' $false $true
        Select-MainTab 'Appearance'
        Open-FixtureFile $themePath -CloseOwner  # Deleted above, so the Shell opens an owned missing-file prompt.
        return
    }
    $null = Wait-For 'margin slider at 24' { (Margin-Range).Current.Value -eq 24 }
    Close-MainDialog
    $null = Wait-For 'both heading edges to move inwards with the margin' {
        $changed = (Id 'tmr-app-heading').Current.BoundingRectangle
        $changed.Left -gt $originalHeading.Left + 8 -and $changed.Top -gt $originalHeading.Top + 8
    }
    Choose-MainMenu 'Settings'
    if ((Margin-Range).Current.Value -ne 24) { throw 'Reopening Appearance lost the chosen margin' }
    Expand-AppearanceSection 'tmr-appearance-fonts'
    $null = Wait-For 'installed report fonts' { (Named 'Log, report text and timer' $type::ComboBox).Current.IsEnabled }
    $clock = Named '00:12:48' $type::Text
    $clockHeight = $clock.Current.BoundingRectangle.Height
    (Id 'timer_size').GetCurrentPattern([System.Windows.Automation.RangeValuePattern]::Pattern).SetValue(32)
    $null = Wait-For 'the sample clock to grow' { $clock.Current.BoundingRectangle.Height -gt $clockHeight + 4 }
    Expand-AppearanceSection 'tmr-appearance-colours'
    Select-ComboItem (Named 'Colour to edit' $type::ComboBox) 'Primary text'
    $originalColour = Preview-Foreground
    $originalButtonColour = Restore-ButtonForeground
    $picker = Wait-For 'colour picker input or expander' {
        $entry = Find $element::AutomationIdProperty 'HexTextBox'
        if ($entry) { return $entry }
        Find $element::AutomationIdProperty 'MoreButton'
    }
    if ($picker.Current.AutomationId -eq 'MoreButton') { $picker.GetCurrentPattern([System.Windows.Automation.TogglePattern]::Pattern).Toggle() }
    $hex = (Id 'HexTextBox').GetCurrentPattern([System.Windows.Automation.ValuePattern]::Pattern)
    $originalHex = $hex.Current.Value
    $hex.SetValue('#FF247D36')
    $null = Wait-For 'the edited primary colour on the preview clock' { (Preview-Foreground) -eq 0x367D24 }
    $null = Wait-For 'the edited primary colour on the mounted Restore button' { (Restore-ButtonForeground) -eq 0x367D24 }
    Click (Named 'Use default colour' $type::Button)
    $null = Wait-For 'the inherited primary colour in the picker and preview' {
        $hex.Current.Value -eq $originalHex -and (Preview-Foreground) -eq $originalColour
    }
    $null = Wait-For 'the inherited colour on the mounted Restore button' { (Restore-ButtonForeground) -eq $originalButtonColour }
    Click (Id 'tmr-appearance-restore')
    $null = Wait-For 'restored outer margin' { (Margin-Range).Current.Value -eq 8 }
    $null = Wait-For 'restored sample clock size' { [Math]::Abs($clock.Current.BoundingRectangle.Height - $clockHeight) -le 1 }
    Select-MainTab 'General'
    Assert-Toggle 'Flight recorder' $false $true
    Close-MainDialog
    $null = Wait-For 'original heading position after appearance reset' {
        $restored = (Id 'tmr-app-heading').Current.BoundingRectangle
        [Math]::Abs($restored.Left - $originalHeading.Left) -le 1 -and [Math]::Abs($restored.Top - $originalHeading.Top) -le 1
    }
    Choose-MainMenu 'Settings'
    $restore = "Restore defaults$([char]0x2026)"
    Click (Named $restore $type::Button)
    $null = Text-Matching 'Restore the default appearance, language'
    Click (Named 'Cancel' $type::Button)
    $null = Wait-For 'reset confirmation to close' { -not (Find $element::AutomationIdProperty 'CloseButton') }
    Choose-MainMenu 'Settings'
    Assert-Toggle 'Flight recorder' $false $true
    Click (Named $restore $type::Button)
    Click (Named 'Restore defaults' $type::Button)
    $null = Text-Matching 'Default settings restored'
    Close-MainDialog
    Choose-MainMenu 'Settings'
    Assert-Toggle 'Flight recorder' $true $true
    Close-MainDialog
    Choose-MainMenu 'About TMR'
    $null = Named 'Copy version/build info' $type::Button
    $null = Text-Matching 'VC\+\+ Runtime \(x64\) \d+(?:\.\d+){3} .* Windows App Runtime \(x64\) \d+(?:\.\d+){3}'
    Close-MainDialog
    Choose-MainMenu 'Settings'
    $null = Named 'Language' $type::ComboBox
    Close-MainDialog
    Select-MainTab 'Log'
    $null = Text-Matching '^Log .+ \d+ lines?'
    Select-MainTab 'System'
    $null = Wait-For 'idle system inventory' { (Find $element::AutomationIdProperty 'tmr-report-mode').Current.IsEnabled }
    Assert-OutputActions 'tmr-report-copy' 'tmr-report-mode' 'As text'
    Click (Id 'tmr-report-mode')
    Assert-OutputActions 'tmr-report-copy' 'tmr-report-mode' 'As table'
    $excerpt = Select-Lines (Id 'tmr-report-text') 'System' 'logical CPUs'
    $null = Wait-For 'System text viewport to leave fixed gutters on the right and bottom' { Output-Tracks (Scroll-Presenter (Id 'tmr-report-text')) }
    Choose-MainMenu 'Settings'
    Close-MainDialog
    $report = (Id 'tmr-report-text').GetCurrentPattern([System.Windows.Automation.TextPattern]::Pattern)
    if ((Selected-Text $report) -cne $excerpt) { throw 'Opening Settings lost the selected report text' }
    Select-MainTab 'Compare'
    $null = Id 'tmr-compare-files-toggle'
    Select-MainTab 'Run'
    $null = Text-Matching '^Results .+ Steps:'
    Choose-MainMenu 'Demo'
    $null = Named 'Exit demo' $type::Button
    $null = Wait-For 'throughput disclosure with a current demo rate' {
        (Find $element::AutomationIdProperty 'tmr-throughput-toggle').Current.Name -match '^Hide throughput chart.*\d[\d,]* MiB/s'
    }
    Click (Id 'tmr-expand-results')
    $null = Id 'tmr-live-results-heading'
    $null = Text-Matching '^Results .+ Steps:'
    $null = Named 'Exit demo' $type::Button
    Select-MainTab 'Log'
    Assert-OutputActions 'tmr-log-copy' 'tmr-log-select-text' 'As text'
    Click (Id 'tmr-log-select-text')
    Assert-OutputActions 'tmr-log-copy' 'tmr-log-select-text' 'Resume live log'
    $null = Id 'tmr-log-selection'
    Click (Id 'tmr-log-select-text')
    Select-MainTab 'Run'
    $null = Id 'tmr-live-results-heading'
    Click (Id 'tmr-results-dashboard')
    $null = Id 'tmr-expand-results'
    Click (Named 'Exit demo' $type::Button)
    $null = Named 'Start' $type::Button
    Close-FixtureWindow
    return
}
$window = Wait-For "fixture window in process $FixturePid" {
    foreach ($candidate in $desktop.FindAll([System.Windows.Automation.TreeScope]::Children, $pidCondition)) {
        if ($candidate.FindFirst($scope, (Condition $element::AutomationIdProperty 'test-General'))) { return $candidate }
    }
}

# The fault mark still toggles the saved preference. Demo owns its own notification switch and makes the other dots read-only.
Click (Named 'Recorder true' $type::Button)
$null = Named 'Recorder false' $type::Button
Click (Named 'Libre true' $type::Button)
Click (Named 'Libre false' $type::Button)
Click (Named "Notifications${dot}On" $type::Button)
$null = Named "Notifications${dot}Off" $type::Button
Click (Id 'test-demo')
Click (Named "Demo notifications${dot}Off" $type::Button)
$null = Named "Demo notifications${dot}On" $type::Button
if (Find $element::NameProperty 'Recorder false' $type::Button) { throw 'Recorder is editable during demo' }
if (Find $element::NameProperty 'Libre true' $type::Button) { throw 'Libre is editable during demo' }
Open-Page Alerts
Assert-Toggle 'Demo notifications' $true $true
Close-Page
Click (Id 'test-demo')
$null = Named "Notifications${dot}Off" $type::Button

Open-Page Alerts
Assert-Toggle 'Notifications' $false $true
Toggle 'Notifications'
Assert-Toggle 'Notifications' $true $true
$null = Named "First error${dot}Sound" $type::ComboBox
$null = Named "End of run${dot}Play stop chime" $type::Button
$clearCommand = "First error${dot}Turn command off"
if (Find $element::NameProperty $clearCommand $type::Button) { throw 'The empty first-error command has a Clear button' }
Click (Id 'test-next')
$null = Named 'C:\TMR alerts\alarm.mp3' $type::Text
$null = Named "Command${dot}C:\Hooks\first.ps1" $type::Text
if (!(Named $clearCommand $type::Button).Current.IsEnabled) { throw 'The configured first-error command cannot be cleared' }
$playing = Named "Failed${dot}Playing$([char]0x2026)" $type::Button
if ($playing.Current.IsEnabled) { throw 'The playing sound still offers Play' }
Click (Id 'test-next')
$null = Named 'Fixture settings error' $type::Text
Close-Page
$null = Named "Notifications${dot}On" $type::Button

Open-Page Feeds
$auto = 'Auto-detect companions'
$timings = "ZenTimings${dot}timings at run start"
$zen = "ZenTimings${dot}live sensors"
$libre = "LibreHardwareMonitor${dot}live sensors"
Assert-Toggle $auto $false $true
Assert-Toggle $timings $true $false
Assert-Toggle $zen $false $false
Assert-Toggle $libre $true $false
$waitForFeeds = 'Wait for enabled feeds before starting'
$failStartup = 'Fail startup if a feed times out or the recording cannot start'
Assert-Toggle $waitForFeeds $false $true
Assert-Toggle $failStartup $false $false
Toggle $waitForFeeds
Assert-Toggle $failStartup $false $true
$timeout = Id 'tmr-feed-wait-seconds'
$range = $timeout.GetCurrentPattern([System.Windows.Automation.RangeValuePattern]::Pattern)
if ($range.Current.Value -ne 30) { throw "Unexpected feed timeout $($range.Current.Value)" }
$range.SetValue(75)
Toggle $failStartup
Assert-Toggle $failStartup $true $true
Toggle $waitForFeeds
Assert-Toggle $failStartup $true $false
Toggle $waitForFeeds
$null = Wait-For 'saved 75 second timeout' {
    (Id 'tmr-feed-wait-seconds').GetCurrentPattern([System.Windows.Automation.RangeValuePattern]::Pattern).Current.Value -eq 75
}
Toggle $auto
Assert-Toggle $zen $false $true
Toggle $zen
Assert-Toggle $zen $true $true
$null = Named 'Sensor and recorder interval' $type::ComboBox
$togglePattern = [System.Windows.Automation.TogglePattern]::Pattern
(Id 'tmr-lhm-start').GetCurrentPattern($togglePattern).Toggle()
$lhmClose = (Id 'tmr-lhm-close').GetCurrentPattern($togglePattern)
if ($lhmClose.Current.ToggleState -ne 'On') { throw 'Newly started LHM must default to close on TMR exit' }
$lhmClose.Toggle()
$null = Wait-For 'disable LHM close on exit' { (Id 'tmr-lhm-close').GetCurrentPattern($togglePattern).Current.ToggleState -eq 'Off' }
$null = Id 'tmr-lhm-priority'
$null = Id 'tmr-lhm-refresh'
if ((Id 'tmr-zen-start').GetCurrentPattern($togglePattern).Current.ToggleState -ne 'Off') { throw 'A change to LHM also started ZenTimings' }
(Id 'tmr-lhm-start').GetCurrentPattern($togglePattern).Toggle()
$null = Wait-For 'LHM startup options to close' { -not (Find $element::AutomationIdProperty 'tmr-lhm-close') }
Close-Page

Open-Page General
Assert-Toggle 'Flight recorder' $true $true
Click (Id 'test-next')
Assert-Toggle 'Grabadora de vuelo' $false $true
$null = Named 'Idioma' $type::ComboBox
Close-Page

Open-Page About
$report = Text-Matching '(?s)Version .+Licence:'
$details = Text-Value $report
$textPattern = $report.GetCurrentPattern([System.Windows.Automation.TextPattern]::Pattern)
if ($textPattern.SupportedTextSelection -eq 'None') { throw 'About build details cannot be selected' }
$textPattern.DocumentRange.Select()
Click (Named 'Copy version/build info' $type::Button)
$null = Named 'Copied to clipboard' $type::Text
$copied = ((Id 'test-receipt').Current.Name -replace '\r\n?', "`n").TrimEnd()
if ($copied -ne "Test Memory R (TMR)`n$details") { throw 'About Copy payload differs from the selectable build details' }
Close-Page

Open-Page Grant
$item = Named 'Everyone' $type::Text
$tree = [System.Windows.Automation.TreeWalker]::RawViewWalker
while ($item -and $item.Current.ControlType -ne $type::ListItem) { $item = $tree.GetParent($item) }
if (!$item) { throw 'No selectable row contains the Everyone grant target' }
$selection = $item.GetCurrentPattern([System.Windows.Automation.SelectionItemPattern]::Pattern)
$selection.Select()
$null = Named 'Chosen Some(3)' $type::Text
$null = Named 'Name' $type::Text
Close-Page

Open-Page Bits
$null = Text-Matching '^No word bits reported'
Click (Id 'test-next')
$null = Named '31' $type::Text
$null = Named '4' $type::Text
Close-Page

Open-Page Sanitize
foreach ($prefix in 'Sanitized pair', 'Sanitized single', 'Nothing was written') {
    if ($prefix -ne 'Sanitized pair') { Click (Id 'test-next') }
    $node = Text-Matching "^$prefix"
    if ((Text-Value $node) -notlike "$prefix*") { throw "Missing selectable output '$prefix'" }
    if ($prefix -eq 'Sanitized pair') { $null = Select-Lines $node 'results.json' 'test.log' }
}
Close-Page

Open-Page Selection
foreach ($control in 'tmr-report-text','test-textbox-probe','test-richblock-probe') {
    $null = Select-Lines (Id $control) '102.8 ns' '451.7 ns'
}
Close-Page

Open-Page Summary
$null = Text-Matching '^Cache & Memory:'
$null = Named 'Final Test Summary - Overview' $type::Text
Click (Id 'test-next')
Assert-OutputActions 'tmr-report-copy' 'tmr-report-mode' 'As text'
$fromTable = Copy-Receipt 'tmr-report-copy' 'test-receipt'
if ($fromTable -notmatch '(?s)^Cycle .*idle\s+102\.8 ns.*full\s+451\.7 ns') { throw 'Table Copy lost the title, a row or its value' }
Click (Id 'tmr-report-mode')
Assert-OutputActions 'tmr-report-copy' 'tmr-report-mode' 'As table'
$extracted = Select-Lines (Id 'tmr-report-text') '102.8 ns' '451.7 ns'
if ($extracted -notmatch '102\.8 ns[^\n]*\n\s*full\s+451\.7 ns') { throw 'Step selection lost a table row or its label' }
$fromText = Copy-Receipt 'tmr-report-copy' 'test-receipt'
if ($fromText -cne $fromTable -or $fromText -cne (Text-Value (Id 'tmr-report-text'))) { throw 'Copy differs between table and text views' }
Click (Id 'tmr-report-mode')
$cell = (Named 'idle' $type::Text).GetCurrentPattern([System.Windows.Automation.TextPattern]::Pattern)
$cell.DocumentRange.Select()
if ((Selected-Text $cell).TrimEnd() -cne 'idle') { throw 'Cannot select the idle cell in table view' }
Close-Page

function Log-Presenter {
    # WinUI exposes a presenter for the text and another for the separate native scrollbars.
    foreach ($presenter in $window.FindAll($scope, (Condition $element::AutomationIdProperty 'PART_ScrollPresenter'))) {
        if ($presenter.FindFirst($scope, (Condition $element::ControlTypeProperty $type::Text))) { return $presenter }
    }
}
function Log-Pattern {
    (Log-Presenter).GetCurrentPattern([System.Windows.Automation.ScrollPattern]::Pattern)
}
function At-Bottom {
    (Log-Pattern).Current.VerticalScrollPercent -gt 99.9
}
function Visible-LogRow($name) {
    $node = Find $element::NameProperty $name $type::Text (Log-Presenter)
    return $node -and !$node.Current.IsOffscreen -and $node.Current.BoundingRectangle.Height -gt 0
}
Open-Page Log
$null = Wait-For 'Log tab to open at the latest entry' { (At-Bottom) -and (Visible-LogRow 'Fixture row 0959') }
Click (Id 'test-append')
$null = Wait-For 'log to follow an ordinary append' { (At-Bottom) -and (Visible-LogRow 'Fixture row 0979') }
$tracks = Wait-For 'Log text viewport to leave fixed gutters on the right and bottom' { Output-Tracks (Log-Presenter) }
$trackPattern = $tracks.GetCurrentPattern([System.Windows.Automation.ScrollPattern]::Pattern)
$null = Wait-For 'native gutters to track the end of the Log' { $trackPattern.Current.VerticalScrollPercent -gt 99.9 }
$trackPattern.SetScrollPercent(80, 25)
$trackPattern.SetScrollPercent(10, 75)
$trackPattern.SetScrollPercent(60, 50)
$null = Wait-For 'the latest of three native scrollbar moves to scroll the text on both axes' {
    $view = (Log-Pattern).Current
    [Math]::Abs($view.HorizontalScrollPercent - 60) -lt 1 -and [Math]::Abs($view.VerticalScrollPercent - 50) -lt 1
}
$trackPattern.SetScrollPercent(0, 50)
$null = Wait-For 'log to scroll to the middle' {
    $pattern = Log-Pattern
    if ([Math]::Abs($pattern.Current.VerticalScrollPercent - 50) -lt 0.5 -and (Visible-LogRow 'Fixture row 0490')) { return $true }
    $pattern.SetScrollPercent(-1, 50)
    return $false
}
$holder = Log-Presenter
$rect = $holder.Current.BoundingRectangle
# Pick a complete row near the vertical center so the test is independent of DPI and Windows' text scaling.
$anchor = Wait-For 'a visible log line near the center' {
    $visibleText = [System.Windows.Automation.AndCondition]::new(
        (Condition $element::IsOffscreenProperty $false), (Condition $element::ControlTypeProperty $type::Text))
    $rows = $holder.FindAll($scope, $visibleText)
    foreach ($row in $rows) {
        $bounds = $row.Current.BoundingRectangle
        if (!$row.Current.IsOffscreen -and $bounds.Height -gt 0 -and $row.Current.Name -match '^Fixture row \d+$' -and $bounds.Top -ge $rect.Top + $rect.Height * 0.4 -and
            $bounds.Bottom -lt $rect.Top + $rect.Height * 0.6) { return $row }
    }
}
$name = $anchor.Current.Name
$top = $anchor.Current.BoundingRectangle.Top
foreach ($total in '1000','1020') {
    Click (Id 'test-append')
    $null = Wait-For "'$name' to keep its position as total reaches $total" {
        $row = Find $element::NameProperty $name $type::Text $holder
        (Id 'test-total').Current.Name -eq $total -and $row -and [Math]::Abs($row.Current.BoundingRectangle.Top - $top) -le 2.0
    }
}
Open-Page About
Close-Page
Open-Page Log
$null = Wait-For 'reopened Log tab to return to latest entry' { (At-Bottom) -and (Visible-LogRow 'Fixture row 1019') }
Click (Id 'test-append')
$null = Wait-For 'log to follow across a 20-row rollover' { (At-Bottom) -and (Visible-LogRow 'Fixture row 1039') }
Click (Id 'tmr-log-select-text')
$snapshot = Id 'tmr-log-selection'
$null = Wait-For 'end of text snapshot visible' {
    if (!(At-Bottom)) { return $false }
    $text = $snapshot.GetCurrentPattern([System.Windows.Automation.TextPattern]::Pattern)
    foreach ($range in $text.GetVisibleRanges()) {
        if ($range.GetText(-1) -like '*Fixture row 1039*') { return $true }
    }
}
$excerpt = Select-Lines $snapshot 'Fixture row 1037' 'Fixture row 1039'
if ($excerpt -cne "Fixture row 1037`nFixture row 1038`nFixture row 1039") { throw 'Wrong three-line Log selection' }
Click (Id 'test-append')
$null = Wait-For 'the underlying Log to receive another batch' { (Id 'test-total').Current.Name -eq '1060' }
if ((Text-Value $snapshot) -like '*Fixture row 1040*') { throw 'Selecting Log text did not freeze the displayed snapshot' }
if ((Selected-Text $snapshot.GetCurrentPattern([System.Windows.Automation.TextPattern]::Pattern)) -cne $excerpt) {
    throw 'New Log rows displaced the three-line selection'
}
$frozenRows = (40..1039 | ForEach-Object { 'Fixture row {0:D4}' -f $_ }) -join "`n"
if ((Copy-Receipt 'tmr-log-copy' 'test-log-receipt') -cne $frozenRows) { throw 'Copy in the frozen Log lost its snapshot' }
Click (Id 'tmr-log-select-text')
$null = Wait-For 'return to current Log' { (At-Bottom) -and (Visible-LogRow 'Fixture row 1059') }
$liveRows = (60..1059 | ForEach-Object { 'Fixture row {0:D4}' -f $_ }) -join "`n"
if ((Copy-Receipt 'tmr-log-copy' 'test-log-receipt') -cne $liveRows) { throw 'Copy in the live Log differs from its latest 1000 lines' }
Click (Id 'test-quit')
