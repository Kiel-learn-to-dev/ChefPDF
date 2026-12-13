#requires -Version 7.0
<#
.SYNOPSIS
  Windows E2E for pageimg.splitSpread (R8.09): a book spread with a deep binding shadow splits at the gutter,
  a manual cut position takes effect and the left/right order is right, executed against real chef-core.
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

$work = Join-Path $env:TEMP ('chef-native-splitspread-' + [guid]::NewGuid().ToString('N'))
$dataDir = Join-Path $work 'userdata'
$outDir = Join-Path $work 'out'
$log = Join-Path $work 'app.log'
$samplePdf = Join-Path $work 'sample.pdf'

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
# Mỗi trang kết quả: chiều rộng (pt) và tỉ lệ điểm đỏ / xanh dương (dấu trái / dấu phải của trang mẫu).
$measure = @'
import sys, json, numpy as np, pypdfium2 as pdfium
doc = pdfium.PdfDocument(sys.argv[1])
out = []
for i in range(len(doc)):
    page = doc[i]
    rgb = np.asarray(page.render(scale=0.5).to_pil().convert('RGB'), dtype=np.int32)
    r, g, b = rgb[..., 0], rgb[..., 1], rgb[..., 2]
    red = int(((r > 170) & (g < 90) & (b < 90)).sum())
    blue = int(((b > 170) & (r < 90) & (g < 90)).sum())
    out.append({"w": round(page.get_width(), 1), "red": red, "blue": blue})
print(json.dumps(out))
'@
function Measure-Pdf([string]$Pdf) { return @(Run-Py $measure @($Pdf) | ConvertFrom-Json) }
# Mở ô chọn, đi xuống Delta dòng, xác nhận và kiểm giá trị hiển thị.
function Pick-Option([string]$Id, [int]$Delta, [string]$Expected) {
    ClickControl $Id
    Start-Sleep -Milliseconds 150
    for ($k = 0; $k -lt $Delta; $k++) { Send 'key 40' | Out-Null; Start-Sleep -Milliseconds 100 }
    Send 'key 13' | Out-Null
    WaitFor { (Field-Value "$Id") -eq $Expected } "$Id shows '$Expected'" 8
}
function Run-Split([scriptblock]$Configure) {
    $rev0 = [Math]::Max(0, (Get-CurrentRevisionIndex))
    Open-Op 'tach trang doi' 'pageimg.splitSpread' 'op-pageimg.splitSpread'
    if ($Configure) { & $Configure }
    ClickControl 'op-pageimg.splitSpread-run'
    WaitFor { return ($null -eq (Ctrl (State) 'op-pageimg.splitSpread') -and (Get-CurrentRevisionIndex) -gt $rev0) } 'pageimg.splitSpread applied' 120
    $copy = Join-Path $work ('rev-' + [guid]::NewGuid().ToString('N') + '.pdf')
    Copy-Item -LiteralPath (Revision-File) -Destination $copy
    return $copy
}
function Undo-One() {
    $rev0 = Get-CurrentRevisionIndex
    Send 'action undoedit' | Out-Null
    WaitFor { return ((Get-CurrentRevisionIndex) -lt $rev0) } 'split undone' 60
}

