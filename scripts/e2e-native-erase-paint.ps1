#requires -Version 7.0
<#
.SYNOPSIS
  R8.10, R8.11 E2E: hộp thoại Tẩy vùng và xóa vết màu (erase_dialog.rs). Một trang scan 1240x1754 (150 dpi)
  giấy ngả màu có hạt, chữ đen, hai khối đen, một vết bẩn tròn và một dải bút dạ quang vàng đè lên chữ.
  R8.10: kéo khung trên ảnh trang để tẩy khối 1 bằng màu giấy tự dò (vùng tô khớp màu nền và có hạt, không
  phẳng), vẽ cọ qua vết bẩn (hết điểm tối), tô khối 2 bằng màu tự chọn #ffffff; hoàn tác về đúng SHA-256.
  R8.11: hút màu trên giấy bị từ chối (gần xám), hút trên dải dạ quang ra sắc độ vàng; xóa: dải vàng mất,
  chữ đen dưới dải giữ nguyên, khối đen không đổi.
#>
[CmdletBinding()]
param([string]$Exe)

$ErrorActionPreference = 'Stop'
$repo = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
if (-not $Exe) { $Exe = Join-Path $repo 'apps\native\target\debug\chef-app.exe' }
if (-not (Test-Path -LiteralPath $Exe)) { throw "chef-app.exe not found: $Exe" }

$work = Join-Path $env:TEMP ('chef-native-erase-paint-' + [guid]::NewGuid().ToString('N'))
$dataDir = Join-Path $work 'userdata'
$source = Join-Path $work 'stains.pdf'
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
# Trang 1-3: ảnh scan 850x1100 ở 100 dpi, khối đen (R8.01). Trang 4: ba ô xám 40/125/210 trên nền 240 (mức,
# độ sáng, đảo màu, DPI). Trang 5: chữ ở 200 dpi (1700x2200) có 4000 chấm bẩn một điểm ảnh (khử nhiễu).
$commonPy = @'
import io
import numpy as np
from PIL import Image, ImageDraw, ImageFont
PAPER = (236, 228, 210)
BLOCK1 = (300, 500, 300, 900)      # top, bottom, left, right
BLOCK2 = (1550, 1650, 200, 500)
SMUDGE = (1000, 1300, 40)          # x, y, radius
BAND = (700, 760, 150, 1150)
PAPER_REF = (1150, 1250, 100, 800)
def page():
    rng = np.random.default_rng(11)
    base = np.array(PAPER, dtype=np.float64)[None, None, :] + rng.normal(0, 5, (1754, 1240, 1))
    img = Image.fromarray(np.clip(base, 0, 255).astype(np.uint8))
    draw = ImageDraw.Draw(img)
    font = ImageFont.truetype("C:/Windows/Fonts/arial.ttf", 28)
    for line in range(6):
        draw.text((150, 650 + line * 60), "Decree 15/2020 sets fines for violations of the law.", fill=(15, 15, 15), font=font)
    t, b, l, r = BLOCK1
    draw.rectangle([l, t, r, b], fill=(20, 20, 20))
    t, b, l, r = BLOCK2
    draw.rectangle([l, t, r, b], fill=(25, 25, 25))
    x, y, rad = SMUDGE
    draw.ellipse([x - rad, y - rad, x + rad, y + rad], fill=(50, 45, 40))
    a = np.asarray(img, dtype=np.float64)
    t, b, l, r = BAND
    a[t:b, l:r] = a[t:b, l:r] * np.array([250, 230, 40]) / 255.0
    return np.clip(a, 0, 255).astype(np.uint8)
'@
$fixturePy = $commonPy + @'

import sys, img2pdf
buf = io.BytesIO()
Image.fromarray(page()).save(buf, format="PNG", dpi=(150, 150))
open(sys.argv[1], "wb").write(img2pdf.convert([buf.getvalue()]))
'@
$probePy = $commonPy + @'

import hashlib, json, sys
import pikepdf
mode, path = sys.argv[1], sys.argv[2]
def image_of(pdf):
    xobjects = pdf.pages[0].obj.Resources.XObject
    return xobjects[sorted(xobjects.keys())[0]]
def region(a, box):
    t, b, l, r = box
    return a[t:b, l:r]
