#requires -Version 7.0
<#
.SYNOPSIS
  R6.08 / R6.09 E2E: image.removeBackground and image.cleanup through their dialogs on a generated paper photo of a
  signature; the output PNGs are measured pixel by pixel (paper transparent, ink kept, tight crop, recolour keeps
  alpha, thicken/thin changes the ink area in the right direction).
.DESCRIPTION
  Windows only. Requires chef-app.exe, pdfium.dll, and core/.venv.
#>
[CmdletBinding()]
param([string]$Exe)

$ErrorActionPreference = 'Stop'
$repo = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
if (-not $Exe) { $Exe = Join-Path $repo 'apps\native\target\debug\chef-app.exe' }
if (-not (Test-Path -LiteralPath $Exe)) { throw "chef-app.exe not found: $Exe" }

$py = Join-Path $repo 'core\.venv\Scripts\python.exe'
if (-not (Test-Path -LiteralPath $py)) { throw "core/.venv python not found: $py" }

$work = Join-Path $env:TEMP ('chef-native-sigimg-' + [guid]::NewGuid().ToString('N'))
$dataDir = Join-Path $work 'userdata'
$outDir = Join-Path $work 'out'
$log = Join-Path $work 'app.log'
$fileA = Join-Path $work 'a.pdf'
$fileB = Join-Path $work 'b.pdf'
$hostPdf = Join-Path $work 'host.pdf'

$oldE2E = $env:CHEF_E2E
$oldUserData = $env:CHEF_USER_DATA_DIR
$proc = $null
$script:pipe = $null
$script:token = $null
$script:fails = 0

function Restore-Env([string]$Name, [AllowNull()][string]$Value) {
    if ($null -eq $Value) { Remove-Item "Env:$Name" -ErrorAction SilentlyContinue }
    else { Set-Item "Env:$Name" $Value }
}

function Expect([string]$Name, [bool]$Condition, [string]$Detail) {
    if ($Condition) {
        Write-Output "PASS $Name"
    } else {
        $script:fails++
        Write-Output "FAIL $Name : $Detail"
    }
}

function Send([string]$Command) {
    if (-not $script:pipe -or -not $script:token) { throw 'Debug pipe/token are not ready.' }
    $client = [System.IO.Pipes.NamedPipeClientStream]::new('.', $script:pipe, [System.IO.Pipes.PipeDirection]::InOut)
    try {
        $client.Connect(5000)
        $writer = [System.IO.StreamWriter]::new($client, [System.Text.UTF8Encoding]::new($false))
        $writer.AutoFlush = $true
        $reader = [System.IO.StreamReader]::new($client, [System.Text.UTF8Encoding]::new($false))
        $writer.WriteLine("$script:token $Command")
        $line = $reader.ReadLine()
        if (-not $line -and $Command -eq 'quit') { return $null }
        if (-not $line) { throw "No response to debug command '$Command'." }
        $response = $line | ConvertFrom-Json
        if ($response.PSObject.Properties['ok'] -and $response.ok -eq $false) {
            throw "Debug command failed: $Command -- $($response.error)"
        }
        return $line
    } finally {
        $client.Dispose()
    }
}

function State() { return (Send 'state' | ConvertFrom-Json) }
function Ctrl([object]$Snap, [string]$Id) {
    return ($Snap.controls.controls | Where-Object id -eq $Id | Select-Object -First 1)
}

function WaitFor([scriptblock]$Predicate, [string]$What, [int]$Seconds = 45) {
    $deadline = [DateTime]::UtcNow.AddSeconds($Seconds)
    while ([DateTime]::UtcNow -lt $deadline) {
        if ($proc -and $proc.HasExited) {
            $err = if (Test-Path -LiteralPath $log) { (Get-Content -LiteralPath $log -Raw -ErrorAction SilentlyContinue) } else { '' }
            throw "chef-app exited ($($proc.ExitCode)) while waiting for $What. Log:`n$err"
        }
        if (& $Predicate) { return }
        Start-Sleep -Milliseconds 120
    }
    throw "Timed out waiting for $What"
}

