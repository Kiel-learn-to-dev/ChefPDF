#requires -Version 7.0
<#
.SYNOPSIS
  Windows E2E for header and footer (overlay.headerFooter, R5.34): variables, left/centre/right zones, skip first page,
  mirrored odd/even pages. Texts are read back from the saved revision with pdfium.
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

$work = Join-Path $env:TEMP ('chef-native-headfoot-' + [guid]::NewGuid().ToString('N'))
$dataDir = Join-Path $work 'userdata'
$outDir = Join-Path $work 'out'
$log = Join-Path $work 'app.log'
$samplePdf = Join-Path $work 'bao-cao.pdf'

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
font = pdf.make_indirect(pikepdf.Dictionary(Type=pikepdf.Name.Font, Subtype=pikepdf.Name.Type1, BaseFont=pikepdf.Name.Helvetica))
for label in ["Body One", "Body Two", "Body Three", "Body Four"]:
    pdf.add_blank_page(page_size=(612, 792))
    pg = pdf.pages[-1]
    pg.Resources = pikepdf.Dictionary(Font=pikepdf.Dictionary(F1=font))
    pg.Contents = pdf.make_stream(f"BT /F1 24 Tf 72 400 Td ({label}) Tj ET".encode())
pdf.docinfo["/Title"] = "Ho so mau"
pdf.docinfo["/Author"] = "Nguyen An"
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
    # Text of the header band and footer band of every page, split into left / centre / right thirds.
    $readZones = @'
import sys, json, warnings, pypdfium2 as pdfium
warnings.simplefilter("ignore")
doc = pdfium.PdfDocument(sys.argv[1])
out = []
for i in range(len(doc)):
    page = doc[i]
    w, h = page.get_size()
    tp = page.get_textpage()
    def zone(b0, b1, x0, x1):
        return tp.get_text_bounded(left=x0, bottom=b0, right=x1, top=b1).replace("\r", " ").replace("\n", " ").strip()
    row = {}
    for band, (b0, b1) in (("head", (h - 90, h)), ("foot", (0, 90))):
        for name, (x0, x1) in (("L", (0, w / 3)), ("C", (w / 3, 2 * w / 3)), ("R", (2 * w / 3, w))):
            row[band + name] = zone(b0, b1, x0, x1)
    row["body"] = tp.get_text_bounded(left=0, bottom=300, right=w, top=500).strip()
    out.append(row)
