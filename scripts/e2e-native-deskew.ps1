#requires -Version 7.0
<#
.SYNOPSIS
  R8.02 E2E: hộp thoại Chỉnh nghiêng (deskew_dialog.rs, lõi pageimg.deskewPreview). Hai trang chữ 200 dpi có
  một đường kẻ ngang dài, xoay 3,0° và -2,0° ngược chiều kim đồng hồ. Độ nghiêng đo độc lập với bộ dò của
  lõi: tâm điểm mực của đường kẻ theo từng cột, khớp bình phương nhỏ nhất (0,1° là khoảng 2 điểm ảnh trên
  1100 điểm ảnh). (1) Dò góc trên trang 1, áp dụng: còn dưới 0,5°, trang 2 giữ SHA-256, ảnh xem trước có độ
  sáng trung bình như ảnh đã áp. (2) Gõ 3, bấm −0,1° (ô thành 2,9, xem lại tự chạy), áp: còn 0,1° ± 0,05.
  Ô góc trống: tự dò từng trang (trang 2). Hoàn tác về đúng SHA-256 gốc.
#>
[CmdletBinding()]
param([string]$Exe)

$ErrorActionPreference = 'Stop'
$repo = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
if (-not $Exe) { $Exe = Join-Path $repo 'apps\native\target\debug\chef-app.exe' }
if (-not (Test-Path -LiteralPath $Exe)) { throw "chef-app.exe not found: $Exe" }

$work = Join-Path $env:TEMP ('chef-native-deskew-' + [guid]::NewGuid().ToString('N'))
$dataDir = Join-Path $work 'userdata'
$source = Join-Path $work 'skew2.pdf'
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
def page(angle):
    img = Image.new("L", (1700, 2200), 245)
    draw = ImageDraw.Draw(img)
    font = ImageFont.truetype("C:/Windows/Fonts/arial.ttf", 31)
    for line in range(12):
        draw.text((150, 200 + line * 60), "The decree 15/2020 sets fines for administrative violations.", fill=20, font=font)
    draw.rectangle([150, 1400, 1550, 1402], fill=10)
    img = img.rotate(angle, resample=Image.BICUBIC, fillcolor=245)
    return np.stack([np.array(img)] * 3, axis=2)
def png(frame):
    buf = io.BytesIO()
    Image.fromarray(frame).save(buf, format="PNG", dpi=(200, 200))
    return buf.getvalue()
'@
$fixturePy = $commonPy + @'

import sys, img2pdf
open(sys.argv[1], "wb").write(img2pdf.convert([png(page(3.0)), png(page(-2.0))]))
'@
$probePy = $commonPy + @'

import hashlib, json, math, sys
import pikepdf
mode, path = sys.argv[1], sys.argv[2]
def image_of(pdf, index):
    xobjects = pdf.pages[index].obj.Resources.XObject
    return xobjects[sorted(xobjects.keys())[0]]
def grey(pdf, index):
    return np.asarray(pikepdf.PdfImage(image_of(pdf, index)).as_pil_image().convert("L"), dtype=np.float64)
def skew(g):
    # The rule: dark pixels below the text, per column centroid between x 300 and 1400.
    xs, ys = [], []
    band = g[1150:2150]
    for x in range(300, 1400, 4):
        col = band[:, x]
        dark = np.nonzero(col < 110)[0]
        if len(dark) == 0 or dark.max() - dark.min() > 12:
            continue
        w = 255 - col[dark]
        xs.append(x)
        ys.append(float((dark * w).sum() / w.sum()))
    slope = np.polyfit(xs, ys, 1)[0]
    return round(-math.degrees(math.atan(slope)), 3), len(xs)
