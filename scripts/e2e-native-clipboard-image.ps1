#requires -Version 7.0
<#
.SYNOPSIS
  R5.14 E2E: "Dán ảnh" in the Images to PDF dialog. The clipboard is replaced by the E2E-only variable
  CHEF_E2E_CLIPBOARD_IMAGE (a PNG path, or "none"), so the real clipboard of the machine is never written.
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

function Launch([string]$ClipValue) {
    $script:pipe = $null; $script:token = $null
    $script:log = Join-Path $work ("app-" + [guid]::NewGuid().ToString('N') + ".log")
    $env:CHEF_E2E = '1'
    $env:CHEF_USER_DATA_DIR = $dataDir
    $env:CHEF_E2E_CLIPBOARD_IMAGE = $ClipValue
    $env:CHEF_E2E_SAVE_PDF = $outPdf
    try {
        $script:proc = Start-Process -FilePath $Exe -ArgumentList ('"' + $samplePdf + '"') -PassThru -RedirectStandardError $script:log -WindowStyle Hidden
    } finally {
        Restore-Env 'CHEF_E2E' $oldE2E
        Restore-Env 'CHEF_USER_DATA_DIR' $oldUserData
        Remove-Item Env:CHEF_E2E_CLIPBOARD_IMAGE -ErrorAction SilentlyContinue
        Remove-Item Env:CHEF_E2E_SAVE_PDF -ErrorAction SilentlyContinue
    }
    WaitFor {
        if (-not (Test-Path -LiteralPath $script:log)) { return $false }
        $text = [string](Get-Content -LiteralPath $script:log -Raw -ErrorAction SilentlyContinue)
        $script:pipe = [regex]::Match($text, 'chef-native-\d+').Value
        $script:token = [regex]::Match($text, 'CHEF_DEBUG_TOKEN=([0-9a-f]+)').Groups[1].Value
        return ($script:pipe -and $script:token)
    } 'debug pipe/token'
    WaitFor { $st = State; return ($null -ne $st.view -and [int]$st.view.pageCount -eq 1) } 'sample.pdf loaded'
}
function Quit-App() {
    if ($script:proc -and -not $script:proc.HasExited) {
        try { Send 'quit' | Out-Null } catch {}
        if (-not $script:proc.WaitForExit(5000)) { $script:proc.Kill() }
    }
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
    # The "clipboard" picture: 300 x 200 px (landscape), red left half and blue right half.
    [void](Run-Py @'
from PIL import Image
import sys
im = Image.new("RGB", (300, 200), (0, 0, 255))
im.paste((255, 0, 0), (0, 0, 150, 200))
im.save(sys.argv[1], "PNG")
'@ @($imgA))

    # 1. A picture "on the clipboard": paste, convert, one landscape A4 page carrying the picture.
    Launch $imgA
    Open-Command 'image to pdf' 'Ảnh → PDF' 'op-convert.imagesToPdf'
    ClickControl 'NamedInteger("op-paste", 0)'
    WaitFor { $null -ne (Ctrl (State) 'schema-file-down-images-0') -or $null -ne (Ctrl (State) 'schema-file-remove-images-0') } 'pasted image listed' 20
    Expect 'R5.14 (1) the pasted picture shows up in the list' ($null -ne (Ctrl (State) 'schema-file-remove-images-0')) 'no list entry'
    ClickControl 'NamedInteger("op-browse", 1)'
    Start-Sleep -Milliseconds 300
    ClickControl 'op-convert.imagesToPdf-run'
    WaitFor { Test-Path -LiteralPath $outPdf } 'clipboard-out.pdf written' 60
    Start-Sleep -Milliseconds 500
    $r = (Run-Py @'
import sys, json, numpy as np, pypdfium2 as pdfium, pikepdf
with pikepdf.open(sys.argv[1]) as p:
    n = len(p.pages)
page = pdfium.PdfDocument(sys.argv[1])[0]
w, h = page.get_size()
sc = 2
img = np.array(page.render(scale=sc).to_pil().convert("RGB")).astype(int)
ys, xs = np.where(img.sum(axis=2) < 740)
x0, x1, y0, y1 = xs.min(), xs.max(), ys.min(), ys.max()
cy = int((y0 + y1) / 2)
def px(x): return [int(v) for v in img[cy, x]]
print(json.dumps({"pages": n, "w": round(w, 1), "h": round(h, 1),
    "picW": round((x1 - x0 + 1) / sc, 1), "picH": round((y1 - y0 + 1) / sc, 1),
    "left": px(int(x0 + (x1 - x0) * 0.25)), "right": px(int(x0 + (x1 - x0) * 0.75))}))
'@ @($outPdf)) | ConvertFrom-Json
    Write-Host "INFO converted: $($r | ConvertTo-Json -Compress)"
    Expect 'R5.14 (1) the output is a one-page PDF' ($r.pages -eq 1) "pages=$($r.pages)"
    Expect 'R5.14 (1) the page is A4 landscape (auto orientation for the 3:2 picture)' (([math]::Abs($r.w - 841.9) -le 1.5) -and ([math]::Abs($r.h - 595.3) -le 1.5)) "page $($r.w) x $($r.h)"
    Expect 'R5.14 (1) the picture keeps its 3:2 shape on the page (width/height 1.5 within 2 %)' ([math]::Abs(($r.picW / $r.picH) - 1.5) -le 0.03) "pic $($r.picW) x $($r.picH)"
    Expect 'R5.14 (1) the pixels are the clipboard picture: red left, blue right' (($r.left[0] -gt 200 -and $r.left[2] -lt 60) -and ($r.right[2] -gt 200 -and $r.right[0] -lt 60)) "left $($r.left -join ',') right $($r.right -join ',')"
    Quit-App

    # 2. Nothing on the clipboard: a clear message and no file in the list.
    Remove-Item -LiteralPath $outPdf -Force -ErrorAction SilentlyContinue
    Launch 'none'
    Open-Command 'image to pdf' 'Ảnh → PDF' 'op-convert.imagesToPdf'
    ClickControl 'NamedInteger("op-paste", 0)'
    WaitFor { $null -ne (Ctrl (State) 'op-convert.imagesToPdf-result-detail') } 'message shown' 20
    $detail = [string](Ctrl (State) 'op-convert.imagesToPdf-result-detail').value
    Expect 'R5.14 (2) without a picture the dialog says so, in Vietnamese' ($detail -eq 'Clipboard không có ảnh.') "detail='$detail'"
    Expect 'R5.14 (2) nothing was added to the list' ($null -eq (Ctrl (State) 'schema-file-remove-images-0')) 'list entry exists'
    Quit-App
}
catch {
    Write-Output "ERROR: $($_.Exception.Message)"
    Write-Output "STACK: $($_.ScriptStackTrace)"
    if ($script:log -and (Test-Path -LiteralPath $script:log)) { Write-Output "=== APP LOG ==="; Get-Content -LiteralPath $script:log -Raw | Write-Output }
    throw
}
finally {
    Restore-Env 'CHEF_E2E' $oldE2E
    Restore-Env 'CHEF_USER_DATA_DIR' $oldUserData
    if ($script:proc -and -not $script:proc.HasExited) { Stop-Process -Id $script:proc.Id -Force -ErrorAction SilentlyContinue }
    if (Test-Path -LiteralPath $work) { Remove-Item -LiteralPath $work -Recurse -Force -ErrorAction SilentlyContinue }
}

Write-Output "FAILS: $script:fails"
if ($script:fails -gt 0) { exit 1 }
exit 0
