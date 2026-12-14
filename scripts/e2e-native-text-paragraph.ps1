#requires -Version 7.0
<#
.SYNOPSIS
  R7.04 E2E: gom dòng thành đoạn và tự xuống dòng khi sửa trên trang (D9, D62). Đoạn ba dòng (Helvetica)
  mở thành một khung nhiều hàng, chữ dàn theo bề rộng đoạn. Sửa làm đoạn dài ra: lõi dàn lại trong lề cũ,
  đoạn giữ góc trên trái, các đoạn khác không dịch. Enter trong khung là xuống dòng cứng: dòng mới được
  ghi thành dòng riêng. Quy tắc căn đều cần ba dòng có test lõi (test_text_paragraph, test_text_preview).
#>
[CmdletBinding()]
param([string]$Exe)

$ErrorActionPreference = 'Stop'
$repo = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
if (-not $Exe) { $Exe = Join-Path $repo 'apps\native\target\debug\chef-app.exe' }
if (-not (Test-Path -LiteralPath $Exe)) { throw "chef-app.exe not found: $Exe" }

$work = Join-Path $env:TEMP ('chef-native-text-para-' + [guid]::NewGuid().ToString('N'))
$dataDir = Join-Path $work 'userdata'
$source = Join-Path $work 'para.pdf'
$log = Join-Path $work 'app.log'
$proc = $null
$oldE2E = $env:CHEF_E2E
$oldUserData = $env:CHEF_USER_DATA_DIR
$checks = 0

function Restore-Env([string]$Name, [AllowNull()][string]$Value) {
    if ($null -eq $Value) { Remove-Item "Env:$Name" -ErrorAction SilentlyContinue }
    else { Set-Item "Env:$Name" $Value }
}
function Send([string]$Command) {
    $client = [System.IO.Pipes.NamedPipeClientStream]::new('.', $script:pipe, [System.IO.Pipes.PipeDirection]::InOut)
    try {
        $client.Connect(5000)
        $writer = [System.IO.StreamWriter]::new($client, [System.Text.UTF8Encoding]::new($false))
        $writer.AutoFlush = $true
        $reader = [System.IO.StreamReader]::new($client, [System.Text.UTF8Encoding]::new($false))
        $writer.WriteLine("$script:token $Command")
        $line = $reader.ReadLine()
        if (-not $line) { throw "No response to '$Command'." }
        $response = $line | ConvertFrom-Json
        if ($response.PSObject.Properties['ok'] -and $response.ok -eq $false) {
            throw "Debug command failed: $Command -- $($response.error)"
        }
        return $line
    } finally { $client.Dispose() }
}
function State() { return (Send 'state' | ConvertFrom-Json) }
function TE() { return (State).textEdit }
function Control([string]$Id) {
    return (State).controls.controls | Where-Object id -eq $Id | Select-Object -First 1
}
function WaitFor([scriptblock]$Predicate, [string]$What, [int]$Seconds = 60) {
    $deadline = [DateTime]::UtcNow.AddSeconds($Seconds)
    while ([DateTime]::UtcNow -lt $deadline) {
        if ($proc -and $proc.HasExited) {
            throw "chef-app exited ($($proc.ExitCode)) waiting for $What. $(Get-Content $log -Raw -ErrorAction SilentlyContinue)"
        }
        if (& $Predicate) { $script:checks++; Write-Host "OK  $What"; return }
        Start-Sleep -Milliseconds 120
    }
    $snapshot = if ($script:pipe -and $script:token) { (State).textEdit | ConvertTo-Json -Depth 6 -Compress } else { 'state unavailable' }
    throw "Timed out waiting for $What. textEdit=$snapshot message=$((State).message)"
}
function Click-Control([string]$Id) {
    WaitFor { $c = Control $Id; $null -ne $c -and $null -ne $c.bounds -and -not $c.disabled } "bounds for $Id"
    $snapshot = State
    $control = $snapshot.controls.controls | Where-Object id -eq $Id | Select-Object -First 1
    $scale = [double]$snapshot.controls.scale
    $x = [int](($control.bounds[0] + $control.bounds[2] / 2) * $scale)
    $y = [int](($control.bounds[1] + $control.bounds[3] / 2) * $scale)
    Send "click $x $y" | Out-Null
    Start-Sleep -Milliseconds 150
}
function Py([string[]]$PyArgs) {
    Push-Location (Join-Path $repo 'core')
    try {
        $output = & uv run --no-project python @PyArgs 2>&1
        if ($LASTEXITCODE -ne 0) { throw "python failed: $output" }
        return ($output -join "`n")
    } finally { Pop-Location }
}
function Job-Count([string]$OpId) {
    return @((State).jobs.items | Where-Object { $_.opId -eq $OpId -and $_.status -eq 'finished' }).Count
}
function Line-With([string]$Text) {
    return (TE).lines | Where-Object { $_.pageIndex -eq 0 -and $_.text -like "*$Text*" } | Select-Object -First 1
}
# Nhấp tại phần `Fraction` theo chiều ngang của dòng (tọa độ logic → vật lý).
function Click-Line([object]$Line, [double]$Fraction, [string]$Mods = '') {
    $scale = [double](State).controls.scale
    $x = [int](($Line.bounds[0] + $Line.bounds[2] * $Fraction) * $scale)
    $y = [int](($Line.bounds[1] + $Line.bounds[3] / 2) * $scale)
    Send ("click $x $y $Mods").Trim() | Out-Null
    Start-Sleep -Milliseconds 200
}
function Save-Doc([string]$What) {
    WaitFor { $save = Control 'viewer-save'; $null -ne $save -and -not $save.disabled } "$What save control"
    Click-Control 'viewer-save'
    WaitFor { ((State).tabs | Where-Object active | Select-Object -First 1).dirty -eq $false } "$What saved"
}
$readText = 'import pypdfium2 as p,sys; d=p.PdfDocument(sys.argv[1]); print(d[0].get_textpage().get_text_range())'
$samplePy = @'
import sys
from reportlab.pdfgen import canvas
cv = canvas.Canvas(sys.argv[1], pagesize=(612, 792))
cv.setFont("Helvetica", 12)
for y, t in [(720, "Title of the page"), (680, "First paragraph starts here and goes on"), (666, "for a second line of the same block"), (652, "and ends on the third line."), (560, "Other paragraph stays untouched.")]:
    cv.drawString(72, y, t)
