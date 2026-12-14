#requires -Version 7.0
<#
.SYNOPSIS
  R8.01 E2E: trình sửa ảnh trang không phá hủy (L9, D117), hộp thoại Chỉnh ảnh trang (port AdjustDialog).
  Ba trang ảnh (img2pdf), khối đen ở mỗi trang. Ctrl+K "chinh anh trang": đảo màu chỉ trang 2, Xem trước
  vẽ trang 2 trước (khối tối) và sau (khối sáng); áp dụng là một bản sửa. Lưu: trang 2 có ảnh mới, khối
  sáng; các trang khác giữ đúng từng byte luồng ảnh (SHA-256). Áp lần hai (tăng sáng). Hoàn tác một bước:
  về đúng ảnh sau lần một; hoàn tác thêm một bước: mọi trang về đúng từng byte ảnh gốc.
  R8.06: mức 50..200 trên ba ô xám 40/125/210 (ra 0/128/255), đảo màu hai lần trả về ảnh cũ (sai khác
  trung bình dưới 3 vì mã hóa lại JPEG), DPI 100 thành 200 gấp đôi điểm ảnh mà giữ khổ trang.
  R8.05: độ sáng +40 làm sáng (xem trước cũng sáng hơn), -40 làm tối; khử nhiễu mức 100 xóa chấm bẩn trên
  trang chữ 200 dpi mà chữ không mờ (lượng mực 0,85..1,15, độ sắc cạnh từ 0,8 so với chữ sạch).
#>
[CmdletBinding()]
param([string]$Exe)

$ErrorActionPreference = 'Stop'
$repo = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
if (-not $Exe) { $Exe = Join-Path $repo 'apps\native\target\debug\chef-app.exe' }
if (-not (Test-Path -LiteralPath $Exe)) { throw "chef-app.exe not found: $Exe" }

$work = Join-Path $env:TEMP ('chef-native-adjust-' + [guid]::NewGuid().ToString('N'))
$dataDir = Join-Path $work 'userdata'
$source = Join-Path $work 'scan3.pdf'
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
PATCHES = [(100, 300, 40), (400, 600, 125), (700, 900, 210)]
def scan(n):
    frame = np.full((1100, 850, 3), 240, dtype=np.uint8)
    frame[200:400, 200:650] = (20, 20, 20)
    frame[600 + n * 60:700 + n * 60, 100:300] = (40 * n, 90, 160)
    return frame
def patches():
    frame = np.full((1100, 850, 3), 240, dtype=np.uint8)
    for top, bottom, grey in PATCHES:
        frame[top:bottom, 200:650] = grey
    return frame
def text(noisy):
    img = Image.new("L", (1700, 2200), 245)
    draw = ImageDraw.Draw(img)
    font = ImageFont.truetype("C:/Windows/Fonts/arial.ttf", 31)
    for line in range(12):
        draw.text((150, 200 + line * 60), "The decree 15/2020 sets fines for administrative violations.", fill=20, font=font)
    a = np.array(img)
    if noisy:
        rng = np.random.default_rng(7)
        ys = rng.integers(1000, 2200, 4000)
        xs = rng.integers(0, 1700, 4000)
        a[ys, xs] = 30
    return np.stack([a, a, a], axis=2)
def png(frame, dpi):
    buf = io.BytesIO()
    Image.fromarray(frame).save(buf, format="PNG", dpi=(dpi, dpi))
    return buf.getvalue()
'@
$fixturePy = $commonPy + @'

