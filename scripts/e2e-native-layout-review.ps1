#requires -Version 7.0
<#
.SYNOPSIS
  R5.53 / R5.54 E2E: layout review screen: two equal panes locked to the same page, locate outline at the
  block's real position, text and kind edits saved into the reviewed model, undo, and the export that uses it.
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

$work = Join-Path $env:TEMP ('chef-native-review-' + [guid]::NewGuid().ToString('N'))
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

function In-List([string]$Id) {
    for ($i = 0; $i -lt 25; $i++) {
        $st = State
        $scale = [double]$st.controls.scale
        $c = Ctrl $st $Id
        $l = Ctrl $st 'review-blocks'
        if ($null -eq $c -or $null -eq $c.bounds -or $null -eq $l) { Start-Sleep -Milliseconds 300; continue }
        $cTop = [double]$c.bounds[1]; $cBottom = $cTop + [double]$c.bounds[3]
        $top = [double]$l.bounds[1] + 4; $bottom = [double]$l.bounds[1] + [double]$l.bounds[3] - 4
        if ($cTop -ge $top -and $cBottom -le $bottom) { return }
        $cx = [int](([double]$l.bounds[0] + [double]$l.bounds[2] / 2) * $scale)
        $cy = [int](([double]$l.bounds[1] + [double]$l.bounds[3] / 2) * $scale)
        $dir = if ($cTop -lt $top) { 120 } else { -120 }
        Send "scroll $cx $cy $dir" | Out-Null
        Start-Sleep -Milliseconds 200
    }
    throw "could not scroll $Id into the block list"
}
function Dlg-Top() {
    # Scrolling the block list past its end scrolls the whole dialog; bring the header controls back into view.
    for ($i = 0; $i -lt 10; $i++) {
        $st = State
        $u = Ctrl $st 'review-undo'; $d = Ctrl $st 'review-dialog'; $l = Ctrl $st 'review-blocks'
        if ($null -ne $u -and [double]$u.bounds[1] -ge ([double]$d.bounds[1] + 85)) { return }
        $scale = [double]$st.controls.scale
        $cx = [int](([double]$l.bounds[0] + [double]$l.bounds[2] / 2) * $scale)
        $cy = [int](([double]$l.bounds[1] - 12) * $scale)
        Send "scroll $cx $cy 300" | Out-Null
        Start-Sleep -Milliseconds 200
    }
}
function Pick-Kind([int]$Block, [int]$Option) {
    In-List "review-kind-$Block"
    ClickControl "review-kind-$Block"
    ClickControl "review-kind-$Block-opt-$Option"
}
function Lines() { return @(([string](Ctrl (State) 'review-pane-result').value) -split ' \| ') }
function Click-Retry([string]$Id) { ClickControl $Id }
function Type-Replace([string]$Id, [string]$Text) {
    ClickControl $Id
    $len = ([string](Ctrl (State) $Id).value).Length
    Send 'key 35' | Out-Null
    for ($k = 0; $k -lt $len + 2; $k++) { Send 'key 8' | Out-Null }
    Send "char $Text" | Out-Null
    Start-Sleep -Milliseconds 300
}
function Newest-Model() {
    $dir = Join-Path $env:TEMP 'chef-pdf-review'
    if (-not (Test-Path -LiteralPath $dir)) { return $null }
    return (Get-ChildItem -LiteralPath $dir -Filter 'model-*.json' | Sort-Object LastWriteTime | Select-Object -Last 1)
}

