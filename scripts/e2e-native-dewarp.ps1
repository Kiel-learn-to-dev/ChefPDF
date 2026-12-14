#requires -Version 7.0
<#
.SYNOPSIS
  R8.13 E2E: hộp thoại Làm phẳng trang cong (dewarp_dialog.rs, lõi pageimg.dewarpDetect). Trang 1 là trang chữ
  200 dpi có hai đường kẻ dài, uốn cong theo hàm đã biết: cột x dịch xuống 45·xn² điểm ảnh (xn từ -1 đến 1
  trên bề rộng trang). Trang 2 trắng. Đo độc lập với bộ dò của lõi: tâm mực của đường kẻ theo từng cột, bỏ
  độ nghiêng thẳng, lấy khoảng cao thấp còn lại. (1) Dò trang 1: thấy các dòng chữ, biên độ lưới gần độ
  cong đã uốn, tài liệu không đổi. (2) Trang 2 báo không có chữ, không áp dụng được. (3) Lưới ghi được: xem
  trước rồi áp dụng chính lưới đó; xem trước giống kết quả; đường kẻ còn dưới 4 px; trang 2 giữ SHA-256;
  hoàn tác về đúng ảnh gốc. R8.14: kéo đường đỏ ở giữa trang xuống thì lưới uốn và kết quả áp dụng đúng lưới
  đã uốn (đường kẻ cong ra); kéo xuống rồi kéo lên lại đúng chừng đó thì lưới về như dò, áp dụng còn dưới 4 px.
#>
[CmdletBinding()]
param([string]$Exe)

$ErrorActionPreference = 'Stop'
$repo = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
if (-not $Exe) { $Exe = Join-Path $repo 'apps\native\target\debug\chef-app.exe' }
if (-not (Test-Path -LiteralPath $Exe)) { throw "chef-app.exe not found: $Exe" }

$work = Join-Path $env:TEMP ('chef-native-dewarp-' + [guid]::NewGuid().ToString('N'))
$dataDir = Join-Path $work 'userdata'
$source = Join-Path $work 'curl2.pdf'
$log = Join-Path $work 'app.log'
$proc = $null
$oldE2E = $env:CHEF_E2E
$oldUserData = $env:CHEF_USER_DATA_DIR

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
function Control([string]$Id) {
    return (State).controls.controls | Where-Object id -eq $Id | Select-Object -First 1
}
function WaitFor([scriptblock]$Predicate, [string]$What, [int]$Seconds = 45) {
    $deadline = [DateTime]::UtcNow.AddSeconds($Seconds)
    while ([DateTime]::UtcNow -lt $deadline) {
        if ($proc -and $proc.HasExited) {
            throw "chef-app exited ($($proc.ExitCode)) waiting for $What. $(Get-Content $log -Raw -ErrorAction SilentlyContinue)"
        }
        if (& $Predicate) { return }
        Start-Sleep -Milliseconds 120
    }
    $snapshot = if ($script:pipe -and $script:token) { Send 'state' } else { 'state unavailable' }
    throw "Timed out waiting for $What. $snapshot $(Get-Content $log -Raw -ErrorAction SilentlyContinue)"
}
function Click-Control([string]$Id) {
    WaitFor { $c = Control $Id; $null -ne $c -and $null -ne $c.bounds } "bounds for $Id"
    $snapshot = State
    $control = $snapshot.controls.controls | Where-Object id -eq $Id | Select-Object -First 1
    $scale = [double]$snapshot.controls.scale
    $x = [int](($control.bounds[0] + $control.bounds[2] / 2) * $scale)
    $y = [int](($control.bounds[1] + $control.bounds[3] / 2) * $scale)
    Send "click $x $y" | Out-Null
    Start-Sleep -Milliseconds 150
}
function Py([string]$Code, [string[]]$PyArgs) {
    Push-Location (Join-Path $repo 'core')
    try {
        $output = & uv run --no-project python -c $Code @PyArgs 2>&1
        if ($LASTEXITCODE -ne 0) { throw "python check failed: $output" }
        Write-Host $output
    } finally { Pop-Location }
}
function Ok([string]$What) { $script:checks++; Write-Host "OK  $What" }
function Dirty() { return ((State).tabs | Where-Object active | Select-Object -First 1).dirty }
$checks = 0
$curl = 45.0
$commonPy = @'
import io
import numpy as np
from PIL import Image, ImageDraw, ImageFont
CURL = 45.0
RULES = (1900, 2020)
def flat_page():
    img = Image.new("L", (1700, 2200), 245)
    draw = ImageDraw.Draw(img)
    font = ImageFont.truetype("C:/Windows/Fonts/arial.ttf", 31)
    text = "The decree 15/2020 sets fines for administrative violations in the field of postal services."
    for line in range(22):
        draw.text((150, 160 + line * 70), text, fill=20, font=font)
    for y in RULES:
        draw.rectangle([150, y, 1550, y + 2], fill=10)
    return np.array(img)
