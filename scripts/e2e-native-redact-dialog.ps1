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
for label, extra in [("CCCD 012345678901 lien he 0912345678 end", "ngay 14/12/2026 ma 98765"), ("Trang hai khong co gi", "")]:
    pdf.add_blank_page(page_size=(612, 792))
    pg = pdf.pages[-1]
    pg.Resources = pikepdf.Dictionary(Font=pikepdf.Dictionary(F1=font))
    pg.Contents = pdf.make_stream(f"BT /F1 24 Tf 72 700 Td ({label}) Tj ET BT /F1 24 Tf 72 650 Td ({extra}) Tj ET".encode())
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

    # -----------------------------------------------------------------------
    # Che thông tin mật viết tay (R5.49): tìm CCCD và số điện thoại, che vĩnh viễn, kiểm chữ đã mất
    # -----------------------------------------------------------------------
    Open-Command 'che thong tin' 'Che thông tin mật' 'redact-dialog'
    Expect 'R5.49 hand-written redact dialog replaces schema dialog' ($null -eq (Ctrl (State) 'op-redact.apply')) 'schema dialog still present'
    Expect 'R5.49 apply is locked before any search' ((Ctrl (State) 'redact-dialog-run').disabled -eq $true) 'run enabled too early'
    ClickControl 'redact-find'
    WaitFor { $c = Ctrl (State) 'redact-dialog-run'; return ($null -ne $c -and (-not $c.disabled)) } 'matches found and selected' 60
    Send "screenshot $(Join-Path $env:TEMP 'chef-redact-dialog.bmp')" | Out-Null
    ClickControl 'redact-dialog-run'
    WaitFor {
        $s = State
        $undo = Ctrl $s 'viewer-undo'
        return ($null -eq (Ctrl $s 'redact-dialog') -and (Get-CurrentRevisionIndex) -gt -1 -and $null -ne $undo -and (-not $undo.disabled))
    } 'redact.apply applied as a revision' 90
    Expect 'R5.49 redaction created a revision' ((Get-CurrentRevisionIndex) -eq 1) "got rev $((Get-CurrentRevisionIndex))"
    $probe = 'import pypdfium2 as p,sys,glob,os
files=sorted(glob.glob(sys.argv[1]+"/**/*.pdf",recursive=True),key=os.path.getmtime)
doc=p.PdfDocument(files[-1])
txt="".join(doc[i].get_textpage().get_text_range() for i in range(len(doc)))
print(("CCCD" in txt),("012345678901" in txt),("0912345678" in txt),("hai" in txt))'
    $res = Run-Py $probe @((Join-Path $dataDir 'sessions'))
    Expect 'R5.49 labels and other text kept, secrets gone from extracted text' ($res -eq 'True False False True') "got: $res"
    # Criterion 1 with pikepdf too: the secrets are in no content stream and nowhere in the raw bytes of the new revision.
    $probeRaw = @'
import pikepdf, sys, glob, os
files = sorted(glob.glob(sys.argv[1] + "/**/*.pdf", recursive=True), key=os.path.getmtime)
path = files[-1]
secrets = [b"012345678901", b"0912345678"]
raw = open(path, "rb").read()
found_raw = any(sec in raw for sec in secrets)
found_stream = False
with pikepdf.open(path) as pdf:
    for obj in pdf.objects:
        if isinstance(obj, pikepdf.Stream):
            try:
                data = obj.read_bytes()
            except Exception:
                continue
            if any(sec in data for sec in secrets):
                found_stream = True
    pages = len(pdf.pages)
print(found_raw, found_stream, pages)
'@
    $resRaw = Run-Py $probeRaw @((Join-Path $dataDir 'sessions'))
    Expect 'R5.49 (1) pikepdf: the secrets are in no decoded stream and not in the raw file bytes' ($resRaw -eq 'False False 2') "got: $resRaw"
    # Criterion 3: the black boxes sit exactly where the secrets were (boxes taken from the ORIGINAL file, pixels from the redacted one).
    $probeBox = @'
import sys, glob, os, numpy as np, pypdfium2 as pdfium
original, sessions = sys.argv[1], sys.argv[2]
files = sorted(glob.glob(sessions + "/**/*.pdf", recursive=True), key=os.path.getmtime)
src = pdfium.PdfDocument(original)[0]
tp = src.get_textpage()
text = tp.get_text_range()
H = src.get_height()
red = pdfium.PdfDocument(files[-1])[0]
sc = 3
img = np.array(red.render(scale=sc).to_pil().convert("L")).astype(int)
out = []
for secret in ("012345678901", "0912345678", "CCCD"):
    start = text.index(secret)
    boxes = [tp.get_charbox(start + k) for k in range(len(secret))]
    l = min(b[0] for b in boxes); r = max(b[2] for b in boxes)
    b_ = min(b[1] for b in boxes); t_ = max(b[3] for b in boxes)
    x0, x1 = int(l * sc), int(r * sc)
    y0, y1 = int((H - t_) * sc), int((H - b_) * sc)
    region = img[y0:y1, x0:x1]
    out.append(round(float((region < 40).mean()), 2))
print(*out)
'@
    $fr = (Run-Py $probeBox @($samplePdf, (Join-Path $dataDir 'sessions'))) -split '\s+'
    Write-Host "INFO black fraction in the boxes (CCCD number, phone, label CCCD): $($fr -join ' ')"
    Expect 'R5.49 (3) the black boxes cover the ID number and the phone number (>= 90% black pixels)' ([double]$fr[0] -ge 0.9 -and [double]$fr[1] -ge 0.9) "fractions: $($fr -join ' ')"
    Expect 'R5.49 (3) the label that was not redacted is not boxed (< 50% black)' ([double]$fr[2] -lt 0.5) "fractions: $($fr -join ' ')"
    $probeNeg = 'import pypdfium2 as p,sys,glob,os
files=sorted(glob.glob(sys.argv[1]+"/**/*.pdf",recursive=True),key=os.path.getmtime)
doc=p.PdfDocument(files[-1])
txt=doc[0].get_textpage().get_text_range()
print(("14/12/2026" in txt),("98765" in txt))'
    $resNeg = Run-Py $probeNeg @((Join-Path $dataDir 'sessions'))
    Expect 'R5.49 (2) a date and a five-digit number are not mistaken for an ID or a phone number and stay readable' ($resNeg -eq 'True True') "got: $resNeg"
    Send 'action undoedit' | Out-Null
    WaitFor { return ((Get-CurrentRevisionIndex) -eq 0) } 'redaction undone'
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
