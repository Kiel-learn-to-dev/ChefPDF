#requires -Version 7.0
<#
.SYNOPSIS
  R8.01 E2E: trình sửa ảnh trang không phá hủy (L9, D117), hộp thoại Chỉnh ảnh trang (port AdjustDialog).
  Ba trang ảnh (img2pdf), khối đen ở mỗi trang. Ctrl+K "chinh anh trang": đảo màu chỉ trang 2, Xem trước
  vẽ trang 2 trước (khối tối) và sau (khối sáng); áp dụng là một bản sửa. Lưu: trang 2 có ảnh mới, khối
  sáng; trang 1 và 3 giữ đúng từng byte luồng ảnh (SHA-256). Áp lần hai (tăng sáng). Hoàn tác một bước:
  về đúng ảnh sau lần một; hoàn tác thêm một bước: mọi trang về đúng từng byte ảnh gốc.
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
$fixturePy = @'
import io, sys
import img2pdf
import numpy as np
from PIL import Image
pages = []
for n in range(3):
    frame = np.full((1100, 850, 3), 240, dtype=np.uint8)
    frame[200:400, 200:650] = (20, 20, 20)
    frame[600 + n * 60:700 + n * 60, 100:300] = (40 * n, 90, 160)
    buf = io.BytesIO()
    Image.fromarray(frame).save(buf, format="PNG")
    pages.append(buf.getvalue())
open(sys.argv[1], "wb").write(img2pdf.convert(pages))
'@
$probePy = @'
import hashlib, io, json, sys
import pikepdf
from PIL import Image
mode, path = sys.argv[1], sys.argv[2]
out = []
with pikepdf.open(path) as pdf:
    for page in pdf.pages:
        xobjects = page.obj.Resources.XObject
        name = sorted(xobjects.keys())[0]
        image = xobjects[name]
        if mode == "hashes":
            out.append(hashlib.sha256(image.read_raw_bytes()).hexdigest())
        else:
            pil = pikepdf.PdfImage(image).as_pil_image().convert("L")
            w, h = pil.size
            box = pil.crop((int(w * 200 / 850), int(h * 200 / 1100), int(w * 650 / 850), int(h * 400 / 1100)))
            out.append(round(sum(box.getdata()) / (box.size[0] * box.size[1]), 1))
print(json.dumps(out))
'@
function Probe([string]$Mode) {
    Push-Location (Join-Path $repo 'core')
    try {
        $out = & uv run --no-project python -c $probePy $Mode $source 2>&1
        if ($LASTEXITCODE -ne 0) { throw "probe failed: $out" }
        return @(($out | Select-Object -Last 1) | ConvertFrom-Json)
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
    if ($h1[0] -ne $h0[0] -or $h1[2] -ne $h0[2]) { throw 'pages 1 or 3 changed although only page 2 was chosen' }
    Ok "only page 2 changed (block $($m1[1])); pages 1 and 3 keep their image bytes"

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
    for ($i = 0; $i -lt 3; $i++) { if ($hu2[$i] -ne $h0[$i]) { throw "page $($i + 1) is not the original image after undo" } }
    Ok 'two undos bring every page back to the original image bytes (SHA-256)'

    try { Send 'quit' | Out-Null } catch { }
    Write-Output "PASS R8.01 page image editor E2E ($checks checks)"
} finally {
    if ($proc -and -not $proc.HasExited) { Stop-Process -Id $proc.Id -Force -ErrorAction SilentlyContinue }
    Restore-Env 'CHEF_E2E' $oldE2E
    Restore-Env 'CHEF_USER_DATA_DIR' $oldUserData
    Remove-Item -LiteralPath $work -Recurse -Force -ErrorAction SilentlyContinue
}
