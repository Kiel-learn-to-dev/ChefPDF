#requires -Version 7.0
<#
.SYNOPSIS
  R5.40 E2E: gỡ watermark tự động. Hộp thoại "Gỡ watermark" liệt kê đủ năm loại ứng viên
  (nhãn chuẩn, lớp, ghi chú, dấu Chef PDF, đối tượng lặp xoay/mờ), không gỡ khi chưa tích,
  chỉ gỡ đúng các mục đã tích, hoàn tác được. Chạy lõi thật.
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

$work = Join-Path $env:TEMP ('chef-native-wmremove-' + [guid]::NewGuid().ToString('N'))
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

    # Mẫu 4 trang, mỗi trang một loại watermark và cả bốn có chữ DRAFT xoay, mờ ở cùng chỗ:
    #   trang 1: Artifact/Watermark (MAT)        loại 1
    #   trang 2: lớp OC "Watermark noi bo" (LAYER) loại 2
    #   trang 3: ghi chú /Watermark (ANNOT)       loại 3
    #   trang 4: dấu Chef PDF /ChefOverlay (CHEF)  loại 4
    #   mọi trang: DRAFT xoay 45 độ, ca 0.25      loại 5 (lặp)
    $mkSample = @'
import pikepdf, sys
from pikepdf import Array, Dictionary, Name
pdf = pikepdf.new()
font = pdf.make_indirect(Dictionary(Type=Name.Font, Subtype=Name.Type1, BaseFont=Name.Helvetica))
ocg = pdf.make_indirect(Dictionary(Type=Name.OCG, Name=pikepdf.String("Watermark noi bo")))
pdf.Root.OCProperties = Dictionary(OCGs=Array([ocg]), D=Dictionary(Order=Array([ocg]), ON=Array([ocg])))
DRAFT = "q /GS1 gs BT /F1 60 Tf 0.7071 0.7071 -0.7071 0.7071 150 200 Tm (DRAFT) Tj ET Q\n"
special = {
    0: "/Artifact <</Type /Pagination /Subtype /Watermark>> BDC BT /F1 40 Tf 100 500 Td (MAT) Tj ET EMC\n",
    1: "/OC /W BDC BT /F1 40 Tf 100 300 Td (LAYER) Tj ET EMC\n",
    3: "/Artifact <</Type /Pagination /Subtype /Watermark>> BDC /ChefOverlay <</Id (" + "a" * 32 + ") /Kind (watermark) /Group (" + "b" * 32 + ") /V 1>> BDC BT /F1 40 Tf 120 400 Td (CHEF) Tj ET EMC EMC\n",
}
for n in range(4):
    pdf.add_blank_page(page_size=(612, 792))
    pg = pdf.pages[-1]
    pg.Resources = Dictionary(Font=Dictionary(F1=font), ExtGState=Dictionary(GS1=Dictionary(Type=Name.ExtGState, ca=0.25, CA=0.25)), Properties=Dictionary(W=ocg))
    body = "BT /F1 12 Tf 60 650 Td (Body page %d) Tj ET\n" % (n + 1)
    pg.Contents = pdf.make_stream((special.get(n, "") + DRAFT + body).encode())
