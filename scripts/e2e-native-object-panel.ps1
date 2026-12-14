#requires -Version 7.0
<#
.SYNOPSIS
  R7.11 E2E: bảng thuộc tính đối tượng (D13). Cột bên phải có suốt khi chế độ Chọn đối tượng (hay Sửa chữ)
  bật. Chọn hình chữ nhật: loại, cỡ, vị trí đúng; ô màu nhanh đổi màu tô bằng đúng một `content.setColor`,
  đối tượng còn được chọn và bảng hiện màu mới; ô độ mờ: Enter là một `content.setOpacity`; mũi tên và
  Backspace trong ô không nhích hay xóa đối tượng; lưu: điểm ảnh ở tâm có màu mới với độ mờ mới. Bấm sang
  chữ rồi ảnh: bảng đổi theo (font và cỡ; điểm ảnh); nút Xóa của bảng xóa đối tượng.
#>
[CmdletBinding()]
param([string]$Exe)

$ErrorActionPreference = 'Stop'
$repo = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
if (-not $Exe) { $Exe = Join-Path $repo 'apps\native\target\debug\chef-app.exe' }
if (-not (Test-Path -LiteralPath $Exe)) { throw "chef-app.exe not found: $Exe" }

$work = Join-Path $env:TEMP ('chef-native-object-panel-' + [guid]::NewGuid().ToString('N'))
$dataDir = Join-Path $work 'userdata'
$source = Join-Path $work 'panel.pdf'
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
function Job-Count([string]$OpId) {
    return @((State).jobs.items | Where-Object { $_.opId -eq $OpId -and $_.status -eq 'finished' }).Count
}
function Save-Doc([string]$What) {
    WaitFor { $save = Control 'viewer-save'; $null -ne $save -and -not $save.disabled } "$What save control"
    Click-Control 'viewer-save'
    WaitFor { ((State).tabs | Where-Object active | Select-Object -First 1).dirty -eq $false } "$What save"
}
function Panel() { return (State).objectPanel }
# Bấm vào điểm (pt, gốc trên-trái) của trang 1.
function Click-Pt([double]$X, [double]$Y) {
    $s = State
    $r = $s.forms.page0Rect
    $k = ($r[2] - $r[0]) / 612.0
    $scale = [double]$s.controls.scale
    Send "click $([int](($r[0] + $X * $k) * $scale)) $([int](($r[1] + $Y * $k) * $scale))" | Out-Null
}
function Ok([string]$What) { $script:checks++; Write-Host "OK  $What" }
function Row([string]$Key) {
    $row = @((Panel).rows | Where-Object { $_[0] -eq $Key }) | Select-Object -First 1
    if ($null -eq $row) { return $null }
    return $row[1]
}
$checks = 0
$fixturePy = @'
import sys, io
from PIL import Image
from reportlab.pdfgen import canvas
from reportlab.lib.utils import ImageReader
c = canvas.Canvas(sys.argv[1], pagesize=(612, 792))
c.setFillColorRGB(0.2, 0.4, 0.8)
c.rect(72, 792 - 180, 200, 100, stroke=0, fill=1)
c.setFillColorRGB(0, 0, 0)
c.setFont("Helvetica", 18)
c.drawString(320, 792 - 120, "Helvetica sample")
img = Image.new("RGB", (40, 30), (20, 160, 60))
c.drawImage(ImageReader(img), 320, 792 - 220, width=80, height=60)
c.save()
'@
$pixelPy = @'
import sys, json, pypdfium2 as pdfium
path, x, y = sys.argv[1], float(sys.argv[2]), float(sys.argv[3])
pdf = pdfium.PdfDocument(path)
bmp = pdf[0].render(scale=1).to_pil().convert("RGB")
print(json.dumps(list(bmp.getpixel((int(x), int(y))))))
'@
function Pixel([double]$X, [double]$Y) {
    Push-Location (Join-Path $repo 'core')
    try {
        $out = & uv run --no-project python -c $pixelPy $source $X $Y 2>&1
        if ($LASTEXITCODE -ne 0) { throw "pixel check failed: $out" }
        return (($out | Select-Object -Last 1) | ConvertFrom-Json)
    } finally { Pop-Location }
}

