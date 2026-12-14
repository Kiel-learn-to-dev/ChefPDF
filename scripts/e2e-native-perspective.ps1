#requires -Version 7.0
<#
.SYNOPSIS
  R8.03 E2E: hộp thoại Nắn phối cảnh (perspective_dialog.rs; lõi pageimg.detectQuad, cropPreview, crop). Trang 1
  là ảnh chụp xiên 1200x1600: tờ A4 (840x1188, khung kẻ 4 px cách mép 40 px, bốn ô vuông đen 30 px ở góc trong
  khung, 24 dòng chữ) chiếu phối cảnh lên bốn góc đã biết trên nền xám. Trang 2 là bản sao, không được đổi.
  Đo độc lập với lõi: bốn cạnh khung kẻ (tâm mực theo từng cột hoặc hàng, khớp đường thẳng), tỉ lệ khung,
  khoảng cách khung tới mép ảnh, số ô vuông đen còn nguyên. (1) Dò góc gần bốn góc thật; kéo một góc ra chỗ
  sai thì tứ giác không hợp lệ và không áp dụng được; kéo về đúng góc thật. Áp dụng: bốn cạnh thẳng (độ dốc
  dưới 0,01), tỉ lệ đúng trong 2 % (hình chữ nhật). (2) Khung kẻ còn đủ bốn cạnh cách mép, bốn ô vuông còn
  nguyên (không cắt chữ). (3) Xem trước có độ sáng như kết quả. Hoàn tác về đúng SHA-256 gốc. Xoay tinh
  2° sau khi nắn (kết hợp R8.02): khung kẻ nghiêng 2° ± 0,3.
#>
[CmdletBinding()]
param([string]$Exe)

$ErrorActionPreference = 'Stop'
$repo = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
if (-not $Exe) { $Exe = Join-Path $repo 'apps\native\target\debug\chef-app.exe' }
if (-not (Test-Path -LiteralPath $Exe)) { throw "chef-app.exe not found: $Exe" }

$work = Join-Path $env:TEMP ('chef-native-perspective-' + [guid]::NewGuid().ToString('N'))
$dataDir = Join-Path $work 'userdata'
$source = Join-Path $work 'photo2.pdf'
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
$commonPy = @'
import io
import numpy as np
from PIL import Image, ImageDraw, ImageFont
TRUTH = [(180, 150), (1010, 230), (1060, 1460), (130, 1390)]
PHOTO = (1200, 1600)
SHEET = (840, 1188)
def sheet():
    img = Image.new("L", SHEET, 245)
    d = ImageDraw.Draw(img)
    d.rectangle([40, 40, SHEET[0] - 41, SHEET[1] - 41], outline=10, width=4)
    for x, y in ((70, 70), (SHEET[0] - 100, 70), (SHEET[0] - 100, SHEET[1] - 100), (70, SHEET[1] - 100)):
        d.rectangle([x, y, x + 29, y + 29], fill=10)
    font = ImageFont.truetype("C:/Windows/Fonts/arial.ttf", 22)
    for line in range(24):
        d.text((120, 150 + line * 36), "Decree 15/2020 fines for postal violations.", fill=25, font=font)
    return np.array(img)
def photo():
    import cv2
    w, h = SHEET
    src = np.float32([[0, 0], [w - 1, 0], [w - 1, h - 1], [0, h - 1]])
    dst = np.float32(TRUTH)
    m = cv2.getPerspectiveTransform(src, dst)
    rng = np.random.default_rng(7)
    bg = (70 + rng.normal(0, 4, (PHOTO[1], PHOTO[0]))).clip(0, 255).astype(np.uint8)
    warped = cv2.warpPerspective(sheet(), m, PHOTO, flags=cv2.INTER_LINEAR, borderValue=0)
    mask = cv2.warpPerspective(np.full((h, w), 255, np.uint8), m, PHOTO, flags=cv2.INTER_NEAREST)
    return np.where(mask > 0, warped, bg).astype(np.uint8)
def png(g):
    buf = io.BytesIO()
    Image.fromarray(np.stack([g] * 3, axis=2)).save(buf, format="PNG", dpi=(150, 150))
    return buf.getvalue()