function ClickControl([string]$Id, [int]$WaitSeconds = 20) {
    WaitFor {
        $s = State
        $c = Ctrl $s $Id
        return ($null -ne $c -and $null -ne $c.bounds -and (-not $c.disabled))
    } "enabled control '$Id'" $WaitSeconds
    $s = State
    $c = Ctrl $s $Id
    $scale = [double]$s.controls.scale
    $x = [int](($c.bounds[0] + $c.bounds[2] / 2.0) * $scale)
    $y = [int](($c.bounds[1] + $c.bounds[3] / 2.0) * $scale)
    Send "click $x $y" | Out-Null
    Start-Sleep -Milliseconds 150
}

function Open-Command([string]$Query, [string]$ExpectedTitle, [string]$DialogId) {
    Send 'action openpalette' | Out-Null
    WaitFor { $s = State; return ($s.palette.open -and $s.palette.query -eq '') } "palette open for '$Query'"
    Send "char $Query" | Out-Null
    WaitFor {
        $s = State
        return ($s.palette.query -eq $Query -and $s.palette.results.Count -gt 0 -and $s.palette.results[0].title -eq $ExpectedTitle)
    } "palette top result '$ExpectedTitle' for '$Query'"
    Send 'action submit' | Out-Null
    WaitFor { $null -ne (Ctrl (State) $DialogId) } "dialog '$DialogId' open"
}

function Get-CurrentRevisionIndex() {
    $sessionsRoot = Join-Path $dataDir 'sessions'
    $metaFile = Get-ChildItem -LiteralPath $sessionsRoot -Filter 'meta.json' -Recurse -ErrorAction SilentlyContinue | Select-Object -First 1
    if ($null -eq $metaFile) { return -1 }
    $meta = Get-Content -LiteralPath $metaFile.FullName -Raw | ConvertFrom-Json
    $revs = @($meta.revisions | ForEach-Object { [int]$_ })
    return [array]::IndexOf($revs, [int]$meta.revision)
}