try {
    New-Item -ItemType Directory -Force -Path $work, $dataDir | Out-Null
    Py $fixturePy @($source)
    $env:CHEF_E2E = '1'
    $env:CHEF_USER_DATA_DIR = $dataDir
    $proc = Start-Process -FilePath $Exe -ArgumentList ('"' + $source + '"') -PassThru -RedirectStandardError $log -WindowStyle Hidden
    WaitFor { (Get-Content $log -Raw -ErrorAction SilentlyContinue) -match 'CHEF_DEBUG_TOKEN=' } 'debug pipe startup'
    $logText = Get-Content $log -Raw
    $script:pipe = [regex]::Match($logText, 'chef-native-\d+').Value
    $script:token = [regex]::Match($logText, 'CHEF_DEBUG_TOKEN=([0-9a-f]+)').Groups[1].Value
    Send 'resize 1280 800' | Out-Null

    if ($null -ne (Panel)) { throw 'the panel shows outside the object and text modes' }
    WaitFor { $c = Control 'object-select'; $null -ne $c -and -not $c.disabled } 'object select button'
    Click-Control 'object-select'
    WaitFor { $p = Panel; $null -ne $p -and $p.visible -and $null -eq $p.object -and $null -ne (Control 'object-panel').bounds } 'the panel is there with nothing selected'
    WaitFor { $null -ne (State).forms.page0Rect } 'page laid out'
    $pr = (State).forms.page0Rect; $panelBox = (Control 'object-panel').bounds
    if ($pr[2] -gt $panelBox[0] + 1) { throw "the page runs under the panel: page right $($pr[2]), panel left $($panelBox[0])" }
    Ok 'the panel sits right of the page, the page is not under it'

    # ---- hình chữ nhật ----
    Click-Pt 172 130
    WaitFor { (Panel).object.kind -eq 'path' } 'the rectangle is selected and shown'
    if ((Row 'Loại') -ne 'Hình vẽ') { throw "kind row: $(Row 'Loại')" }
    if ((Row 'Kích thước') -ne '70,6 × 35,3 mm') { throw "size row: $(Row 'Kích thước')" }
    if ((Row 'Vị trí') -ne '25,4, 28,2 mm') { throw "position row: $(Row 'Vị trí')" }
    if (-not (Panel).actions.fill -or -not (Panel).actions.stroke -or (Panel).actions.image) { throw "actions: $((Panel).actions | ConvertTo-Json -Compress)" }
    Ok 'rectangle: kind, size and position in mm, fill and stroke'

    Click-Control 'object-fill-swatch-2'
    WaitFor { (Job-Count 'content.setColor') -eq 1 } 'the swatch is one content.setColor'
    WaitFor { (Panel).object.kind -eq 'path' -and (Panel).object.fill -eq '#c00000' } 'the rectangle stays selected with the new fill'
    Ok 'colour changed through the core, the panel follows'

    $moves = Job-Count 'content.move'; $deletes = Job-Count 'content.delete'
    Click-Control 'object-opacity'
    Send 'action selectall' | Out-Null
    Start-Sleep -Milliseconds 150
    Send 'key 8' | Out-Null          # Backspace trong ô
    Send 'key 38' | Out-Null         # mũi tên lên trong ô
    Send 'key 46' | Out-Null         # Delete trong ô
    Send 'char 50' | Out-Null
    WaitFor { (Control 'object-opacity').value -eq '50' } 'typed 50 in the opacity box'
    Start-Sleep -Milliseconds 300
    if ((Job-Count 'content.move') -ne $moves -or (Job-Count 'content.delete') -ne $deletes) { throw 'keys typed in the panel reached the object' }
    Ok 'arrows, Backspace and Delete in the box stay in the box'
    Send 'keystroke enter' | Out-Null
    WaitFor { (Job-Count 'content.setOpacity') -eq 1 } 'Enter is one content.setOpacity'
    WaitFor { (Panel).object.opacity -eq 50 -and (Row 'Độ mờ') -like '50%*' } 'the panel shows 50%'
    Ok 'opacity changed through the core'

    Save-Doc 'styled'
    $px = Pixel 172 130
    $want = @(223, 127, 127)
    for ($i = 0; $i -lt 3; $i++) { if ([Math]::Abs($px[$i] - $want[$i]) -gt 14) { throw "saved pixel $($px -join ',') is not half-transparent #c00000 ($($want -join ','))" } }
    Ok "saved: the rectangle is #c00000 at 50% ($($px -join ','))"

    # ---- chữ, rồi ảnh: bảng đổi theo ----
    Click-Pt 360 114
    WaitFor { (Panel).object.kind -eq 'text' } 'the text is selected'
    if ((Row 'Phông') -notlike '*Helvetica* · 18 pt') { throw "font row: $(Row 'Phông')" }
    if (-not (Panel).actions.fill -or (Panel).actions.stroke) { throw "text actions: $((Panel).actions | ConvertTo-Json -Compress)" }
    if ($null -ne (Control 'object-stroke')) { throw 'a text has no stroke box' }
    Ok "text: $(Row 'Phông'), fill only"
    Click-Pt 360 190
    WaitFor { (Panel).object.kind -eq 'image' } 'the image is selected'
    if ((Row 'Điểm ảnh') -ne '40 × 30 px') { throw "pixels row: $(Row 'Điểm ảnh')" }
    if ($null -eq (Control 'object-image-adjust') -or $null -ne (Control 'object-fill')) { throw 'an image has the image tools, not a fill box' }
    Ok 'image: 40 × 30 px and the image tools'

    # ---- Xóa từ bảng ----
    Click-Pt 172 130
    WaitFor { (Panel).object.kind -eq 'path' } 'the rectangle is selected again'
    Click-Control 'object-delete'
    WaitFor { (Job-Count 'content.delete') -eq 1 -and $null -eq (Panel).object } 'the panel Delete removes it and the panel empties'
    Save-Doc 'deleted'
    $px = Pixel 172 130
    if ($px[0] -lt 240 -or $px[1] -lt 240 -or $px[2] -lt 240) { throw "the rectangle is still drawn: $($px -join ',')" }
    Ok 'saved: the rectangle is gone'

    # ---- chế độ Sửa chữ cũng có bảng ----
    Click-Control 'object-select'
    WaitFor { $null -eq (Panel) } 'the panel goes with the object mode'
    Click-Control 'text-edit-mode'
    WaitFor { $p = Panel; $null -ne $p -and $p.visible } 'the panel is there in the text edit mode'
    Ok 'text edit mode shows the panel'

    try { Send 'quit' | Out-Null } catch { }
    Write-Output "PASS R7.11 object panel E2E ($checks checks)"
} finally {
    if ($proc -and -not $proc.HasExited) { Stop-Process -Id $proc.Id -Force -ErrorAction SilentlyContinue }
    Restore-Env 'CHEF_E2E' $oldE2E
    Restore-Env 'CHEF_USER_DATA_DIR' $oldUserData
    Remove-Item -LiteralPath $work -Recurse -Force -ErrorAction SilentlyContinue
}
