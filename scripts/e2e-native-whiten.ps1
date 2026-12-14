#requires -Version 7.0
<#
.SYNOPSIS
  Windows E2E for pageimg.enhance background whitening (R8.04): a yellowed scan turns white,
  the text survives and the strength is adjustable, executed against real chef-core.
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

$work = Join-Path $env:TEMP ('chef-native-whiten-' + [guid]::NewGuid().ToString('N'))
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
# Số đo của trang đầu: nền (trung vị các điểm không phải mực) và số điểm mực (tối hơn 110).
$measure = @'
import sys, json, numpy as np, pypdfium2 as pdfium
page = pdfium.PdfDocument(sys.argv[1])[0]
rgb = np.asarray(page.render(scale=1.5).to_pil().convert('RGB'), dtype=np.int32)
g = rgb.mean(axis=2)
ink = g < 110
r, gg, b = (int(np.median(rgb[..., i][~ink])) for i in range(3))
print(json.dumps({"bg": int(np.median(g[~ink])), "cast": r - b, "ink": int(ink.sum())}))
'@
function Measure-Page([string]$Pdf) { return (Run-Py $measure @($Pdf) | ConvertFrom-Json) }
function Run-Enhance([string]$Strength) {
    $rev0 = [Math]::Max(0, (Get-CurrentRevisionIndex))
    # Hộp thoại Chỉnh ảnh trang (R8.01) thay hộp thoại sinh từ schema; mức làm trắng gõ theo phần trăm.
    Open-Op 'lam dep anh trang' 'pageimg.enhance' 'adjust-pages'
    if ([string](Ctrl (State) 'adjust-whiten').checked -ne 'true') { ClickControl 'adjust-whiten' }
    WaitFor { [string](Ctrl (State) 'adjust-whiten').checked -eq 'true' } 'whiten switch on'
    if ($Strength) { Type-Field 'adjust-whiten-strength' $Strength }
    ClickControl 'page-adjust-dialog-run'
    WaitFor { return ($null -eq (Ctrl (State) 'adjust-pages') -and (Get-CurrentRevisionIndex) -gt $rev0) } 'pageimg.enhance applied' 120
    $copy = Join-Path $work ('rev-' + [guid]::NewGuid().ToString('N') + '.pdf')
    Copy-Item -LiteralPath (Revision-File) -Destination $copy
    return $copy
}
function Undo-One() {
    $rev0 = Get-CurrentRevisionIndex
    Send 'action undoedit' | Out-Null
    WaitFor { return ((Get-CurrentRevisionIndex) -lt $rev0) } 'enhance undone' 60
}

try {
    New-Item -ItemType Directory -Force -Path $work, $dataDir, $outDir | Out-Null
    $settingsJson = (@{ theme = 'light'; language = 'vi'; defaultSaveDir = $outDir; recentFiles = @(); prefs = @{} } | ConvertTo-Json -Depth 4)
    [System.IO.File]::WriteAllText((Join-Path $dataDir 'settings.json'), $settingsJson, [System.Text.UTF8Encoding]::new($false))

    # Trang scan ngả vàng: nền (235, 222, 160) có vệt sáng tối nhẹ, chữ và đường kẻ đen. Chỉ có ảnh, không có lớp chữ.
    [void](Run-Py @'
import sys
from PIL import Image, ImageDraw, ImageFont
w, h = 1275, 1650
img = Image.new("RGB", (w, h), (235, 222, 160))
d = ImageDraw.Draw(img)
for y in range(0, h, 4):                      # vệt shading dọc trang: nền hơi tối dần xuống dưới
    k = int(20 * y / h)
    d.line([(0, y), (w, y)], fill=(235 - k, 222 - k, 160 - k), width=4)
font = ImageFont.load_default(size=44)
for i in range(12):
    d.text((120, 160 + i * 110), "Hop dong mua ban so %d - dieu khoan %d" % (i + 1, 100 + i), fill=(20, 20, 20), font=font)
d.rectangle([100, 120, w - 100, h - 120], outline=(30, 30, 30), width=5)
img.save(sys.argv[1], "PDF", resolution=150.0)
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
    WaitFor { $s = State; return ($null -ne $s.view -and [int]$s.view.pageCount -eq 1) } 'yellowed scan loaded'

    $before = Measure-Page $samplePdf
    Write-Output "INFO source: bg=$($before.bg) cast=$($before.cast) ink=$($before.ink)"
    Expect 'R8.04 precondition: the source background is yellowed (not white) and has text' ($before.bg -lt 225 -and $before.ink -gt 2000) "bg=$($before.bg) ink=$($before.ink)"

    # Mặc định (mức 0,8): nền thành trắng, chữ còn
    $strong = Run-Enhance ''
    $m1 = Measure-Page $strong
    Write-Output "INFO default strength: bg=$($m1.bg) cast=$($m1.cast) ink=$($m1.ink)"
    Expect 'R8.04 default strength whitens a lot: bright background and at least 60% of the yellow cast gone' ($m1.bg -ge 235 -and $m1.cast -le 0.4 * $before.cast) "bg=$($m1.bg) cast=$($m1.cast) (source bg=$($before.bg) cast=$($before.cast))"
    Expect 'R8.04 the text is not lost at the default strength (ink within 0.8..1.25 of the source)' ($m1.ink -ge 0.8 * $before.ink -and $m1.ink -le 1.25 * $before.ink) "ink=$($m1.ink) source=$($before.ink)"
    Undo-One
    $full = Run-Enhance '100'
    $m3 = Measure-Page $full
    Write-Output "INFO strength 1: bg=$($m3.bg) cast=$($m3.cast) ink=$($m3.ink)"
    Expect 'R8.04 full strength turns the yellowed background white (brightness >= 248, cast <= 10)' ($m3.bg -ge 248 -and $m3.cast -le 10) "bg=$($m3.bg) cast=$($m3.cast)"
    Expect 'R8.04 the text is not lost at full strength either' ($m3.ink -ge 0.8 * $before.ink -and $m3.ink -le 1.25 * $before.ink) "ink=$($m3.ink) source=$($before.ink)"
    Undo-One

    # Ngưỡng chỉnh được: mức thấp cho nền kém trắng hơn mức cao
    $weak = Run-Enhance '10'
    $m2 = Measure-Page $weak
    Write-Output "INFO strength 0.1: bg=$($m2.bg) ink=$($m2.ink)"
    Expect 'R8.04 a lower strength whitens less than a higher one (the strength is adjustable)' (($m2.bg -lt $m1.bg - 5) -and ($m1.bg -lt $m3.bg)) "bg(0.1)=$($m2.bg) bg(0.8)=$($m1.bg) bg(1)=$($m3.bg)"
    Expect 'R8.04 the source file is untouched' ((Get-FileHash -LiteralPath $samplePdf -Algorithm SHA256).Hash -eq $sampleHash) 'source changed'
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