cv.showPage()
cv.save()
'@
function Lines([int]$Page) { return @((TE).lines | Where-Object { $_.pageIndex -eq $Page }) }
function Near([double]$A, [double]$B, [double]$Tol) { return [Math]::Abs($A - $B) -le $Tol }
function Para-Lines([string]$ParaId) { return @(Lines 0 | Where-Object paragraphId -eq $ParaId) }
function Open-Box([object]$Line, [double]$Fraction) {
    Click-Line $Line $Fraction 'double'
    WaitFor { -not [string]::IsNullOrEmpty((TE).selection.text) } "a word in '$($Line.text)' is selected"
    Send 'keystroke enter' | Out-Null
    WaitFor { $null -ne (TE).session } 'the edit box opens'
}

try {
    New-Item -ItemType Directory -Force -Path $work, $dataDir | Out-Null
    Py @('-c', $samplePy, $source) | Out-Null
    $env:CHEF_E2E = '1'
    $env:CHEF_USER_DATA_DIR = $dataDir
    $proc = Start-Process -FilePath $Exe -ArgumentList ('"' + $source + '"') -PassThru -RedirectStandardError $log -WindowStyle Hidden
    WaitFor { (Get-Content $log -Raw -ErrorAction SilentlyContinue) -match 'CHEF_DEBUG_TOKEN=' } 'debug pipe startup'
    $logText = Get-Content $log -Raw
    $script:pipe = [regex]::Match($logText, 'chef-native-\d+').Value
    $script:token = [regex]::Match($logText, 'CHEF_DEBUG_TOKEN=([0-9a-f]+)').Groups[1].Value
    WaitFor { $c = Control 'text-edit-mode'; $null -ne $c -and -not $c.disabled } 'text edit button enabled'
    Send 'action toggletextedit' | Out-Null
    WaitFor { (TE).active -and $null -ne (Line-With 'for a second line') } 'lines read'

    # (1) Ba dòng là một đoạn; khung mở chứa cả đoạn và dàn thành nhiều hàng trong bề rộng đoạn.
    $second = Line-With 'for a second line'
    $paraId = $second.paragraphId
    $orig = Para-Lines $paraId
    if ($orig.Count -ne 3) { throw "the three lines must be one paragraph, got $($orig.Count)" }
    $left0 = ($orig | Measure-Object { $_.bounds[0] } -Minimum).Minimum
    $top0 = ($orig | Measure-Object { $_.bounds[1] } -Minimum).Minimum
    $right0 = ($orig | ForEach-Object { $_.bounds[0] + $_.bounds[2] } | Measure-Object -Maximum).Maximum
    $title0 = Line-With 'Title of the page'
    $other0 = Line-With 'Other paragraph stays'
    Open-Box $second 0.45
    $s = (TE).session
    if ($s.inputText -ne 'First paragraph starts here and goes on for a second line of the same block and ends on the third line.') {
        throw "box text: $($s.inputText)"
    }
    if ($s.inputRows -lt 2) { throw "the box must wrap the paragraph into rows, got $($s.inputRows)" }
    $checks++; Write-Host "OK  three lines open as one paragraph wrapped into $($s.inputRows) rows"

    # (2) Sửa làm đoạn dài ra: lõi dàn lại trong lề cũ, đoạn giữ góc, đoạn khác không dịch.
    Send 'action selectall' | Out-Null
    WaitFor { $t = (TE).session; $t.inputAnchor -eq 0 -and $t.inputCaret -eq $t.inputText.Length } 'the whole paragraph is selected in the box'
    $long = 'First paragraph starts here and now goes on much longer than before so that the core has to wrap it again inside the old margins of the block.'
    Send "char $long" | Out-Null
    WaitFor { (TE).session.inputText -eq $long } 'typed a longer paragraph'
    Send 'keystroke ctrl-enter' | Out-Null
    WaitFor { (Job-Count 'text.editParagraph') -eq 1 } 'Ctrl+Enter writes the paragraph'
    WaitFor { $null -eq (TE).session -and $null -ne (Line-With 'First paragraph starts here and now') } 'lines re-read'
    $paraId = (Line-With 'First paragraph starts here and now').paragraphId
    $now = Para-Lines $paraId
    if ($now.Count -lt 3) { throw "the longer paragraph must wrap onto at least three lines, got $($now.Count)" }
    $left1 = ($now | Measure-Object { $_.bounds[0] } -Minimum).Minimum
    $top1 = ($now | Measure-Object { $_.bounds[1] } -Minimum).Minimum
    $right1 = ($now | ForEach-Object { $_.bounds[0] + $_.bounds[2] } | Measure-Object -Maximum).Maximum
    if (-not (Near $left1 $left0 2) -or -not (Near $top1 $top0 3)) { throw "the paragraph moved: ($left0,$top0) -> ($left1,$top1)" }
    if ($right1 -gt $right0 + 3) { throw "a line runs past the old right margin: $right1 > $right0" }
    $title1 = Line-With 'Title of the page'
    $other1 = Line-With 'Other paragraph stays'
    if (-not (Near $title1.bounds[1] $title0.bounds[1] 0.5) -or -not (Near $other1.bounds[1] $other0.bounds[1] 0.5)) {
        throw 'another paragraph moved'
    }
    $checks++; Write-Host "OK  the longer paragraph rewraps onto $($now.Count) lines inside the old margins; other paragraphs stay"

    # (3) Enter trong khung là xuống dòng cứng (D62), không ghi.
    Open-Box (Line-With 'First paragraph starts here and now') 0.2
    $rowsBefore = (TE).session.inputRows
    Send 'action end' | Out-Null
    WaitFor { $t = (TE).session; $t.inputCaret -eq $t.inputText.Length -and $t.inputAnchor -eq $t.inputCaret } 'caret at the end of the paragraph'
    # Phím cách thật (WM_KEYDOWN, đường của bộ gõ): trước R7.04, Viewer nuốt phím cách khi khung mở.
    $len0 = (TE).session.inputText.Length
    Send 'key 32' | Out-Null
    WaitFor { $t = (TE).session.inputText; $t.Length -eq $len0 + 1 -and $t.EndsWith(' ') } 'a real Space keypress types a space into the box'
    Send 'key 65' | Out-Null
    WaitFor { (TE).session.inputText.Length -eq $len0 + 2 } 'a real letter keypress types into the box'
    Send 'action backspace' | Out-Null
    Send 'action backspace' | Out-Null
    WaitFor { (TE).session.inputText.Length -eq $len0 } 'the two test characters are removed'
    Send 'keystroke enter' | Out-Null
    WaitFor { (TE).session.inputText.EndsWith("`n") } 'Enter adds a newline at the caret'
    Send 'char Hard break line.' | Out-Null
    WaitFor { (TE).session.inputText -match "`nHard break line\.$" } 'Enter inserts a line break in the box'
    if ((Job-Count 'text.editParagraph') -ne 1) { throw 'Enter must not write' }
    if ((TE).session.inputRows -le $rowsBefore) { throw 'the box must grow by a row' }
    $checks++; Write-Host 'OK  Enter is a newline inside the box and the box grows'
    Send 'keystroke ctrl-enter' | Out-Null
    WaitFor { (Job-Count 'text.editParagraph') -eq 2 } 'the paragraph with a hard break is written'
    WaitFor { $null -eq (TE).session -and $null -ne (Line-With 'Hard break line.') } 'lines re-read after the hard break'
    $hb = Line-With 'Hard break line.'
    if ($hb.text.Trim() -ne 'Hard break line.') { throw "the hard break did not start a line: '$($hb.text)'" }
    Save-Doc 'paragraph'
    $text = Py @('-c', $readText, $source)
    if ($text -notmatch '(?m)^\s*Hard break line\.\s*$') { throw "saved text lacks the hard-break line: $text" }
    if ($text -notmatch 'Other paragraph stays untouched') { throw "the other paragraph changed: $text" }
    $checks++; Write-Host 'OK  the hard break is saved as its own line'

    try { Send 'quit' | Out-Null } catch { }
    Write-Output "PASS R7.04 paragraph rewrap E2E ($checks checks)"
} finally {
    if ($proc -and -not $proc.HasExited) { Stop-Process -Id $proc.Id -Force -ErrorAction SilentlyContinue }
    Restore-Env 'CHEF_E2E' $oldE2E
    Restore-Env 'CHEF_USER_DATA_DIR' $oldUserData
    Remove-Item -LiteralPath $work -Recurse -Force -ErrorAction SilentlyContinue
}