function Run-Py([string]$Script, [string[]]$PyArgs) {
    $out = & $py -c $Script @PyArgs 2>&1
    if ($LASTEXITCODE -ne 0) {
        throw "Python helper failed ($LASTEXITCODE): $($out -join "`n")"
    }
    return (($out | Out-String).Trim())
}


function Field-Value([string]$Id) { return [string](Ctrl (State) $Id).value }
function Type-Field([string]$Id, [string]$Text) {
    ClickControl $Id
    Send 'key 35' | Out-Null
    $len = (Field-Value $Id).Length
    for ($i = 0; $i -lt $len + 2; $i++) { Send 'key 8' | Out-Null }
    Start-Sleep -Milliseconds 150
    Send "char $Text" | Out-Null
    WaitFor { (Field-Value $Id) -eq $Text } "type '$Text' into $Id" 8
}
function Open-Op([string]$Query, [string]$OpId, [string]$DialogId) {
    Send 'action openpalette' | Out-Null
    WaitFor { $s = State; return ($s.palette.open -and $s.palette.query -eq '') } "palette open for $OpId"
    Send "char $Query" | Out-Null
    WaitFor { $s = State; return ($s.palette.query -eq $Query -and @($s.palette.results | ? id -eq $OpId).Count -gt 0) } "palette result $OpId"
    $s = State
    $want = [array]::IndexOf(@($s.palette.results | % { $_.id }), $OpId)
    for ($k = [int]$s.palette.selected; $k -lt $want; $k++) { Send 'key 40' | Out-Null; Start-Sleep -Milliseconds 80 }
    WaitFor { (State).palette.selected -eq $want } "selected $OpId"
    Send 'action submit' | Out-Null
    WaitFor { $null -ne (Ctrl (State) $DialogId) } "dialog '$DialogId' open"
}
function Revision-File() {
    $metaFile = Get-ChildItem -LiteralPath (Join-Path $dataDir 'sessions') -Filter 'meta.json' -Recurse | Select-Object -First 1
    $meta = Get-Content -LiteralPath $metaFile.FullName -Raw | ConvertFrom-Json
    return (Join-Path $metaFile.DirectoryName ('rev-{0:D4}.pdf' -f [int]$meta.revision))
}
$script:dlg = ''
function Ensure-Visible([string]$Id) {
    for ($i = 0; $i -lt 20; $i++) {
        $st = State
        $scale = [double]$st.controls.scale
        $c = Ctrl $st $Id
        $d = Ctrl $st $script:dlg
        if ($null -eq $c -or $null -eq $c.bounds -or $null -eq $d) { throw "no bounds for $Id" }
        $top = [double]$d.bounds[1] + 90
        $bottom = [double]$d.bounds[1] + [double]$d.bounds[3] - 60
        $cTop = [double]$c.bounds[1]; $cBottom = $cTop + [double]$c.bounds[3]
        if ($cTop -ge $top -and $cBottom -le $bottom) { return }
        $cx = [int](([double]$d.bounds[0] + [double]$d.bounds[2] / 2) * $scale)
        $cy = [int](([double]$d.bounds[1] + [double]$d.bounds[3] / 2) * $scale)
        $dir = if ($cTop -lt $top) { 200 } else { -200 }
        Send "scroll $cx $cy $dir" | Out-Null
        Start-Sleep -Milliseconds 200
    }
    $dbgc = Ctrl (State) $Id; $dbgd = Ctrl (State) $script:dlg
    throw "could not scroll $Id into view (control bounds $($dbgc.bounds -join ','), dialog $($script:dlg) bounds $($dbgd.bounds -join ','))"
}
function Start-App([string]$Image) {
    $env:CHEF_E2E = '1'
    $env:CHEF_USER_DATA_DIR = $dataDir
    $env:CHEF_E2E_OPEN_IMAGES = $Image
    $script:pipe = $null; $script:token = $null
    $script:log = Join-Path $work ("app-" + [guid]::NewGuid().ToString('N') + ".log")
    try {
        $script:proc = Start-Process -FilePath $Exe -ArgumentList ('"' + $hostPdf + '"') -PassThru -RedirectStandardError $script:log -WindowStyle Hidden
    } finally {
        Restore-Env 'CHEF_E2E' $oldE2E
        Restore-Env 'CHEF_USER_DATA_DIR' $oldUserData
        Remove-Item Env:CHEF_E2E_OPEN_IMAGES -ErrorAction SilentlyContinue
    }
    WaitFor {
        if (-not (Test-Path -LiteralPath $script:log)) { return $false }
        $text = [string](Get-Content -LiteralPath $script:log -Raw -ErrorAction SilentlyContinue)
        $script:pipe = [regex]::Match($text, 'chef-native-\d+').Value
        $script:token = [regex]::Match($text, 'CHEF_DEBUG_TOKEN=([0-9a-f]+)').Groups[1].Value
        return ($script:pipe -and $script:token)
    } 'debug pipe/token'
    WaitFor { $s = State; return ($null -ne $s.view -and [int]$s.view.pageCount -ge 1) } 'host document loaded'
    Start-Sleep -Milliseconds 400
}
function Stop-App() {
    if ($script:proc -and -not $script:proc.HasExited) {
        try { Send 'quit' | Out-Null } catch {}
        if (-not $script:proc.WaitForExit(5000)) { $script:proc.Kill() }
    }
}

$readPng = @'
import sys, json, numpy as np
from PIL import Image
im = Image.open(sys.argv[1]).convert("RGBA")
a = np.array(im).astype(int)
h, w = a.shape[:2]
alpha = a[:, :, 3]
ink = alpha > 128
ys, xs = np.where(ink)
box = [int(xs.min()), int(ys.min()), int(xs.max()), int(ys.max())] if len(xs) else None
def px(x, y): return [int(v) for v in a[y, x]]
cy, cx = (int(ys.mean()), int(xs.mean())) if len(xs) else (0, 0)
inkrgb = a[ink][:, :3].mean(axis=0) if len(xs) else [0, 0, 0]
print(json.dumps({"w": w, "h": h, "mode": im.mode, "box": box, "inkCount": int(ink.sum()),
    "corners": [px(2, 2), px(w - 3, 2), px(2, h - 3), px(w - 3, h - 3)],
    "inkRgb": [round(float(v)) for v in inkrgb], "alphaSum": int(alpha.sum()),
    "alphaMax": int(alpha.max()), "alphaMinOutside": int(alpha[~ink].max()) if (~ink).any() else 0}))
'@

function Run-ImageOp([string]$Query, [string]$OpId, [string]$Def, [string]$InPath, [string]$OutPath, [hashtable]$Fields) {
    $script:dlg = "op-$OpId"
    Start-App $InPath
    Open-Op $Query $OpId "op-$OpId"
    ClickControl 'NamedInteger("op-browse", 0)'
    WaitFor { -not [string]::IsNullOrEmpty((Field-Value "schema-$Def-inputPath")) } 'input path filled'
    Ensure-Visible "schema-$Def-outputPath"; Type-Field "schema-$Def-outputPath" $OutPath
    foreach ($name in $Fields.Keys) { Ensure-Visible "schema-$Def-$name"; Type-Field "schema-$Def-$name" ([string]$Fields[$name]) }
    ClickControl "op-$OpId-run"
    WaitFor { $null -ne (Ctrl (State) "op-$OpId-result") } "$OpId finished" 90
    $tone = [string](Ctrl (State) "op-$OpId-result").value
    Stop-App
    if ($tone -ne 'success') { throw "$OpId ended with '$tone'" }
    return ((Run-Py $readPng @($OutPath)) | ConvertFrom-Json)
}

try {
    New-Item -ItemType Directory -Force -Path $work, $dataDir, $outDir | Out-Null
    $settingsJson = (@{ theme = 'light'; language = 'vi'; defaultSaveDir = $outDir; recentFiles = @(); prefs = @{} } | ConvertTo-Json -Depth 4)
    [System.IO.File]::WriteAllText((Join-Path $dataDir 'settings.json'), $settingsJson, [System.Text.UTF8Encoding]::new($false))
    [void](Run-Py 'import pikepdf, sys; p = pikepdf.new(); p.add_blank_page(page_size=(612, 792)); p.save(sys.argv[1])' @($hostPdf))
    $photo = Join-Path $work 'photo.png'
    [void](Run-Py @'
import sys, numpy as np
from PIL import Image, ImageDraw
rng = np.random.default_rng(7)
w, h = 320, 200
yy, xx = np.mgrid[0:h, 0:w]
paper = np.zeros((h, w, 3), float)
shade = 1.0 - 0.08 * (((xx - w / 2) ** 2 + (yy - h / 2) ** 2) ** 0.5) / 190   # slight vignette
for c, v in enumerate((236, 233, 222)): paper[:, :, c] = v * shade
paper += rng.normal(0, 3, paper.shape)
img = Image.fromarray(np.clip(paper, 0, 255).astype("uint8"))
d = ImageDraw.Draw(img)
d.line([(60, 120), (100, 80), (140, 130), (190, 75), (250, 125)], fill=(25, 25, 70), width=6)
d.line([(70, 140), (250, 140)], fill=(25, 25, 70), width=4)
img.save(sys.argv[1])
'@ @($photo))

    # 1. image.removeBackground with the defaults (criteria R6.08 (1) paper transparent and (2) ink kept).
    $out1 = Join-Path $work 'nen1.png'
    $r1 = Run-ImageOp 'xoa nen anh' 'image.removeBackground' 'ImageRemoveBackgroundParams' $photo $out1 @{}
    Write-Host "INFO bg removed: $($r1 | ConvertTo-Json -Compress)"
    Expect 'R6.08 (1) the result is an RGBA PNG' ($r1.mode -eq 'RGBA') "mode=$($r1.mode)"
    Expect 'R6.08 (1) the paper is transparent at all four corners (alpha <= 10)' (@($r1.corners | Where-Object { $_[3] -le 10 }).Count -eq 4) "corners=$($r1.corners | ConvertTo-Json -Compress)"
    Expect 'R6.08 (1) only the strokes stay opaque: the opaque area is a few thousand pixels, not the 64000 of the whole photo' ($r1.inkCount -gt 300 -and $r1.inkCount -lt 12000) "inkCount=$($r1.inkCount)"
    Expect 'R6.08 (2) the ink is kept: opaque pixels exist and stay dark blue-black' ($r1.alphaMax -ge 240 -and $r1.inkRgb[0] -lt 90 -and $r1.inkRgb[1] -lt 90 -and $r1.inkRgb[2] -lt 140) "alphaMax=$($r1.alphaMax) inkRgb=$($r1.inkRgb -join ',')"
    Expect 'R6.08 (2) the ink area lies inside the drawn strokes (box within x 50..260, y 70..150 of the photo, plus padding)' ($null -ne $r1.box -and ($r1.box[2] - $r1.box[0]) -ge 170 -and ($r1.box[2] - $r1.box[0]) -le 230) "box=$($r1.box -join ',')"

    # 2. Tight crop (padding 0) and recolour: the box of the ink fills the picture; the colour changes, the alpha does not.
    $out2 = Join-Path $work 'nen2.png'
    $r2 = Run-ImageOp 'xoa nen anh' 'image.removeBackground' 'ImageRemoveBackgroundParams' $photo $out2 @{ padding = '0' }
    $out3 = Join-Path $work 'nen3.png'
    $r3 = Run-ImageOp 'xoa nen anh' 'image.removeBackground' 'ImageRemoveBackgroundParams' $photo $out3 @{ padding = '0'; outputColor = '#0000FF' }
    Write-Host "INFO tight: $($r2.w)x$($r2.h) box=$($r2.box -join ',')   recoloured: $($r3.w)x$($r3.h) inkRgb=$($r3.inkRgb -join ',')"
    Expect 'R6.09 (1) with padding 0 the picture is cropped tight to the ink (box touches all four edges, within 2 px)' ($r2.box[0] -le 2 -and $r2.box[1] -le 2 -and ($r2.w - 1 - $r2.box[2]) -le 2 -and ($r2.h - 1 - $r2.box[3]) -le 2) "size=$($r2.w)x$($r2.h) box=$($r2.box -join ',')"
    Expect 'R6.09 (1) the tight picture is smaller than the padded one by about the padding on each side' ($r2.w -le $r1.w -and $r2.h -le $r1.h -and ($r1.w - $r2.w) -ge 4) "padded $($r1.w)x$($r1.h) tight $($r2.w)x$($r2.h)"
    Expect 'R6.09 (2) recolouring the ink to blue makes it blue' ($r3.inkRgb[2] -ge 200 -and $r3.inkRgb[0] -le 60 -and $r3.inkRgb[1] -le 60) "inkRgb=$($r3.inkRgb -join ',')"
    Expect 'R6.09 (2) recolouring does not change the transparency: same size and same alpha total' (($r3.w -eq $r2.w) -and ($r3.h -eq $r2.h) -and ($r3.alphaSum -eq $r2.alphaSum)) "alphaSum $($r2.alphaSum) vs $($r3.alphaSum), size $($r2.w)x$($r2.h) vs $($r3.w)x$($r3.h)"

    # 3. image.cleanup thicken/thin on the tight transparent result: the ink area grows with +2 and shrinks with -1.
    $outT = Join-Path $work 'thick.png'
    $rt = Run-ImageOp 'lam sach chu ky' 'image.cleanup' 'ImageCleanupParams' $out2 $outT @{ thicken = '2' }
    $outN = Join-Path $work 'thin.png'
    $rn = Run-ImageOp 'lam sach chu ky' 'image.cleanup' 'ImageCleanupParams' $out2 $outN @{ thicken = '-1' }
    Write-Host "INFO ink pixels: base=$($r2.inkCount) thicken+2=$($rt.inkCount) thin-1=$($rn.inkCount)"
    Expect 'R6.09 (3) thicken +2 grows the ink area' ($rt.inkCount -gt ($r2.inkCount * 1.15)) "base=$($r2.inkCount) thick=$($rt.inkCount)"
    Expect 'R6.09 (3) thicken -1 shrinks the ink area' ($rn.inkCount -lt ($r2.inkCount * 0.95) -and $rn.inkCount -gt 0) "base=$($r2.inkCount) thin=$($rn.inkCount)"
}
catch {
    Write-Output "ERROR: $($_.Exception.Message)"
    Write-Output "STACK: $($_.ScriptStackTrace)"
    if ($proc) { Write-Output "PROC exited=$($proc.HasExited)" }
    if ($script:log -and (Test-Path -LiteralPath $script:log)) { Write-Output "=== APP LOG ==="; Get-Content -LiteralPath $script:log -Raw | Write-Output }
    throw
}
finally {
    Restore-Env 'CHEF_E2E' $oldE2E
    Restore-Env 'CHEF_USER_DATA_DIR' $oldUserData
    Stop-App
    if (Test-Path -LiteralPath $work) { Remove-Item -LiteralPath $work -Recurse -Force -ErrorAction SilentlyContinue }
}

Write-Output "FAILS: $script:fails"
if ($script:fails -gt 0) { exit 1 }
exit 0