print(json.dumps(out, ensure_ascii=False))
'@
    function Zones() { return @((Run-Py $readZones @((Latest-Pdf))) | ConvertFrom-Json) }
    function Clear-And-Type([string]$Id, [string]$Text) {
        ClickControl $Id
        $len = ([string](Ctrl (State) $Id).value).Length
        Send 'key 35' | Out-Null
        for ($k = 0; $k -lt $len; $k++) { Send 'key 8' | Out-Null }
        if ($Text.Length -gt 0) { Send "char $Text" | Out-Null }
        Start-Sleep -Milliseconds 250
        WaitFor { ([string](Ctrl (State) $Id).value) -eq $Text } "field $Id = '$Text'"
    }
    function Toggle([string]$Id) { ClickControl $Id; Start-Sleep -Milliseconds 200 }
    # Pages choice: 0 current, 1 all, 2 range, 3 odd, 4 even (Down N from "current").
    function Pick-Pages([int]$Downs) {
        ClickControl 'hf-pages'
        Start-Sleep -Milliseconds 150
        for ($k = 0; $k -lt $Downs; $k++) { Send 'key 40' | Out-Null; Start-Sleep -Milliseconds 100 }
        Send 'key 13' | Out-Null
        Start-Sleep -Milliseconds 250
    }
    function Run-HeaderFooter([hashtable]$Fields, [string[]]$Switches = @(), [int]$PagesDowns = 0) {
        $rev0 = [math]::Max(0, (Get-CurrentRevisionIndex))
        Send 'action openpalette' | Out-Null
        WaitFor { $s = State; return ($s.palette.open -and $s.palette.query -eq '') } 'palette open'
        Send 'char header' | Out-Null
        WaitFor { $s = State; return ($s.palette.query -eq 'header' -and $s.palette.results.Count -gt 0) } 'palette results for header'
        Send 'action submit' | Out-Null
        WaitFor { $null -ne (Ctrl (State) 'header-footer-dialog') } 'header/footer dialog open'
        foreach ($name in @('hf-header-left','hf-header-center','hf-header-right','hf-footer-left','hf-footer-center','hf-footer-right')) {
            $text = if ($Fields.ContainsKey($name)) { [string]$Fields[$name] } else { '' }
            Clear-And-Type $name $text
        }
        foreach ($k in $Fields.Keys) { if ($k -notlike 'hf-header-*' -and $k -notlike 'hf-footer-*') { Clear-And-Type $k ([string]$Fields[$k]) } }
        foreach ($sw in $Switches) { Toggle $sw }
        if ($PagesDowns -gt 0) { Pick-Pages $PagesDowns }
        ClickControl 'header-footer-dialog-run'
        WaitFor {
            $s = State
            $undo = Ctrl $s 'viewer-undo'
            return ($null -eq (Ctrl $s 'header-footer-dialog') -and (Get-CurrentRevisionIndex) -gt $rev0 -and $null -ne $undo -and (-not $undo.disabled))
        } 'header/footer applied' 90
        return $rev0
    }
    function Undo-To([int]$Rev0) {
        Send 'action undoedit' | Out-Null
        WaitFor { (Get-CurrentRevisionIndex) -eq $Rev0 } 'undone'
    }
    $today = (Get-Date).ToString('dd/MM/yyyy')

    # 1. Variables and the three zones (criteria 1 and 2), on all four pages.
    $rev0 = Run-HeaderFooter ([ordered]@{
        'hf-header-left' = '{filename}'; 'hf-header-center' = '{title}'; 'hf-header-right' = '{author}'
        'hf-footer-left' = '{date}'; 'hf-footer-center' = 'Trang {page}/{pages}'; 'hf-footer-right' = '{page_roman}'
    })
    $z = Zones
    Write-Output "INFO page 1: $($z[0] | ConvertTo-Json -Compress)"
    Write-Output "INFO page 4: $($z[3] | ConvertTo-Json -Compress)"
    Expect 'R5.34 (1)(2) {filename} fills the header LEFT zone (no extension)' ($z[0].headL -eq 'bao-cao') "headL='$($z[0].headL)'"
    Expect 'R5.34 (1)(2) {title} fills the header CENTRE zone' ($z[0].headC -eq 'Ho so mau') "headC='$($z[0].headC)'"
    Expect 'R5.34 (1)(2) {author} fills the header RIGHT zone' ($z[0].headR -eq 'Nguyen An') "headR='$($z[0].headR)'"
    Expect 'R5.34 (1)(2) {date} fills the footer LEFT zone in dd/MM/yyyy' ($z[0].footL -eq $today) "footL='$($z[0].footL)' expected '$today'"
    Expect 'R5.34 (1)(2) "Trang {page}/{pages}" fills the footer CENTRE zone page by page' (($z[0].footC -eq 'Trang 1/4') -and ($z[1].footC -eq 'Trang 2/4') -and ($z[3].footC -eq 'Trang 4/4')) "centres: $(@($z | ForEach-Object { $_.footC }) -join ' | ')"
    Expect 'R5.34 (1)(2) {page_roman} fills the footer RIGHT zone (I, II, III, IV)' ((@($z | ForEach-Object { $_.footR }) -join ',') -eq 'I,II,III,IV') "rights: $(@($z | ForEach-Object { $_.footR }) -join ',')"
    Expect 'R5.34 the body text is untouched' (@($z | Where-Object { $_.body -notmatch 'Body' }).Count -eq 0) "bodies: $(@($z | ForEach-Object { $_.body }) -join ' | ')"
    Undo-To $rev0

    # 2. Skip the first page and a start number.
    $rev0 = Run-HeaderFooter ([ordered]@{ 'hf-header-center' = 'Mau {page}'; 'hf-start' = '5' }) @('hf-skip')
    $z = Zones
    Write-Output "INFO skip-first: $(@($z | ForEach-Object { $_.headC }) -join ' | ')"
    Expect 'R5.34 skip first page: page 1 has no header' ($z[0].headC -eq '') "page1 headC='$($z[0].headC)'"
    Expect 'R5.34 start number 5 is the number of page 1, so pages 2-4 show 6, 7, 8 (page 1 is skipped)' (($z[1].headC -eq 'Mau 6') -and ($z[2].headC -eq 'Mau 7') -and ($z[3].headC -eq 'Mau 8')) "headC: $(@($z | ForEach-Object { $_.headC }) -join ' | ')"
    Undo-To $rev0

    # 3. Mirrored odd/even pages: odd pages keep left/right, even pages swap them.
    $rev0 = Run-HeaderFooter ([ordered]@{ 'hf-header-left' = 'AAA'; 'hf-header-right' = 'ZZZ' }) @('hf-mirror')
    $z = Zones
    Write-Output "INFO mirror: $(@($z | ForEach-Object { $_.headL + '/' + $_.headR }) -join ' | ')"
    Expect 'R5.34 mirror: odd pages (1, 3) keep AAA left and ZZZ right' (($z[0].headL -eq 'AAA') -and ($z[0].headR -eq 'ZZZ') -and ($z[2].headL -eq 'AAA') -and ($z[2].headR -eq 'ZZZ')) "p1 $($z[0].headL)/$($z[0].headR) p3 $($z[2].headL)/$($z[2].headR)"
    Expect 'R5.34 mirror: even pages (2, 4) swap them: ZZZ left and AAA right' (($z[1].headL -eq 'ZZZ') -and ($z[1].headR -eq 'AAA') -and ($z[3].headL -eq 'ZZZ') -and ($z[3].headR -eq 'AAA')) "p2 $($z[1].headL)/$($z[1].headR) p4 $($z[3].headL)/$($z[3].headR)"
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
