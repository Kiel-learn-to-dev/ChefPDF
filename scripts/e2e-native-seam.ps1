#requires -Version 7.0
<#
.SYNOPSIS
  Windows E2E for the cross-page seal (stamp.seam, R5.31): one seal image cut into equal strips, one strip flush against the
  right (or left) edge of each page, measured on the rendered pages.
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

$work = Join-Path $env:TEMP ('chef-native-seam-' + [guid]::NewGuid().ToString('N'))
$dataDir = Join-Path $work 'userdata'
$outDir = Join-Path $work 'out'
$log = Join-Path $work 'app.log'
$samplePdf = Join-Path $work 'sample.pdf'
$seal = Join-Path $work 'seal.png'
$oldOpenImages = $env:CHEF_E2E_OPEN_IMAGES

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

    $settingsJson = (@{
        theme = 'light'
        language = 'vi'
        defaultSaveDir = $outDir
        recentFiles = @()
        prefs = @{}
    } | ConvertTo-Json -Depth 4)
    [System.IO.File]::WriteAllText((Join-Path $dataDir 'settings.json'), $settingsJson, [System.Text.UTF8Encoding]::new($false))

    $mkSample = @'
import pikepdf, sys
from PIL import Image
pdf = pikepdf.new()
font = pdf.make_indirect(pikepdf.Dictionary(Type=pikepdf.Name.Font, Subtype=pikepdf.Name.Type1, BaseFont=pikepdf.Name.Helvetica))
for label in ["Body One", "Body Two", "Body Three", "Body Four"]:
    pdf.add_blank_page(page_size=(612, 792))
    pg = pdf.pages[-1]
    pg.Resources = pikepdf.Dictionary(Font=pikepdf.Dictionary(F1=font))
    pg.Contents = pdf.make_stream(f"BT /F1 24 Tf 72 400 Td ({label}) Tj ET".encode())
pdf.save(sys.argv[1])
# seal: 160 x 80 px, four vertical bands (red, green, blue, yellow) so every strip has its own colour
seal = Image.new("RGB", (160, 80))
for k, colour in enumerate([(255, 0, 0), (0, 200, 0), (0, 0, 255), (255, 220, 0)]):
    seal.paste(colour, (k * 40, 0, (k + 1) * 40, 80))
seal.save(sys.argv[2])
'@
    [void](Run-Py $mkSample @($samplePdf, $seal))

    $env:CHEF_E2E = '1'
    $env:CHEF_USER_DATA_DIR = $dataDir
    $env:CHEF_E2E_OPEN_IMAGES = $seal
    try {
        $proc = Start-Process -FilePath $Exe -ArgumentList ('"' + $samplePdf + '"') -PassThru -RedirectStandardError $log -WindowStyle Hidden
    } finally {
        Restore-Env 'CHEF_E2E' $oldE2E
        Restore-Env 'CHEF_USER_DATA_DIR' $oldUserData
        Restore-Env 'CHEF_E2E_OPEN_IMAGES' $oldOpenImages
    }

    WaitFor {
        if (-not (Test-Path -LiteralPath $log)) { return $false }
        $text = [string](Get-Content -LiteralPath $log -Raw -ErrorAction SilentlyContinue)
        $script:pipe = [regex]::Match($text, 'chef-native-\d+').Value
        $script:token = [regex]::Match($text, 'CHEF_DEBUG_TOKEN=([0-9a-f]+)').Groups[1].Value
        return ($script:pipe -and $script:token)
    } 'debug pipe/token'

    WaitFor {
        $s = State
        return ($null -ne $s.view -and [int]$s.view.pageCount -eq 4)
    } 'initial 3-page sample.pdf loaded'

    $dialogId = ''
    $prefix = ''

    function Ensure-Visible([string]$Id) {
        for ($i = 0; $i -lt 16; $i++) {
            $st = State
            $scale = [double]$st.controls.scale
            $c = Ctrl $st $Id
            $d = Ctrl $st $dialogId
            if ($null -eq $c -or $null -eq $c.bounds -or $null -eq $d) { throw "no bounds for $Id" }
            # Visible body of the dialog: skip the header (~90) and the footer (~110).
            $top = [double]$d.bounds[1] + 90
            $bottom = [double]$d.bounds[1] + [double]$d.bounds[3] - 110
            $cTop = [double]$c.bounds[1]; $cBottom = $cTop + [double]$c.bounds[3]
            if ($cTop -ge $top -and $cBottom -le $bottom) { return }
            $cx = [int](([double]$d.bounds[0] + [double]$d.bounds[2] / 2) * $scale)
            $cy = [int](([double]$d.bounds[1] + [double]$d.bounds[3] / 2) * $scale)
            $dir = if ($cTop -lt $top) { 200 } else { -200 }
            Send "scroll $cx $cy $dir" | Out-Null
            Start-Sleep -Milliseconds 200
        }
    }
    function Set-Field([string]$Name, [string]$Text) {
        $id = $prefix + $Name
        Ensure-Visible $id
        ClickControl $id
        # Empty the field: End, then one Backspace per character (select-all does not reach these fields).
        $len = ([string](Ctrl (State) $id).value).Length
        Send 'key 35' | Out-Null
        for ($k = 0; $k -lt $len; $k++) { Send 'key 8' | Out-Null }
        Send "char $Text" | Out-Null
        Start-Sleep -Milliseconds 300
        WaitFor { (Ctrl (State) $id).value -eq $Text } "field $Name = '$Text'"
    }

    # Applies overlay.pageNumbers with the given field values, returns the text bands of every page of the
    # new revision (bottom band, top band and the full text), then undoes the revision.
    $readPages = @'
