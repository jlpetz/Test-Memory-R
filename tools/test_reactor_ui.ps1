# Drives isolated WinUI windows in the Rust test binary on an interactive Windows desktop.
param([Parameter(Mandatory)][int]$FixturePid, [switch]$ProductionRoot)
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName UIAutomationClient, UIAutomationTypes
$element = [System.Windows.Automation.AutomationElement]
$scope = [System.Windows.Automation.TreeScope]::Descendants
$type = [System.Windows.Automation.ControlType]
$dot = " $([char]0x00b7) "

function Wait-For($why, [scriptblock]$read) {
    $timer = [Diagnostics.Stopwatch]::StartNew()
    do {
        try {
            $observed = & $read
            if ($observed) { return $observed }
        } catch [System.Windows.Automation.ElementNotAvailableException] {
            # The component can replace an element between FindFirst and the following pattern read.
        }
        Start-Sleep -Milliseconds 75
    } while ($timer.Elapsed.TotalSeconds -lt 12)
    if ($window) {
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
function Text-Matching($regex, $root = $window) {
    Wait-For "text matching '$regex'" {
        foreach ($node in $root.FindAll($scope, (Condition $element::ControlTypeProperty $type::Text))) {
            if ($node.Current.Name -match $regex) { return $node }
        }
    }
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

$desktop = $element::RootElement
$pidCondition = Condition $element::ProcessIdProperty $FixturePid
if ($ProductionRoot) {
    $window = Wait-For 'TMR main window with its menu' {
        foreach ($candidate in $desktop.FindAll([System.Windows.Automation.TreeScope]::Children, $pidCondition)) {
            if (Find $element::NameProperty 'Menu' $type::Button $candidate) { return $candidate }
        }
    }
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
        Click (Id 'CloseButton')
        $null = Wait-For 'main dialog to close' { -not (Find $element::AutomationIdProperty 'CloseButton') }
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
    $null = Named 'Start' $type::Button
    Choose-MainMenu 'Settings'
    Assert-Toggle 'Record live history' $true $true
    Toggle 'Record live history'
    Assert-Toggle 'Record live history' $false $true
    $restore = "Restore defaults$([char]0x2026)"
    Click (Named $restore $type::Button)
    $null = Text-Matching 'Restore the default appearance, language'
    Click (Named 'Cancel' $type::Button)
    $null = Wait-For 'reset confirmation to close' { -not (Find $element::AutomationIdProperty 'CloseButton') }
    Choose-MainMenu 'Settings'
    Assert-Toggle 'Record live history' $false $true
    Click (Named $restore $type::Button)
    Click (Named 'Restore defaults' $type::Button)
    $null = Text-Matching 'Default settings restored'
    Close-MainDialog
    Choose-MainMenu 'Settings'
    Assert-Toggle 'Record live history' $true $true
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
    $null = Select-Lines (Id 'tmr-report-text') 'System' 'logical CPUs'
    Select-MainTab 'Compare'
    $null = Named 'Swap' $type::Button
    Select-MainTab 'Run'
    $null = Text-Matching '^Results .+ Steps:'
    Choose-MainMenu 'Demo'
    $null = Named 'Exit demo' $type::Button
    $null = Text-Matching '^Throughput .+60 s .+ [\d,]+'
    Select-MainTab 'Log'
    Assert-OutputActions 'tmr-log-copy' 'tmr-log-select-text' 'As text'
    Click (Id 'tmr-log-select-text')
    Assert-OutputActions 'tmr-log-copy' 'tmr-log-select-text' 'Resume live log'
    $null = Id 'tmr-log-selection'
    Click (Id 'tmr-log-select-text')
    Select-MainTab 'Run'
    Click (Named 'Exit demo' $type::Button)
    $null = Named 'Start' $type::Button
    $window.GetCurrentPattern([System.Windows.Automation.WindowPattern]::Pattern).Close()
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
Click (Id 'test-next')
$null = Named 'C:\TMR alerts\alarm.mp3' $type::Text
$null = Named "Command${dot}C:\Hooks\first.ps1" $type::Text
$playing = Named "Failed${dot}Playing$([char]0x2026)" $type::Button
if ($playing.Current.IsEnabled) { throw 'The playing sound still offers Play' }
Click (Id 'test-next')
$null = Named 'Fixture settings error' $type::Text
Close-Page
$null = Named "Notifications${dot}On" $type::Button

Open-Page Feeds
$auto = 'Auto-detect companions'
$timings = "ZenTimings${dot}timings at run start"
$zen = "ZenTimings${dot}live temperatures and voltages"
$libre = "LibreHardwareMonitor${dot}live temperatures and voltages"
Assert-Toggle $auto $false $true
Assert-Toggle $timings $true $false
Assert-Toggle $zen $false $false
Assert-Toggle $libre $true $false
Toggle $auto
Assert-Toggle $zen $false $true
Toggle $zen
Assert-Toggle $zen $true $true
$null = Named 'TMR sensor and live history interval' $type::ComboBox
Close-Page

Open-Page General
Assert-Toggle 'Record live history' $true $true
Click (Id 'test-next')
Assert-Toggle 'Guardar el historial en vivo' $false $true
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

function Log-Pattern {
    # WinUI exposes ScrollView's templated ScrollPresenter through UIA; the outer declaration has no automation peer.
    (Id 'PART_ScrollPresenter').GetCurrentPattern([System.Windows.Automation.ScrollPattern]::Pattern)
}
function At-Bottom {
    (Log-Pattern).Current.VerticalScrollPercent -gt 99.9
}
function Visible-LogRow($name) {
    $node = Find $element::NameProperty $name $type::Text (Id 'PART_ScrollPresenter')
    return $node -and !$node.Current.IsOffscreen -and $node.Current.BoundingRectangle.Height -gt 0
}
Open-Page Log
$null = Wait-For 'Log tab to open at the latest entry' { (At-Bottom) -and (Visible-LogRow 'Fixture row 0959') }
Click (Id 'test-append')
$null = Wait-For 'log to follow an ordinary append' { (At-Bottom) -and (Visible-LogRow 'Fixture row 0979') }
$null = Wait-For 'log to scroll to the middle' {
    $pattern = Log-Pattern
    if ([Math]::Abs($pattern.Current.VerticalScrollPercent - 50) -lt 0.5 -and (Visible-LogRow 'Fixture row 0490')) { return $true }
    $pattern.SetScrollPercent(-1, 50)
    return $false
}
$holder = Id 'PART_ScrollPresenter'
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
