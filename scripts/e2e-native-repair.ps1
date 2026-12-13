#requires -Version 7.0
<#
.SYNOPSIS
  Windows E2E for convert.imagesToPdf (R5.22): repair a file whose xref is damaged (new copy beside it, original untouched)
  and report a file that cannot be repaired, executed against real chef-core.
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

$work = Join-Path $env:TEMP ('chef-native-repair-' + [guid]::NewGuid().ToString('N'))
$dataDir = Join-Path $work 'userdata'
$outDir = Join-Path $work 'out'
$log = Join-Path $work 'app.log'
$brokenPdf = Join-Path $work 'broken.pdf'
$garbagePdf = Join-Path $work 'garbage.pdf'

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


function Start-App([string]$PdfPath, [string]$OpenPdfs = '') {
    $env:CHEF_E2E = '1'
    if ($OpenPdfs) { $env:CHEF_E2E_OPEN_PDFS = $OpenPdfs }
    $env:CHEF_USER_DATA_DIR = $dataDir
    $script:pipe = $null; $script:token = $null
    $appLog = Join-Path $work ("app-" + [guid]::NewGuid().ToString('N') + ".log")
    $script:log = $appLog
    try {
        $script:proc = Start-Process -FilePath $Exe -ArgumentList ('"' + $PdfPath + '"') -PassThru -RedirectStandardError $appLog -WindowStyle Hidden
    } finally {
        Restore-Env 'CHEF_E2E' $oldE2E
        Restore-Env 'CHEF_USER_DATA_DIR' $oldUserData
        Remove-Item Env:CHEF_E2E_OPEN_PDFS -ErrorAction SilentlyContinue
    }
    WaitFor {
        if (-not (Test-Path -LiteralPath $appLog)) { return $false }
        $text = [string](Get-Content -LiteralPath $appLog -Raw -ErrorAction SilentlyContinue)
        $script:pipe = [regex]::Match($text, 'chef-native-\d+').Value
        $script:token = [regex]::Match($text, 'CHEF_DEBUG_TOKEN=([0-9a-f]+)').Groups[1].Value
        return ($script:pipe -and $script:token)
    } 'debug pipe/token'
}
function Stop-App() {
    if ($script:proc -and -not $script:proc.HasExited) {
        try { Send 'quit' | Out-Null } catch {}
        if (-not $script:proc.WaitForExit(5000)) { $script:proc.Kill() }
    }
}
function New-PdfNames() { return @(Get-ChildItem -LiteralPath $work -Filter '*.pdf' | % { $_.Name }) }