def curl(g):
    import cv2
    h, w = g.shape
    xn = (np.arange(w, dtype=np.float32) - (w - 1) / 2) / ((w - 1) / 2)
    d = (CURL * xn * xn).astype(np.float32)
    map_x = np.broadcast_to(np.arange(w, dtype=np.float32), (h, w)).copy()
    map_y = np.broadcast_to(np.arange(h, dtype=np.float32)[:, None], (h, w)) - d[None, :]
    return cv2.remap(g, map_x, map_y, cv2.INTER_LINEAR, borderMode=cv2.BORDER_CONSTANT, borderValue=245)
def png(g):
    buf = io.BytesIO()
    Image.fromarray(np.stack([g] * 3, axis=2)).save(buf, format="PNG", dpi=(200, 200))
    return buf.getvalue()
def rule_spans(g):
    # Each rule: the ink centroid of every 4th column between x 200 and 1500, minus its straight fit.
    spans = []
    for y0 in RULES:
        xs, ys = [], []
        band = g[y0 - 15 : y0 + 60]
        for x in range(200, 1500, 4):
            col = band[:, x]
            dark = np.nonzero(col < 110)[0]
            if len(dark) == 0 or dark.max() - dark.min() > 8:
                continue
            wgt = 255 - col[dark]
            xs.append(x)
            ys.append(float((dark * wgt).sum() / wgt.sum()))
        xs, ys = np.asarray(xs, float), np.asarray(ys)
        r = ys - np.polyval(np.polyfit(xs, ys, 1), xs)
        spans.append(round(float(r.max() - r.min()), 2))
    return spans
'@
$fixturePy = $commonPy + @'

import sys, img2pdf
blank = np.full((2200, 1700), 245, np.uint8)
open(sys.argv[1], "wb").write(img2pdf.convert([png(curl(flat_page())), png(blank)]))
'@
$probePy = $commonPy + @'

import hashlib, json, sys
import pikepdf
mode, path = sys.argv[1], sys.argv[2]
def image_of(pdf, index):
    xobjects = pdf.pages[index].obj.Resources.XObject
    return xobjects[sorted(xobjects.keys())[0]]
def grey(pdf, index):
    return np.asarray(pikepdf.PdfImage(image_of(pdf, index)).as_pil_image().convert("L"), dtype=np.float64)
with pikepdf.open(path) as pdf:
    if mode == "hashes":
        out = [hashlib.sha256(image_of(pdf, i).read_raw_bytes()).hexdigest() for i in range(len(pdf.pages))]
    elif mode == "spans":
        out = rule_spans(grey(pdf, 0))
    elif mode == "mean0":
        out = round(float(grey(pdf, 0).mean()), 2)
    elif mode == "flat":
        out = rule_spans(flat_page().astype(np.float64))
