#requires -Version 7.0
<#
.SYNOPSIS
  R7.03 E2E: sửa mức dòng trên trang (D66, D69). (1) Trên contract.pdf, chế độ Sửa chữ vẽ một viền đứt
  quanh mỗi đoạn (không quanh từng dòng hay từ), mỗi viền bao các dòng của đoạn. (2) Mở một đoạn: đoạn đó
  mất viền đứt và có khung liền. (3) Sửa dòng (xóa dấu chấm cuối, chỉ dùng ký tự đã có trong font tập con):
  dòng ở đúng chỗ cũ, giữ font gốc, các đoạn khác không dịch, file lưu đúng. (4) Gộp chọn đối tượng vào
  chế độ (D66): bấm chỗ không có chữ chọn hình, bấm lên chữ bỏ chọn hình và chọn chữ, Delete xóa hình.
#>
[CmdletBinding()]
param([string]$Exe)

$ErrorActionPreference = 'Stop'
$repo = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
if (-not $Exe) { $Exe = Join-Path $repo 'apps\native\target\debug\chef-app.exe' }
if (-not (Test-Path -LiteralPath $Exe)) { throw "chef-app.exe not found: $Exe" }

$work = Join-Path $env:TEMP ('chef-native-text-line-' + [guid]::NewGuid().ToString('N'))
$dataDir = Join-Path $work 'userdata'
$source = Join-Path $work 'contract.pdf'
$shapes = Join-Path $work 'shapes.pdf'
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
$shapesPy = @'
from reportlab.pdfgen import canvas
import sys
c = canvas.Canvas(sys.argv[1], pagesize=(612, 792))
c.setFillColorRGB(0.2, 0.4, 0.8)
c.rect(50, 92, 510, 500, stroke=0, fill=1)
c.setFillColorRGB(0, 0, 0)
c.setFont("Helvetica", 18)
c.drawString(72, 740, "Shapes and text in one mode")
c.save()
'@
$rectsPy = @'
import pikepdf, sys
with pikepdf.open(sys.argv[1]) as pdf:
    print(sum(1 for i in pikepdf.parse_content_stream(pdf.pages[0]) if str(i.operator) == 're'))
'@
function Start-App([string]$Path) {
    $script:proc = Start-Process -FilePath $Exe -ArgumentList ('"' + $Path + '"') -PassThru -RedirectStandardError $log -WindowStyle Hidden
    WaitFor { (Get-Content $log -Raw -ErrorAction SilentlyContinue) -match 'CHEF_DEBUG_TOKEN=' } "debug pipe startup ($(Split-Path $Path -Leaf))"
    $logText = Get-Content $log -Raw
    $script:pipe = [regex]::Match($logText, 'chef-native-\d+').Value
    $script:token = [regex]::Match($logText, 'CHEF_DEBUG_TOKEN=([0-9a-f]+)').Groups[1].Value
    WaitFor { $c = Control 'text-edit-mode'; $null -ne $c -and -not $c.disabled } 'text edit button enabled'
}
function Stop-App() {
    try { Send 'quit' | Out-Null } catch { }
    if ($script:proc) { $script:proc.WaitForExit(10000) | Out-Null }
    if ($script:proc -and -not $script:proc.HasExited) { Stop-Process -Id $script:proc.Id -Force -ErrorAction SilentlyContinue }
    $script:proc = $null
    $script:pipe = $null
    $script:token = $null
    Remove-Item -LiteralPath $log -Force -ErrorAction SilentlyContinue
}
function Outlines([int]$Page) { return @((TE).outlines | Where-Object { $_.pageIndex -eq $Page }) }
function Lines([int]$Page) { return @((TE).lines | Where-Object { $_.pageIndex -eq $Page }) }
function Near([double]$A, [double]$B, [double]$Tol) { return [Math]::Abs($A - $B) -le $Tol }

