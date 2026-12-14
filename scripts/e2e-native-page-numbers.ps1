#requires -Version 7.0
<#
.SYNOPSIS
  Windows E2E for page numbering (overlay.pageNumbers, R5.35): number formats, Nghi dinh 30 preset, start number.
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

$work = Join-Path $env:TEMP ('chef-native-pagenum-' + [guid]::NewGuid().ToString('N'))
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

    $dialogId = 'op-overlay.pageNumbers'
    $prefix = 'schema-OverlayPageNumbersParams-'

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
    # The decree preset is a drop-down: row 0 is "Không chọn", row 1 is the Decree 30 template.
    $nd30Label = 'Theo Nghị định 30/2020/NĐ-CP'
    function Pick-Preset() {
        $id = $prefix + 'preset'
        Ensure-Visible $id
        ClickControl $id
        Start-Sleep -Milliseconds 150
        Send 'key 40' | Out-Null
        Start-Sleep -Milliseconds 100
        Send 'key 13' | Out-Null
        WaitFor { (Ctrl (State) $id).value -eq $nd30Label } "preset shows '$nd30Label' (now '$((Ctrl (State) $id).value)')"
    }
    function Apply-PageNumbers([hashtable]$Fields, [string]$Query = 'danh so trang', [string]$Title = 'Đánh số trang') {
        # -1 until the first operation creates the session metadata; revision 0 is the opened file.
        $rev0 = [math]::Max(0, (Get-CurrentRevisionIndex))
        Open-Command $Query $Title $dialogId
        foreach ($name in $Fields.Keys) {
            if ($name -eq 'preset') { Pick-Preset } else { Set-Field $name ([string]$Fields[$name]) }
        }
        Ensure-Visible "$dialogId-run"
        ClickControl "$dialogId-run"
        WaitFor {
            $s = State
            $undo = Ctrl $s 'viewer-undo'
            return ($null -eq (Ctrl $s $dialogId) -and (Get-CurrentRevisionIndex) -gt $rev0 -and $null -ne $undo -and (-not $undo.disabled))
        } 'overlay.pageNumbers applied and reloaded' 60
        $latest = Get-ChildItem -LiteralPath (Join-Path $dataDir 'sessions') -Recurse -Filter '*.pdf' | Sort-Object LastWriteTimeUtc | Select-Object -Last 1
        $pages = @((Run-Py $readPages @($latest.FullName)) | ConvertFrom-Json)
        Send 'action undoedit' | Out-Null
        WaitFor { (Get-CurrentRevisionIndex) -eq $rev0 } 'page numbers undone'
        return , $pages
    }
    function Bottoms($Pages) { return (@($Pages | ForEach-Object { $_.bottom }) -join '|') }

    # (1) The four number styles, on all three pages (the field starts with the current page only).
    $p = Apply-PageNumbers ([ordered]@{ pages = '1-3' })
    Expect 'R5.35 style "1": 1, 2, 3 at the bottom of the pages' ((Bottoms $p) -eq '1|2|3') "got '$(Bottoms $p)'"
    $p = Apply-PageNumbers ([ordered]@{ pages = '1-3'; template = 'Trang {page}/{pages}' })
    Expect 'R5.35 style "Trang 1/3"' ((Bottoms $p) -eq 'Trang 1/3|Trang 2/3|Trang 3/3') "got '$(Bottoms $p)'"
    $p = Apply-PageNumbers ([ordered]@{ pages = '1-3'; template = '- {page} -' })
    Expect 'R5.35 style "- 1 -"' ((Bottoms $p) -eq '- 1 -|- 2 -|- 3 -') "got '$(Bottoms $p)'"
    $p = Apply-PageNumbers ([ordered]@{ pages = '1-3'; numberFormat = 'ROMAN' })
    Expect 'R5.35 style Roman numerals: I, II, III' ((Bottoms $p) -eq 'I|II|III') "got '$(Bottoms $p)'"
    $p = Apply-PageNumbers ([ordered]@{ pages = '1-3'; numberFormat = 'roman' })
    Expect 'R5.35 style Roman numerals (lower case): i, ii, iii' ((Bottoms $p) -eq 'i|ii|iii') "got '$(Bottoms $p)'"

    # (3) Start number.
    $p = Apply-PageNumbers ([ordered]@{ pages = '1-3'; startNumber = '5' })
    Expect 'R5.35 start number 5 gives 5, 6, 7' ((Bottoms $p) -eq '5|6|7') "got '$(Bottoms $p)'"
    $p = Apply-PageNumbers ([ordered]@{ pages = '1-3'; startNumber = '4'; numberFormat = 'ROMAN'; template = 'Trang {page}/{pages}' })
    # {pages} is the last number (start + count - 1), in the same style as {page}.
    Expect 'R5.35 start number 4 in Roman numerals: Trang IV/VI, V/VI, VI/VI' ((Bottoms $p) -eq 'Trang IV/VI|Trang V/VI|Trang VI/VI') "got '$(Bottoms $p)'"

    # (2) Nghị định 30/2020/NĐ-CP preset: top centre, nothing on the first page.
    $p = Apply-PageNumbers ([ordered]@{ pages = '1-3'; preset = 'nd30' })
    Expect 'R5.35 nd30: first page has no number anywhere' ($p[0].all -eq 'Body Alpha') "page 1 text '$($p[0].all)'"
    Expect 'R5.35 nd30: page 2 shows 2 and page 3 shows 3 at the top' ($p[1].top -eq '2' -and $p[2].top -eq '3') "tops '$($p[1].top)' '$($p[2].top)'"
    Expect 'R5.35 nd30: nothing at the bottom, number centred on the page' ((Bottoms $p) -eq '||' -and $null -ne $p[1].cx -and [math]::Abs([double]$p[1].cx - [double]$p[1].w / 2) -lt 8) "bottoms '$(Bottoms $p)' cx=$($p[1].cx) w=$($p[1].w)"
    Expect 'R5.35 nd30: other pages keep their text' ($p[1].all -match 'Body Beta' -and $p[2].all -match 'Body Gamma') "texts '$($p[1].all)' '$($p[2].all)'"

    # (4) One-touch command 'Số trang theo Nghị định 30' (Ctrl+K): opens Page numbers with the preset already chosen.
    $rev0 = [math]::Max(0, (Get-CurrentRevisionIndex))
    Open-Command 'nghi dinh' 'Số trang theo Nghị định 30' $dialogId
    $shown = [string](Ctrl (State) ($prefix + 'preset')).value
    Expect 'R5.35 the Decree 30 command opens Page numbers with the preset already chosen' ($shown -eq $nd30Label) "preset shows '$shown'"
    ClickControl "$dialogId-cancel"
    WaitFor { $null -eq (Ctrl (State) $dialogId) } 'dialog closed'
    $p = Apply-PageNumbers ([ordered]@{ pages = '1-3' }) 'nghi dinh' 'Số trang theo Nghị định 30'
    Expect 'R5.35 one-touch command: first page has no number, pages 2 and 3 show 2 and 3 at the top centre' (($p[0].all -eq 'Body Alpha') -and ($p[1].top -eq '2') -and ($p[2].top -eq '3') -and ((Bottoms $p) -eq '||')) "tops '$($p[1].top)' '$($p[2].top)' bottoms '$(Bottoms $p)' first '$($p[0].all)'"
    # The plain command afterwards must start without the preset (the pre-selection belongs to the one-touch command only).
    Open-Command 'danh so trang' 'Đánh số trang' $dialogId
    $plain = [string](Ctrl (State) ($prefix + 'preset')).value
    Expect 'R5.35 the plain Page numbers command starts with no preset' ($plain -ne $nd30Label) "preset shows '$plain'"
    ClickControl "$dialogId-cancel"
    WaitFor { $null -eq (Ctrl (State) $dialogId) } 'dialog closed'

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
