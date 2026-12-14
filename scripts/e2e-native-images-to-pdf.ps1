#requires -Version 7.0
<#
.SYNOPSIS
  Windows E2E for convert.imagesToPdf page size, margins, orientation and EXIF rotation (R5.13 criteria 2 and 3).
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

$work = Join-Path $env:TEMP ('chef-native-img2pdf-' + [guid]::NewGuid().ToString('N'))
$dataDir = Join-Path $work 'userdata'
$outDir = Join-Path $work 'out'
$log = Join-Path $work 'app.log'
$samplePdf = Join-Path $work 'sample.pdf'
$extractedTxt = Join-Path $work 'sample.txt'
$imgA = Join-Path $work 'exif.jpg'
$imgB = Join-Path $work 'wide.png'
$outPdf = Join-Path $work 'images-out.pdf'
$oldOpenImages = $env:CHEF_E2E_OPEN_IMAGES
$oldSavePdf = $env:CHEF_E2E_SAVE_PDF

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

try {
    New-Item -ItemType Directory -Force -Path $work, $dataDir, $outDir | Out-Null
    $settingsJson = (@{ theme = 'light'; language = 'vi'; defaultSaveDir = $outDir; recentFiles = @(); prefs = @{} } | ConvertTo-Json -Depth 4)
    [System.IO.File]::WriteAllText((Join-Path $dataDir 'settings.json'), $settingsJson, [System.Text.UTF8Encoding]::new($false))

    [void](Run-Py @'
import pikepdf, sys
pdf = pikepdf.new()
pdf.add_blank_page(page_size=(612, 792))
pdf.save(sys.argv[1])
'@ @($samplePdf))
    # exif.jpg: pixels 200x100 (landscape), red left half and blue right half, EXIF Orientation=6 (rotate 90 CW to display):
    # shown it is a 100x200 portrait image with the red half on TOP.  wide.png: plain 200x100, red left, blue right.
    [void](Run-Py @'
from PIL import Image
import sys
im = Image.new("RGB", (200, 100), (0, 0, 255))
im.paste((255, 0, 0), (0, 0, 100, 100))
exif = Image.Exif(); exif[0x0112] = 6
im.save(sys.argv[1], "JPEG", quality=95, exif=exif)
im.save(sys.argv[2], "PNG")
'@ @($imgA, $imgB))

    $env:CHEF_E2E = '1'
    $env:CHEF_USER_DATA_DIR = $dataDir
    $env:CHEF_E2E_OPEN_IMAGES = "$imgA;$imgB"
    $env:CHEF_E2E_SAVE_PDF = $outPdf
    try {
        $proc = Start-Process -FilePath $Exe -ArgumentList ('"' + $samplePdf + '"') -PassThru -RedirectStandardError $log -WindowStyle Hidden
    } finally {
        Restore-Env 'CHEF_E2E' $oldE2E
        Restore-Env 'CHEF_USER_DATA_DIR' $oldUserData
        Restore-Env 'CHEF_E2E_OPEN_IMAGES' $oldOpenImages
        Restore-Env 'CHEF_E2E_SAVE_PDF' $oldSavePdf
    }
    WaitFor {
        if (-not (Test-Path -LiteralPath $log)) { return $false }
        $text = [string](Get-Content -LiteralPath $log -Raw -ErrorAction SilentlyContinue)
        $script:pipe = [regex]::Match($text, 'chef-native-\d+').Value
        $script:token = [regex]::Match($text, 'CHEF_DEBUG_TOKEN=([0-9a-f]+)').Groups[1].Value
        return ($script:pipe -and $script:token)
    } 'debug pipe/token'
    WaitFor { $s = State; return ($null -ne $s.view -and [int]$s.view.pageCount -eq 1) } 'sample.pdf loaded'

    function Browse-Images([int]$Index = 0) {
        $s = State
        $browse = $s.controls.controls | Where-Object { $_.id -like "*op-browse*, $Index)" } | Select-Object -First 1
        if ($null -eq $browse) { throw "no browse control. controls: $(($s.controls.controls | % { $_.id }) -join ', ')" }
        ClickControl $browse.id
    }

    # Reads the output: per page size in points, /Rotate, and from the RENDERED page the bounding box of the picture and
    # the colour a little inside its top and bottom thirds (red/blue marks which way the image faces).
    $readOut = @'
import sys, json, numpy as np, pypdfium2 as pdfium, pikepdf, warnings
warnings.simplefilter("ignore")
with pikepdf.Pdf.open(sys.argv[1]) as p:
    sizes = [[round(float(pg.MediaBox[2]) - float(pg.MediaBox[0]), 1), round(float(pg.MediaBox[3]) - float(pg.MediaBox[1]), 1), int(pg.get("/Rotate", 0))] for pg in p.pages]
doc = pdfium.PdfDocument(sys.argv[1])
out = []
for i in range(len(doc)):
    page = doc[i]
    w, h = page.get_size()
    sc = 2
    img = np.array(page.render(scale=sc).to_pil().convert("RGB")).astype(int)
    non_white = (img.sum(axis=2) < 740)
    ys, xs = np.where(non_white)
    if len(xs) == 0:
        out.append({"found": False}); continue
    x0, x1, y0, y1 = xs.min(), xs.max(), ys.min(), ys.max()
    def avg(yy, xx):
        px = img[yy - 3:yy + 4, xx - 3:xx + 4].reshape(-1, 3).mean(axis=0)
        return [int(v) for v in px]
    cx = int((x0 + x1) / 2)
    cy = int((y0 + y1) / 2)
    out.append({"found": True, "w": w, "h": h,
        "left": round(x0 / sc, 1), "top": round(y0 / sc, 1), "right": round((img.shape[1] - 1 - x1) / sc, 1), "bottom": round((img.shape[0] - 1 - y1) / sc, 1),
        "topColor": avg(int(y0 + (y1 - y0) * 0.25), cx), "bottomColor": avg(int(y0 + (y1 - y0) * 0.75), cx),
        "leftColor": avg(cy, int(x0 + (x1 - x0) * 0.25)), "rightColor": avg(cy, int(x0 + (x1 - x0) * 0.75))})
print(json.dumps({"sizes": sizes, "pages": out}))
'@
    function Run-Images([string[]]$SetFields = @(), [int]$PageSizeDowns = 0) {
        Remove-Item -LiteralPath $outPdf -Force -ErrorAction SilentlyContinue
        Open-Command 'image to pdf' 'Ảnh → PDF' 'op-convert.imagesToPdf'
        Browse-Images
        WaitFor { $null -ne (Ctrl (State) 'schema-file-down-images-1') } 'both images listed'
        Browse-Images 1
        if ($PageSizeDowns -gt 0) {
            $id = 'schema-ConvertImagesToPdfParams-pageSize'
            ClickControl $id
            Start-Sleep -Milliseconds 150
            for ($k = 0; $k -lt $PageSizeDowns; $k++) { Send 'key 40' | Out-Null; Start-Sleep -Milliseconds 100 }
            Send 'key 13' | Out-Null
            Start-Sleep -Milliseconds 200
        }
        foreach ($pair in $SetFields) {
            $name, $text = $pair -split '=', 2
            $id = "schema-ConvertImagesToPdfParams-$name"
            ClickControl $id
            $len = ([string](Ctrl (State) $id).value).Length
            Send 'key 35' | Out-Null
            for ($k = 0; $k -lt $len; $k++) { Send 'key 8' | Out-Null }
            Send "char $text" | Out-Null
            Start-Sleep -Milliseconds 250
        }
        ClickControl 'op-convert.imagesToPdf-run'
        WaitFor { Test-Path -LiteralPath $outPdf } 'images-out.pdf written' 60
        Start-Sleep -Milliseconds 500
        ClickControl 'op-convert.imagesToPdf-close'
        WaitFor { $null -eq (Ctrl (State) 'op-convert.imagesToPdf') } 'dialog closed'
        return ((Run-Py $readOut @($outPdf)) | ConvertFrom-Json)
    }
    function Near([double]$a, [double]$b, [double]$tol = 2.5) { return ([math]::Abs($a - $b) -le $tol) }
    function IsRed($c) { return ($c[0] -gt 200 -and $c[1] -lt 60 -and $c[2] -lt 60) }
    function IsBlue($c) { return ($c[2] -gt 200 -and $c[0] -lt 60 -and $c[1] -lt 60) }
    $mm = 72.0 / 25.4

    # 1. Defaults: A4, 10 mm margin, orientation auto.
    $r = Run-Images
    Write-Output "INFO defaults: $($r | ConvertTo-Json -Compress -Depth 5)"
    Expect 'R5.13 (1) one page per image' (@($r.sizes).Count -eq 2) "pages=$(@($r.sizes).Count)"
    $p1 = $r.pages[0]; $p2 = $r.pages[1]
    Expect 'R5.13 (3) A4 page size (595 x 842 pt) for the portrait image' ((Near $p1.w 595.3 1.5) -and (Near $p1.h 841.9 1.5)) "page1 $($p1.w) x $($p1.h)"
    Expect 'R5.13 (3) auto orientation: landscape page for the landscape image' ((Near $p2.w 841.9 1.5) -and (Near $p2.h 595.3 1.5)) "page2 $($p2.w) x $($p2.h)"
    # Image fits inside the margin on the limiting side: the exif image is tall so top/bottom touch the 10 mm margin; the wide one touches left/right.
    Expect 'R5.13 (3) 10 mm margin: tall image touches top and bottom at 10 mm' ((Near $p1.top (10 * $mm)) -and (Near $p1.bottom (10 * $mm))) "top $($p1.top) bottom $($p1.bottom) expected $([math]::Round(10 * $mm, 1))"
    Expect 'R5.13 (3) 10 mm margin: wide image touches left and right at 10 mm' ((Near $p2.left (10 * $mm)) -and (Near $p2.right (10 * $mm))) "left $($p2.left) right $($p2.right)"
    # EXIF rotation (criterion 2): shown portrait, red half on top and blue half below.
    Expect 'R5.13 (2) EXIF orientation 6 is applied: the page is portrait and the red half is on top, blue below' ((IsRed $p1.topColor) -and (IsBlue $p1.bottomColor)) "top $($p1.topColor -join ',') bottom $($p1.bottomColor -join ',')"
    Expect 'R5.13 (2) an image without EXIF keeps its pixels: red left, blue right' ((IsRed $p2.leftColor) -and (IsBlue $p2.rightColor)) "left $($p2.leftColor -join ',') right $($p2.rightColor -join ',')"

    # 2. Letter with a 20 mm margin: page size 612 x 792, the tall image keeps 20 mm top/bottom.
    $r = Run-Images @('marginMm=20') 1
    Write-Output "INFO letter 20mm: $($r | ConvertTo-Json -Compress -Depth 5)"
    $p1 = $r.pages[0]; $p2 = $r.pages[1]
    Expect 'R5.13 (3) Letter page size (612 x 792 pt)' ((Near $p1.w 612 1.5) -and (Near $p1.h 792 1.5)) "page1 $($p1.w) x $($p1.h)"
    Expect 'R5.13 (3) 20 mm margin: tall image touches top and bottom at 20 mm' ((Near $p1.top (20 * $mm)) -and (Near $p1.bottom (20 * $mm))) "top $($p1.top) bottom $($p1.bottom) expected $([math]::Round(20 * $mm, 1))"

    Send 'quit' | Out-Null
    [void]$proc.WaitForExit(5000)
}
catch {
    Write-Output "ERROR: $($_.Exception.Message)"
    Write-Output "STACK: $($_.ScriptStackTrace)"
    if ($proc) {
        Write-Output "PROC exited=$($proc.HasExited)"
        if (-not $proc.HasExited -and $script:pipe -and $script:token) {
            try {
                $dbg = State
                Write-Output ("PALETTE: " + ($dbg.palette | ConvertTo-Json -Compress))
                Write-Output ("CONTROLS: " + ((@($dbg.controls.controls | ForEach-Object { $_.id })) -join ', '))
            } catch {}
        }
    }
    if (Test-Path -LiteralPath $log) {
        Write-Output "=== APP LOG ==="
        Get-Content -LiteralPath $log -Raw -ErrorAction SilentlyContinue | Write-Output
    }
    throw
}
finally {
    Restore-Env 'CHEF_E2E' $oldE2E
    Restore-Env 'CHEF_USER_DATA_DIR' $oldUserData
    if ($proc -and -not $proc.HasExited) { Stop-Process -Id $proc.Id -Force -ErrorAction SilentlyContinue }
    if (Test-Path -LiteralPath $work) { Remove-Item -LiteralPath $work -Recurse -Force -ErrorAction SilentlyContinue }
}

Write-Output "FAILS: $script:fails"
if ($script:fails -gt 0) { exit 1 }
exit 0
