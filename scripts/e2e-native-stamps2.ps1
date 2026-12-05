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

$work = Join-Path $env:TEMP ('chef-native-stamps2-' + [guid]::NewGuid().ToString('N'))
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
pdf = pikepdf.new()
font = pdf.make_indirect(pikepdf.Dictionary(
    Type=pikepdf.Name.Font, Subtype=pikepdf.Name.Type1, BaseFont=pikepdf.Name.Helvetica
))
for label in ["Hello Page 1", "Hello Page 2"]:
    pdf.add_blank_page(page_size=(612, 792))
    pg = pdf.pages[-1]
    pg.Resources = pikepdf.Dictionary(Font=pikepdf.Dictionary(F1=font))
    pg.Contents = pdf.make_stream(f"BT /F1 24 Tf 72 700 Td ({label}) Tj ET".encode())
pdf.save(sys.argv[1])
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

    WaitFor {
        $s = State
        return ($null -ne $s.view -and [int]$s.view.pageCount -eq 2)
    } 'initial 2-page sample.pdf loaded'

    $sizeBefore = Run-Py 'import pikepdf,sys; d=pikepdf.open(sys.argv[1]); print(sum(len(p.Contents.read_bytes()) if not isinstance(p.Contents, pikepdf.Array) else sum(len(c.read_bytes()) for c in p.Contents) for p in d.pages))' @($samplePdf)
    $steps = @(
        @{ q = 'watermark'; id = 'op-overlay.watermark'; code = 'R5.29'; field = 'schema-OverlayWatermarkParams-text'; value = 'BAN NHAP' }
    )
    $n = 0
    foreach ($st in $steps) {
        $n++
        Send 'action openpalette' | Out-Null
        WaitFor { $s = State; return ($s.palette.open -and $s.palette.query -eq '') } "palette open for $($st.q)"
        Send "char $($st.q)" | Out-Null
        WaitFor { $s = State; return ($s.palette.query -eq $st.q -and $s.palette.results.Count -gt 0) } "palette results for $($st.q)"
        Send 'action submit' | Out-Null
        WaitFor { $null -ne (Ctrl (State) $st.id) } "dialog $($st.id) open"
        if ($st.field) { ClickControl $st.field; Send "char $($st.value)" | Out-Null }
        if ($st.xy) { ClickControl $st.xy[0]; Send 'char 20' | Out-Null; ClickControl $st.xy[1]; Send 'char 20' | Out-Null }
        ClickControl "$($st.id)-run"
        $want = $n
        WaitFor { $s = State; return ($null -eq (Ctrl $s $st.id) -and (Get-CurrentRevisionIndex) -eq $want) } "$($st.id) applied" 90
        Expect "$($st.code) $($st.id) created revision $n" ((Get-CurrentRevisionIndex) -eq $n) "rev $((Get-CurrentRevisionIndex))"
    }
    # R5.34: hộp thoại Header/Footer viết tay
    Send 'action openpalette' | Out-Null
    WaitFor { $s = State; return ($s.palette.open -and $s.palette.query -eq '') } 'palette open for header'
    Send 'char header' | Out-Null
    WaitFor { $s = State; return ($s.palette.query -eq 'header' -and $s.palette.results.Count -gt 0) } 'palette results for header'
    Send 'action submit' | Out-Null
    WaitFor { $null -ne (Ctrl (State) 'header-footer-dialog') } 'header/footer dialog open'
    Expect 'R5.34 hand-written dialog replaces schema dialog' ($null -eq (Ctrl (State) 'op-overlay.headerFooter')) 'schema dialog still present'
    ClickControl 'hf-header-center'
    Send 'char TIEU DE HO SO' | Out-Null
    Send "screenshot $(Join-Path $env:TEMP 'chef-header-footer-dialog.bmp')" | Out-Null
    ClickControl 'header-footer-dialog-run'
    WaitFor { $s = State; return ($null -eq (Ctrl $s 'header-footer-dialog') -and (Get-CurrentRevisionIndex) -eq 2) } 'header/footer applied' 90
    Expect 'R5.34 header/footer created revision 2' ((Get-CurrentRevisionIndex) -eq 2) "rev $((Get-CurrentRevisionIndex))"
    Send 'action saveedit' | Out-Null
    $probe = 'import pikepdf,sys,re
d=pikepdf.open(sys.argv[1])
tags=0; which=[]
def streams(obj):
    for x in (obj if isinstance(obj, pikepdf.Array) else [obj]):
        yield x.read_bytes()
def walk(res, seen):
    for name, xo in (res.get("/XObject") or {}).items():
        if xo.objgen in seen: continue
        seen.add(xo.objgen)
        yield xo.read_bytes()
        if "/Resources" in xo: yield from walk(xo.Resources, seen)
for p in d.pages:
    data = b"".join(streams(p.Contents))
    allb = data + b"".join(walk(p.Resources, set()))
    if b"/ChefOverlay" in allb and b"watermark" in allb: tags += 1; which.append(d.pages.index(p) if hasattr(d.pages,"index") else -1)
print("tagged", tags, "of", len(d.pages), "pages", which, "gs", sum(len(p.Resources.get("/ExtGState") or {}) for p in d.pages))'
    WaitFor { $o = Run-Py $probe @($samplePdf); return ($o -match 'tagged [1-9]') } 'saved file has the standard watermark tag' 60
    $o = Run-Py $probe @($samplePdf)
    $txt = Run-Py 'import pypdfium2 as pdfium,sys; t=pdfium.PdfDocument(sys.argv[1])[0].get_textpage().get_text_range(); print("hdr" if "TIEU DE HO SO" in t else "nohdr", "ftr" if "Trang 1/2" in t else "noftr")' @($samplePdf)
    Expect 'R5.34 header text and footer variables on the page' ($txt -eq 'hdr ftr') "probe=$txt"
    Expect 'R5.29 standard watermark tag on the current page only (dialog default)' ($o -match 'tagged 1 of 2 pages \[0\]') "probe=$o"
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