print(json.dumps(out))
'@
function Probe([string]$Mode) {
    Push-Location (Join-Path $repo 'core')
    try {
        $out = & uv run --no-project python -c $probePy $Mode $source 2>&1
        if ($LASTEXITCODE -ne 0) { throw "probe failed: $out" }
        return (($out | Select-Object -Last 1) | ConvertFrom-Json)
    } finally { Pop-Location }
}
function Open-Dewarp() {
    Send 'action openpalette' | Out-Null
    WaitFor { $s = State; $s.palette.open -and $s.palette.query -eq '' } 'palette open'
    Send 'char lam phang trang cong' | Out-Null
    WaitFor { $s = State; @($s.palette.results | Where-Object id -eq 'pageimg.dewarp').Count -gt 0 } 'palette finds pageimg.dewarp'
    $s = State
    $want = [array]::IndexOf(@($s.palette.results | ForEach-Object { $_.id }), 'pageimg.dewarp')
    for ($k = [int]$s.palette.selected; $k -lt $want; $k++) { Send 'key 40' | Out-Null; Start-Sleep -Milliseconds 80 }
    WaitFor { (State).palette.selected -eq $want } 'pageimg.dewarp selected'
    Send 'action submit' | Out-Null
    WaitFor { $null -ne (Control 'dewarp-page') } 'the dewarp dialog opens'
}
function Type-Into([string]$Id, [string]$Text) {
    Click-Control $Id
    WaitFor { (Control $Id).focused } "$Id has the focus"
    Send 'action selectall' | Out-Null
    Start-Sleep -Milliseconds 250
    Send "char $Text" | Out-Null
    WaitFor { (Control $Id).value -eq $Text } "$Id holds '$Text'"
}
function Save-Now([string]$What) {
    Send 'keystroke ctrl-s' | Out-Null
    WaitFor { -not (Dirty) } "$What saved"
}
function Surface-Info() {
    $v = (Control 'dewarp-surface').value
    $m = [regex]::Match($v, '^lines (\d+) grid (\d+) amp ([0-9.]+) size (\d+)x(\d+) edited (\w+) mid ([0-9.]+)$')
    if (-not $m.Success) { throw "surface value: $v" }
    return @{ lines = [int]$m.Groups[1].Value; grid = [int]$m.Groups[2].Value; amp = [double]$m.Groups[3].Value;
        height = [double]$m.Groups[5].Value; edited = $m.Groups[6].Value -eq 'true'; mid = [double]$m.Groups[7].Value }
}
# Kéo đường đỏ tại giữa bề rộng trang đi $Dy điểm ảnh vật lý (dương: xuống).
function Drag-Grid([int]$Dy) {
    WaitFor { $c = Control 'dewarp-surface'; $null -ne $c -and $null -ne $c.bounds } 'surface bounds'
    $s = State
    $c = $s.controls.controls | Where-Object id -eq 'dewarp-surface' | Select-Object -First 1
    $scale = [double]$s.controls.scale
    $mid = (Surface-Info).mid
    $x = [int](($c.bounds[0] + 0.5 * $c.bounds[2]) * $scale)
    $y = [int](($c.bounds[1] + $mid * $c.bounds[3]) * $scale)
    Send "mouse move $x $y" | Out-Null
    Send "mouse down $x $y" | Out-Null
    Start-Sleep -Milliseconds 60
    foreach ($t in 0.33, 0.66, 1.0) {
        Send "mouse move $x $([int]($y + $Dy * $t))" | Out-Null
        Start-Sleep -Milliseconds 40
    }
    Send "mouse up $x $($y + $Dy)" | Out-Null
    Start-Sleep -Milliseconds 150
}
function Detect-Page1() {
    Type-Into 'dewarp-page' '1'
    Click-Control 'dewarp-detect'
    WaitFor { $null -ne (Control 'dewarp-note') } 'page 1 is detected' 90
}
function Mean-Of([string]$Id) { return [double]([regex]::Match((Control $Id).value, 'mean ([0-9.]+)').Groups[1].Value) }

