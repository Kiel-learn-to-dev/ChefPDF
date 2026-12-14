#requires -Version 7.0
<#
.SYNOPSIS
  Windows E2E for text and image stamps (stamp.text, stamp.image, R5.30): Vietnamese text keeps its diacritics, a PNG with
  alpha keeps its transparent part transparent over the page content.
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

$work = Join-Path $env:TEMP ('chef-native-stamps-' + [guid]::NewGuid().ToString('N'))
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
pdf.add_blank_page(page_size=(612, 792))
pg = pdf.pages[0]
# a dark grey block 200 x 200 pt: x 150..350 from the left, y 150..350 from the top (442..642 from the bottom)
pg.Contents = pdf.make_stream(b"0.2 0.2 0.2 rg 150 442 200 200 re f")
pdf.save(sys.argv[1])
# stamp image 100 x 100 px: left half opaque red, right half fully transparent (RGB white under alpha 0)
im = Image.new("RGBA", (100, 100), (255, 255, 255, 0))
im.paste((255, 0, 0, 255), (0, 0, 50, 100))
im.save(sys.argv[2])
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
        return ($null -ne $s.view -and [int]$s.view.pageCount -eq 1)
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
    function Open-By-Id([string]$Query, [string]$OpId, [string]$DialogId) {
        Send 'action openpalette' | Out-Null
        WaitFor { $st = State; return ($st.palette.open -and $st.palette.query -eq '') } "palette open for $OpId"
        Send "char $Query" | Out-Null
        WaitFor { $st = State; return ($st.palette.query -eq $Query -and @($st.palette.results | Where-Object id -eq $OpId).Count -gt 0) } "palette result $OpId"
        $st = State
        $want = [array]::IndexOf(@($st.palette.results | ForEach-Object { $_.id }), $OpId)
        for ($k = [int]$st.palette.selected; $k -lt $want; $k++) { Send 'key 40' | Out-Null; Start-Sleep -Milliseconds 80 }
        WaitFor { (State).palette.selected -eq $want } "selected $OpId"
        Send 'action submit' | Out-Null
        WaitFor { $null -ne (Ctrl (State) $DialogId) } "dialog '$DialogId' open"
    }
    function Run-Stamp([string]$Query, [string]$OpId, [string]$Def, [hashtable]$Fields, [bool]$BrowseImage = $false) {
        $script:dialogId = "op-$OpId"
        $script:prefix = "schema-$Def-"
        $rev0 = [math]::Max(0, (Get-CurrentRevisionIndex))
        Open-By-Id $Query $OpId $script:dialogId
        if ($BrowseImage) {
            $browse = (State).controls.controls | Where-Object { $_.id -like '*op-browse*, 0)' } | Select-Object -First 1
            if ($null -eq $browse) { throw 'no browse control for the stamp image' }
            ClickControl $browse.id
            WaitFor { -not [string]::IsNullOrEmpty([string](Ctrl (State) ($script:prefix + 'path')).value) } 'image path filled'
        }
        foreach ($name in $Fields.Keys) { Set-Field $name ([string]$Fields[$name]) }
        ClickControl "$script:dialogId-run"
        WaitFor {
            $st = State
            $undo = Ctrl $st 'viewer-undo'
            return ($null -eq (Ctrl $st $script:dialogId) -and (Get-CurrentRevisionIndex) -gt $rev0 -and $null -ne $undo -and (-not $undo.disabled))
        } "$OpId applied and reloaded" 60
        return $rev0
    }
    $readText = @'
import sys, json, warnings, pypdfium2 as pdfium
warnings.simplefilter("ignore")
page = pdfium.PdfDocument(sys.argv[1])[0]
print(json.dumps({"text": page.get_textpage().get_text_range().replace("\r", " ").replace("\n", " ").strip()}, ensure_ascii=False))
'@
    $readPixels = @'
import sys, json, numpy as np, pypdfium2 as pdfium, warnings
warnings.simplefilter("ignore")
page = pdfium.PdfDocument(sys.argv[1])[0]
sc = 2
img = np.array(page.render(scale=sc).to_pil().convert("RGB")).astype(int)
def at(x, y):
    return [int(v) for v in img[int(y * sc), int(x * sc)]]
