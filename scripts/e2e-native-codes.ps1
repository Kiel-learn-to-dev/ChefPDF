#requires -Version 7.0
<#
.SYNOPSIS
  Windows E2E for QR codes and barcodes (overlay.qrCode, overlay.barcode, R5.37). No standard decoder is installed on this
  machine (OpenCV's QRCodeDetector returns nothing even for pristine segno images), so the modules/bars are rebuilt from
  the RENDERED page (pdfium pixels) and compared with the reference encoders (segno, python-barcode).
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

$work = Join-Path $env:TEMP ('chef-native-codes-' + [guid]::NewGuid().ToString('N'))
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
for _ in range(3):
    pdf.add_blank_page(page_size=(612, 792))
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
        return ($null -ne $s.view -and [int]$s.view.pageCount -eq 3)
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
    $readCode = @'
import sys, json, numpy as np, pypdfium2 as pdfium, warnings
warnings.simplefilter("ignore")
pdf_path, index, mode, kind, content, level = sys.argv[1], int(sys.argv[2]), sys.argv[3], sys.argv[4], sys.argv[5], sys.argv[6]
page = pdfium.PdfDocument(pdf_path)[index]
scale = 8
img = np.array(page.render(scale=scale, grayscale=True).to_pil())
dark = img < 128
ys, xs = np.where(dark)
if len(xs) == 0:
    print(json.dumps({"found": False})); sys.exit(0)
x0, x1, y0, y1 = int(xs.min()), int(xs.max()), int(ys.min()), int(ys.max())
if mode == "qr":
    import segno
    ref = [[int(v) for v in row] for row in segno.make(content, error=level, micro=False).matrix]
    n = len(ref)
    pm_x = (x1 - x0 + 1) / n
    pm_y = (y1 - y0 + 1) / n
    got = [[int(dark[int(y0 + (r + 0.5) * pm_y), int(x0 + (c + 0.5) * pm_x)]) for c in range(n)] for r in range(n)]
    bad = sum(1 for r in range(n) for c in range(n) if got[r][c] != ref[r][c])
    print(json.dumps({"found": True, "n": n, "bad": bad, "square": abs((x1 - x0) - (y1 - y0)) <= 2, "box": [x0, y0, x1, y1], "scale": scale}))
else:
    import barcode
    opts = {"add_checksum": False} if kind == "code39" else None
    bits = str(barcode.get(kind, content, options=opts).build()[0])
    pm = (x1 - x0 + 1) / len(bits)
    yy = int((y0 + y1) / 2)
    got = "".join("1" if dark[yy, int(x0 + (i + 0.5) * pm)] else "0" for i in range(len(bits)))
    others = {}
    for k in ("code128", "ean13", "code39"):
        if k != kind:
            try:
                o = {"add_checksum": False} if k == "code39" else None
                others[k] = str(barcode.get(k, content, options=o).build()[0])
            except Exception:
                pass
    print(json.dumps({"found": True, "len": len(bits), "bad": sum(1 for a, b in zip(got, bits) if a != b), "sameAsOtherKind": [k for k, v in others.items() if v == bits], "box": [x0, y0, x1, y1], "scale": scale}))
'@
    function Latest-Pdf() {
        $metaFile = Get-ChildItem -LiteralPath (Join-Path $dataDir 'sessions') -Filter 'meta.json' -Recurse | Select-Object -First 1
        $meta = Get-Content -LiteralPath $metaFile.FullName -Raw | ConvertFrom-Json
        return (Join-Path $metaFile.DirectoryName ('rev-{0:D4}.pdf' -f [int]$meta.revision))
    }
    function Pick-Kind([string]$FieldId, [int]$Downs) {
        Ensure-Visible $FieldId
        ClickControl $FieldId
        Start-Sleep -Milliseconds 150
        for ($k = 0; $k -lt $Downs; $k++) { Send 'key 40' | Out-Null; Start-Sleep -Milliseconds 100 }
        Send 'key 13' | Out-Null
        Start-Sleep -Milliseconds 200
    }
    # Opens the dialog of one op, fills text fields, optionally picks the barcode kind, runs, returns after the new revision loads.
    function Run-Code([string]$Query, [string]$Title, [string]$Id, [string]$Def, [hashtable]$Fields, [int]$KindDowns = 0) {
        $script:dialogId = "op-$Id"
        $script:prefix = "schema-$Def-"
        $rev0 = [math]::Max(0, (Get-CurrentRevisionIndex))
        Open-Command $Query $Title $script:dialogId
        foreach ($name in $Fields.Keys) { Set-Field $name ([string]$Fields[$name]) }
        if ($KindDowns -gt 0) { Pick-Kind ($script:prefix + 'kind') $KindDowns }
        Ensure-Visible "$script:dialogId-run"
        ClickControl "$script:dialogId-run"
        WaitFor {
            $s = State
            $undo = Ctrl $s 'viewer-undo'
            return ($null -eq (Ctrl $s $script:dialogId) -and (Get-CurrentRevisionIndex) -gt $rev0 -and $null -ne $undo -and (-not $undo.disabled))
        } "$Id applied and reloaded" 60
        return $rev0
    }
    function Undo-To([int]$Rev0) {
        Send 'action undoedit' | Out-Null
        WaitFor { (Get-CurrentRevisionIndex) -eq $Rev0 } 'undone'
    }
    function Read-Code([int]$PageIndex, [string]$Mode, [string]$Kind, [string]$Content, [string]$Level = 'M') {
        $r = Run-Py $readCode @((Latest-Pdf), [string]$PageIndex, $Mode, $Kind, $Content, $Level)
        return ($r | ConvertFrom-Json)
    }

    # (1) QR on all three pages; content differs per page through {bates} (R5.37 criterion 3) and carries Vietnamese text.
    $rev0 = Run-Code 'ma qr' 'Mã QR' 'overlay.qrCode' 'OverlayQrCodeParams' ([ordered]@{ pages = '1-3'; content = 'HS-Việt-{bates}' })
    $codes = @()
    foreach ($i in 0..2) {
        $expect = 'HS-Việt-{0:D6}' -f ($i + 1)
        $q = Read-Code $i 'qr' '' $expect
        Write-Output "INFO qr page $($i + 1): $($q | ConvertTo-Json -Compress)"
        $codes += $q
        Expect "R5.37 QR page $($i + 1) holds '$expect' (all modules equal the reference encoder)" ($q.found -and $q.bad -eq 0 -and $q.square) ($q | ConvertTo-Json -Compress)
    }
    # A page-1 symbol must not be accepted as the page-2 content: the codes differ from page to page.
    $cross = Read-Code 0 'qr' '' ('HS-Việt-{0:D6}' -f 2)
    Expect 'R5.37 QR of page 1 is not the code of page 2 (each page has its own code)' ($cross.found -and $cross.bad -gt 0) ($cross | ConvertTo-Json -Compress)
    Undo-To $rev0

    # (2) QR keeps working at the highest error-correction level and with a custom size.
    $rev0 = Run-Code 'ma qr' 'Mã QR' 'overlay.qrCode' 'OverlayQrCodeParams' ([ordered]@{ content = 'https://chef.example.test/ho-so/42'; size = '30' })
    $q = Read-Code 0 'qr' '' 'https://chef.example.test/ho-so/42'
    Expect 'R5.37 QR with a URL (default level M, 30 mm box) matches the reference encoder' ($q.found -and $q.bad -eq 0) ($q | ConvertTo-Json -Compress)
    $mm = ([double]$q.box[2] - [double]$q.box[0] + 1) / [double]$q.scale / 72.0 * 25.4
    $expectedMm = 30.0 * $q.n / ($q.n + 8)
    Expect 'R5.37 QR size follows the dialog (dark area = 30 mm box minus its quiet zone)' ([math]::Abs($mm - $expectedMm) -lt 0.6) ("dark width {0:N2} mm, expected {1:N2} mm" -f $mm, $expectedMm)
    Undo-To $rev0

    # (3) Barcodes: the three kinds (Code 128 is the default; Down 1 = EAN-13, Down 2 = Code 39).
    $rev0 = Run-Code 'ma vach' 'Mã vạch' 'overlay.barcode' 'OverlayBarcodeParams' ([ordered]@{ content = 'VB-0042' })
    $b = Read-Code 0 'bar' 'code128' 'VB-0042'
    Expect 'R5.37 Code 128 bars equal the reference symbol' ($b.found -and $b.bad -eq 0) ($b | ConvertTo-Json -Compress)
    Undo-To $rev0
    $rev0 = Run-Code 'ma vach' 'Mã vạch' 'overlay.barcode' 'OverlayBarcodeParams' ([ordered]@{ content = '590123412345' }) 1
    $b = Read-Code 0 'bar' 'ean13' '590123412345'
    Expect 'R5.37 EAN-13 bars equal the reference symbol (check digit added)' ($b.found -and $b.bad -eq 0 -and @($b.sameAsOtherKind).Count -eq 0) ($b | ConvertTo-Json -Compress)
    Undo-To $rev0
    $rev0 = Run-Code 'ma vach' 'Mã vạch' 'overlay.barcode' 'OverlayBarcodeParams' ([ordered]@{ content = 'CHEF42' }) 2
    $b = Read-Code 0 'bar' 'code39' 'CHEF42'
    Expect 'R5.37 Code 39 bars equal the reference symbol' ($b.found -and $b.bad -eq 0) ($b | ConvertTo-Json -Compress)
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