import sys, img2pdf
pages = [png(scan(n), 100) for n in range(3)] + [png(patches(), 100), png(text(True), 200)]
open(sys.argv[1], "wb").write(img2pdf.convert(pages))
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
    elif mode == "means":
        out = []
        for i in range(3):
            g = grey(pdf, i)
            h, w = g.shape
            out.append(round(g[int(h * 200 / 1100):int(h * 400 / 1100), int(w * 200 / 850):int(w * 650 / 850)].mean(), 1))
    elif mode == "patches":
        g = grey(pdf, 3)
        h, w = g.shape
        sy, sx = h / 1100, w / 850
        out = [round(g[int((t + 20) * sy):int((b - 20) * sy), int(220 * sx):int(630 * sx)].mean(), 1) for t, b, _ in PATCHES]
        out.append(round(g[int(1000 * sy):int(1080 * sy), :].mean(), 1))
    elif mode == "invert-twice":
        g = grey(pdf, 3)
        ref = patches()[..., 0].astype(np.float64)
        out = {"meanAbs": round(float(np.abs(g - ref).mean()), 2), "maxPatch": round(max(abs(g[t + 20:b - 20, 220:630].mean() - v) for t, b, v in PATCHES), 2)}
    elif mode == "size":
        image = image_of(pdf, 3)
        box = [round(float(v), 1) for v in pdf.pages[3].mediabox]
        out = {"width": int(image.Width), "height": int(image.Height), "box": box}
    elif mode == "denoise":
        g = grey(pdf, 4)
        clean = text(False)[..., 0].astype(np.float64)
        noisy = text(True)[..., 0].astype(np.float64)
        def specks(a):
            return int((a[1000:2200] < 110).sum())
        def ink(a):
            return int((a[150:950] < 110).sum())
        def edges(a):
            region = a[150:950]
            return float(np.abs(np.diff(region, axis=1)).mean() + np.abs(np.diff(region, axis=0)).mean())
        out = {
            "specksBefore": specks(noisy), "specksAfter": specks(g),
            "inkRatio": round(ink(g) / ink(clean), 3), "edgeRatio": round(edges(g) / edges(clean), 3),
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
function Open-Adjust() {
    Send 'action openpalette' | Out-Null
    WaitFor { $s = State; $s.palette.open -and $s.palette.query -eq '' } 'palette open'
    Send 'char chinh anh trang' | Out-Null
    WaitFor { $s = State; $s.palette.results.Count -gt 0 -and $s.palette.results[0].title -like 'Chỉnh ảnh trang*' } 'palette finds Chỉnh ảnh trang'
    Send 'action submit' | Out-Null
    WaitFor { $null -ne (Control 'adjust-pages') } 'the page adjust dialog opens'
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
function Undo-Save([string]$What) {
    Send 'keystroke ctrl-z' | Out-Null
    WaitFor { Dirty } "undo $What"
    Save-Now "undo $What"
}
# Mở hộp thoại, gõ trang và các ô, bật các công tắc, áp dụng rồi lưu.
function Apply-Adjust([string]$Pages, [hashtable]$Fields, [string[]]$Flags) {
    Open-Adjust
    Type-Into 'adjust-pages' $Pages
    foreach ($id in $Fields.Keys) { Type-Into $id $Fields[$id] }
    foreach ($id in $Flags) {
        Click-Control $id
        WaitFor { (Control $id).checked -eq 'true' } "$id on"
    }
    Click-Control 'page-adjust-dialog-run'
    WaitFor { $null -eq (Control 'adjust-pages') -and (Dirty) } "adjust pages $Pages applied" 120
    Save-Now "adjust pages $Pages"
}

try {
    New-Item -ItemType Directory -Force -Path $work, $dataDir | Out-Null
    Py $fixturePy @($source)
    $h0 = Probe 'hashes'
    $m0 = Probe 'means'
    if ($m0[1] -gt 60) { throw "the block of page 2 must start dark: $($m0 -join ',')" }
    $env:CHEF_E2E = '1'
    $env:CHEF_USER_DATA_DIR = $dataDir
    $proc = Start-Process -FilePath $Exe -ArgumentList ('"' + $source + '"') -PassThru -RedirectStandardError $log -WindowStyle Hidden
    WaitFor { (Get-Content $log -Raw -ErrorAction SilentlyContinue) -match 'CHEF_DEBUG_TOKEN=' } 'debug pipe startup'
    $logText = Get-Content $log -Raw
    $script:pipe = [regex]::Match($logText, 'chef-native-\d+').Value
    $script:token = [regex]::Match($logText, 'CHEF_DEBUG_TOKEN=([0-9a-f]+)').Groups[1].Value
    Send 'resize 1280 900' | Out-Null
    WaitFor { $c = Control 'viewer-save'; $null -ne $c } 'document open'

    # ---- lần 1: đảo màu chỉ trang 2, có xem trước ----
    Open-Adjust
    Type-Into 'adjust-pages' '2'
    Type-Into 'adjust-preview-page' '2'
    Click-Control 'adjust-invert'
    WaitFor { (Control 'adjust-invert').checked -eq 'true' } 'invert on'
    Click-Control 'adjust-preview'
    WaitFor { $null -ne (Control 'adjust-after') -and $null -ne (Control 'adjust-before') } 'before and after pictures' 90
    # Giá trị a11y: "RxC mean M" (độ sáng trung bình cả ảnh). Trang nền sáng: đảo màu làm nó tối hẳn.
    $pb = [double]([regex]::Match((Control 'adjust-before').value, 'mean ([0-9.]+)').Groups[1].Value)
    $pa = [double]([regex]::Match((Control 'adjust-after').value, 'mean ([0-9.]+)').Groups[1].Value)
    if ($pb -lt 180 -or $pa -gt 75) { throw "preview: before mean $pb should be light, after $pa dark (inverted)" }
    if (Dirty) { throw 'the preview changed the document' }
    Ok "the preview shows page 2 before (mean $pb) and after inverting (mean $pa) without changing it"
    Click-Control 'page-adjust-dialog-run'
    WaitFor { $null -eq (Control 'adjust-pages') -and (Dirty) } 'apply is one revision' 90
    Save-Now 'first adjust'
    $h1 = Probe 'hashes'; $m1 = Probe 'means'
    if ($h1[1] -eq $h0[1]) { throw 'page 2 did not change' }
    if ($m1[1] -lt 200) { throw "page 2 block should be light after invert: $($m1 -join ',')" }
    for ($i = 0; $i -lt 5; $i++) { if ($i -ne 1 -and $h1[$i] -ne $h0[$i]) { throw "page $($i + 1) changed although only page 2 was chosen" } }
    Ok "only page 2 changed (block $($m1[1])); pages 1, 3, 4 and 5 keep their image bytes"

    # ---- lần 2: tăng sáng trang 2 ----
    Open-Adjust
    Type-Into 'adjust-pages' '2'
    Type-Into 'adjust-brightness' '40'
    Click-Control 'page-adjust-dialog-run'
    WaitFor { $null -eq (Control 'adjust-pages') -and (Dirty) } 'second apply' 90
    Save-Now 'second adjust'
    $h2 = Probe 'hashes'
    if ($h2[1] -eq $h1[1]) { throw 'the second adjust did not change page 2' }
    Ok 'a second adjust is a second revision'

    # ---- hoàn tác hai bước ----
    Send 'keystroke ctrl-z' | Out-Null
    WaitFor { Dirty } 'undo one step'
    Save-Now 'after one undo'
    $hu1 = Probe 'hashes'
    if ($hu1[1] -ne $h1[1] -or $hu1[0] -ne $h0[0] -or $hu1[2] -ne $h0[2]) { throw "one undo should give the image of the first adjust: $($hu1 -join ',')" }
    Ok 'one undo goes back to the image after the first adjust, byte for byte'
    Send 'keystroke ctrl-z' | Out-Null
    WaitFor { Dirty } 'undo a second step'
    Save-Now 'after two undos'
    $hu2 = Probe 'hashes'
    for ($i = 0; $i -lt 5; $i++) { if ($hu2[$i] -ne $h0[$i]) { throw "page $($i + 1) is not the original image after undo" } }
    Ok 'two undos bring every page back to the original image bytes (SHA-256)'

    $hp = $hu2
    # ---- R8.06 (1) Levels: điểm đen 50, điểm trắng 200 trên trang 4 ----
    Apply-Adjust '4' @{ 'adjust-black' = '50'; 'adjust-white' = '200' } @()
    $pt = Probe 'patches'
    if ($pt[0] -gt 12 -or [Math]::Abs($pt[1] - 127.5) -gt 10 -or $pt[2] -lt 243 -or $pt[3] -lt 243) { throw "levels 50..200: patches 40/125/210 and background gave $($pt -join ', ')" }
    $hl = Probe 'hashes'
    for ($i = 0; $i -lt 5; $i++) { if ($i -ne 3 -and $hl[$i] -ne $hp[$i]) { throw "levels on page 4 changed page $($i + 1)" } }
    Ok "levels 50..200 map grey 40 to $($pt[0]), 125 to $($pt[1]), 210 to $($pt[2]), background to $($pt[3]); other pages untouched"
    Undo-Save 'levels'

    # ---- R8.05 (1) và (3): độ sáng đúng chiều, có xem trước ----
    Open-Adjust
    Type-Into 'adjust-pages' '4'
    Type-Into 'adjust-preview-page' '4'
    Type-Into 'adjust-brightness' '40'
    Click-Control 'adjust-preview'
    WaitFor { $null -ne (Control 'adjust-after') } 'brightness preview' 90
    $bb = [double]([regex]::Match((Control 'adjust-before').value, 'mean ([0-9.]+)').Groups[1].Value)
    $ba = [double]([regex]::Match((Control 'adjust-after').value, 'mean ([0-9.]+)').Groups[1].Value)
    if ($ba -le $bb + 5) { throw "preview of brightness +40: before $bb, after $ba should be lighter" }
    Ok "the preview of brightness +40 is lighter (mean $bb -> $ba)"
    Click-Control 'page-adjust-dialog-run'
    WaitFor { $null -eq (Control 'adjust-pages') -and (Dirty) } 'brightness +40 applied' 90
    Save-Now 'brightness +40'
    $up = Probe 'patches'
    Undo-Save 'brightness +40'
    Apply-Adjust '4' @{ 'adjust-brightness' = '-40' } @()
    $down = Probe 'patches'
    Undo-Save 'brightness -40'
    if (-not ($up[0] -gt 120 -and $up[1] -gt 200 -and $down[1] -lt 50 -and $down[2] -lt 135)) { throw "brightness: +40 gave $($up -join ', '), -40 gave $($down -join ', ')" }
    Ok "brightness +40 lightens (grey 40 -> $($up[0]), 125 -> $($up[1])) and -40 darkens (125 -> $($down[1]), 210 -> $($down[2]))"

    # ---- R8.06 (2): đảo màu hai lần trả về ảnh cũ ----
    Apply-Adjust '4' @{} @('adjust-invert')
    $once = Probe 'patches'
    if ($once[0] -lt 200 -or $once[2] -gt 55) { throw "one invert: $($once -join ', ')" }
    Apply-Adjust '4' @{} @('adjust-invert')
    $twice = Probe 'invert-twice'
    if ($twice.meanAbs -gt 3 -or $twice.maxPatch -gt 4) { throw "invert twice differs from the original: $($twice | ConvertTo-Json -Compress)" }
    Ok "invert twice gives back the old picture (mean abs diff $($twice.meanAbs), patches within $($twice.maxPatch); JPEG re-encoding, not byte identical)"
    Undo-Save 'second invert'
    Undo-Save 'first invert'

    # ---- R8.06 (3): đổi DPI đúng kích thước pixel ----
    $sz0 = Probe 'size'
    Apply-Adjust '4' @{ 'adjust-dpi' = '200' } @()
    $sz = Probe 'size'
    if ($sz.width -ne 1700 -or $sz.height -ne 2200 -or ($sz.box -join ',') -ne ($sz0.box -join ',')) { throw "dpi 200 from 100: $($sz | ConvertTo-Json -Compress), before $($sz0 | ConvertTo-Json -Compress)" }
    Ok "DPI 100 -> 200 doubles the pixels (850x1100 -> $($sz.width)x$($sz.height)) and keeps the page size"
    Undo-Save 'dpi'

    # ---- R8.05 (2): khử nhiễu không làm mờ chữ ở 200 dpi ----
    Apply-Adjust '5' @{ 'adjust-denoise-strength' = '100' } @('adjust-denoise')
    $dn = Probe 'denoise'
    if ($dn.specksAfter -gt 0.05 * $dn.specksBefore) { throw "denoise left too many specks: $($dn | ConvertTo-Json -Compress)" }
    if ($dn.inkRatio -lt 0.85 -or $dn.inkRatio -gt 1.15 -or $dn.edgeRatio -lt 0.8) { throw "denoise blurred the text: $($dn | ConvertTo-Json -Compress)" }
    Ok "denoise at full strength removes specks ($($dn.specksBefore) -> $($dn.specksAfter)) and keeps 200 dpi text sharp (ink x$($dn.inkRatio), edges x$($dn.edgeRatio))"
    Undo-Save 'denoise'
    $hz = Probe 'hashes'
    for ($i = 0; $i -lt 5; $i++) { if ($hz[$i] -ne $h0[$i]) { throw "page $($i + 1) is not the original after undoing every step" } }
    Ok 'after every undo all five pages are the original image bytes again'

    try { Send 'quit' | Out-Null } catch { }
    Write-Output "PASS R8.01, R8.05, R8.06 page image editor E2E ($checks checks)"
} finally {
    if ($proc -and -not $proc.HasExited) { Stop-Process -Id $proc.Id -Force -ErrorAction SilentlyContinue }
    Restore-Env 'CHEF_E2E' $oldE2E
    Restore-Env 'CHEF_USER_DATA_DIR' $oldUserData
    Remove-Item -LiteralPath $work -Recurse -Force -ErrorAction SilentlyContinue
}