# stamp placed with top-left at (200, 200) pt, 100 pt wide: opaque red half is x 200..250, transparent half x 250..300
print(json.dumps({"red": at(225, 250), "t1": at(275, 250), "t2": at(290, 300), "blockOutside": at(160, 160), "page": at(50, 50)}))
'@

    # 1. Vietnamese text in a text stamp (criterion 1).
    $viText = 'ĐÃ DUYỆT - Nguyễn Thị Hương'
    $rev0 = Run-Stamp 'con dau chu' 'stamp.text' 'StampTextParams' ([ordered]@{ text = $viText; x = '300'; y = '600' })
    $r = (Run-Py $readText @((Latest-Pdf))) | ConvertFrom-Json
    Write-Output "INFO stamp text read back: '$($r.text)'"
    Expect 'R5.30 (1) the Vietnamese text of the stamp keeps every diacritic (read back with pdfium)' ($r.text.Contains($viText)) "text='$($r.text)' expected to contain '$viText'"
    Undo-To $rev0

    # 2. Image stamp with alpha (criterion 2): the transparent half shows the dark block under it, not white.
    $rev0 = Run-Stamp 'con dau anh' 'stamp.image' 'StampImageParams' ([ordered]@{ x = '200'; y = '200'; width = '100' }) $true
    $px = (Run-Py $readPixels @((Latest-Pdf))) | ConvertFrom-Json
    Write-Output "INFO pixels: $($px | ConvertTo-Json -Compress)"
    Expect 'R5.30 (2) the opaque half of the image stamp is red' ($px.red[0] -gt 200 -and $px.red[1] -lt 60 -and $px.red[2] -lt 60) "red half = $($px.red -join ',')"
    Expect 'R5.30 (2) the transparent half lets the dark page block show through (not white)' ((@($px.t1 | Where-Object { $_ -lt 90 }).Count -eq 3) -and (@($px.t2 | Where-Object { $_ -lt 90 }).Count -eq 3)) "transparent half = $($px.t1 -join ',') / $($px.t2 -join ',')"
    Expect 'R5.30 (2) the block outside the stamp is unchanged and the page stays white' ((@($px.blockOutside | Where-Object { $_ -lt 90 }).Count -eq 3) -and (@($px.page | Where-Object { $_ -gt 245 }).Count -eq 3)) "block=$($px.blockOutside -join ',') page=$($px.page -join ',')"
    Undo-To $rev0


    # 3. Preset catalogue (D103): choose "Mật" and "Đã nhận" in the preset select; the fields are filled and the text is stamped.
    function Pick-Preset([int]$Index) {
        ClickControl 'op-stamp-preset'
        WaitFor { $null -ne (Ctrl (State) "op-stamp-preset-opt-$Index") } "preset option $Index" 20
        ClickControl "op-stamp-preset-opt-$Index"
    }
    $script:dialogId = 'op-stamp.text'
    $script:prefix = 'schema-StampTextParams-'
    $rev0 = [math]::Max(0, (Get-CurrentRevisionIndex))
    Open-By-Id 'con dau chu' 'stamp.text' 'op-stamp.text'
    Expect 'R5.30 (3) the text-stamp dialog offers a preset select' ($null -ne (Ctrl (State) 'op-stamp-preset')) 'no op-stamp-preset'
    Pick-Preset 7
    $st = State
    $textField = Ctrl $st 'schema-StampTextParams-text'
    Expect 'R5.30 (3) choosing "Mật" fills the text with MẬT, red, bold' (([string]$textField.value -eq 'MẬT') -and ([string](Ctrl $st 'schema-StampTextParams-color').value -eq '#C00000') -and ((Ctrl $st 'schema-StampTextParams-bold').checked -eq $true)) "text='$($textField.value)' color='$((Ctrl $st 'schema-StampTextParams-color').value)'"
    Pick-Preset 3
    Expect 'R5.30 (3) choosing "Bản sao" replaces the text and turns the colour blue' (([string](Ctrl (State) 'schema-StampTextParams-text').value -eq 'BẢN SAO') -and ([string](Ctrl (State) 'schema-StampTextParams-color').value -eq '#1F4E9A')) "text='$((Ctrl (State) 'schema-StampTextParams-text').value)'"
    Set-Field 'x' '300'
    Set-Field 'y' '600'
    ClickControl 'op-stamp.text-run'
    WaitFor {
        $st = State
        $undo = Ctrl $st 'viewer-undo'
        return ($null -eq (Ctrl $st 'op-stamp.text') -and (Get-CurrentRevisionIndex) -gt $rev0 -and $null -ne $undo -and (-not $undo.disabled))
    } 'preset stamp applied' 60
    $r = (Run-Py $readText @((Latest-Pdf))) | ConvertFrom-Json
    Expect 'R5.30 (3) the page carries the text of the chosen preset' ($r.text.Contains('BẢN SAO')) "text='$($r.text)'"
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