annot = pdf.make_indirect(Dictionary(Type=Name.Annot, Subtype=Name.Watermark, Rect=Array([100, 100, 400, 200]), Contents=pikepdf.String("CONFIDENTIAL")))
pdf.pages[2].obj.Annots = Array([annot])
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
        return ($null -ne $s.view -and [int]$s.view.pageCount -eq 4)
    } 'initial 4-page sample.pdf loaded'

    # Hàng của danh sách: ô chọn có id dạng NamedInteger("picker-row", n); đọc từ cây điều khiển.
    function Get-Rows() { return @((State).controls.controls | Where-Object { $_.id -like 'NamedInteger("picker-row"*' }) }
    function Open-Picker() {
        Open-Command 'chon watermark de go' 'Gỡ watermark' 'picker-watermarks'
        WaitFor { (Get-Rows).Count -gt 0 } 'watermark candidates listed' 60
    }
    # Chưa sửa thì chưa có meta.json (Get-CurrentRevisionIndex = -1); bản gốc là revision 0.
    $revRaw0 = Get-CurrentRevisionIndex
    $rev0 = [Math]::Max(0, $revRaw0)
    Open-Picker
    $rows = Get-Rows
    $names = @($rows | ForEach-Object { [string]$_.name })
    Write-Output ('ROWS ' + ($names -join ' | '))
    Expect 'R5.40 five candidates are listed' ($rows.Count -eq 5) "rows=$($rows.Count)"
    $want = @('Watermark gắn nhãn chuẩn', 'Lớp có tên giống watermark', 'Ghi chú kiểu Watermark', 'Watermark do Chef PDF thêm', 'Lặp lại ở cùng vị trí')
    foreach ($w in $want) {
        Expect "R5.40 candidate kind listed: $w" (@($names | Where-Object { $_ -like "$w*" }).Count -eq 1) "names=$($names -join ' | ')"
    }
    Expect 'R5.40 nothing is ticked at first' (@($rows | Where-Object { $_.checked -eq 'true' }).Count -eq 0) 'some row ticked'
    $run = Ctrl (State) 'picker-watermarks-run'
    Expect 'R5.40 run button is disabled while nothing is ticked' ($null -ne $run -and $run.disabled) 'run enabled'
    Expect 'R5.40 listing alone made no revision' ((Get-CurrentRevisionIndex) -eq $revRaw0) "rev $((Get-CurrentRevisionIndex)) vs $revRaw0"

    # tích 2 mục: lớp và ghi chú
    function Tick([string]$Prefix) {
        $row = (Get-Rows) | Where-Object { [string]$_.name -like "$Prefix*" } | Select-Object -First 1
        if ($null -eq $row) { throw "no row '$Prefix'" }
        ClickControl $row.id
        WaitFor { $r = (Get-Rows) | Where-Object { [string]$_.name -like "$Prefix*" } | Select-Object -First 1; return ($r.checked -eq 'true') } "row '$Prefix' ticked" 10
    }
    Tick 'Lớp có tên giống watermark'
    Tick 'Ghi chú kiểu Watermark'
    $rowsNow = Get-Rows
    Expect 'R5.40 exactly the two ticked rows are checked' (@($rowsNow | Where-Object { $_.checked -eq 'true' }).Count -eq 2) "checked=$(@($rowsNow | Where-Object { $_.checked -eq 'true' }).Count)"
    $run = Ctrl (State) 'picker-watermarks-run'
    Expect 'R5.40 run button is enabled once something is ticked' ($null -ne $run -and -not $run.disabled) 'run disabled'
    ClickControl 'picker-watermarks-run'
    WaitFor { $s = State; return ($null -eq (Ctrl $s 'picker-watermarks') -and (Get-CurrentRevisionIndex) -eq ($rev0 + 1)) } 'watermark removal applied' 90
    Expect 'R5.40 removing two candidates made one revision' ((Get-CurrentRevisionIndex) -eq ($rev0 + 1)) "rev $((Get-CurrentRevisionIndex))"
    WaitFor { $t = @((State).tabs) | Select-Object -First 1; return ($null -ne $t -and $t.dirty) } 'tab dirty before saving' 60
    Send 'action saveedit' | Out-Null
    $probe = @'
import pikepdf, sys, json
import pypdfium2 as pdfium
d = pdfium.PdfDocument(sys.argv[1])
texts = [d[i].get_textpage().get_text_range() for i in range(len(d))]
p = pikepdf.open(sys.argv[1])
annots = [len(pg.get("/Annots") or []) for pg in p.pages]
print(json.dumps({"mat": "MAT" in texts[0], "layer": "LAYER" in texts[1], "chef": "CHEF" in texts[3],
                  "draft": [("DRAFT" in x) for x in texts], "body": [("Body page %d" % (i + 1)) in x for i, x in enumerate(texts)],
                  "annots": annots}))
'@
    $probePy = Join-Path $work 'probe.py'
    [System.IO.File]::WriteAllText($probePy, $probe, [System.Text.UTF8Encoding]::new($false))
    WaitFor { $o = & $py $probePy $samplePdf 2>&1 | Out-String; return ($o -match '"layer": false') } 'saved file lost the layer content' 60
    $o = (& $py $probePy $samplePdf 2>&1 | Out-String).Trim()
    Write-Output "PROBE $o"
    $pj = $o | ConvertFrom-Json
    Expect 'R5.40 ticked layer candidate is gone (its text and nothing else of it)' ($pj.layer -eq $false) "probe=$o"
    Expect 'R5.40 ticked annotation candidate is gone' ((@($pj.annots) | Measure-Object -Sum).Sum -eq 0) "probe=$o"
    Expect 'R5.40 unticked candidates stay: tagged artifact, Chef overlay, repeated DRAFT' ($pj.mat -eq $true -and $pj.chef -eq $true -and (@($pj.draft) | Where-Object { $_ }).Count -eq 4) "probe=$o"
    Expect 'R5.40 body text of every page is untouched' ((@($pj.body) | Where-Object { $_ }).Count -eq 4) "probe=$o"

    # danh sách lại: còn 3 mục (loại 1, 4, 5)
    Open-Picker
    $left = @((Get-Rows) | ForEach-Object { [string]$_.name })
    Expect 'R5.40 re-listing shows the three remaining candidates' ($left.Count -eq 3 -and @($left | Where-Object { $_ -like 'Lớp*' -or $_ -like 'Ghi chú*' }).Count -eq 0) "rows=$($left -join ' | ')"
    ClickControl 'picker-watermarks-close'
    WaitFor { $null -eq (Ctrl (State) 'picker-watermarks') } 'picker closed' 10
    Expect 'R5.40 closing the list without ticking made no revision' ((Get-CurrentRevisionIndex) -eq ($rev0 + 1)) "rev $((Get-CurrentRevisionIndex))"

    # hoàn tác: trở về 5 ứng viên
    ClickControl 'viewer-undo'
    WaitFor { (Get-CurrentRevisionIndex) -eq $rev0 } 'undo back to the opened revision' 30
    Open-Picker
    Expect 'R5.40 undo brings the five candidates back' ((Get-Rows).Count -eq 5) "rows=$((Get-Rows).Count)"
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
