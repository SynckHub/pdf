$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName UIAutomationClient, UIAutomationTypes

function Wait-For($Description, [scriptblock] $Query) {
    for ($i = 0; $i -lt 100; $i++) {
        $result = & $Query
        if ($null -ne $result) { return $result }
        Start-Sleep -Milliseconds 100
    }
    throw "Timed out waiting for $Description"
}

function Find-Id($Root, $Id) {
    $condition = [Windows.Automation.PropertyCondition]::new(
        [Windows.Automation.AutomationElement]::AutomationIdProperty, $Id)
    $Root.FindFirst([Windows.Automation.TreeScope]::Descendants, $condition)
}

function Press-Id($Root, $Id) {
    $button = Wait-For $Id { Find-Id $Root $Id }
    $button.GetCurrentPattern([Windows.Automation.InvokePattern]::Pattern).Invoke()
}

function Document-Text($Root, $Id) {
    $page = Find-Id $Root $Id
    $pattern = $null
    if ($null -ne $page -and $page.TryGetCurrentPattern([Windows.Automation.TextPattern]::Pattern, [ref] $pattern)) {
        return $pattern
    }
}

$worktree = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
$expected = Join-Path $worktree 'target\debug\pdf-reader.exe'
$binary = Get-Item -LiteralPath $expected
if ($binary.LinkType -or $binary.FullName -ne $expected) {
    throw "Expected a regular worktree binary at $expected"
}
$temporary = (Resolve-Path ([IO.Path]::GetTempPath())).Path
$profile = Join-Path $temporary "shell-ax-$([guid]::NewGuid())"
[void] (New-Item -ItemType Directory -Path $profile)
$process = $null
try {
    $pdf = Join-Path $profile 'ReaderPages.pdf'
    Copy-Item (Join-Path $PSScriptRoot '..\apps\pdf\tests\fixtures\reader-accessibility.pdf') $pdf
    $start = [Diagnostics.ProcessStartInfo]::new($binary.FullName)
    $start.UseShellExecute = $false
    $start.WorkingDirectory = $profile
    $start.Arguments = '"' + $pdf + '"'
    foreach ($key in @($start.EnvironmentVariables.Keys)) {
        if ($key -like 'SHELL_AX_*' -or $key -like 'PDF_*') { $start.EnvironmentVariables.Remove($key) }
    }
    $start.EnvironmentVariables['SHELL_AX_PROFILE'] = $profile
    $process = [Diagnostics.Process]::Start($start)
    if ($process.MainModule.FileName -ne $expected) {
        throw 'Unexpected executable for the child PID'
    }
    $condition = [Windows.Automation.PropertyCondition]::new(
        [Windows.Automation.AutomationElement]::ProcessIdProperty, $process.Id)
    $window = Wait-For 'SynckHub PDF UIA window' {
        [Windows.Automation.AutomationElement]::RootElement.FindFirst(
            [Windows.Automation.TreeScope]::Children, $condition)
    }
    $page1 = Wait-For 'page 1' { Find-Id $window 'pdf-page-1' }
    if ($page1.Current.Name -ne 'Page 1' -or $page1.Current.ControlType -ne [Windows.Automation.ControlType]::Document) {
        throw 'Incorrect page name or role'
    }
    $text = Wait-For 'page 1 TextPattern' { Document-Text $window 'pdf-page-1' }
    $transcript = $text.DocumentRange.GetText(-1)
    if ($transcript -cne "Reader page one.`nThe second selectable line.") {
        throw "Unexpected page transcript: $transcript"
    }
    $line = $text.DocumentRange.Clone()
    [void] $line.MoveEndpointByRange([Windows.Automation.TextPatternRangeEndpoint]::End, $line,
        [Windows.Automation.TextPatternRangeEndpoint]::Start)
    [void] $line.MoveEndpointByUnit([Windows.Automation.TextPatternRangeEndpoint]::End,
        [Windows.Automation.TextUnit]::Line, 1)
    if ($line.GetText(-1) -cne "Reader page one.`n" -or $line.GetBoundingRectangles().Count -eq 0) {
        throw 'First line text or range geometry is missing'
    }
    $editable = $null
    if ($page1.TryGetCurrentPattern([Windows.Automation.ValuePattern]::Pattern, [ref] $editable) -and !$editable.Current.IsReadOnly) {
        throw 'Page has an editable value'
    }
    "Page 1: named Document, read-only TextPattern, transcript and first-line geometry"
    $previous = Wait-For 'previous page button' { Find-Id $window 'pdf-previous-page' }
    if ($previous.Current.IsEnabled) { throw 'Previous page enabled on the first page' }

    Press-Id $window 'pdf-next-page'
    [void] (Wait-For 'page 2' { Find-Id $window 'pdf-page-2' })
    [void] (Wait-For 'empty-page live status' {
        $status = Find-Id $window 'pdf-page-text-status'
        if ($null -ne $status -and $status.Current.Name -eq 'Page 2: This page has no readable text.') { $status }
    })
    'Page 2: empty-text status'
    for ($page = 3; $page -le 7; $page++) {
        Press-Id $window 'pdf-next-page'
        $id = "pdf-page-$page"
        [void] (Wait-For "$id text" { Document-Text $window $id })
    }
    $text = Wait-For 'page 7 TextPattern' { Document-Text $window 'pdf-page-7' }
    if ($text.DocumentRange.GetText(-1) -cne "Reader page seven.`nCache boundary reached.") {
        throw 'Text did not update across the cache boundary'
    }
    if ($null -ne (Find-Id $window 'pdf-page-1')) { throw 'Offscreen first page is still mounted' }
    'Page 7: exact text across the cache boundary, first page retired'
} finally {
    if ($null -ne $process -and !$process.HasExited) { $process.Kill(); $process.WaitForExit() }
    Remove-Item -LiteralPath $profile -Recurse -Force
}