try {
    New-Item -ItemType Directory -Force -Path $work, $dataDir | Out-Null
    Py @((Join-Path $repo 'tests\e2e\fixtures\textedit_corpus.py'), $work) | Out-Null
    if (-not (Test-Path -LiteralPath $source)) { throw 'contract.pdf was not generated' }
    Py @('-c', $shapesPy, $shapes) | Out-Null
    $env:CHEF_E2E = '1'
    $env:CHEF_USER_DATA_DIR = $dataDir

    # ---- (1)(2)(3) contract.pdf ----
    Start-App $source
    if ($null -ne (TE) -and @((TE).outlines).Count -ne 0) { throw 'outlines drawn with the mode off' }
    Send 'action toggletextedit' | Out-Null
    WaitFor { (TE).active -and (@((TE).linesPages) -contains 0) } 'page 1 lines read'
    $lines0 = Lines 0
    $pids = @($lines0 | ForEach-Object { $_.paragraphId } | Where-Object { $_ } | Select-Object -Unique)
    WaitFor { (Outlines 0).Count -eq $pids.Count } "one dashed outline per paragraph ($($pids.Count) paragraphs, $($lines0.Count) lines)"
    if ($lines0.Count -le $pids.Count) { throw 'the fixture needs a paragraph with more than one line' }
    foreach ($o in (Outlines 0)) {
        foreach ($l in @($lines0 | Where-Object paragraphId -eq $o.paragraphId)) {
            $inside = $l.bounds[0] -ge $o.bounds[0] - 0.5 -and $l.bounds[1] -ge $o.bounds[1] - 0.5 -and
                ($l.bounds[0] + $l.bounds[2]) -le ($o.bounds[0] + $o.bounds[2]) + 0.5 -and
                ($l.bounds[1] + $l.bounds[3]) -le ($o.bounds[1] + $o.bounds[3]) + 0.5
            if (-not $inside) { throw "line '$($l.text)' is outside its paragraph outline" }
        }
    }
    $checks++; Write-Host 'OK  each outline wraps all lines of its paragraph (not one per line or word)'

    $target = Line-With 'Bên A là Công ty ABC'
    $before = @{}
    foreach ($l in $lines0) { $before[$l.text] = $l }
    Click-Line $target 0.3 'double'
    WaitFor { -not [string]::IsNullOrEmpty((TE).selection.text) } 'a word on the line is selected'
    Send 'keystroke enter' | Out-Null
    WaitFor { $null -ne (TE).session -and $null -ne (TE).sessionFrame } 'the open paragraph has a solid frame'
    WaitFor { (Outlines 0).Count -eq $pids.Count - 1 } 'the open paragraph loses its dashed outline'
    if (@((Outlines 0) | Where-Object paragraphId -eq $target.paragraphId).Count -ne 0) { throw 'the open paragraph is still outlined' }
    $frame = (TE).sessionFrame
    if (-not (Near $frame[0] ($target.bounds[0] - 4) 2) -or -not (Near $frame[1] ($target.bounds[1] - 3) 2)) {
        throw "the frame is not on the paragraph: frame $($frame -join ',') line $($target.bounds -join ',')"
    }
    $checks++; Write-Host 'OK  the frame sits on the paragraph'

    # Chỉ xóa dấu chấm cuối: không thêm ký tự mới, nên font tập con gốc vẫn đủ (giữ font gốc).
    Send 'action end' | Out-Null
    Send 'action backspace' | Out-Null
    WaitFor { (TE).session.inputText -eq 'Bên A là Công ty ABC, đại diện bởi giám đốc' } 'the final period is deleted in the box'
    Send 'keystroke ctrl-enter' | Out-Null
    WaitFor { (Job-Count 'text.editParagraph') -eq 1 } 'Ctrl+Enter writes the line'
    WaitFor { $null -eq (TE).session -and $null -ne (Line-With 'giám đốc') -and (Lines 0).Count -eq $lines0.Count } 'lines re-read after the write'
    $after = Line-With 'Bên A là Công ty ABC'
    if ($after.text.Trim() -ne 'Bên A là Công ty ABC, đại diện bởi giám đốc') { throw "edited line: $($after.text)" }
    if (-not (Near $after.bounds[0] $target.bounds[0] 3) -or -not (Near $after.bounds[1] $target.bounds[1] 3)) {
        throw "the line moved: before $($target.bounds -join ',') after $($after.bounds -join ',')"
    }
    if ($after.fontName -ne $target.fontName) { throw "font changed: $($target.fontName) -> $($after.fontName)" }
    foreach ($l in (Lines 0)) {
        if ($l.paragraphId -eq $after.paragraphId) { continue }
        $old = $before[$l.text]
        if ($null -eq $old) { throw "another line changed text: $($l.text)" }
        if (-not (Near $l.bounds[0] $old.bounds[0] 0.5) -or -not (Near $l.bounds[1] $old.bounds[1] 0.5)) {
            throw "another paragraph moved: $($l.text)"
        }
    }
    $checks++; Write-Host "OK  the edited line stays in place with its original font ($($after.fontName)); other paragraphs do not move"
    Save-Doc 'line edit'
    $text = (Py @('-c', $readText, $source)) -replace '\s+', ' '
    if ($text -notmatch 'đại diện bởi giám đốc') { throw "saved text lacks the line: $text" }
    if ($text -match 'giám đốc\.') { throw "the period is still saved: $text" }
    if ($text -notmatch 'Thanh toán trong vòng 30 ngày') { throw "another paragraph changed: $text" }
    $checks++; Write-Host 'OK  saved PDF has the edited line'
    Stop-App

    # ---- (4) objects in the same mode ----
    Start-App $shapes
    Send 'action toggletextedit' | Out-Null
    WaitFor { (TE).active -and (@((TE).linesPages) -contains 0) -and $null -ne (Line-With 'Shapes and text') } 'shapes.pdf lines read'
    $s = State
    $pr = $s.forms.page0Rect
    $zoom = ($pr[2] - $pr[0]) / 612.0
    $scale = [double]$s.controls.scale
    $px = [int](($pr[0] + 300 * $zoom) * $scale)
    $py = [int](($pr[1] + 400 * $zoom) * $scale)
    Send "click $px $py" | Out-Null
    WaitFor { $o = (State).objectSelection; $null -ne $o -and $o.kind -eq 'path' } 'a press where there is no text selects the shape'
    if ($null -ne (TE).selection) { throw 'the text selection must go when an object is selected' }
    Click-Line (Line-With 'Shapes and text') 0.5 'double'
    WaitFor { $null -eq (State).objectSelection -and -not [string]::IsNullOrEmpty((TE).selection.text) } 'a press on text drops the shape and selects text'
    Send "click $px $py" | Out-Null
    WaitFor { $null -ne (State).objectSelection } 'the shape is selected again'
    Send 'keystroke delete' | Out-Null
    WaitFor { (Job-Count 'content.delete') -ge 1 } 'Delete removes the shape in text edit mode'
    WaitFor { ((State).tabs | Where-Object active | Select-Object -First 1).dirty } 'delete revision'
    if (-not (TE).active) { throw 'the mode turned off after the object edit' }
    Save-Doc 'object delete'
    $rects = [int](Py @('-c', $rectsPy, $shapes))
    if ($rects -ne 0) { throw "the shape is still in the file ($rects rects)" }
    $text = (Py @('-c', $readText, $shapes)) -replace '\s+', ' '
    if ($text -notmatch 'Shapes and text in one mode') { throw "the text object was touched: $text" }
    $checks++; Write-Host 'OK  objects are selected and deleted in the text mode; text stays'
    Stop-App

    Write-Output "PASS R7.03 line edit E2E ($checks checks)"
} finally {
    if ($proc -and -not $proc.HasExited) { Stop-Process -Id $proc.Id -Force -ErrorAction SilentlyContinue }
    Restore-Env 'CHEF_E2E' $oldE2E
    Restore-Env 'CHEF_USER_DATA_DIR' $oldUserData
    Remove-Item -LiteralPath $work -Recurse -Force -ErrorAction SilentlyContinue
}
