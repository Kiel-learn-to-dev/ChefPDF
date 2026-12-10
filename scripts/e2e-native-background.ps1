#requires -Version 7.0
<#
.SYNOPSIS
  R5.42 E2E: gỡ hoặc đổi nền trang (background.remove). Nền vàng kín trang bị đổi sang xanh lục rồi gỡ;
  nền mới phủ kín trang, chữ và hình khác không đổi, trang không chọn không đổi, hoàn tác được. Lõi thật.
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

$work = Join-Path $env:TEMP ('chef-native-background-' + [guid]::NewGuid().ToString('N'))
$dataDir = Join-Path $work 'userdata'
$outDir = Join-Path $work 'out'
$log = Join-Path $work 'app.log'
$samplePdf = Join-Path $work 'sample.pdf'
$extractedTxt = Join-Path $work 'sample.txt'
$compressedPdf = Join-Path $work 'sample-nen.pdf'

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

function Set-Field([string]$DialogId, [string]$Id, [string]$Text) {
    Ensure-Visible $Id $DialogId
    ClickControl $Id
    # Ô trong hộp thoại không nhận 'action selectall': về cuối ô rồi xóa lùi hết.
    Send 'key 35' | Out-Null
    $len = ([string](Ctrl (State) $Id).value).Length
    for ($k = 0; $k -lt $len; $k++) { Send 'key 8' | Out-Null }
    if ($Text -ne '') { Send "char $Text" | Out-Null }
    try { WaitFor { [string](Ctrl (State) $Id).value -eq $Text } "field $Id = '$Text'" 10 }
    catch { throw "$($_.Exception.Message) (value now '$([string](Ctrl (State) $Id).value)')" }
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

    # 2 trang, mỗi trang: nền vàng kín trang, một hình chữ nhật đỏ nhỏ, một dòng chữ.
    $mkSample = @'
import pikepdf, sys
from pikepdf import Dictionary, Name
pdf = pikepdf.new()
font = pdf.make_indirect(Dictionary(Type=Name.Font, Subtype=Name.Type1, BaseFont=Name.Helvetica))
for label in ["Ban noi dung 1", "Ban noi dung 2"]:
    pdf.add_blank_page(page_size=(612, 792))
    pg = pdf.pages[-1]
    pg.Resources = Dictionary(Font=Dictionary(F1=font))
    pg.Contents = pdf.make_stream(("q 1 1 0 rg 0 0 612 792 re f Q q 1 0 0 rg 100 100 100 100 re f Q BT /F1 24 Tf 100 400 Td (%s) Tj ET" % label).encode())
pdf.save(sys.argv[1])
'@
    [void](Run-Py $mkSample @($samplePdf))

    $env:CHEF_E2E = '1'
    $env:CHEF_USER_DATA_DIR = $dataDir
    try {
        $proc = Start-Process -FilePath $Exe -ArgumentList ('"' + $samplePdf + '"') -PassThru -RedirectStandardError $log -WindowStyle Hidden
    } finally {
        Restore-Env 'CHEF_E2E' $oldE2E
        Restore-Env 'CHEF_USER_DATA_DIR' $oldUserData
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
        return ($null -ne $s.view -and [int]$s.view.pageCount -eq 2)
    } 'initial 2-page sample.pdf loaded'

    # Đọc điểm ảnh và chữ bằng pdfium: trang, rồi các điểm (x, y) tính từ góc trên trái ở 72 dpi.
    $probePy = Join-Path $work 'probe.py'
    [System.IO.File]::WriteAllText($probePy, @'
import sys, json
import pypdfium2 as pdfium
d = pdfium.PdfDocument(sys.argv[1])
out = []
for i in range(len(d)):
    img = d[i].render(scale=1.0).to_pil().convert("RGB")
    w, h = img.size
    out.append({
        "corner": list(img.getpixel((5, 5))),
        "far": list(img.getpixel((w - 6, h - 6))),
        "mid": list(img.getpixel((w // 2, 100))),
        "red": list(img.getpixel((150, 642))),
        "text": "Ban noi dung %d" % (i + 1) in d[i].get_textpage().get_text_range(),
    })
print(json.dumps(out))
'@, [System.Text.UTF8Encoding]::new($false))
    function Probe-Pages() { return (& $py $probePy $samplePdf 2>&1 | Out-String).Trim() }
    function Save-And-Probe([string]$Wanted) {
        WaitFor { $t = @((State).tabs) | Select-Object -First 1; return ($null -ne $t -and $t.dirty) } 'tab dirty before saving' 60
        Send 'action saveedit' | Out-Null
        WaitFor { $o = Probe-Pages; return ($o -match $Wanted) } "saved file matches $Wanted" 60
        return (Probe-Pages)
    }
    function Same-Color($rgb, [int[]]$want) { return ([Math]::Abs([int]$rgb[0] - $want[0]) -le 3 -and [Math]::Abs([int]$rgb[1] - $want[1]) -le 3 -and [Math]::Abs([int]$rgb[2] - $want[2]) -le 3) }

    $before = Probe-Pages | ConvertFrom-Json
    Expect 'R5.42 sample starts with a yellow page background' (Same-Color $before[0].corner @(255,255,0)) "corner=$($before[0].corner)"

    # (2) nền mới: đổi sang xanh lục #00ff00 trên trang đang xem (trang 1)
    Open-Command 'doi nen' 'Gỡ hoặc đổi nền trang' 'op-background.remove'
    ClickControl 'schema-BackgroundRemoveParams-mode'
    ClickControl 'schema-BackgroundRemoveParams-mode-opt-2'
    WaitFor { [string](Ctrl (State) 'schema-BackgroundRemoveParams-mode').value -ne 'Gỡ nền' } 'mode switched to replace colour' 10
    ClickControl 'schema-BackgroundRemoveParams-color'
    Send 'char #00ff00' | Out-Null
    WaitFor { [string](Ctrl (State) 'schema-BackgroundRemoveParams-color').value -eq '#00ff00' } 'colour typed' 10
    ClickControl 'op-background.remove-run'
    WaitFor { $s = State; return ($null -eq (Ctrl $s 'op-background.remove') -and (Get-CurrentRevisionIndex) -eq 1) } 'colour replacement applied' 90
    Expect 'R5.42 replacing the colour made revision 1' ((Get-CurrentRevisionIndex) -eq 1) "rev $((Get-CurrentRevisionIndex))"
    $o = Save-And-Probe '"corner": \[0, 255, 0\]'
    Write-Output "PROBE1 $o"
    $p = $o | ConvertFrom-Json
    Expect 'R5.42 new background colour fills the page (three corners/edges are #00ff00)' ((Same-Color $p[0].corner @(0,255,0)) -and (Same-Color $p[0].far @(0,255,0)) -and (Same-Color $p[0].mid @(0,255,0))) "page1=$($p[0] | ConvertTo-Json -Compress)"
    Expect 'R5.42 the old yellow is gone from page 1' (-not (Same-Color $p[0].corner @(255,255,0))) "page1=$($p[0] | ConvertTo-Json -Compress)"
    Expect 'R5.42 text and the red shape on page 1 are unchanged' ($p[0].text -eq $true -and (Same-Color $p[0].red @(255,0,0))) "page1=$($p[0] | ConvertTo-Json -Compress)"
    Expect 'R5.42 page 2 (not selected) is unchanged' ((Same-Color $p[1].corner @(255,255,0)) -and $p[1].text -eq $true -and (Same-Color $p[1].red @(255,0,0))) "page2=$($p[1] | ConvertTo-Json -Compress)"

    # (1) nền cũ biến mất: gỡ nền (chế độ mặc định) trên trang 1
    Open-Command 'doi nen' 'Gỡ hoặc đổi nền trang' 'op-background.remove'
    Expect 'R5.42 dialog default mode is remove' ([string](Ctrl (State) 'schema-BackgroundRemoveParams-mode').value -eq 'Gỡ nền') "mode=$((Ctrl (State) 'schema-BackgroundRemoveParams-mode').value)"
    ClickControl 'op-background.remove-run'
    WaitFor { $s = State; return ($null -eq (Ctrl $s 'op-background.remove') -and (Get-CurrentRevisionIndex) -eq 2) } 'background removal applied' 90
    Expect 'R5.42 removing the background made revision 2' ((Get-CurrentRevisionIndex) -eq 2) "rev $((Get-CurrentRevisionIndex))"
    $o = Save-And-Probe '"corner": \[255, 255, 255\]'
    Write-Output "PROBE2 $o"
    $p = $o | ConvertFrom-Json
    Expect 'R5.42 background removed: page 1 is white at the corner and far corner' ((Same-Color $p[0].corner @(255,255,255)) -and (Same-Color $p[0].far @(255,255,255)) -and (Same-Color $p[0].mid @(255,255,255))) "page1=$($p[0] | ConvertTo-Json -Compress)"
    Expect 'R5.42 text and the red shape survive the removal' ($p[0].text -eq $true -and (Same-Color $p[0].red @(255,0,0))) "page1=$($p[0] | ConvertTo-Json -Compress)"
    Expect 'R5.42 page 2 still has its yellow background' (Same-Color $p[1].corner @(255,255,0)) "page2=$($p[1] | ConvertTo-Json -Compress)"

    # (3) hoàn tác: về xanh lục rồi về vàng
    ClickControl 'viewer-undo'
    WaitFor { (Get-CurrentRevisionIndex) -eq 1 } 'undo to revision 1' 30
    $o = Save-And-Probe '"corner": \[0, 255, 0\]'
    Expect 'R5.42 undo brings back the green background' (Same-Color ($o | ConvertFrom-Json)[0].corner @(0,255,0)) "probe=$o"
    ClickControl 'viewer-undo'
    WaitFor { (Get-CurrentRevisionIndex) -eq 0 } 'undo to revision 0' 30
    $o = Save-And-Probe '"corner": \[255, 255, 0\]'
    Expect 'R5.42 a second undo brings back the original yellow background' (Same-Color ($o | ConvertFrom-Json)[0].corner @(255,255,0)) "probe=$o"
}
catch {
    Write-Output "ERROR: $($_.Exception.Message)"
    Write-Output "STACK: $($_.ScriptStackTrace)"
    if ($proc) {
        try { Write-Output ("REV: " + (Get-CurrentRevisionIndex)); $d = State; Write-Output ("MSG: " + ($d.message | ConvertTo-Json -Compress) + " TABS: " + ($d.tabs | ConvertTo-Json -Compress -Depth 4)) } catch { Write-Output "diag failed: $_" }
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