def hsv(a):
    a = a.astype(np.float64) / 255.0
    mx, mn = a.max(axis=2), a.min(axis=2)
    d = mx - mn
    sat = np.where(mx > 0, d / np.maximum(mx, 1e-9), 0)
    r, g, b = a[..., 0], a[..., 1], a[..., 2]
    safe = np.maximum(d, 1e-9)
    hue = np.where(mx == r, ((g - b) / safe) % 6, np.where(mx == g, (b - r) / safe + 2, (r - g) / safe + 4)) * 60
    return hue, sat, mx
with pikepdf.open(path) as pdf:
    image = image_of(pdf)
    if mode == "hash":
        out = hashlib.sha256(image.read_raw_bytes()).hexdigest()
    else:
        rgb = np.asarray(pikepdf.PdfImage(image).as_pil_image().convert("RGB"), dtype=np.float64)
        grey = rgb.mean(axis=2)
        def inner(box, m=20):
            t, b, l, r = box
            return (t + m, b - m, l + m, r - m)
        paper = region(rgb, PAPER_REF)
        x, y, rad = SMUDGE
        band = region(rgb, BAND)
        hue, sat, val = hsv(band)
        out = {
            "paper": [round(float(v), 1) for v in paper.reshape(-1, 3).mean(axis=0)],
            "paperStd": round(float(region(grey, PAPER_REF).std()), 2),
            "block1": [round(float(v), 1) for v in region(rgb, inner(BLOCK1)).reshape(-1, 3).mean(axis=0)],
            "block1Std": round(float(region(grey, inner(BLOCK1)).std()), 2),
            "block2": round(float(region(grey, inner(BLOCK2, 10)).mean()), 1),
            "block2Std": round(float(region(grey, inner(BLOCK2, 10)).std()), 2),
            "smudgeDark": int((grey[y - rad - 10:y + rad + 10, x - rad - 10:x + rad + 10] < 150).sum()),
            # Visible highlighter: bright yellow. Black text under it is dark yellow and is not counted.
            "yellow": int(((hue >= 35) & (hue <= 75) & (sat > 0.4) & (val > 0.5)).sum()),
            "bandInk": int((region(grey, BAND) < 110).sum()),
        }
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
function Open-Erase([string]$Query, [string]$Id) {
    Send 'action openpalette' | Out-Null
    WaitFor { $s = State; $s.palette.open -and $s.palette.query -eq '' } 'palette open'
    Send "char $Query" | Out-Null
    WaitFor { $s = State; @($s.palette.results | Where-Object id -eq $Id).Count -gt 0 } "palette finds $Id"
    $s = State
    $want = [array]::IndexOf(@($s.palette.results | ForEach-Object { $_.id }), $Id)
    for ($k = [int]$s.palette.selected; $k -lt $want; $k++) { Send 'key 40' | Out-Null; Start-Sleep -Milliseconds 80 }
    WaitFor { (State).palette.selected -eq $want } "$Id selected"
    Send 'action submit' | Out-Null
    WaitFor { $null -ne (Control 'erase-page') } 'the erase dialog opens'
}
function Show-Page() {
    Click-Control 'erase-preview'
    WaitFor { $c = Control 'erase-surface'; $null -ne $c -and $null -ne $c.bounds } 'the page picture is shown' 90
}
# Điểm (tỉ lệ ảnh) thành tọa độ client vật lý trên ảnh trang.
function Surface-Point([double]$Fx, [double]$Fy) {
    $s = State
    $c = $s.controls.controls | Where-Object id -eq 'erase-surface' | Select-Object -First 1
    $scale = [double]$s.controls.scale
    return @([int](($c.bounds[0] + $Fx * $c.bounds[2]) * $scale), [int](($c.bounds[1] + $Fy * $c.bounds[3]) * $scale))
}
# Kéo chuột qua các điểm (tỉ lệ ảnh).
function Drag-Through([double[][]]$Points) {
    $p = Surface-Point $Points[0][0] $Points[0][1]
    Send "mouse move $($p[0]) $($p[1])" | Out-Null
    Send "mouse down $($p[0]) $($p[1])" | Out-Null
    Start-Sleep -Milliseconds 60
    for ($i = 1; $i -lt $Points.Count; $i++) {
        $q = Surface-Point $Points[$i][0] $Points[$i][1]
        Send "mouse move $($q[0]) $($q[1])" | Out-Null
        Start-Sleep -Milliseconds 40
    }
    $e = Surface-Point $Points[-1][0] $Points[-1][1]
    Send "mouse up $($e[0]) $($e[1])" | Out-Null
    Start-Sleep -Milliseconds 120
}
function Click-Surface([double]$Fx, [double]$Fy) { Drag-Through @(, @($Fx, $Fy)) }
function Surface-Value() { return (Control 'erase-surface').value }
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
function Apply-Now([string]$What) {
    Click-Control 'erase-dialog-run'
    WaitFor { $null -eq (Control 'erase-page') -and (Dirty) } "$What applied" 120
    Save-Now $What
}
function Undo-Save([string]$What) {
    Send 'keystroke ctrl-z' | Out-Null
    WaitFor { Dirty } "undo $What"
    Save-Now "undo $What"
}
function Near([double[]]$A, [double[]]$B, [double]$Tol) {
    for ($i = 0; $i -lt $A.Count; $i++) { if ([Math]::Abs($A[$i] - $B[$i]) -gt $Tol) { return $false } }
    return $true
}