try {
    New-Item -ItemType Directory -Force -Path $work, $dataDir, $outDir | Out-Null
    $settingsJson = (@{ theme = 'light'; language = 'vi'; defaultSaveDir = $outDir; recentFiles = @(); prefs = @{} } | ConvertTo-Json -Depth 4)
    [System.IO.File]::WriteAllText((Join-Path $dataDir 'settings.json'), $settingsJson, [System.Text.UTF8Encoding]::new($false))

    # Fixtures: PDF 2 trang có xref hỏng (startxref sai, bảng xref rỗng) và một file rác không phải PDF.
    [void](Run-Py @'
import pikepdf, sys, re
pdf = pikepdf.new()
font = pdf.make_indirect(pikepdf.Dictionary(Type=pikepdf.Name.Font, Subtype=pikepdf.Name.Type1, BaseFont=pikepdf.Name.Helvetica))
for label in ["Hello Page 1", "Hello Page 2"]:
    pdf.add_blank_page(page_size=(612, 792))
    pg = pdf.pages[-1]
    pg.Resources = pikepdf.Dictionary(Font=pikepdf.Dictionary(F1=font))
    pg.Contents = pdf.make_stream(f"BT /F1 24 Tf 72 700 Td ({label}) Tj ET".encode())
tmp = sys.argv[1] + ".good"
pdf.save(tmp, object_stream_mode=pikepdf.ObjectStreamMode.disable)
b = open(tmp, "rb").read()
b = re.sub(rb"startxref\s+\d+", b"startxref\n99999", b)
i = b.index(b"xref\n0 ")
b = b[:i] + b"xref\n0 3\n" + b"0000000000 65535 f \n" * 3 + b[b.index(b"trailer"):]
open(sys.argv[1], "wb").write(b)
import os
os.remove(tmp)
open(sys.argv[2], "wb").write(b"%PDF-1.4\nthis is not a pdf at all\n" + os.urandom(200))
'@ @($brokenPdf, $garbagePdf))
    $brokenHash = (Get-FileHash -LiteralPath $brokenPdf -Algorithm SHA256).Hash
    $garbageHash = (Get-FileHash -LiteralPath $garbagePdf -Algorithm SHA256).Hash

    # --- 1. xref hỏng: vẫn mở được, sửa ra một file mới đủ trang, file gốc không đổi ---
    Start-App $brokenPdf
    WaitFor { $s = State; return ($null -ne $s.view -and [int]$s.view.pageCount -eq 2) } 'broken.pdf still opens with 2 pages'
    Expect 'R5.22 a file with a damaged xref still opens' ([int](State).view.pageCount -eq 2) 'page count is not 2'
    $before = New-PdfNames
    Send 'action openpalette' | Out-Null
    WaitFor { $s = State; return ($s.palette.open -and $s.palette.query -eq '') } 'palette open'
    Send 'char sua file hong' | Out-Null
    WaitFor { $s = State; return ($s.palette.query -eq 'sua file hong' -and @($s.palette.results | ? id -eq 'doc.repair').Count -gt 0) } 'palette result doc.repair'
    $s = State
    $want = [array]::IndexOf(@($s.palette.results | % { $_.id }), 'doc.repair')
    for ($k = [int]$s.palette.selected; $k -lt $want; $k++) { Send 'key 40' | Out-Null; Start-Sleep -Milliseconds 80 }
    WaitFor { (State).palette.selected -eq $want } 'doc.repair selected'
    Send 'action submit' | Out-Null
    WaitFor { $null -ne (Ctrl (State) 'op-doc.repair') } 'repair dialog open'
    ClickControl 'op-doc.repair-run'
    WaitFor { $s = State; return ($null -eq (Ctrl $s 'op-doc.repair')) -or ($null -ne (Ctrl $s 'op-doc.repair-result')) } 'repair finished' 90
    $new = @((New-PdfNames) | ? { $before -notcontains $_ })
    Expect 'R5.22 repair wrote one new PDF beside the source' ($new.Count -eq 1) "new: $($new -join ',')"
    if ($new.Count -eq 1) {
        $info = Run-Py 'import pikepdf,sys,pypdfium2 as p; print(len(pikepdf.Pdf.open(sys.argv[1]).pages), len(p.PdfDocument(sys.argv[1])))' @((Join-Path $work $new[0]))
        Expect 'R5.22 repaired copy has both pages and opens in pdfium' ($info -eq '2 2') "got '$info'"
    }
    Expect 'R5.22 the damaged source is byte-for-byte unchanged' ((Get-FileHash -LiteralPath $brokenPdf -Algorithm SHA256).Hash -eq $brokenHash) 'source changed'
    Stop-App

    # --- 2. file không khôi phục được: báo bằng tiếng Việt, không đổi file ---
    Start-App $garbagePdf
    $msg = ''
    WaitFor {
        $s = State
        $m = [string]$s.tabMessage
        if (-not $m -and $null -ne $s.message) { $m = [string]($s.message | ConvertTo-Json -Compress) }
        $script:msg = $m
        return ($m.Length -gt 0)
    } 'a message for the unreadable file' 30
    Write-Output "INFO message: $script:msg"
    Expect 'R5.22 unreadable file is reported in Vietnamese, by file name, without a raw engine error' (($script:msg -like '*Không mở được garbage.pdf: tệp bị hỏng hoặc không phải PDF.*') -and ($script:msg -notmatch 'Pdfium|FormatError')) "message=$script:msg"
    Expect 'R5.22 the unreadable file is unchanged' ((Get-FileHash -LiteralPath $garbagePdf -Algorithm SHA256).Hash -eq $garbageHash) 'garbage changed'
    Stop-App

    # --- 3. thao tác sửa lỗi chạy trên file không khôi phục được: hộp thoại báo bằng tiếng Việt ---
    Start-App $brokenPdf $garbagePdf
    WaitFor { $s = State; return ($null -ne $s.view -and [int]$s.view.pageCount -eq 2) } 'broken.pdf open for the repair dialog'
    Send 'action openpalette' | Out-Null
    WaitFor { $s = State; return ($s.palette.open -and $s.palette.query -eq '') } 'palette open (3)'
    Send 'char sua file hong' | Out-Null
    WaitFor { $s = State; return ($s.palette.query -eq 'sua file hong' -and @($s.palette.results | ? id -eq 'doc.repair').Count -gt 0) } 'palette result doc.repair (3)'
    $s = State
    $want = [array]::IndexOf(@($s.palette.results | % { $_.id }), 'doc.repair')
    for ($k = [int]$s.palette.selected; $k -lt $want; $k++) { Send 'key 40' | Out-Null; Start-Sleep -Milliseconds 80 }
    WaitFor { (State).palette.selected -eq $want } 'doc.repair selected (3)'
    Send 'action submit' | Out-Null
    WaitFor { $null -ne (Ctrl (State) 'op-doc.repair') } 'repair dialog open (3)'
    ClickControl 'NamedInteger("op-browse", 0)'
    Start-Sleep -Milliseconds 400
    ClickControl 'op-doc.repair-run'
    Start-Sleep -Seconds 6
    $res = Ctrl (State) 'op-doc.repair-result'
    $detail = [string](Ctrl (State) 'op-doc.repair-result-detail').value
    Expect 'R5.22 repairing an unrecoverable file ends in an error result' ($null -ne $res -and [string]$res.value -eq 'error') "result=$($res.value)"
    Expect 'R5.22 the repair dialog explains it in Vietnamese, not with the core error text' (($detail -eq 'File bị hỏng hoặc không phải PDF.') -and ($detail -notmatch 'Not repairable|INVALID_PDF')) "detail=$detail"
    Expect 'R5.22 the unrecoverable source is unchanged after the repair attempt' ((Get-FileHash -LiteralPath $garbagePdf -Algorithm SHA256).Hash -eq $garbageHash) 'garbage changed'
    Expect 'R5.22 no repaired copy is left for the unrecoverable file' (-not (Test-Path -LiteralPath (Join-Path $work 'garbage-da-sua.pdf'))) 'garbage-da-sua.pdf exists'
    Stop-App
}
catch {
    Write-Output "ERROR: $($_.Exception.Message)"
    $script:fails++
}
finally {
    Stop-App
    Restore-Env 'CHEF_E2E' $oldE2E
    Restore-Env 'CHEF_USER_DATA_DIR' $oldUserData
    Start-Sleep -Milliseconds 300
    Remove-Item -LiteralPath $work -Recurse -Force -ErrorAction SilentlyContinue
}
if ($script:fails -gt 0) { Write-Output "FAILS: $script:fails"; exit 1 }
Write-Output 'ALL PASS'