def measure(g):
    import cv2
    h, w = g.shape
    def runs(line):
        dark = np.nonzero(line < 110)[0]
        if len(dark) == 0:
            return None
        first = dark[0]
        seg = dark[dark < first + 12]
        wgt = 255 - line[seg]
        return float((seg * wgt).sum() / wgt.sum())
    out = {}
    for name, rev, axis in (("top", False, 0), ("bottom", True, 0), ("left", False, 1), ("right", True, 1)):
        ps, qs = [], []
        span = range(int(0.2 * (w if axis == 0 else h)), int(0.8 * (w if axis == 0 else h)), 4)
        for k in span:
            line = g[:, k].astype(float) if axis == 0 else g[k, :].astype(float)
            n = len(line)
            cut = int(0.15 * n)
            part = line[n - cut:][::-1] if rev else line[:cut]
            c = runs(part)
            if c is None:
                continue
            ps.append(k)
            qs.append(n - 1 - c if rev else c)
        slope, icpt = np.polyfit(ps, qs, 1)
        out[name] = (float(slope), float(np.median(qs)), len(ps))
    top, bottom, left, right = (out[k][1] for k in ("top", "bottom", "left", "right"))
    aspect = (right - left) / (bottom - top)
    bw = (g < 110).astype(np.uint8)
    n, _, stats, _ = cv2.connectedComponentsWithStats(bw, 8)
    side = 30 * w / SHEET[0]
    markers = int(sum(1 for s in stats[1:] if abs(s[2] - side) < side * 0.25 and abs(s[3] - side) < side * 0.25 and s[4] > side * side * 0.7))
    return {
        "tilt": round(-float(np.degrees(np.arctan(out["top"][0]))), 3),
        "slope": round(max(abs(v[0]) for v in out.values()), 5),
        "aspect": round(aspect, 4),
        "margin": round(min(top / h, (h - 1 - bottom) / h, left / w, (w - 1 - right) / w), 4),
        "markers": markers,
        "size": [w, h],
    }
'@
$fixturePy = $commonPy + @'

import sys, img2pdf
page = png(photo())
open(sys.argv[1], "wb").write(img2pdf.convert([page, page]))
'@
$probePy = $commonPy + @'

import hashlib, json, sys
import pikepdf
mode, path = sys.argv[1], sys.argv[2]
def image_of(pdf, index):
    xobjects = pdf.pages[index].obj.Resources.XObject
    return xobjects[sorted(xobjects.keys())[0]]
def grey(pdf, index):
    return np.asarray(pikepdf.PdfImage(image_of(pdf, index)).as_pil_image().convert("L"))
if mode == "truth":
    out = [[round(x / PHOTO[0], 5), round(y / PHOTO[1], 5)] for x, y in TRUTH]
    out = {"corners": out, "sheet": measure(sheet())}