try {
    New-Item -ItemType Directory -Force -Path $work, $dataDir, $outDir | Out-Null
    $settingsJson = (@{ theme = 'light'; language = 'vi'; defaultSaveDir = $outDir; recentFiles = @(); prefs = @{} } | ConvertTo-Json -Depth 4)
    [System.IO.File]::WriteAllText((Join-Path $dataDir 'settings.json'), $settingsJson, [System.Text.UTF8Encoding]::new($false))

    $mkSample = @'
import sys
from reportlab.pdfgen import canvas
from reportlab.pdfbase import pdfmetrics
from reportlab.pdfbase.ttfonts import TTFont
pdfmetrics.registerFont(TTFont("Arial", r"C:\Windows\Fonts\arial.ttf"))
pdfmetrics.registerFont(TTFont("ArialBold", r"C:\Windows\Fonts\arialbd.ttf"))
c = canvas.Canvas(sys.argv[1], pagesize=(595, 842))
def para(y, lines):
    c.setFont("Arial", 12)
    for i, line in enumerate(lines):
        c.drawString(72, y - i * 16, line)
c.setFont("ArialBold", 22)
c.drawString(72, 770, "Bao cao tong ket nam")
para(720, ["Doanh thu quy nay tang truong on dinh so voi cung ky nam truoc.", "Chi phi van hanh duoc kiem soat chat che theo ke hoach da duyet.", "Cac don vi thanh vien tiep tuc mo rong thi truong trong nuoc."])
para(620, ["Doi ngu ky thuat hoan thanh dung han ba du an trong diem.", "Khach hang hai long voi chat luong dich vu trong nam qua.", "Ke hoach nam sau tap trung vao hieu qua va toi uu chi phi."])
c.showPage()
c.setFont("ArialBold", 22)
c.drawString(72, 770, "Phan hai trien vong")
para(720, ["Thi truong du kien tiep tuc tang truong o muc hai con so.", "Cac du an moi se duoc trien khai tu quy mot nam sau.", "Nguon luc duoc phan bo theo thu tu uu tien da thong nhat."])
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

    # ---- R5.53: open, analyse, panes ----
    Open-Command 'kiem tra bo cuc' 'Kiểm tra bố cục' 'review-dialog'
    Expect 'R5.53 the command opens the review screen, not the export dialog' ($null -eq (Ctrl (State) 'export-dialog')) 'export dialog opened'
    Expect 'R5.53 before analysing there are no panes and the export button is locked' (($null -eq (Ctrl (State) 'review-pane-original')) -and ((Ctrl (State) 'review-dialog-run').disabled -eq $true)) 'panes or enabled run'
    ClickControl 'review-analyze'
    WaitFor { $null -ne (Ctrl (State) 'review-pane-original') -and $null -ne (Ctrl (State) 'review-pane-result') } 'panes shown after analysis' 90
    Start-Sleep -Milliseconds 1200
    $s = State
    $pl = (Ctrl $s 'review-pane-original').bounds; $pr = (Ctrl $s 'review-pane-result').bounds
    $loc0 = (Ctrl $s 'review-locate-0').bounds
    Write-Host "INFO panes: left $($pl -join ',') right $($pr -join ',') locate0 $($loc0 -join ',')"
    Expect 'R5.53 (3) the two panes are equal columns (same width within 3 px, same top)' (([math]::Abs($pl[2] - $pr[2]) -le 3) -and ([math]::Abs($pl[1] - $pr[1]) -le 2)) "left w=$($pl[2]) right w=$($pr[2])"
    $cmp = (Ctrl $s 'review-comparison').bounds
    $dlgB = (Ctrl $s 'review-dialog').bounds
    Write-Host "INFO comparison=$($cmp -join ',') dialog=$($dlgB -join ',') window=$(($s.controls | ConvertTo-Json -Compress -Depth 1).Substring(0, 80))"
    Expect 'R5.53 (3) the comparison row is capped like review.css (60vh) and the block list sits below it' (($cmp[3] -le 345) -and ($loc0[1] -ge ($cmp[1] + $cmp[3] - 1))) "locate y=$($loc0[1]) comparison=$($cmp -join ',')"
    $page1Lines = Lines
    Write-Host "INFO page 1 lines: $($page1Lines -join ' || ')"
    Expect 'R5.53 the result pane lists the heading and paragraphs of page 1' (($page1Lines[0] -like 'Tiêu đề*Bao cao tong ket*') -and (@($page1Lines | Where-Object { $_ -like 'Đoạn văn*' }).Count -ge 2)) "lines: $($page1Lines -join ' || ')"

    # The original pane really shows the page: dark text pixels inside the page frame in a screenshot.
    $shot = Join-Path $work 'review.bmp'
    Send "screenshot $shot" | Out-Null
    $fb = (Ctrl (State) 'review-page-image').bounds
    $scale = [double](State).controls.scale
    $dark = Run-Py 'import sys; from PIL import Image; im=Image.open(sys.argv[1]).convert("L"); s=float(sys.argv[6]); x,y,w,h=[int(float(v)*s) for v in sys.argv[2:6]]; reg=im.crop((x+4,y+4,x+w-4,y+h-4)); import numpy as np; print(int((np.array(reg)<100).sum()))' @($shot, [string]$fb[0], [string]$fb[1], [string]$fb[2], [string]$fb[3], [string]$scale)
    Expect 'R5.53 the original pane shows the rendered page (dark text pixels in the frame)' ([int]$dark -gt 200) "dark pixels=$dark"

    # ---- R5.53 (2): locate puts the outline where the block really is ----
    ClickControl 'review-locate-0'
    WaitFor { $null -ne (Ctrl (State) 'review-outline') } 'outline shown'
    Start-Sleep -Milliseconds 400
    $s = State
    $o = Ctrl $s 'review-outline'; $fr = (Ctrl $s 'review-page-image').bounds
    $pct = ([string]$o.value) -split ','
    $oxPct = 100.0 * ($o.bounds[0] - $fr[0]) / $fr[2]; $oyPct = 100.0 * ($o.bounds[1] - $fr[1]) / $fr[3]
    Write-Host "INFO outline value=$($o.value) bounds=$($o.bounds -join ',') frame=$($fr -join ',') -> $oxPct,$oyPct"
    Expect 'R5.53 (2) the outline sits at the block position given by the model (bounds vs percent)' (([math]::Abs($oxPct - [double]$pct[0]) -le 2.0) -and ([math]::Abs($oyPct - [double]$pct[1]) -le 2.0)) "bounds% $oxPct,$oyPct vs model $($pct -join ',')"
    $box = Run-Py 'import sys, pypdfium2 as p; page=p.PdfDocument(sys.argv[1])[0]; tp=page.get_textpage(); t=tp.get_text_range(); i=t.index("Bao cao tong ket"); bs=[tp.get_charbox(i+k) for k in range(16)]; W,H=page.get_size(); l=min(b[0] for b in bs); r=max(b[2] for b in bs); bt=min(b[1] for b in bs); tp_=max(b[3] for b in bs); print(round(100*l/W,1), round(100*(H-tp_)/H,1), round(100*(r-l)/W,1), round(100*(tp_-bt)/H,1))' @($samplePdf)
    $b = $box -split ' '
    Write-Host "INFO pdfium heading box %: $box"
    Expect 'R5.53 (2) and that position is where pdfium finds the heading text (within 3 points of the page)' (([math]::Abs([double]$pct[0] - [double]$b[0]) -le 3.0) -and ([math]::Abs([double]$pct[1] - [double]$b[1]) -le 3.0)) "model $($pct -join ',') vs pdfium $box"

    # ---- R5.53 (1): both panes follow the page ----
    ClickControl 'review-next'
    WaitFor { ([string](Ctrl (State) 'review-page-label').value) -like '*2 / 2*' } 'page 2 label'
    Start-Sleep -Milliseconds 800
    $page2Lines = Lines
    Write-Host "INFO page 2 lines: $($page2Lines -join ' || ')"
    Expect 'R5.53 (1) one step to the next page moves both panes: the result pane shows page 2, the outline is cleared' ((($page2Lines -join ' ') -like '*Phan hai trien vong*') -and (($page2Lines -join ' ') -notlike '*Bao cao tong ket*') -and ($null -eq (Ctrl (State) 'review-outline'))) "lines: $($page2Lines -join ' || ')"
    Send "screenshot $shot" | Out-Null
    $fb = (Ctrl (State) 'review-page-image').bounds
    $dark2 = Run-Py 'import sys; from PIL import Image; im=Image.open(sys.argv[1]).convert("L"); s=float(sys.argv[6]); x,y,w,h=[int(float(v)*s) for v in sys.argv[2:6]]; reg=im.crop((x+4,y+4,x+w-4,y+h-4)); import numpy as np; print(int((np.array(reg)<100).sum()))' @($shot, [string]$fb[0], [string]$fb[1], [string]$fb[2], [string]$fb[3], [string]$scale)
    Expect 'R5.53 (1) the original pane shows page 2 as well (fewer dark pixels than page 1: one paragraph, not two)' (([int]$dark2 -gt 100) -and ([int]$dark2 -lt [int]$dark)) "page1=$dark page2=$dark2"
    ClickControl 'review-prev'
    WaitFor { ([string](Ctrl (State) 'review-page-label').value) -like '*1 / 2*' } 'page 1 label again'
    Start-Sleep -Milliseconds 500

    # ---- R5.54 (3): undo ----
    $paras = @(); for ($i = 0; $i -lt $page1Lines.Count; $i++) { if ($page1Lines[$i] -like 'Đoạn văn*') { $paras += $i } }
    $pA = $paras[0]; $pB = $paras[1]
    Expect 'R5.54 (3) nothing to undo at the start (undo is disabled)' ((Ctrl (State) 'review-undo').disabled -eq $true) 'undo enabled'
    Pick-Kind $pB 0
    WaitFor { (Lines)[$pB] -like 'Tiêu đề 1*' } 'block turned into a heading' 20
    Expect 'R5.54 (3) the type change shows in the result pane and undo becomes available' ((Ctrl (State) 'review-undo').disabled -eq $false) 'undo still disabled'
    Dlg-Top
    ClickControl 'review-undo'
    WaitFor { (Lines)[$pB] -like 'Đoạn văn*' } 'undo restored the paragraph' 20
    Expect 'R5.54 (3) undo restores the paragraph and disables itself again' (((Lines)[$pB] -like 'Đoạn văn*') -and ((Ctrl (State) 'review-undo').disabled -eq $true)) "line=$((Lines)[$pB])"

    # ---- R5.54 (1) and (2): edit a text, retype a paragraph as a heading, export Markdown with the reviewed model ----
    $newText = 'Noi dung da sua boi E2E'
    In-List "review-text-$pA"
    Type-Replace "review-text-$pA" $newText
    WaitFor { (Lines)[$pA] -like "*$newText*" } 'edited text shows in the result pane' 20
    $headText = (((Lines)[$pB]) -replace '^Đoạn văn: ', '')
    Pick-Kind $pB 0
    WaitFor { (Lines)[$pB] -like 'Tiêu đề 1*' } 'second paragraph is a heading' 20
    ClickControl 'review-dialog-run'
    WaitFor { $null -ne (Ctrl (State) 'export-dialog') } 'export dialog opens with the reviewed model' 90
    $model = Newest-Model
    $script:modelFile = $model.FullName
    Write-Host "INFO reviewed model: $($model.FullName)"
    $saved = Run-Py 'import json,sys; m=json.load(open(sys.argv[1],encoding="utf8")); pg=m["pages"][0]; a=int(sys.argv[2]); b=int(sys.argv[3]); txt=lambda bl: "".join(r["text"] for r in bl["runs"]); print(txt(pg["blocks"][a]) + "|" + pg["blocks"][b]["kind"] + "|" + str(pg["blocks"][b].get("level")) + "|" + txt(pg["blocks"][b]))' @($model.FullName, [string]$pA, [string]$pB)
    $parts = $saved -split '\|', 4
    Write-Host "INFO saved model blocks: $saved"
    Expect 'R5.54 (1) the edited text is saved into the reviewed model' ($parts[0] -eq $newText) "saved='$($parts[0])'"
    Expect 'R5.54 (2) the type change is saved into the reviewed model (heading, level 1)' (($parts[1] -eq 'heading') -and ($parts[2] -eq '1')) "kind=$($parts[1]) level=$($parts[2])"
    Expect 'R5.54 the original PDF is untouched' ((Get-FileHash -LiteralPath $samplePdf -Algorithm SHA256).Hash -eq $sampleHash) 'sample.pdf changed'
    ClickControl 'export-format'
    ClickControl 'export-format-opt-1'
    $mdOut = Join-Path $work 'sample.md'
    ClickControl 'export-dialog-run'
    WaitFor { Test-Path -LiteralPath $mdOut } 'Markdown written' 120
    Start-Sleep -Milliseconds 800
    $md = Get-Content -LiteralPath $mdOut -Raw -Encoding UTF8
    Write-Host "INFO markdown head: $($md.Substring(0, [math]::Min(500, $md.Length)) -replace "`r?`n", ' / ')"
    $headLine = '# ' + $parts[3]
    Expect 'R5.54 (2) the exported Markdown has the retyped paragraph as a "# " heading' (($md -split "`r?`n") -contains $headLine) "missing line '$headLine'"
    Expect 'R5.54 (1) the exported Markdown carries the corrected text' ($md -like "*$newText*") 'corrected text missing'
    Expect 'R5.54 (1) the original wording of the edited paragraph is gone from the export' ($md -notlike '*Doanh thu quy nay tang truong*') 'old text still in export'
    ClickControl 'export-dialog-close'
    WaitFor { $null -eq (Ctrl (State) 'export-dialog') } 'export dialog closed'
    Expect 'R5.54 the stashed copy of the reviewed model (document text) is deleted when the export dialog closes' (-not (Test-Path -LiteralPath $script:modelFile)) "still there: $script:modelFile"
    # The "Rã tài liệu" command opens the same review screen.
    Open-Command 'ra tai lieu' 'Rã tài liệu' 'review-dialog'
    Expect 'R5.53 the "Rã tài liệu" command opens the review screen too' ($null -ne (Ctrl (State) 'review-analyze')) 'no review screen'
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
                Write-Output ("RESULT: " + ((Ctrl $dbg 'review-dialog-result') | ConvertTo-Json -Compress) + ' ' + ((Ctrl $dbg 'review-dialog-result-detail') | ConvertTo-Json -Compress))
                Write-Output ("PALETTE: " + ($dbg.palette | ConvertTo-Json -Compress -Depth 4))
                Write-Output ("CONTROLS: " + ((@($dbg.controls.controls | ForEach-Object { $_.id })) -join ', '))
            } catch {}
        }
    }
    if (Test-Path -LiteralPath $log) { Write-Output "=== APP LOG ==="; Get-Content -LiteralPath $log -Raw -ErrorAction SilentlyContinue | Write-Output }
    throw
}
finally {
    Restore-Env 'CHEF_E2E' $oldE2E
    Restore-Env 'CHEF_USER_DATA_DIR' $oldUserData
    if ($proc -and -not $proc.HasExited) { Stop-Process -Id $proc.Id -Force -ErrorAction SilentlyContinue }
    if ($script:modelFile -and (Test-Path -LiteralPath $script:modelFile)) { Remove-Item -LiteralPath $script:modelFile -Force -ErrorAction SilentlyContinue }
    if (Test-Path -LiteralPath $work) { Remove-Item -LiteralPath $work -Recurse -Force -ErrorAction SilentlyContinue }
}

Write-Output "FAILS: $script:fails"
if ($script:fails -gt 0) { exit 1 }
exit 0
