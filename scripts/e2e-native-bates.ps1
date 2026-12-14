#requires -Version 7.0
<#
.SYNOPSIS
  Windows E2E for Bates numbering across several files (overlay.bates, R5.36): one running sequence over two files, prefix and
  zero padding, and a second run that leaves pages which already carry a number alone.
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

$work = Join-Path $env:TEMP ('chef-native-bates-' + [guid]::NewGuid().ToString('N'))
$dataDir = Join-Path $work 'userdata'
$outDir = Join-Path $work 'out'
$log = Join-Path $work 'app.log'
$fileA = Join-Path $work 'a.pdf'
$fileB = Join-Path $work 'b.pdf'
$hostPdf = Join-Path $work 'host.pdf'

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
$script:dlg = 'op-overlay.bates'
function Ensure-Visible([string]$Id) {
    for ($i = 0; $i -lt 20; $i++) {
        $st = State
        $scale = [double]$st.controls.scale
        $c = Ctrl $st $Id
        $d = Ctrl $st $script:dlg
        if ($null -eq $c -or $null -eq $c.bounds -or $null -eq $d) { throw "no bounds for $Id" }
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
    throw "could not scroll $Id into view"
}
function Start-App([string]$Pdfs) {
    $env:CHEF_E2E = '1'
    $env:CHEF_USER_DATA_DIR = $dataDir
    $env:CHEF_E2E_OPEN_PDFS = $Pdfs
    $script:pipe = $null; $script:token = $null
    $script:log = Join-Path $work ("app-" + [guid]::NewGuid().ToString('N') + ".log")
    try {
        $script:proc = Start-Process -FilePath $Exe -ArgumentList ('"' + $hostPdf + '"') -PassThru -RedirectStandardError $script:log -WindowStyle Hidden
    } finally {
        Restore-Env 'CHEF_E2E' $oldE2E
        Restore-Env 'CHEF_USER_DATA_DIR' $oldUserData
        Remove-Item Env:CHEF_E2E_OPEN_PDFS -ErrorAction SilentlyContinue
    }
    WaitFor {
        if (-not (Test-Path -LiteralPath $script:log)) { return $false }
        $text = [string](Get-Content -LiteralPath $script:log -Raw -ErrorAction SilentlyContinue)
        $script:pipe = [regex]::Match($text, 'chef-native-\d+').Value
        $script:token = [regex]::Match($text, 'CHEF_DEBUG_TOKEN=([0-9a-f]+)').Groups[1].Value
        return ($script:pipe -and $script:token)
    } 'debug pipe/token'
    WaitFor { $s = State; return ($null -ne $s.view -and [int]$s.view.pageCount -ge 1) } 'host document loaded'
    Start-Sleep -Milliseconds 400
}
function Stop-App() {
    if ($script:proc -and -not $script:proc.HasExited) {
        try { Send 'quit' | Out-Null } catch {}
        if (-not $script:proc.WaitForExit(5000)) { $script:proc.Kill() }
    }
}

# Labels of every page of a file: the Bates texts found anywhere on the page.
$readLabels = @'
import sys, json, re, warnings, pypdfium2 as pdfium
warnings.simplefilter("ignore")
doc = pdfium.PdfDocument(sys.argv[1])
out = []
for i in range(len(doc)):
    text = doc[i].get_textpage().get_text_range().replace("\r", " ").replace("\n", " ")
    out.append(re.findall(sys.argv[2], text))
print(json.dumps(out))
'@
function Labels([string]$Path) { return @((Run-Py $readLabels @($Path, 'HS-\d+')) | ConvertFrom-Json) }
function Flat($Pages) { return (@($Pages | ForEach-Object { '[' + (@($_) -join ',') + ']' }) -join '') }

function Run-Bates([string]$Pdfs, [string]$ExpectResultFiles) {
    Start-App $Pdfs
    Open-Op 'bates' 'overlay.bates' 'op-overlay.bates'
    ClickControl 'NamedInteger("op-browse", 0)'
    WaitFor { $null -ne (Ctrl (State) 'schema-file-remove-files-1') } 'both files listed'
    Ensure-Visible 'schema-OverlayBatesParams-prefix'; Type-Field 'schema-OverlayBatesParams-prefix' 'HS-'
    Ensure-Visible 'schema-OverlayBatesParams-digits'; Type-Field 'schema-OverlayBatesParams-digits' '5'
    Ensure-Visible 'schema-OverlayBatesParams-startNumber'; Type-Field 'schema-OverlayBatesParams-startNumber' '100'
    ClickControl 'op-overlay.bates-run'
    WaitFor { $null -ne (Ctrl (State) 'op-overlay.bates-result') } 'bates finished' 90
    $res = Ctrl (State) 'op-overlay.bates-result'
    Write-Host "INFO result: $($res.value)"
    $script:resultItems = [string](Ctrl (State) 'op-overlay.bates-result-items').value
    Write-Host "INFO result items: $script:resultItems"
    Stop-App
}

try {
    New-Item -ItemType Directory -Force -Path $work, $dataDir, $outDir | Out-Null
    $settingsJson = (@{ theme = 'light'; language = 'vi'; defaultSaveDir = $outDir; recentFiles = @(); prefs = @{} } | ConvertTo-Json -Depth 4)
    [System.IO.File]::WriteAllText((Join-Path $dataDir 'settings.json'), $settingsJson, [System.Text.UTF8Encoding]::new($false))
    [void](Run-Py @'
import pikepdf, sys
font_pages = {sys.argv[1]: 2, sys.argv[2]: 3}
for path, n in font_pages.items():
    pdf = pikepdf.new()
    font = pdf.make_indirect(pikepdf.Dictionary(Type=pikepdf.Name.Font, Subtype=pikepdf.Name.Type1, BaseFont=pikepdf.Name.Helvetica))
    for i in range(n):
        pdf.add_blank_page(page_size=(612, 792))
        pg = pdf.pages[-1]
        pg.Resources = pikepdf.Dictionary(Font=pikepdf.Dictionary(F1=font))
        pg.Contents = pdf.make_stream(f"BT /F1 24 Tf 72 400 Td (Body {i + 1}) Tj ET".encode())
    pdf.save(path)
'@ @($fileA, $fileB))
    Copy-Item -LiteralPath $fileA -Destination $hostPdf
    $aOut = Join-Path $work 'a_bates.pdf'
    $bOut = Join-Path $work 'b_bates.pdf'

    # 1. Two files, one running sequence (criteria 1 and 2): HS-00100 and HS-00101 on a.pdf, HS-00102 to HS-00104 on b.pdf.
    Run-Bates "$fileA;$fileB"
    Expect 'R5.36 (D103) the result lists the first and last number of every file' (($script:resultItems -match 'a\.pdf: từ HS-00100 đến HS-00101') -and ($script:resultItems -match 'b\.pdf: từ HS-00102 đến HS-00104')) "items=$script:resultItems"
    Expect 'R5.36 one output per input is written next to it (name + _bates)' ((Test-Path -LiteralPath $aOut) -and (Test-Path -LiteralPath $bOut)) "a=$(Test-Path -LiteralPath $aOut) b=$(Test-Path -LiteralPath $bOut)"
    $la = Labels $aOut; $lb = Labels $bOut
    Write-Host "INFO a: $(Flat $la)   b: $(Flat $lb)"
    Expect 'R5.36 (2) prefix HS- and 5 digits: a.pdf pages read HS-00100 and HS-00101' ((Flat $la) -eq '[HS-00100][HS-00101]') (Flat $la)
    Expect 'R5.36 (1) numbering continues in the second file: b.pdf pages read HS-00102, HS-00103, HS-00104' ((Flat $lb) -eq '[HS-00102][HS-00103][HS-00104]') (Flat $lb)
    Expect 'R5.36 the inputs are not modified' (((Labels $fileA | ForEach-Object { @($_).Count } | Measure-Object -Sum).Sum -eq 0) -and ((Labels $fileB | ForEach-Object { @($_).Count } | Measure-Object -Sum).Sum -eq 0)) 'input files carry numbers'

    # 2. Run it again on the numbered files (criterion 3): the pages keep their numbers, no second label is stamped on top.
    Run-Bates "$aOut;$bOut"
    Expect 'R5.36 (D103) on the rerun the result says how many pages were already numbered, in Vietnamese' (($script:resultItems -match 'a_bates\.pdf: 2 trang đã có số, bỏ qua') -and ($script:resultItems -match 'b_bates\.pdf: 3 trang đã có số, bỏ qua')) "items=$script:resultItems"
    $aOut2 = Join-Path $work 'a_bates_bates.pdf'
    $bOut2 = Join-Path $work 'b_bates_bates.pdf'
    Expect 'R5.36 the second run writes its own outputs' ((Test-Path -LiteralPath $aOut2) -and (Test-Path -LiteralPath $bOut2)) "a=$(Test-Path -LiteralPath $aOut2) b=$(Test-Path -LiteralPath $bOut2)"
    if ((Test-Path -LiteralPath $aOut2) -and (Test-Path -LiteralPath $bOut2)) {
        $la2 = Labels $aOut2; $lb2 = Labels $bOut2
        Write-Host "INFO rerun a: $(Flat $la2)   b: $(Flat $lb2)"
        Expect 'R5.36 (3) a rerun does not renumber: a.pdf still HS-00100, HS-00101, one label per page' ((Flat $la2) -eq '[HS-00100][HS-00101]') (Flat $la2)
        Expect 'R5.36 (3) a rerun does not renumber: b.pdf still HS-00102 to HS-00104, one label per page' ((Flat $lb2) -eq '[HS-00102][HS-00103][HS-00104]') (Flat $lb2)
    }
}
catch {
    Write-Output "ERROR: $($_.Exception.Message)"
    $script:fails++
}
finally {
    Stop-App
    Start-Sleep -Milliseconds 300
    Remove-Item -LiteralPath $work -Recurse -Force -ErrorAction SilentlyContinue
}
if ($script:fails -gt 0) { Write-Output "FAILS: $script:fails"; exit 1 }
Write-Output 'ALL PASS'