try {
    New-Item -ItemType Directory -Force -Path $work, $dataDir, $outDir | Out-Null
    $settingsJson = (@{ theme = 'light'; language = 'vi'; defaultSaveDir = $outDir; recentFiles = @(); prefs = @{} } | ConvertTo-Json -Depth 4)
    [System.IO.File]::WriteAllText((Join-Path $dataDir 'settings.json'), $settingsJson, [System.Text.UTF8Encoding]::new($false))

    # Ảnh chụp sách mở 2000×1400: hai trang chữ, dấu ĐỎ ở trang trái, dấu XANH ở trang phải, bóng gáy sâu ở giữa.
    [void](Run-Py @'
import sys, numpy as np
from PIL import Image, ImageDraw
w, h = 2000, 1400
img = Image.new("RGB", (w, h), (238, 236, 228))
d = ImageDraw.Draw(img)
for page_x in (60, 1060):
    for i in range(16):
        d.rectangle([page_x + 60, 120 + i * 70, page_x + 800, 150 + i * 70], fill=(40, 40, 40))
d.rectangle([260, 600, 420, 760], fill=(220, 30, 30))
d.rectangle([1560, 600, 1720, 760], fill=(30, 30, 220))
a = np.asarray(img).astype(np.float32)
x = np.arange(w, dtype=np.float32)
valley = np.exp(-((x - w / 2) ** 2) / (2 * (w * 0.035) ** 2))
a *= (1 - 90 / 255.0 * valley)[None, :, None]
Image.fromarray(np.clip(a, 0, 255).astype(np.uint8)).save(sys.argv[1], "PDF", resolution=150.0)
'@ @($samplePdf))
    $sampleHash = (Get-FileHash -LiteralPath $samplePdf -Algorithm SHA256).Hash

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
    WaitFor { $s = State; return ($null -ne $s.view -and [int]$s.view.pageCount -eq 1) } 'book spread loaded'

    $src = Measure-Pdf $samplePdf
    Expect 'R8.09 precondition: one page holding both marks' ($src.Count -eq 1 -and $src[0].red -gt 100 -and $src[0].blue -gt 100) ($src | ConvertTo-Json -Compress)

    function Sum-Width($Pages) { return ($Pages | Measure-Object -Property w -Sum).Sum }

    # 1. Tự dò, thứ tự trái sang phải: khe gáy dò đúng dù bóng gáy sâu; trang 1 là trang trái (dấu đỏ), trang 2 là trang phải (dấu xanh)
    $auto = Measure-Pdf (Run-Split $null)
    Write-Output "INFO auto ltr: $($auto | ConvertTo-Json -Compress)"
    Expect 'R8.09 the spread became two pages' ($auto.Count -eq 2) "pages=$($auto.Count)"
    if ($auto.Count -eq 2) {
        $ratio = $auto[0].w / (Sum-Width $auto)
        Expect 'R8.09 the gutter is found in the middle despite the deep binding shadow (within 2%)' ([Math]::Abs($ratio - 0.5) -lt 0.02) "left share=$ratio"
        Expect 'R8.09 left-to-right: page 1 is the left page (red mark only)' ($auto[0].red -gt 100 -and $auto[0].blue -lt 20) "p1=$($auto[0] | ConvertTo-Json -Compress)"
        Expect 'R8.09 left-to-right: page 2 is the right page (blue mark only)' ($auto[1].blue -gt 100 -and $auto[1].red -lt 20) "p2=$($auto[1] | ConvertTo-Json -Compress)"
    }
    Undo-One

    # 2. Thứ tự phải sang trái: hai trang đổi chỗ
    $rtl = Measure-Pdf (Run-Split { Pick-Option 'schema-PageimgSplitSpreadParams-order' 1 'Phải sang trái' })
    Write-Output "INFO auto rtl: $($rtl | ConvertTo-Json -Compress)"
    Expect 'R8.09 right-to-left: page 1 is the right page (blue) and page 2 the left page (red)' ($rtl.Count -eq 2 -and $rtl[0].blue -gt 100 -and $rtl[0].red -lt 20 -and $rtl[1].red -gt 100 -and $rtl[1].blue -lt 20) ($rtl | ConvertTo-Json -Compress)
    Undo-One

    # 3. Chỉnh tay đường cắt: cắt ở 0,3 thì trang trái chiếm 30%
    $manual = Measure-Pdf (Run-Split {
        Pick-Option 'schema-PageimgSplitSpreadParams-mode' 1 'Theo vị trí nhập'
        Type-Field 'schema-PageimgSplitSpreadParams-x' '0.3'
    })
    Write-Output "INFO manual 0.3: $($manual | ConvertTo-Json -Compress)"
    Expect 'R8.09 a manual cut at 0.3 takes effect (left page is 30% of the width, red mark on it)' ($manual.Count -eq 2 -and [Math]::Abs($manual[0].w / (Sum-Width $manual) - 0.3) -lt 0.02 -and $manual[0].red -gt 100) ($manual | ConvertTo-Json -Compress)
    Undo-One
    Expect 'R8.09 the source file is untouched' ((Get-FileHash -LiteralPath $samplePdf -Algorithm SHA256).Hash -eq $sampleHash) 'source changed'
}
catch {
    Write-Output "ERROR: $($_.Exception.Message)"
    $script:fails++
}
finally {
    if ($proc -and -not $proc.HasExited) { try { Send 'quit' | Out-Null } catch {}; if (-not $proc.WaitForExit(5000)) { $proc.Kill() } }
    Start-Sleep -Milliseconds 300
    Remove-Item -LiteralPath $work -Recurse -Force -ErrorAction SilentlyContinue
}
if ($script:fails -gt 0) { Write-Output "FAILS: $script:fails"; exit 1 }
Write-Output 'ALL PASS'