try {
    New-Item -ItemType Directory -Force -Path $work, $dataDir | Out-Null
    Py $fixturePy @($source)
    $h0 = Probe 'hash'
    $m0 = Probe 'measure'
    if ($m0.block1[0] -gt 40 -or $m0.yellow -lt 20000 -or $m0.smudgeDark -lt 3000 -or $m0.bandInk -lt 1000) { throw "fixture: $($m0 | ConvertTo-Json -Compress)" }
    $env:CHEF_E2E = '1'
    $env:CHEF_USER_DATA_DIR = $dataDir
    $proc = Start-Process -FilePath $Exe -ArgumentList ('"' + $source + '"') -PassThru -RedirectStandardError $log -WindowStyle Hidden
    WaitFor { (Get-Content $log -Raw -ErrorAction SilentlyContinue) -match 'CHEF_DEBUG_TOKEN=' } 'debug pipe startup'
    $logText = Get-Content $log -Raw
    $script:pipe = [regex]::Match($logText, 'chef-native-\d+').Value
    $script:token = [regex]::Match($logText, 'CHEF_DEBUG_TOKEN=([0-9a-f]+)').Groups[1].Value
    Send 'resize 1400 1000' | Out-Null
    WaitFor { $c = Control 'viewer-save'; $null -ne $c } 'document open'
    $W = 1240.0; $H = 1754.0

    # ---- R8.10: khung chữ nhật, tô màu giấy tự dò ----
    Open-Erase 'tay vung' 'dlg.erase'
    Show-Page
    Drag-Through @(@((280 / $W), (280 / $H)), @((600 / $W), (400 / $H)), @((920 / $W), (520 / $H)))
    WaitFor { (Surface-Value) -like 'rects 1 strokes 0*' } 'one rectangle drawn'
    Ok "dragging on the page picture draws a rectangle ($(Surface-Value))"
    Apply-Now 'rectangle erase'
    $m1 = Probe 'measure'
    if (-not (Near $m1.block1 $m1.paper 8)) { throw "the fill $($m1.block1 -join ',') does not match the paper $($m1.paper -join ',')" }
    Ok "the detected paper colour matches the background (fill $($m1.block1 -join ', ') vs paper $($m1.paper -join ', '))"
    # A flat fill measures 0.0 here after JPEG q80 (negative control); the core grain follows the paper. 
    if ($m1.block1Std -lt 0.7 * $m1.paperStd -or $m1.block1Std -gt 1.4 * $m1.paperStd) { throw "the fill is flat or noisy: std $($m1.block1Std), paper $($m1.paperStd)" }
    Ok "the fill has paper grain, not a flat block (std $($m1.block1Std), paper $($m1.paperStd))"

    # ---- R8.10: cọ tự do qua vết bẩn ----
    Open-Erase 'tay vung' 'dlg.erase'
    Show-Page
    Click-Control 'erase-shape-brush'
    WaitFor { $null -ne (Control 'erase-brush') } 'brush tool on'
    Type-Into 'erase-brush' '40'
    $x0 = 940 / $W; $x1 = 1060 / $W
    foreach ($yy in 1250, 1280, 1310, 1340) { Drag-Through @(@($x0, ($yy / $H)), @(((940 + 1060) / 2 / $W), ($yy / $H)), @($x1, ($yy / $H))) }
    WaitFor { (Surface-Value) -like 'rects 0 strokes 4*' } 'four brush strokes'
    Ok "four brush strokes drawn over the smudge ($(Surface-Value))"
    Apply-Now 'brush erase'
    $m2 = Probe 'measure'
    if ($m2.smudgeDark -gt 0.02 * $m0.smudgeDark) { throw "the smudge is still there: $($m2.smudgeDark) dark pixels of $($m0.smudgeDark)" }
    Ok "the brush mask erased the smudge ($($m0.smudgeDark) -> $($m2.smudgeDark) dark pixels)"

    # ---- R8.10: màu tô tự chọn ----
    Open-Erase 'tay vung' 'dlg.erase'
    Show-Page
    Click-Control 'erase-fill-paper'
    WaitFor { $null -ne (Control 'erase-fill-colour') } 'custom fill colour box'
    Drag-Through @(@((190 / $W), (1540 / $H)), @((510 / $W), (1660 / $H)))
    WaitFor { (Surface-Value) -like 'rects 1*' } 'rectangle over block 2'
    Apply-Now 'white fill'
    $m3 = Probe 'measure'
    if ($m3.block2 -lt 248) { throw "block 2 should be white: $($m3.block2)" }
    Ok "a chosen colour #ffffff fills block 2 (grey $($m3.block2))"

    Undo-Save 'white fill'
    Undo-Save 'brush erase'
    Undo-Save 'rectangle erase'
    if ((Probe 'hash') -ne $h0) { throw 'undo did not restore the original image' }
    Ok 'three undos restore the original page image (SHA-256)'

    # ---- R8.11: ống hút và xóa vết dạ quang ----
    Open-Erase 'xoa vet mau' 'pageimg.removeStains'
    WaitFor { (Control 'erase-tool-stain').checked -eq 'true' } 'the stain tool is chosen'
    Show-Page
    Click-Surface (100 / $W) (1200 / $H)
    WaitFor { $null -ne (Control 'erase-picked') } 'paper colour picked'
    if (-not (Control 'erase-dialog-run').disabled) { throw 'a grey paper pick must not be applicable' }
    Ok "picking the paper is refused ($((Control 'erase-picked').name))"
    Click-Surface (1120 / $W) (730 / $H)
    WaitFor { (Control 'erase-picked').name -match '(\d+)°:' -and -not (Control 'erase-dialog-run').disabled } 'highlighter colour picked'
    $hue = [int]([regex]::Match((Control 'erase-picked').name, '(\d+)°:').Groups[1].Value)
    if ($hue -lt 45 -or $hue -gt 65 -or (Control 'erase-ink-picked').checked -ne 'true') { throw "picked hue $hue" }
    Ok "the eyedropper picks the highlighter (hue $hue degrees) and selects it"
    Apply-Now 'stain removal'
    $m4 = Probe 'measure'
    if ($m4.yellow -gt 0.02 * $m0.yellow) { throw "yellow left: $($m4.yellow) of $($m0.yellow)" }
    Ok "the yellow highlighter is gone ($($m0.yellow) -> $($m4.yellow) yellow pixels)"
    if ($m4.bandInk -lt 0.9 * $m0.bandInk -or $m4.bandInk -gt 1.15 * $m0.bandInk) { throw "black text under the band changed: $($m0.bandInk) -> $($m4.bandInk)" }
    if ($m4.block1[0] -gt 40) { throw "the black block changed: $($m4.block1 -join ',')" }
    Ok "the black text under the band stays ($($m0.bandInk) -> $($m4.bandInk) ink pixels) and the black block too"
    Undo-Save 'stain removal'
    if ((Probe 'hash') -ne $h0) { throw 'undo did not restore the original image' }
    Ok 'undo restores the original page image (SHA-256)'

    try { Send 'quit' | Out-Null } catch { }
    Write-Output "PASS R8.10, R8.11 erase E2E ($checks checks)"
} finally {
    if ($proc -and -not $proc.HasExited) { Stop-Process -Id $proc.Id -Force -ErrorAction SilentlyContinue }
    Restore-Env 'CHEF_E2E' $oldE2E
    Restore-Env 'CHEF_USER_DATA_DIR' $oldUserData
    Remove-Item -LiteralPath $work -Recurse -Force -ErrorAction SilentlyContinue
}
