#requires -Version 7.0
<#
.SYNOPSIS
  R7.12 E2E: ghi đoạn và lưu đúng thứ tự (D9, D116). Trên contract.pdf, 20 lần lặp: sửa đoạn "Thanh toán
  trong vòng 30 ngày" rồi lưu theo ba cách xoay vòng: Ctrl+Enter rồi Ctrl+S ngay (lưu đến lúc đoạn đang
  ghi), Ctrl+S trong khung (ghi rồi lưu), nút Lưu khi khung còn mở. Mỗi lần: tệp đã lưu có đúng chữ của lần
  đó, tài liệu sạch, không lưu nào bị bỏ. Kênh debug `savesDeferred` cho biết các lần lưu đã phải chờ ghi.
  Chữ vừa thêm (Thêm văn bản, Ctrl+S trong khung) còn trong danh sách chữ của Chef sau khi sửa nó như đoạn.
#>
[CmdletBinding()]
param([string]$Exe)

$ErrorActionPreference = 'Stop'
$repo = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
if (-not $Exe) { $Exe = Join-Path $repo 'apps\native\target\debug\chef-app.exe' }
if (-not (Test-Path -LiteralPath $Exe)) { throw "chef-app.exe not found: $Exe" }

$work = Join-Path $env:TEMP ('chef-native-paragraph-session-' + [guid]::NewGuid().ToString('N'))
$dataDir = Join-Path $work 'userdata'
$source = Join-Path $work 'contract.pdf'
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
$checkPy = Join-Path $repo 'tests\e2e\fixtures\textedit_check.py'
$blank = @{ x = 330.0; y = 380.0 }   # chỗ trống của trang 1 (pt), như BLANK của text-merged.spec.ts
function Fmt() { return (State).formatRow }
function Page-Point([double]$X, [double]$Y) {
    $s = State
    $r = $s.forms.page0Rect
    $k = ($r[2] - $r[0]) / 612.0
    $scale = [double]$s.controls.scale
    return @([int](($r[0] + $X * $k) * $scale), [int](($r[1] + $Y * $k) * $scale))
}
function Draft() { return (TE).draft }
function Text-Of([string]$File) { return ((Py @('-I', $checkPy, $File, 'text', '0') | ConvertFrom-Json).text -replace '\s+', ' ') }

$overlaysPy = @'
import json, sys
import pikepdf
from chef_core.overlay.registry import list_overlays
with pikepdf.open(sys.argv[1]) as pdf:
    print(json.dumps([{"id": o.id, "kind": o.kind, "pages": o.pages} for o in list_overlays(pdf)]))
'@
function Overlays() { return @((Py @('-c', $overlaysPy, $source)).Split("`n")[-1] | ConvertFrom-Json) }
function Clean() { return ((State).tabs | Where-Object active | Select-Object -First 1).dirty -eq $false }
function Open-Box([object]$Line) {
    Click-Line $Line 0.3 'double'
    WaitFor { -not [string]::IsNullOrEmpty((TE).selection.text) } "a word in '$($Line.text)' is selected"
    Send 'keystroke enter' | Out-Null
    WaitFor { $null -ne (TE).session } 'the edit box opens'
}