try {
    New-Item -ItemType Directory -Force -Path $work, $dataDir | Out-Null
    Py $fixturePy @($source)
    $h0 = Probe 'hashes'
    $flat = Probe 'flat'
    $s0 = Probe 'spans'
    if (($flat | Measure-Object -Maximum).Maximum -gt 1.0 -or ($s0 | Measure-Object -Minimum).Minimum -lt 20) { throw "the probe must read flat rules as straight and the curled ones as curled: flat $($flat -join ', ') curled $($s0 -join ', ')" }
    Ok "the independent probe reads the rules: straight before curling ($($flat -join ', ') px), $($s0 -join ', ') px of curl in the fixture"
    $env:CHEF_E2E = '1'
    $env:CHEF_USER_DATA_DIR = $dataDir
    $proc = Start-Process -FilePath $Exe -ArgumentList ('"' + $source + '"') -PassThru -RedirectStandardError $log -WindowStyle Hidden
    WaitFor { (Get-Content $log -Raw -ErrorAction SilentlyContinue) -match 'CHEF_DEBUG_TOKEN=' } 'debug pipe startup'
    $logText = Get-Content $log -Raw
    $script:pipe = [regex]::Match($logText, 'chef-native-\d+').Value
    $script:token = [regex]::Match($logText, 'CHEF_DEBUG_TOKEN=([0-9a-f]+)').Groups[1].Value
    Send 'resize 1280 900' | Out-Null
    WaitFor { $c = Control 'viewer-save'; $null -ne $c } 'document open'

    # ---- (2): trang trắng báo không làm được ----
    Open-Dewarp
    Type-Into 'dewarp-page' '2'
    Click-Control 'dewarp-detect'
    WaitFor { $null -ne (Control 'dewarp-note') } 'the blank page is detected' 90
    $blankNote = (Control 'dewarp-note').name
    if ($blankNote -notmatch 'không có chữ') { throw "the blank page should say it has no text: $blankNote" }
    if (-not (Control 'dewarp-dialog-run').disabled) { throw 'a page that cannot be flattened must not be applicable' }
    if ((Control 'dewarp-surface').value -notmatch '^lines 0 grid 0 ') { throw "the blank page has no lines or grid: $((Control 'dewarp-surface').value)" }
    Ok "the blank page says why it cannot be flattened ($blankNote) and Apply is disabled"

    # ---- (1): dò trang cong ----
    Type-Into 'dewarp-page' '1'
    if ($null -ne (Control 'dewarp-note')) { throw 'changing the page must clear the old detection' }
    Click-Control 'dewarp-detect'
    WaitFor { $null -ne (Control 'dewarp-note') } 'page 1 is detected' 90
    $note = (Control 'dewarp-note').name
    $surface = (Control 'dewarp-surface').value
    $m = [regex]::Match($surface, '^lines (\d+) grid (\d+) amp ([0-9.]+) size (\d+)x(\d+) ')
    if (-not $m.Success) { throw "surface value: $surface" }
    $lines = [int]$m.Groups[1].Value; $gridPoints = [int]$m.Groups[2].Value
    $ampFull = [double]$m.Groups[3].Value / [double]$m.Groups[5].Value * 2200
    # The grid spans 0.08..0.92 of the width (clamped to the text): 45 xn^2 there runs 0..30.6, half 15.3.
    $expected = $curl * [Math]::Pow(0.84, 2) / 2
    if ($lines -lt 20 -or $gridPoints -lt 12) { throw "expected the 22 text lines and 2 rules: $surface" }
    if ([Math]::Abs($ampFull - $expected) / $expected -gt 0.2) { throw "grid amplitude $ampFull px, expected about $expected" }
    if (Dirty) { throw 'detecting changed the document' }
    Ok "detect finds $lines of the 24 lines and a $gridPoints-point grid of amplitude $([Math]::Round($ampFull, 1)) px against $([Math]::Round($expected, 1)) curled in ($note)"

    # ---- R8.14: kéo lưới xuống, áp dụng đúng lưới đã kéo ----
    $before = Surface-Info
    Drag-Grid 16
    $bent = Surface-Info
    if (-not $bent.edited -or $bent.amp -le $before.amp + 2 -or $null -eq (Control 'dewarp-edited')) { throw "dragging the red line did not bend the grid: $((Control 'dewarp-surface').value)" }
    Click-Control 'dewarp-dialog-run'
    WaitFor { $null -eq (Control 'dewarp-page') -and (Dirty) } 'the bent grid applied' 120
    Save-Now 'the bent grid'
    $sb = Probe 'spans'; $hb = Probe 'hashes'
    if (($sb | Measure-Object -Minimum).Minimum -le 10 -or $hb[1] -ne $h0[1]) { throw "the bent grid should curl the rules again: $($sb -join ', ')" }
    Ok "dragging the red line down bends the grid (amplitude $($before.amp) -> $($bent.amp) px on the picture) and Apply uses that grid: the rules curl $($sb -join ', ') px"
    Send 'keystroke ctrl-z' | Out-Null
    WaitFor { Dirty } 'undo the bent grid'
    Save-Now 'undo the bent grid'
    if ((Probe 'hashes')[0] -ne $h0[0]) { throw 'undo did not give back the original image after the bent grid' }

    # ---- R8.14 (1): kéo sai rồi kéo về, lưới thẳng lại ----
    Open-Dewarp
    Detect-Page1
    $fresh = Surface-Info
    Drag-Grid 16
    Drag-Grid -16
    $back = Surface-Info
    if (-not $back.edited -or [Math]::Abs($back.amp - $fresh.amp) -gt 0.3) { throw "dragging down then up by the same amount should give the detected grid back: $($fresh.amp) -> $($back.amp)" }
    Ok "dragging the line down and back up returns the grid to amplitude $($back.amp) px (detected $($fresh.amp))"

    # ---- (3): xem trước và áp dụng chính lưới đó ----
    Click-Control 'dewarp-preview'
    WaitFor { $null -ne (Control 'dewarp-after') } 'the preview of the grid' 90
    $previewMean = Mean-Of 'dewarp-after'
    if (Dirty) { throw 'the preview changed the document' }
    if ((Control 'dewarp-dialog-run').disabled) { throw 'Apply must be enabled with a usable grid' }
    Click-Control 'dewarp-dialog-run'
    WaitFor { $null -eq (Control 'dewarp-page') -and (Dirty) } 'the grid applied' 120
    Save-Now 'the grid'
    $s1 = Probe 'spans'; $h1 = Probe 'hashes'; $appliedMean = Probe 'mean0'
    if ($h1[1] -ne $h0[1]) { throw 'page 2 changed although only page 1 was detected' }
    if (($s1 | Measure-Object -Maximum).Maximum -ge 4) { throw "the rules still curl $($s1 -join ', ') px after flattening (from $($s0 -join ', '))" }
    Ok "applying the hand-checked grid leaves the rules $($s1 -join ', ') px from straight (from $($s0 -join ', '); under 4); page 2 keeps its image bytes"
    if ([Math]::Abs($previewMean - $appliedMean) -gt 1.0) { throw "the preview (mean $previewMean) does not look like the result (mean $appliedMean)" }
    Ok "the preview matches the result (mean $previewMean against $appliedMean; pytest compares pixels)"
    Send 'keystroke ctrl-z' | Out-Null
    WaitFor { Dirty } 'undo the grid'
    Save-Now 'undo the grid'
    $hz = Probe 'hashes'
    if ($hz[0] -ne $h0[0] -or $hz[1] -ne $h0[1]) { throw 'undo did not give back the original images' }
    Ok 'undo gives back the original image of page 1 (SHA-256)'

    try { Send 'quit' | Out-Null } catch { }
    Write-Output "PASS R8.13, R8.14 dewarp E2E ($checks checks)"
} finally {
    if ($proc -and -not $proc.HasExited) { Stop-Process -Id $proc.Id -Force -ErrorAction SilentlyContinue }
    Restore-Env 'CHEF_E2E' $oldE2E
    Restore-Env 'CHEF_USER_DATA_DIR' $oldUserData
    Remove-Item -LiteralPath $work -Recurse -Force -ErrorAction SilentlyContinue
}
