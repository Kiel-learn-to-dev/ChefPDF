#requires -Version 7.0
<#
.SYNOPSIS
  Windows E2E for managing the overlays added to a document (overlay.listOverlays / overlay.remove, R5.39): remove one added
  item without touching the others or the original content, then undo.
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

$work = Join-Path $env:TEMP ('chef-native-ovmanage-' + [guid]::NewGuid().ToString('N'))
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
font = pdf.make_indirect(pikepdf.Dictionary(
    Type=pikepdf.Name.Font, Subtype=pikepdf.Name.Type1, BaseFont=pikepdf.Name.Helvetica
))
for label in ["Body Alpha", "Body Beta", "Body Gamma"]:
    pdf.add_blank_page(page_size=(612, 792))
    pg = pdf.pages[-1]
    pg.Resources = pikepdf.Dictionary(Font=pikepdf.Dictionary(F1=font))
    pg.Contents = pdf.make_stream(f"BT /F1 24 Tf 72 400 Td ({label}) Tj ET".encode())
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
    # Reads every page: the text (original body + page numbers) and whether the QR sits in the top-left corner.
    $readState = @'
import sys, json, numpy as np, pypdfium2 as pdfium, warnings
warnings.simplefilter("ignore")
doc = pdfium.PdfDocument(sys.argv[1])
out = []
for i in range(len(doc)):
    page = doc[i]
    text = page.get_textpage().get_text_range().replace("\r", " ").replace("\n", " ")
    img = np.array(page.render(scale=2, grayscale=True).to_pil())
    corner = img[:int(img.shape[0] * 0.2), :int(img.shape[1] * 0.3)]
    out.append({"text": text.strip(), "qrDark": int((corner < 128).sum())})
print(json.dumps(out, ensure_ascii=False))
'@
    function Page-State() {
        return @((Run-Py $readState @((Latest-Pdf))) | ConvertFrom-Json)
    }
    function Joined($Pages) { return (@($Pages | ForEach-Object { $_.text }) -join ' | ') }

    # Add two kinds of overlay in two runs: page numbers ("Trang N") and a QR code per page.
    $rev0 = Run-Code 'danh so trang' 'Đánh số trang' 'overlay.pageNumbers' 'OverlayPageNumbersParams' ([ordered]@{ pages = '1-3'; template = 'Trang {page}' })
    $null = Run-Code 'ma qr' 'Mã QR' 'overlay.qrCode' 'OverlayQrCodeParams' ([ordered]@{ pages = '1-3'; content = 'DOC-{page}' })
    $both = Page-State
    Write-Output "INFO with both overlays: $(Joined $both) | qrDark=$(@($both | ForEach-Object { $_.qrDark }) -join ',')"
    Expect 'R5.39 setup: body text, page numbers and QR are all on the three pages' (((Joined $both) -match 'Body Alpha') -and ((Joined $both) -match 'Trang 1') -and ((Joined $both) -match 'Trang 3') -and (@($both | Where-Object { $_.qrDark -gt 50 }).Count -eq 3)) (Joined $both)
    $revBoth = Get-CurrentRevisionIndex

    # Picker: the list shows the added items; remove only the page numbers.
    Open-Command 'quan ly dau da them' 'Gỡ dấu đã thêm' 'picker-overlays'
    WaitFor { $null -ne (Ctrl (State) 'picker-all') } 'picker-overlays loaded the overlay list'
    $rows = @((State).controls.controls | Where-Object { $_.id -like 'NamedInteger("picker-row"*' })
    Write-Output ("INFO picker rows: " + (($rows | ForEach-Object { "$($_.id) [$($_.name)] value=$($_.value) checked=$($_.checked)" }) -join ' ;; '))
    Expect 'R5.39 the picker lists the two added items (one row per added group)' ($rows.Count -eq 2) "rows=$($rows.Count)"
    $numberRow = $rows | Where-Object { ([string]$_.name + [string]$_.value) -match 'Trang|[Ss]ố trang|page' } | Select-Object -First 1
    Expect 'R5.39 a row is labelled as the page numbers' ($null -ne $numberRow) (($rows | ForEach-Object { $_.name }) -join ' ;; ')
    if ($null -ne $numberRow) { ClickControl $numberRow.id }
    ClickControl 'picker-overlays-run'
    WaitFor {
        $s = State
        $undo = Ctrl $s 'viewer-undo'
        return ($null -eq (Ctrl $s 'picker-overlays') -and (Get-CurrentRevisionIndex) -gt $revBoth -and $null -ne $undo -and (-not $undo.disabled))
    } 'selected overlay removed and reloaded' 60
    $after = Page-State
    Write-Output "INFO after removing the page numbers: $(Joined $after) | qrDark=$(@($after | ForEach-Object { $_.qrDark }) -join ',')"
    Expect 'R5.39 (1) the chosen item is gone: no page numbers left' (-not ((Joined $after) -match 'Trang \d')) (Joined $after)
    Expect 'R5.39 (1) the original content is untouched' (((Joined $after) -match 'Body Alpha') -and ((Joined $after) -match 'Body Beta') -and ((Joined $after) -match 'Body Gamma')) (Joined $after)
    Expect 'R5.39 (2) the other added item (QR) is still on every page' (@($after | Where-Object { $_.qrDark -gt 50 }).Count -eq 3) "qrDark=$(@($after | ForEach-Object { $_.qrDark }) -join ',')"

    # Undo brings the removed item back.
    Send 'action undoedit' | Out-Null
    WaitFor { (Get-CurrentRevisionIndex) -eq $revBoth } 'overlay removal undone'
    $undone = Page-State
    Expect 'R5.39 (3) undo restores the page numbers and keeps the QR' (((Joined $undone) -match 'Trang 1') -and ((Joined $undone) -match 'Trang 3') -and (@($undone | Where-Object { $_.qrDark -gt 50 }).Count -eq 3)) (Joined $undone)

    # Remove the QR instead (the other row): the page numbers must stay.
    Open-Command 'quan ly dau da them' 'Gỡ dấu đã thêm' 'picker-overlays'
    WaitFor { $null -ne (Ctrl (State) 'picker-all') } 'picker-overlays loaded again'
    $rows = @((State).controls.controls | Where-Object { $_.id -like 'NamedInteger("picker-row"*' })
    $qrRow = $rows | Where-Object { $_.id -ne $numberRow.id } | Select-Object -First 1
    if ($null -ne $qrRow) { ClickControl $qrRow.id }
    ClickControl 'picker-overlays-run'
    WaitFor {
        $s = State
        return ($null -eq (Ctrl $s 'picker-overlays') -and (Get-CurrentRevisionIndex) -gt $revBoth)
    } 'QR overlay removed and reloaded' 60
    $afterQr = Page-State
    Expect 'R5.39 (1)(2) removing the QR keeps the page numbers and the body text' (((Joined $afterQr) -match 'Trang 1') -and ((Joined $afterQr) -match 'Body Alpha') -and (@($afterQr | Where-Object { $_.qrDark -gt 50 }).Count -eq 0)) "$(Joined $afterQr) | qrDark=$(@($afterQr | ForEach-Object { $_.qrDark }) -join ',')"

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