import pypdfium2 as pdfium, sys, json, warnings
warnings.simplefilter("ignore")
doc = pdfium.PdfDocument(sys.argv[1])
out = []
for i in range(len(doc)):
    page = doc[i]
    w, h = page.get_size()
    tp = page.get_textpage()
    top = tp.get_text_bounded(0, h - 110, w, h).strip()
    bottom = tp.get_text_bounded(0, 0, w, 110).strip()
    xs = []
    for k in range(tp.count_chars()):
        l, b, r, t = tp.get_charbox(k)
        if b > h - 110 and r > l:
            xs.append((l, r))
    cx = round((min(x[0] for x in xs) + max(x[1] for x in xs)) / 2, 1) if xs else None
    out.append({"top": top, "bottom": bottom, "all": tp.get_text_range().strip(), "cx": cx, "w": w})
print(json.dumps(out, ensure_ascii=False))
'@
    # Render page $Index of the newest revision, rebuild the symbol and compare it with the reference encoder.
    function Latest-Pdf() {
        $metaFile = Get-ChildItem -LiteralPath (Join-Path $dataDir 'sessions') -Filter 'meta.json' -Recurse | Select-Object -First 1
        $meta = Get-Content -LiteralPath $metaFile.FullName -Raw | ConvertFrom-Json
        return (Join-Path $metaFile.DirectoryName ('rev-{0:D4}.pdf' -f [int]$meta.revision))
    }
    function Undo-To([int]$Rev0) {
        Send 'action undoedit' | Out-Null
        WaitFor { (Get-CurrentRevisionIndex) -eq $Rev0 } 'undone'
    }
    # Rendered strips: per page, the dark/coloured bounding box on the right and left edge and the colour at its centre.
    $readStrips = @'
import sys, json, numpy as np, pypdfium2 as pdfium, warnings
warnings.simplefilter("ignore")
doc = pdfium.PdfDocument(sys.argv[1])
out = []
for i in range(len(doc)):
    page = doc[i]
    w, h = page.get_size()
    sc = 4
    img = np.array(page.render(scale=sc).to_pil().convert("RGB")).astype(int)
    # coloured = a clearly saturated pixel (the body text is black/grey)
    sat = img.max(axis=2) - img.min(axis=2)
    ys, xs = np.where(sat > 120)
    if len(xs) == 0:
        out.append({"found": False}); continue
    x0, x1, y0, y1 = xs.min(), xs.max(), ys.min(), ys.max()
    cy = int((y0 + y1) / 2); cx = int((x0 + x1) / 2)
    c = img[cy - 2:cy + 3, cx - 2:cx + 3].reshape(-1, 3).mean(axis=0)
    out.append({"found": True, "pageW": round(w, 1), "pageH": round(h, 1),
        "left": round(x0 / sc, 1), "right": round((img.shape[1] - 1 - x1) / sc, 1), "width": round((x1 - x0 + 1) / sc, 1),
        "top": round(y0 / sc, 1), "bottom": round((img.shape[0] - 1 - y1) / sc, 1), "height": round((y1 - y0 + 1) / sc, 1),
        "color": [int(v) for v in c]})
