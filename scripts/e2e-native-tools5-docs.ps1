#requires -Version 7.0
<#
.SYNOPSIS
  Windows E2E for schema-driven OpDialog (Revision, Output, Standalone modes) and PickerDialog
  opened via the command palette and executed against real chef-core.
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

$work = Join-Path $env:TEMP ('chef-native-opdialogs-' + [guid]::NewGuid().ToString('N'))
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
    $file = Join-Path $env:TEMP ('chef-e2e-' + [guid]::NewGuid().ToString('N') + '.py')
    [System.IO.File]::WriteAllText($file, $Script, [System.Text.UTF8Encoding]::new($false))
    try {
        $out = & $py -X utf8 $file @PyArgs 2>&1
        if ($LASTEXITCODE -ne 0) {
            throw "Python helper failed ($LASTEXITCODE): $($out -join "`n")"
        }
        return (($out | Out-String).Trim())
    } finally { Remove-Item -LiteralPath $file -ErrorAction SilentlyContinue }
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
import sys
from reportlab.pdfgen import canvas
from reportlab.pdfbase import pdfmetrics
from reportlab.pdfbase.ttfonts import TTFont
pdfmetrics.registerFont(TTFont("Arial", r"C:\Windows\Fonts\arial.ttf"))
c = canvas.Canvas(sys.argv[1], pagesize=(595, 842))
c.setFont("Arial", 18)
c.drawString(72, 780, "Báo cáo tiếng Việt: Nguyễn Thị Hương")
c.setFont("Arial", 12)
rows = [["Mã", "Tên hàng", "Số lượng"], ["A1", "Bút bi", "10"], ["A2", "Vở kẻ ngang", "25"]]
x0, y0, cw, rh = 72, 700, 150, 28
for r, row in enumerate(rows):
    for col, val in enumerate(row):
        c.drawString(x0 + col * cw + 6, y0 - r * rh - 19, val)
for i in range(len(rows) + 1):
    c.line(x0, y0 - i * rh, x0 + 3 * cw, y0 - i * rh)
for j in range(4):
    c.line(x0 + j * cw, y0, x0 + j * cw, y0 - len(rows) * rh)
c.showPage()
c.setFont("Arial", 14)
c.drawString(72, 780, "Trang hai: Đường Lê Lợi, Thành phố Hồ Chí Minh")
c.save()
'@
    [void](Run-Py $mkSample @($samplePdf))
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
    WaitFor { $s = State; return ($null -ne $s.view -and [int]$s.view.pageCount -eq 2) } 'sample loaded'

    function Export-As([int]$FormatIndex, [string]$OutFile) {
        Open-Command 'export' 'Xuất tài liệu' 'export-dialog'
        ClickControl 'export-format'
        ClickControl "export-format-opt-$FormatIndex"
        WaitFor { $c = Ctrl (State) 'export-format'; return ($null -ne $c) } 'format select visible'
        ClickControl 'export-dialog-run'
        WaitFor { return (Test-Path -LiteralPath $OutFile) } "output $OutFile written" 120
        Start-Sleep -Milliseconds 800
        ClickControl 'export-dialog-close'
        WaitFor { return ($null -eq (Ctrl (State) 'export-dialog')) } 'export dialog closed'
    }

    # R5.52: bảng kẻ đủ dòng cột sang Excel
    $xlsx = Join-Path $work 'sample.xlsx'
    Export-As 7 $xlsx
    $cells = Run-Py 'import openpyxl,sys; wb=openpyxl.load_workbook(sys.argv[1]); vals=[str(c.value) for ws in wb.worksheets for r in ws.iter_rows() for c in r if c.value is not None]; j="|".join(vals); print("bik" if "Bút bi" in j and "Vở kẻ ngang" in j and "25" in j else "missing: "+j)' @($xlsx)
    Expect 'R5.52 xlsx opens and holds the table cells' ($cells -eq 'bik') "cells=$cells"

    # R5.57: làm mới thành PDF sạch, font tiếng Việt đúng, số trang gần gốc
    $fresh = Join-Path $work 'sample.pdf'
    $refreshOut = Join-Path $work 'sample-lam-moi.pdf'
    Open-Command 'export' 'Xuất tài liệu' 'export-dialog'
    ClickControl 'export-format'
    ClickControl 'export-format-opt-8'
    $outPath = (Ctrl (State) 'export-output')
    Send "screenshot $(Join-Path $env:TEMP 'chef-tools5docs-refresh.bmp')" | Out-Null
    ClickControl 'export-dialog-run'
    WaitFor { return ((Get-ChildItem -LiteralPath $work -Filter '*.pdf' | Where-Object { $_.Name -ne 'sample.pdf' }).Count -ge 1) } 'refreshed pdf written' 120
    Start-Sleep -Milliseconds 800
    $refreshed = (Get-ChildItem -LiteralPath $work -Filter '*.pdf' | Where-Object { $_.Name -ne 'sample.pdf' } | Select-Object -First 1).FullName
    $info = Run-Py 'import pypdfium2 as pdfium,sys; d=pdfium.PdfDocument(sys.argv[1]); t=" ".join(p.get_textpage().get_text_range() for p in d); print(len(d), "Nguyễn Thị Hương" in t, "Hồ Chí Minh" in t)' @($refreshed)
    Expect 'R5.57 refreshed pdf opens' ($info -match '^\d+ ') "got $info"
    Expect 'R5.57 Vietnamese text is preserved' ($info -match 'True True') "got $info"
    $pages = [int](($info -split ' ')[0])
    Expect 'R5.57 page count close to source' ([math]::Abs($pages - 2) -le 1) "pages=$pages"
    Expect 'R5.57 source pdf unchanged' ((Get-FileHash -LiteralPath $samplePdf -Algorithm SHA256).Hash -eq $sampleHash) 'source changed'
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
