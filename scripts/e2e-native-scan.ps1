#requires -Version 7.0
<#
.SYNOPSIS
  Windows E2E for scan.rasterize effects: same seed same output, other seed or other page differs (R5.24)
  executed against real chef-core.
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

$work = Join-Path $env:TEMP ('chef-native-scanfx-' + [guid]::NewGuid().ToString('N'))
$dataDir = Join-Path $work 'userdata'
$outDir = Join-Path $work 'out'
$log = Join-Path $work 'app.log'
$samplePdf = Join-Path $work 'sample.pdf'
$extractedTxt = Join-Path $work 'sample.txt'
$imgA = Join-Path $work 'a.png'
$imgB = Join-Path $work 'b.png'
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
font = pdf.make_indirect(pikepdf.Dictionary(Type=pikepdf.Name.Font, Subtype=pikepdf.Name.Type1, BaseFont=pikepdf.Name.Helvetica))
for label in ["Hello Page 1", "Hello Page 2"]:
    pdf.add_blank_page(page_size=(612, 792))
    pg = pdf.pages[-1]
    pg.Resources = pikepdf.Dictionary(Font=pikepdf.Dictionary(F1=font))
    pg.Contents = pdf.make_stream(f"BT /F1 24 Tf 72 700 Td ({label}) Tj ET".encode())