else:
    with pikepdf.open(path) as pdf:
        if mode == "hashes":
            out = [hashlib.sha256(image_of(pdf, i).read_raw_bytes()).hexdigest() for i in range(len(pdf.pages))]
        elif mode == "result":
            out = measure(grey(pdf, 0))
        elif mode == "mean0":
            out = round(float(grey(pdf, 0).astype(np.float64).mean()), 2)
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
function Open-Perspective() {
    Send 'action openpalette' | Out-Null
    WaitFor { $s = State; $s.palette.open -and $s.palette.query -eq '' } 'palette open'
    Send 'char nan phoi canh' | Out-Null
    WaitFor { $s = State; @($s.palette.results | Where-Object id -eq 'dlg.perspective').Count -gt 0 } 'palette finds dlg.perspective'
    $s = State
    $want = [array]::IndexOf(@($s.palette.results | ForEach-Object { $_.id }), 'dlg.perspective')
    for ($k = [int]$s.palette.selected; $k -lt $want; $k++) { Send 'key 40' | Out-Null; Start-Sleep -Milliseconds 80 }
    WaitFor { (State).palette.selected -eq $want } 'dlg.perspective selected'
    Send 'action submit' | Out-Null
    WaitFor { $null -ne (Control 'perspective-page') } 'the perspective dialog opens'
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
function Mean-Of([string]$Id) { return [double]([regex]::Match((Control $Id).value, 'mean ([0-9.]+)').Groups[1].Value) }
function Surface-Point([double]$Fx, [double]$Fy) {
    $s = State
    $c = $s.controls.controls | Where-Object id -eq 'perspective-surface' | Select-Object -First 1
    $scale = [double]$s.controls.scale
    return @([int](($c.bounds[0] + $Fx * $c.bounds[2]) * $scale), [int](($c.bounds[1] + $Fy * $c.bounds[3]) * $scale))
}
function Drag([double[]]$From, [double[]]$To) {
    WaitFor { $c = Control 'perspective-surface'; $null -ne $c -and $null -ne $c.bounds } 'surface bounds'
    $p = Surface-Point $From[0] $From[1]
    $q = Surface-Point $To[0] $To[1]
    Send "mouse move $($p[0]) $($p[1])" | Out-Null
    Send "mouse down $($p[0]) $($p[1])" | Out-Null
    Start-Sleep -Milliseconds 60
    foreach ($t in 0.33, 0.66, 1.0) {
        Send "mouse move $([int]($p[0] + ($q[0] - $p[0]) * $t)) $([int]($p[1] + ($q[1] - $p[1]) * $t))" | Out-Null
        Start-Sleep -Milliseconds 40
    }
    Send "mouse up $($q[0]) $($q[1])" | Out-Null
    Start-Sleep -Milliseconds 150
}
function Corners() {
    $v = (Control 'perspective-surface').value
    $m = [regex]::Match($v, '^corners (\S+) (\S+) (\S+) (\S+) valid (\w+) size')
    if (-not $m.Success) { throw "surface value: $v" }
    $list = foreach ($g in 1..4) { , @($m.Groups[$g].Value.Split(',') | ForEach-Object { [double]$_ }) }
    return @{ corners = $list; valid = $m.Groups[5].Value -eq 'true' }
}
function Off([double[]]$A, [double[]]$B) { return [Math]::Max([Math]::Abs($A[0] - $B[0]), [Math]::Abs($A[1] - $B[1])) }

try {
    New-Item -ItemType Directory -Force -Path $work, $dataDir | Out-Null
    Py $fixturePy @($source)
    $h0 = Probe 'hashes'
    $truth = Probe 'truth'
    $flat = $truth.sheet
    if ($flat.slope -gt 0.001 -or $flat.markers -ne 4) { throw "the probe must read the flat sheet: $($flat | ConvertTo-Json -Compress)" }
    Ok "the independent probe reads the flat sheet (aspect $($flat.aspect), 4 squares, slope $($flat.slope))"
    $env:CHEF_E2E = '1'
    $env:CHEF_USER_DATA_DIR = $dataDir
    $proc = Start-Process -FilePath $Exe -ArgumentList ('"' + $source + '"') -PassThru -RedirectStandardError $log -WindowStyle Hidden
    WaitFor { (Get-Content $log -Raw -ErrorAction SilentlyContinue) -match 'CHEF_DEBUG_TOKEN=' } 'debug pipe startup'
    $logText = Get-Content $log -Raw
    $script:pipe = [regex]::Match($logText, 'chef-native-\d+').Value
    $script:token = [regex]::Match($logText, 'CHEF_DEBUG_TOKEN=([0-9a-f]+)').Groups[1].Value
    Send 'resize 1280 900' | Out-Null
    WaitFor { $c = Control 'viewer-save'; $null -ne $c } 'document open'

    # ---- (1): dò góc ----
    Open-Perspective
    Type-Into 'perspective-page' '1'
    Click-Control 'perspective-detect'
    WaitFor { $null -ne (Control 'perspective-note') } 'corners detected' 90
    $note = (Control 'perspective-note').name
    $found = Corners
    $worst = 0.0
    for ($i = 0; $i -lt 4; $i++) { $worst = [Math]::Max($worst, (Off $found.corners[$i] $truth.corners[$i])) }
    if (-not $found.valid -or $worst -gt 0.01) { throw "detected corners off by $worst of the image: $((Control 'perspective-surface').value)" }
    if (Dirty) { throw 'detecting changed the document' }
    Ok "detect puts the four corners within $([Math]::Round($worst, 4)) of the true ones ($note)"

    # ---- kéo góc: chỗ sai thì không áp dụng được, rồi về đúng góc thật ----
    Drag $found.corners[0] @(0.93, 0.93)
    $bad = Corners
    if ($bad.valid -or (Off $bad.corners[0] @(0.93, 0.93)) -gt 0.01) { throw "dragging the top-left corner past the bottom-right one: $((Control 'perspective-surface').value)" }
    if (-not (Control 'perspective-dialog-run').disabled) { throw 'a crossed quad must not be applicable' }
    if ($null -eq (Control 'perspective-status')) { throw 'a crossed quad must be explained' }
    Ok "dragging the top-left corner onto the far side makes a crossed shape: Apply is disabled ($((Control 'perspective-status').name))"
    Drag @(0.93, 0.93) $truth.corners[0]
    $back = Corners
    if (-not $back.valid -or (Off $back.corners[0] $truth.corners[0]) -gt 0.006) { throw "the corner did not land on the true one: $((Control 'perspective-surface').value)" }
    if ((Control 'perspective-dialog-run').disabled) { throw 'Apply must be enabled again' }
    Ok "dragging it onto the true corner ($($back.corners[0] -join ', ') against $($truth.corners[0] -join ', ')) enables Apply"

    # ---- (3) xem trước, rồi áp dụng ----
    Click-Control 'perspective-preview'
    WaitFor { $null -ne (Control 'perspective-after') } 'the preview' 90
    $previewMean = Mean-Of 'perspective-after'
    if (Dirty) { throw 'the preview changed the document' }
    Click-Control 'perspective-dialog-run'
    WaitFor { $null -eq (Control 'perspective-page') -and (Dirty) } 'the page straightened' 120
    Save-Now 'the straightened page'
    $r = Probe 'result'; $h1 = Probe 'hashes'; $appliedMean = Probe 'mean0'
    if ($h1[1] -ne $h0[1]) { throw 'page 2 changed although only page 1 was straightened' }
    if ($r.slope -ge 0.01 -or [Math]::Abs($r.aspect / $flat.aspect - 1) -gt 0.02) { throw "not a rectangle: $($r | ConvertTo-Json -Compress) against $($flat | ConvertTo-Json -Compress)" }
    Ok "the result is a rectangle: the four rules are straight (slope $($r.slope), under 0.01) and the frame aspect is $($r.aspect) against $($flat.aspect) (within 2%), size $($r.size -join 'x'); page 2 keeps its image bytes"
    if ($r.margin -le 0.01 -or $r.markers -ne 4) { throw "content cut: $($r | ConvertTo-Json -Compress)" }
    Ok "nothing is cut: the frame keeps $([Math]::Round($r.margin * 100, 1))% of the page clear on every side and all 4 corner squares are whole"
    if ([Math]::Abs($previewMean - $appliedMean) -gt 1.5) { throw "the preview (mean $previewMean) does not look like the result (mean $appliedMean)" }
    Ok "the preview matches the result (mean $previewMean against $appliedMean)"
    Send 'keystroke ctrl-z' | Out-Null
    WaitFor { Dirty } 'undo the straightening'
    Save-Now 'undo the straightening'
    $hz = Probe 'hashes'
    if ($hz[0] -ne $h0[0] -or $hz[1] -ne $h0[1]) { throw 'undo did not give back the original images' }
    Ok 'undo gives back the original photo of page 1 (SHA-256)'

    # ---- xoay tinh sau khi nắn ----
    Open-Perspective
    Type-Into 'perspective-page' '1'
    Click-Control 'perspective-detect'
    WaitFor { $null -ne (Control 'perspective-note') } 'corners detected again' 90
    Type-Into 'perspective-angle' '2'
    Click-Control 'perspective-dialog-run'
    WaitFor { $null -eq (Control 'perspective-page') -and (Dirty) } 'straightened and rotated' 120
    Save-Now 'straightened and rotated'
    $rr = Probe 'result'
    if ([Math]::Abs($rr.tilt - 2.0) -gt 0.3) { throw "a fine rotation of 2 degrees gave a frame tilted $($rr.tilt)" }
    Ok "a fine rotation of 2 degrees after straightening tilts the frame $($rr.tilt) degrees"
    Send 'keystroke ctrl-z' | Out-Null
    WaitFor { Dirty } 'undo the rotation'
    Save-Now 'undo the rotation'
    if ((Probe 'hashes')[0] -ne $h0[0]) { throw 'undo did not give back the original photo after the rotation' }

    try { Send 'quit' | Out-Null } catch { }
    Write-Output "PASS R8.03 perspective E2E ($checks checks)"
} finally {
    if ($proc -and -not $proc.HasExited) { Stop-Process -Id $proc.Id -Force -ErrorAction SilentlyContinue }
    Restore-Env 'CHEF_E2E' $oldE2E
    Restore-Env 'CHEF_USER_DATA_DIR' $oldUserData
    Remove-Item -LiteralPath $work -Recurse -Force -ErrorAction SilentlyContinue
}