try {
    New-Item -ItemType Directory -Force -Path $work, $dataDir | Out-Null
    Py @((Join-Path $repo 'tests\e2e\fixtures\textedit_corpus.py'), $work) | Out-Null
    $env:CHEF_E2E = '1'
    $env:CHEF_USER_DATA_DIR = $dataDir
    $proc = Start-Process -FilePath $Exe -ArgumentList ('"' + $source + '"') -PassThru -RedirectStandardError $log -WindowStyle Hidden
    WaitFor { (Get-Content $log -Raw -ErrorAction SilentlyContinue) -match 'CHEF_DEBUG_TOKEN=' } 'debug pipe startup'
    $logText = Get-Content $log -Raw
    $script:pipe = [regex]::Match($logText, 'chef-native-\d+').Value
    $script:token = [regex]::Match($logText, 'CHEF_DEBUG_TOKEN=([0-9a-f]+)').Groups[1].Value
    Send 'resize 1280 800' | Out-Null
    WaitFor { $c = Control 'text-edit-mode'; $null -ne $c -and -not $c.disabled } 'text edit button enabled'
    Send 'action toggletextedit' | Out-Null
    WaitFor { $null -ne (Line-With 'trong vòng 30 ngày') -and $null -ne (State).forms.page0Rect } 'lines read'

    # ---- 20 lần: sửa đoạn rồi lưu ngay ----
    $ways = @('ctrl-enter then ctrl-s', 'ctrl-s in the box', 'save button with the box open')
    for ($i = 1; $i -le 20; $i++) {
        $way = $ways[($i - 1) % 3]
        WaitFor { $null -eq (TE).reading -and $null -ne (Line-With 'trong vòng 30 ngày') -and @((State).jobs.items | Where-Object { $_.status -eq 'running' }).Count -eq 0 } "round ${i}: lines ready"
        Open-Box (Line-With 'trong vòng 30 ngày')
        Send 'action selectall' | Out-Null
        WaitFor { $t = (TE).session; $t.inputAnchor -eq 0 -and $t.inputCaret -eq $t.inputText.Length } "round ${i}: the paragraph is selected"
        $want = "Thanh toán trong vòng 30 ngày, lần $i."
        Send "char $want" | Out-Null
        WaitFor { (TE).session.inputText -eq $want } "round ${i}: typed"
        switch ($way) {
            'ctrl-enter then ctrl-s' { Send 'keystroke ctrl-enter' | Out-Null; Send 'keystroke ctrl-s' | Out-Null }
            'ctrl-s in the box' { Send 'keystroke ctrl-s' | Out-Null }
            'save button with the box open' { Click-Control 'viewer-save' }
        }
        WaitFor { $null -eq (TE).session } "round $i ($way): the box closes"
        WaitFor { (Clean) -and -not (TE).saveQueued } "round $i ($way): saved after the write"
        $saved = Text-Of $source
        if ($saved -notlike "*$want*") { throw "round $i ($way): the saved file lacks '$want': $saved" }
        Write-Host "    round $i ($way): saved with '$want'"
    }
    $deferred = [int](TE).savesDeferred
    if ($deferred -lt 20) { throw "only $deferred of 20 saves waited for the write: the rounds did not hit the race" }
    $checks++; Write-Host "OK  20 rounds: every save has the paragraph of its round ($deferred saves waited for the write)"

    # ---- Chữ vừa thêm còn trong danh sách chữ của Chef sau khi sửa ----
    $overlays0 = @(Overlays).Count
    Click-Control 'fmt-add-text'
    WaitFor { (TE).addingText } 'the add-text tool is on'
    WaitFor { $null -eq (TE).reading -and @((State).jobs.items | Where-Object { $_.status -eq 'running' }).Count -eq 0 } 'nothing running'
    $p = Page-Point 330 300
    Send "mouse down $($p[0]) $($p[1])" | Out-Null
    Send "mouse up $($p[0]) $($p[1])" | Out-Null
    Send 'char Ghi chú thêm' | Out-Null
    WaitFor { (Draft).text -eq 'Ghi chú thêm' } 'typed in a new box'
    Send 'keystroke ctrl-s' | Out-Null
    WaitFor { $null -eq (Draft) } 'Ctrl+S writes the new box'
    WaitFor { (Clean) -and -not (TE).saveQueued } 'and then saves'
    $added = @(Overlays)
    if ($added.Count -ne $overlays0 + 1) { throw "the added text is not in the overlay list: $($added | ConvertTo-Json -Compress)" }
    $checks++; Write-Host "OK  Ctrl+S in a new box writes it and saves; Chef lists it ($($added[-1].kind))"

    Click-Control 'fmt-add-text'
    WaitFor { -not (TE).addingText } 'the add-text tool is off'
    WaitFor { $null -ne (Line-With 'Ghi chú thêm') -and $null -eq (TE).reading } 'the added line is read'
    Open-Box (Line-With 'Ghi chú thêm')
    Send 'keystroke ctrl-end' | Out-Null
    WaitFor { $t = (TE).session; $t.inputCaret -eq $t.inputText.Length } 'caret at the end'
    Send 'char , đã sửa' | Out-Null
    WaitFor { (TE).session.inputText -eq 'Ghi chú thêm, đã sửa' } 'the edit is typed'
    Send 'keystroke ctrl-s' | Out-Null
    WaitFor { $null -eq (TE).session } 'the edit is written'
    WaitFor { (Clean) -and -not (TE).saveQueued } 'and saved'
    $saved = Text-Of $source
    if ($saved -notlike '*Ghi chú thêm, đã sửa*') { throw "the saved page lacks the edit: $saved" }
    $after = @(Overlays)
    if ($after.Count -ne $added.Count) { throw "the overlay list changed after the edit: before $($added | ConvertTo-Json -Compress), after $($after | ConvertTo-Json -Compress)" }
    $checks++; Write-Host "OK  the added text, edited as a paragraph, is still in Chef's list ($($after.Count) overlays)"

    try { Send 'quit' | Out-Null } catch { }
    Write-Output "PASS R7.12 paragraph session save order E2E ($checks checks)"
} finally {
    if ($proc -and -not $proc.HasExited) { Stop-Process -Id $proc.Id -Force -ErrorAction SilentlyContinue }
    Restore-Env 'CHEF_E2E' $oldE2E
    Restore-Env 'CHEF_USER_DATA_DIR' $oldUserData
    Remove-Item -LiteralPath $work -Recurse -Force -ErrorAction SilentlyContinue
}