print(json.dumps(out))
'@
    function Strips() { return @((Run-Py $readStrips @((Latest-Pdf))) | ConvertFrom-Json) }
    function Run-Seam([hashtable]$Fields) {
        $script:dialogId = 'op-stamp.seam'
        $script:prefix = 'schema-StampSeamParams-'
        $rev0 = [math]::Max(0, (Get-CurrentRevisionIndex))
        Open-Command 'dau giap lai' 'Dấu giáp lai' $script:dialogId
        $browse = (State).controls.controls | Where-Object { $_.id -like '*op-browse*, 0)' } | Select-Object -First 1
        if ($null -eq $browse) { throw 'no browse control for the seal image' }
        ClickControl $browse.id
        WaitFor { -not [string]::IsNullOrEmpty([string](Ctrl (State) ($script:prefix + 'path')).value) } 'seal path filled'
        foreach ($name in $Fields.Keys) { Set-Field $name ([string]$Fields[$name]) }
        ClickControl "$script:dialogId-run"
        WaitFor {
            $s = State
            $undo = Ctrl $s 'viewer-undo'
            return ($null -eq (Ctrl $s $script:dialogId) -and (Get-CurrentRevisionIndex) -gt $rev0 -and $null -ne $undo -and (-not $undo.disabled))
        } 'seam applied and reloaded' 60
        return $rev0
    }
    function Near([double]$a, [double]$b, [double]$tol = 2.0) { return ([math]::Abs($a - $b) -le $tol) }
    function Close-Color($c, $r, $g, $b) { return ([math]::Abs($c[0] - $r) -le 40 -and [math]::Abs($c[1] - $g) -le 40 -and [math]::Abs($c[2] - $b) -le 40) }
    $sealW = 160 * 0.75   # 120 pt: natural size at 96 dpi

    # 1. One set over four pages (criteria 1 and 2): the seal is cut into 4 strips of 30 pt, strip k on page k, flush right.
    $rev0 = Run-Seam ([ordered]@{ pages = '1-4' })
    $s = Strips
    Write-Output "INFO strips: $($s | ForEach-Object { 'w=' + $_.width + ' r=' + $_.right + ' c=' + ($_.color -join ',') })"
    $seamMsg = [string](State).message
    Write-Output "INFO viewer message: $seamMsg"
    Expect 'R5.31 (D103) after the run the viewer lists the strip of every page' (($seamMsg -match 'Trang 1: dải 1/4') -and ($seamMsg -match 'Trang 4: dải 4/4')) "message='$seamMsg'"
    Expect 'R5.31 every page carries a strip' (@($s | Where-Object { $_.found }).Count -eq 4) "found $(@($s | Where-Object { $_.found }).Count)"
    Expect 'R5.31 (1) strips sit flush against the right edge of every page' (@($s | Where-Object { -not $_.found -or $_.right -gt 1.5 }).Count -eq 0) "rights: $(@($s | ForEach-Object { $_.right }) -join ',')"
    Expect 'R5.31 (1)(2) four equal strips of a quarter of the seal (30 pt each)' (@($s | Where-Object { -not $_.found -or -not (Near $_.width ($sealW / 4)) }).Count -eq 0) "widths: $(@($s | ForEach-Object { $_.width }) -join ',') expected $($sealW / 4)"
    Expect 'R5.31 (1) the strips are at the same height on every page' ((@($s | ForEach-Object { $_.top } | Select-Object -Unique | Where-Object { $true }).Count -ge 1) -and (@($s | Where-Object { -not (Near $_.top $s[0].top 1.0) }).Count -eq 0)) "tops: $(@($s | ForEach-Object { $_.top }) -join ',')"
    Expect 'R5.31 (2) page k carries slice k: red, green, blue, yellow in page order' ((Close-Color $s[0].color 255 0 0) -and (Close-Color $s[1].color 0 200 0) -and (Close-Color $s[2].color 0 0 255) -and (Close-Color $s[3].color 255 220 0)) "colours: $(@($s | ForEach-Object { '(' + ($_.color -join ',') + ')' }) -join ' ')"
    Undo-To $rev0

    # 2. Two sets of two pages (groupSize 2): halves of 60 pt, restarting on page 3.
    $rev0 = Run-Seam ([ordered]@{ pages = '1-4'; groupSize = '2' })
    $s = Strips
    Write-Output "INFO sets of 2: $($s | ForEach-Object { 'w=' + $_.width + ' c=' + ($_.color -join ',') })"
    Expect 'R5.31 (2) groupSize 2 gives strips of half the seal (60 pt) on every page' (@($s | Where-Object { -not $_.found -or -not (Near $_.width ($sealW / 2)) }).Count -eq 0) "widths: $(@($s | ForEach-Object { $_.width }) -join ',')"
    # A half strip spans two colour bands, so compare pages instead of naming a colour: same place in the set = same pixels.
    $same = { param($x, $y) ([math]::Abs($x[0] - $y[0]) -le 12) -and ([math]::Abs($x[1] - $y[1]) -le 12) -and ([math]::Abs($x[2] - $y[2]) -le 12) }
    Expect 'R5.31 (2) each set restarts: pages 1 and 3 show the same (left) half, pages 2 and 4 the same (right) half, and the two halves differ' ((& $same $s[0].color $s[2].color) -and (& $same $s[1].color $s[3].color) -and (-not (& $same $s[0].color $s[1].color))) "colours: $(@($s | ForEach-Object { '(' + ($_.color -join ',') + ')' }) -join ' ')"
    Undo-To $rev0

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