pdf.save(sys.argv[1])
'@ @($samplePdf))
    [void](Run-Py @'
from PIL import Image
import sys
Image.new("RGB", (200, 100), (200, 30, 30)).save(sys.argv[1])
Image.new("RGB", (100, 200), (30, 30, 200)).save(sys.argv[2])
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
    WaitFor { $s = State; return ($null -ne $s.view -and [int]$s.view.pageCount -eq 2) } 'sample.pdf loaded'

    function Image-Widths() {
        return ((Run-Py @'
import pikepdf, sys, warnings
warnings.simplefilter('ignore')
with pikepdf.Pdf.open(sys.argv[1]) as pdf:
    out = []
    for page in pdf.pages:
        imgs = list(page.images.values())
        out.append(str(int(imgs[0].Width)) if imgs else "none")
    print(",".join(out))
'@ @($outPdf)) -split "`n" | Select-Object -Last 1).Trim()
    }
    function Browse-Images([int]$Index = 0) {
        $s = State
        $browse = $s.controls.controls | Where-Object { $_.id -like "*op-browse*, $Index)" } | Select-Object -First 1
        if ($null -eq $browse) { throw "no browse control. controls: $(($s.controls.controls | % { $_.id }) -join ', ')" }
        ClickControl $browse.id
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
    function Run-Dialog([string]$DialogId) {
        ClickControl "$DialogId-run"
        WaitFor {
            $s = State
            return ($null -eq (Ctrl $s $DialogId)) -or ($null -ne (Ctrl $s "$DialogId-result"))
        } "$DialogId finished" 60
    }
    function Close-Dialog([string]$DialogId) {
        if ($null -ne (Ctrl (State) $DialogId)) {
            ClickControl "$DialogId-close"
            WaitFor { $null -eq (Ctrl (State) $DialogId) } "$DialogId closed"
        }
    }
    function New-PdfNames() { return @(Get-ChildItem -LiteralPath $work -Filter '*.pdf' | % { $_.Name }) }


    function Ensure-Visible([string]$Id, [string]$DialogId) {
        for ($i = 0; $i -lt 16; $i++) {
            $st = State
            $scale = [double]$st.controls.scale
            $c = Ctrl $st $Id
            $d = Ctrl $st $DialogId
            if ($null -eq $c -or $null -eq $c.bounds -or $null -eq $d) { throw "no bounds for $Id" }
            # Vùng nhìn thấy của thân hộp thoại: bỏ phần đầu (~90) và chân (~110) của khung.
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
    function Type-Field([string]$Id, [string]$Text, [switch]$Append) {
        Ensure-Visible $Id 'op-scan.rasterize'
        ClickControl $Id
        Send 'key 35' | Out-Null
        $len = ([string](Ctrl (State) $Id).value).Length
        $prefix = if ($Append) { [string](Ctrl (State) $Id).value } else { '' }
        if (-not $Append) { for ($i = 0; $i -lt $len + 2; $i++) { Send 'key 8' | Out-Null } }
        Start-Sleep -Milliseconds 200
        Send "char $Text" | Out-Null
        Start-Sleep -Milliseconds 400
        Start-Sleep -Milliseconds 400; Write-Host ("TYPED $Id => [" + (Ctrl (State) $Id).value + "]")
        WaitFor { (Ctrl (State) $Id).value -eq ($prefix + $Text) } "type $Id" 5
    }

    function Page-Hashes() {
        $r = Run-Py @'
import pikepdf, sys, hashlib, warnings
warnings.simplefilter("ignore")
with pikepdf.Pdf.open(sys.argv[1]) as pdf:
    out = []
    for page in pdf.pages:
        imgs = list(page.images.values())
        out.append(hashlib.md5(imgs[0].read_raw_bytes()).hexdigest()[:10] if imgs else "none")
    print(",".join(out))
'@ @($samplePdf)
        return (($r -split "`n" | Select-Object -Last 1).Trim()) -split ','
    }
    function Save-Doc() {
        WaitFor { $sv = Ctrl (State) 'viewer-save'; $null -ne $sv -and -not $sv.disabled } 'save enabled'
        ClickControl 'viewer-save'
        WaitFor { ((State).tabs | Where-Object active | Select-Object -First 1).dirty -eq $false } 'saved'
    }
    function Scan-Run([string]$Seed) {
        $rev0 = Get-CurrentRevisionIndex
        Open-Op 'ban scan' 'scan.rasterize' 'op-scan.rasterize'
        Type-Field 'schema-ScanRasterizeParams-pages' '1-2'
        Type-Field 'schema-ScanRasterizeParams-seed' $Seed -Append
        Ensure-Visible 'schema-ScanRasterizeParams-effectsPreset' 'op-scan.rasterize'
        ClickControl 'schema-ScanRasterizeParams-effectsPreset'
        foreach ($k in 1..3) { Send 'key 40' | Out-Null; Start-Sleep -Milliseconds 150 }
        Send 'key 13' | Out-Null
        WaitFor { (Ctrl (State) 'schema-ScanRasterizeParams-effectsPreset').value -eq 'Photocopy' } 'preset photocopy'
        Ensure-Visible 'op-scan.rasterize-run' 'op-scan.rasterize'
        ClickControl 'op-scan.rasterize-run'
        WaitFor { (Get-CurrentRevisionIndex) -gt $rev0 } 'scan made a revision' 120
        Close-Dialog 'op-scan.rasterize'
        Save-Doc
        return (Page-Hashes)
    }
    function Undo-All() {
        Send 'action undoedit' | Out-Null
        WaitFor { $u = Ctrl (State) 'viewer-undo'; $null -ne $u -and $u.disabled } 'undone' 30
        Save-Doc
    }
    $a = Scan-Run '42'
    Write-Output "A $($a -join '|')"
    Expect 'R5.24 page 1 and page 2 differ with the same effects (identical source pages)' ($a.Count -eq 2 -and $a[0] -ne $a[1] -and $a[0] -ne 'none') "got '$($a -join '|')'"
    Undo-All
    $b = Scan-Run '42'
    Write-Output "B $($b -join '|')"
    Expect 'R5.24 same seed gives the same images' (($a -join '|') -eq ($b -join '|')) "A=$($a -join '|') B=$($b -join '|')"
    Undo-All
    $c = Scan-Run '7'
    Write-Output "C $($c -join '|')"
    Expect 'R5.24 other seed gives different images' (($a -join '|') -ne ($c -join '|')) "A=$($a -join '|') C=$($c -join '|')"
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