with pikepdf.open(path) as pdf:
    if mode == "hashes":
        out = [hashlib.sha256(image_of(pdf, i).read_raw_bytes()).hexdigest() for i in range(len(pdf.pages))]
    elif mode == "skews":
        out = []
        for i in range(len(pdf.pages)):
            angle, columns = skew(grey(pdf, i))
            out.append({"angle": angle, "columns": columns})
    elif mode == "mean0":
        out = round(float(grey(pdf, 0).mean()), 2)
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
function Open-Deskew() {
    Send 'action openpalette' | Out-Null
    WaitFor { $s = State; $s.palette.open -and $s.palette.query -eq '' } 'palette open'
    Send 'char chinh nghieng' | Out-Null
    WaitFor { $s = State; @($s.palette.results | Where-Object id -eq 'pageimg.deskew').Count -gt 0 } 'palette finds pageimg.deskew'
    $s = State
    $want = [array]::IndexOf(@($s.palette.results | ForEach-Object { $_.id }), 'pageimg.deskew')
    for ($k = [int]$s.palette.selected; $k -lt $want; $k++) { Send 'key 40' | Out-Null; Start-Sleep -Milliseconds 80 }
    WaitFor { (State).palette.selected -eq $want } 'pageimg.deskew selected'
    Send 'action submit' | Out-Null
    WaitFor { $null -ne (Control 'deskew-angle') } 'the deskew dialog opens'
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
function Apply-Now([string]$What) {
    Click-Control 'deskew-dialog-run'
    WaitFor { $null -eq (Control 'deskew-angle') -and (Dirty) } "$What applied" 120
    Save-Now $What
}
function Mean-Of([string]$Id) { return [double]([regex]::Match((Control $Id).value, 'mean ([0-9.]+)').Groups[1].Value) }

try {
    New-Item -ItemType Directory -Force -Path $work, $dataDir | Out-Null
    Py $fixturePy @($source)
    $h0 = Probe 'hashes'
    $s0 = Probe 'skews'
    if ([Math]::Abs($s0[0].angle - 3.0) -gt 0.1 -or [Math]::Abs($s0[1].angle + 2.0) -gt 0.1) { throw "the probe must read the fixture skews 3 and -2: $($s0 | ConvertTo-Json -Compress)" }
    Ok "the independent probe reads the fixture skews ($($s0[0].angle), $($s0[1].angle) degrees)"
    $env:CHEF_E2E = '1'
    $env:CHEF_USER_DATA_DIR = $dataDir
    $proc = Start-Process -FilePath $Exe -ArgumentList ('"' + $source + '"') -PassThru -RedirectStandardError $log -WindowStyle Hidden
    WaitFor { (Get-Content $log -Raw -ErrorAction SilentlyContinue) -match 'CHEF_DEBUG_TOKEN=' } 'debug pipe startup'
    $logText = Get-Content $log -Raw
    $script:pipe = [regex]::Match($logText, 'chef-native-\d+').Value
    $script:token = [regex]::Match($logText, 'CHEF_DEBUG_TOKEN=([0-9a-f]+)').Groups[1].Value
    Send 'resize 1280 900' | Out-Null
    WaitFor { $c = Control 'viewer-save'; $null -ne $c } 'document open'

    # ---- (1) và (3): dò góc trên trang 1, xem trước khớp kết quả ----
    Open-Deskew
    Type-Into 'deskew-pages' '1'
    Type-Into 'deskew-preview-page' '1'
    Click-Control 'deskew-detect'
    WaitFor { $null -ne (Control 'deskew-after') -and (Control 'deskew-angle').value -ne '' } 'detected angle and preview' 90
    $found = [double](((Control 'deskew-angle').value) -replace ',', '.')
    if ([Math]::Abs($found - 3.0) -gt 0.3) { throw "detected $found, expected about 3" }
    $note = (Control 'deskew-note').name
    $previewMean = Mean-Of 'deskew-after'
    if (Dirty) { throw 'detecting changed the document' }
    Ok "detect fills the angle box with $found and previews it ($note) without changing the document"
    Apply-Now 'detected angle'
    $s1 = Probe 'skews'; $h1 = Probe 'hashes'; $appliedMean = Probe 'mean0'
    if ([Math]::Abs($s1[0].angle) -ge 0.5) { throw "page 1 still leans $($s1[0].angle) degrees" }
    if ($h1[1] -ne $h0[1]) { throw 'page 2 changed although only page 1 was chosen' }
    Ok "page 1 straightened to $($s1[0].angle) degrees (under 0.5); page 2 keeps its image bytes"
    if ([Math]::Abs($previewMean - $appliedMean) -gt 1.0) { throw "the preview (mean $previewMean) does not look like the result (mean $appliedMean)" }
    Ok "the preview matches the result (mean $previewMean against $appliedMean; the core checks pixels in pytest)"
    Undo-Save 'detected angle'
    if ((Probe 'hashes')[0] -ne $h0[0]) { throw 'undo did not give back the original image of page 1' }
    Ok 'undo gives back the original image of page 1 (SHA-256)'

    # ---- (2): xoay tinh 0,1° ----
    Open-Deskew
    Type-Into 'deskew-pages' '1'
    Type-Into 'deskew-preview-page' '1'
    Type-Into 'deskew-angle' '3'
    Click-Control 'deskew-minus'
    WaitFor { (Control 'deskew-angle').value -eq '2,9' -and $null -ne (Control 'deskew-after') } 'the box steps to 2,9 and previews again' 90
    $note2 = (Control 'deskew-note').name
    Ok "-0.1 steps 3 to 2,9 and previews it again ($note2)"
    Apply-Now 'angle 2,9'
    $s2 = Probe 'skews'
    if ([Math]::Abs($s2[0].angle - 0.1) -gt 0.05) { throw "rotating 2.9 on a 3.0 page left $($s2[0].angle), expected 0.1" }
    Ok "rotating 2,9 degrees on the 3,0 page leaves $($s2[0].angle) degrees (0.1 within 0.05)"
    Undo-Save 'angle 2,9'

    # ---- ô góc trống: tự dò từng trang ----
    Open-Deskew
    Type-Into 'deskew-pages' '2'
    Apply-Now 'auto on page 2'
    $s3 = Probe 'skews'; $h3 = Probe 'hashes'
    if ([Math]::Abs($s3[1].angle) -ge 0.5 -or $h3[0] -ne $h0[0]) { throw "auto on page 2: $($s3 | ConvertTo-Json -Compress)" }
    Ok "an empty angle box detects page 2 on its own (-2 -> $($s3[1].angle) degrees); page 1 untouched"
    Undo-Save 'auto on page 2'
    $hz = Probe 'hashes'
    if ($hz[0] -ne $h0[0] -or $hz[1] -ne $h0[1]) { throw 'not back to the original images' }
    Ok 'every undo leaves both pages on their original image bytes'

    try { Send 'quit' | Out-Null } catch { }
    Write-Output "PASS R8.02 deskew E2E ($checks checks)"
} finally {
    if ($proc -and -not $proc.HasExited) { Stop-Process -Id $proc.Id -Force -ErrorAction SilentlyContinue }
    Restore-Env 'CHEF_E2E' $oldE2E
    Restore-Env 'CHEF_USER_DATA_DIR' $oldUserData
    Remove-Item -LiteralPath $work -Recurse -Force -ErrorAction SilentlyContinue
}
