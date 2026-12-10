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

function Ensure-Visible([string]$Id, [string]$DialogId) {
    for ($i = 0; $i -lt 16; $i++) {
        $st = State
        $scale = [double]$st.controls.scale
        $c = Ctrl $st $Id
        $d = Ctrl $st $DialogId
        if ($null -eq $c -or $null -eq $c.bounds -or $null -eq $d) { throw "no bounds for $Id" }
        # Vùng nhìn thấy của thân hộp thoại: bỏ phần đầu (~90) và chân (~110) của khung.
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

function Set-Field([string]$DialogId, [string]$Id, [string]$Text) {
    Ensure-Visible $Id $DialogId
    ClickControl $Id
    # Ô trong hộp thoại không nhận 'action selectall': về cuối ô rồi xóa lùi hết.
    Send 'key 35' | Out-Null
    $len = ([string](Ctrl (State) $Id).value).Length
    for ($k = 0; $k -lt $len; $k++) { Send 'key 8' | Out-Null }
    if ($Text -ne '') { Send "char $Text" | Out-Null }
    try { WaitFor { [string](Ctrl (State) $Id).value -eq $Text } "field $Id = '$Text'" 10 }
    catch { throw "$($_.Exception.Message) (value now '$([string](Ctrl (State) $Id).value)')" }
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
        @{ q = 'dong dau mo'; id = 'watermark-dialog'; code = 'R5.29'; field = 'ov-wm-text'; value = 'BAN NHAP' }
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
        if ($st.field) { ClickControl $st.field; Send "char $($st.value)" | Out-Null; Start-Sleep -Milliseconds 300; $script:firstWmText = [string](Ctrl (State) $st.field).value }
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
    WaitFor { $t = @((State).tabs) | Select-Object -First 1; return ($null -ne $t -and $t.dirty) } 'tab dirty before saving' 60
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

    # ------------------------------------------------------------------------------------
    # R5.29 tiêu chí 2, 3 + mẫu + tùy chọn dùng gần nhất: xoay 30, độ mờ 0.4, đặt dưới
    # ------------------------------------------------------------------------------------
    Open-Command 'dong dau mo' 'Đóng dấu mờ (Watermark)' 'watermark-dialog'
    Expect 'R5.29 last-used text restored on reopening the dialog' ([string](Ctrl (State) 'ov-wm-text').value -eq $script:firstWmText -and $script:firstWmText -ne '') "value=$([string](Ctrl (State) 'ov-wm-text').value) first=$script:firstWmText"
    Set-Field 'watermark-dialog' 'ov-wm-text' 'DUOI'
    ClickControl 'watermark-dialog-advanced-toggle'
    Set-Field 'watermark-dialog' 'ov-wm-rotation' '30'
    Set-Field 'watermark-dialog' 'ov-wm-opacity' '0.4'
    Ensure-Visible 'ov-wm-under' 'watermark-dialog'
    ClickControl 'ov-wm-under'
    WaitFor { [string](Ctrl (State) 'ov-wm-under').checked -eq 'true' } 'under switch on' 10
    Expect 'R5.29 editing fields switches the preset box to custom' ([string](Ctrl (State) 'watermark-dialog-preset').value -eq 'Tùy chỉnh') "preset=$([string](Ctrl (State) 'watermark-dialog-preset').value)"
    # lưu thành mẫu
    Ensure-Visible 'ov-wm-save-toggle' 'watermark-dialog'
    ClickControl 'ov-wm-save-toggle'
    ClickControl 'ov-wm-preset-name'
    Send 'char MauE2E' | Out-Null
    ClickControl 'ov-wm-save'
    $settingsFile = Join-Path $dataDir 'settings.json'
    WaitFor { return ((Get-Content -LiteralPath $settingsFile -Raw) -match 'MauE2E') } 'watermark preset saved to settings.json' 20
    Expect 'R5.29 saved preset is shown as the selected preset' ([string](Ctrl (State) 'watermark-dialog-preset').value -eq 'MauE2E') "preset=$([string](Ctrl (State) 'watermark-dialog-preset').value)"
    ClickControl 'watermark-dialog-run'
    WaitFor { $s = State; return ($null -eq (Ctrl $s 'watermark-dialog') -and (Get-CurrentRevisionIndex) -eq 3) } 'second watermark applied' 90
    Expect 'R5.29 second watermark created revision 3' ((Get-CurrentRevisionIndex) -eq 3) "rev $((Get-CurrentRevisionIndex))"
    # mở lại: tùy chọn dùng gần nhất và nạp lại mẫu
    Open-Command 'dong dau mo' 'Đóng dấu mờ (Watermark)' 'watermark-dialog'
    ClickControl 'watermark-dialog-advanced-toggle'
    WaitFor { $null -ne (Ctrl (State) 'ov-wm-rotation') } 'advanced fields shown' 10
    $s = State
    Expect 'R5.29 last-used options restored (text, rotation, opacity, under)' ([string](Ctrl $s 'ov-wm-text').value -eq 'DUOI' -and [string](Ctrl $s 'ov-wm-rotation').value -eq '30' -and [string](Ctrl $s 'ov-wm-opacity').value -eq '0.4' -and [string](Ctrl $s 'ov-wm-under').checked -eq 'true') "text=$((Ctrl $s 'ov-wm-text').value) rot=$((Ctrl $s 'ov-wm-rotation').value) op=$((Ctrl $s 'ov-wm-opacity').value) under=$((Ctrl $s 'ov-wm-under').checked)"
    Ensure-Visible 'watermark-dialog-preset' 'watermark-dialog'
    ClickControl 'watermark-dialog-preset'
    ClickControl 'watermark-dialog-preset-opt-2'
    WaitFor { [string](Ctrl (State) 'ov-wm-opacity').value -eq '0.2' } 'built-in preset (secret) sets opacity 0.2' 10
    Expect 'R5.29 built-in preset sets rotation 45 and opacity 0.2' ([string](Ctrl (State) 'ov-wm-rotation').value -eq '45') "rot=$((Ctrl (State) 'ov-wm-rotation').value)"
    ClickControl 'watermark-dialog-preset'
    $opt = Ctrl (State) 'watermark-dialog-preset-opt-5'
    Expect 'R5.29 saved preset listed after reopening' ($null -ne $opt -and [string]$opt.name -eq 'MauE2E') "opt5=$($opt.name)"
    ClickControl 'watermark-dialog-preset-opt-5'
    WaitFor { [string](Ctrl (State) 'ov-wm-opacity').value -eq '0.4' } 'user preset reloads opacity 0.4' 10
    Expect 'R5.29 user preset reloads rotation 30 and opacity 0.4' ([string](Ctrl (State) 'ov-wm-rotation').value -eq '30') "rot=$((Ctrl (State) 'ov-wm-rotation').value)"
    ClickControl 'watermark-dialog-cancel'
    WaitFor { $null -eq (Ctrl (State) 'watermark-dialog') } 'watermark dialog cancelled' 10
    Expect 'R5.29 cancelling the dialog adds no revision' ((Get-CurrentRevisionIndex) -eq 3) "rev $((Get-CurrentRevisionIndex))"

    # ------------------------------------------------------------------------------------
    # R5.38 chồng lên giấy tiêu đề: trang 1, rồi mọi trang; mẫu không bị sửa (SHA-256)
    # ------------------------------------------------------------------------------------
    $letterheadPdf = Join-Path $work 'letterhead.pdf'
    [void](Run-Py @'
import pikepdf, sys
pdf = pikepdf.new()
font = pdf.make_indirect(pikepdf.Dictionary(Type=pikepdf.Name.Font, Subtype=pikepdf.Name.Type1, BaseFont=pikepdf.Name.Helvetica))
pdf.add_blank_page(page_size=(612, 792))
pg = pdf.pages[0]
pg.Resources = pikepdf.Dictionary(Font=pikepdf.Dictionary(F1=font))
pg.Contents = pdf.make_stream(b"BT /F1 20 Tf 300 740 Td (LETTERHEAD CO) Tj ET")
pdf.save(sys.argv[1])
'@ @($letterheadPdf))
    $lhHash = (Get-FileHash -LiteralPath $letterheadPdf -Algorithm SHA256).Hash
    Open-Command 'giay tieu de' 'Chồng lên giấy tiêu đề' 'op-overlay.letterhead'
    Set-Field 'op-overlay.letterhead' 'schema-OverlayLetterheadParams-sourcePath' $letterheadPdf
    ClickControl 'op-overlay.letterhead-run'
    WaitFor { $s = State; return ($null -eq (Ctrl $s 'op-overlay.letterhead') -and (Get-CurrentRevisionIndex) -eq 4) } 'letterhead (page 1) applied' 90
    Expect 'R5.38 letterhead on page 1 created revision 4' ((Get-CurrentRevisionIndex) -eq 4) "rev $((Get-CurrentRevisionIndex))"
    Open-Command 'giay tieu de' 'Chồng lên giấy tiêu đề' 'op-overlay.letterhead'
    Set-Field 'op-overlay.letterhead' 'schema-OverlayLetterheadParams-sourcePath' $letterheadPdf
    Set-Field 'op-overlay.letterhead' 'schema-OverlayLetterheadParams-pages' ''
    ClickControl 'op-overlay.letterhead-run'
    WaitFor { $s = State; return ($null -eq (Ctrl $s 'op-overlay.letterhead') -and (Get-CurrentRevisionIndex) -eq 5) } 'letterhead (all pages) applied' 90
    Expect 'R5.38 letterhead on all pages created revision 5' ((Get-CurrentRevisionIndex) -eq 5) "rev $((Get-CurrentRevisionIndex))"

    WaitFor { $t = @((State).tabs) | Select-Object -First 1; return ($null -ne $t -and $t.dirty) } 'tab dirty before saving' 60
    Send 'action saveedit' | Out-Null
    $probe2 = Join-Path $work 'probe2.py'
    [System.IO.File]::WriteAllText($probe2, @'
import pikepdf, sys, json, math
d = pikepdf.open(sys.argv[1])
out = {"pages": []}
def form_of(page, name):
    return page.Resources.XObject[name]
for pi, page in enumerate(d.pages):
    ops = list(pikepdf.parse_content_stream(page))
    first_body = None
    for i, (operands, op) in enumerate(ops):
        if str(op) == "Tj" and first_body is None:
            first_body = i
    blocks = []
    kind = None
    for i, (operands, op) in enumerate(ops):
        if str(op) == "BDC" and len(operands) == 2 and str(operands[0]) == "/ChefOverlay":
            kind = str(operands[1].Kind)
            blocks.append({"kind": kind, "at": i, "ca": None, "angle": None})
        elif str(op) == "Do" and blocks and blocks[-1]["ca"] is None and "pending" not in blocks[-1]:
            f = form_of(page, str(operands[0]))
            blocks[-1]["pending"] = True
            res = f.get("/Resources")
            gs = res.get("/ExtGState") if res is not None else None
            if gs is not None:
                for k in gs.keys():
                    ca = gs[k].get("/ca")
                    if ca is not None:
                        blocks[-1]["ca"] = round(float(ca), 3)
            if blocks[-1]["kind"] == "watermark":
                for operands2, op2 in pikepdf.parse_content_stream(f):
                    if str(op2) == "cm":
                        a, b = float(operands2[0]), float(operands2[1])
                        blocks[-1]["angle"] = round(math.degrees(math.atan2(b, a)), 1)
                        break
    for b in blocks:
        b.pop("pending", None)
        b["under"] = first_body is not None and b["at"] < first_body
    out["pages"].append(blocks)
print(json.dumps(out))
'@, [System.Text.UTF8Encoding]::new($false))
    WaitFor { $o = & $py $probe2 $samplePdf 2>&1 | Out-String; return ($o -match '"kind": ?"letterhead".*"kind": ?"letterhead".*"kind": ?"letterhead"') } 'saved file has the three letterhead blocks' 60
    $o2 = (& $py $probe2 $samplePdf 2>&1 | Out-String).Trim()
    Write-Output "PROBE2 $o2"
    $pj = $o2 | ConvertFrom-Json
    $wm0 = @($pj.pages[0] | Where-Object kind -eq 'watermark')
    $first = $wm0 | Where-Object { -not $_.under } | Select-Object -First 1
    $second = $wm0 | Where-Object { $_.under } | Select-Object -First 1
    Expect 'R5.29 page 1 has the default watermark and the new one (2 blocks)' ($wm0.Count -eq 2) "blocks=$($wm0.Count)"
    Expect 'R5.29 opacity 0.4 is in the ExtGState (/ca)' ($null -ne $second -and [double]$second.ca -eq 0.4) "second=$($second | ConvertTo-Json -Compress)"
    Expect 'R5.29 rotation 30 degrees is in the form matrix' ($null -ne $second -and [Math]::Abs([double]$second.angle - 30.0) -lt 0.2) "second=$($second | ConvertTo-Json -Compress)"
    Expect 'R5.29 "under" watermark is drawn before the page content' ($null -ne $second -and $second.under -eq $true) "second=$($second | ConvertTo-Json -Compress)"
    Expect 'R5.29 default watermark stays above the content with 0.25 opacity and 45 degrees' ($null -ne $first -and [double]$first.ca -eq 0.25 -and [Math]::Abs([double]$first.angle - 45.0) -lt 0.2) "first=$($first | ConvertTo-Json -Compress)"
    $lh0 = @($pj.pages[0] | Where-Object kind -eq 'letterhead').Count
    $lh1 = @($pj.pages[1] | Where-Object kind -eq 'letterhead').Count
    Expect 'R5.38 letterhead blocks: page 1 has two runs, page 2 only the all-pages run' ($lh0 -eq 2 -and $lh1 -eq 1) "page1=$lh0 page2=$lh1"
    Expect 'R5.38 letterhead is drawn under the body (Hộp thoại mặc định)' (@($pj.pages[0] | Where-Object { $_.kind -eq 'letterhead' -and -not $_.under }).Count -eq 0) "probe=$o2"
    $txt2 = Run-Py 'import pypdfium2 as pdfium,sys,json
d=pdfium.PdfDocument(sys.argv[1])
res=[]
def where(tp, word):
    idx=tp.get_text_range().find(word)
    if idx<0: return None
    l,b,r,tt=tp.get_charbox(idx)
    return [round(l),round(b)]
for i in range(len(d)):
    tp=d[i].get_textpage()
    res.append({"lh": where(tp,"LETTERHEAD"), "body": where(tp,"Hello")})
print(json.dumps(res))' @($samplePdf)
    Write-Output "TEXT $txt2"
    $tj = $txt2 | ConvertFrom-Json
    $near = { param($pt, $x, $y) ($null -ne $pt) -and [Math]::Abs([double]$pt[0] - $x) -le 4 -and [Math]::Abs([double]$pt[1] - $y) -le 4 }
    Expect 'R5.38 letterhead text is on page 1 and page 2 at its own position (300, 740)' ((& $near $tj[0].lh 300 740) -and (& $near $tj[1].lh 300 740)) "text=$txt2"
    Expect 'R5.38 body text is still on both pages, unmoved at (72, 700)' ((& $near $tj[0].body 72 700) -and (& $near $tj[1].body 72 700)) "text=$txt2"
    Expect 'R5.29 page 2 has no watermark (only the page that was viewed)' (@($pj.pages[1] | Where-Object kind -eq 'watermark').Count -eq 0) "probe=$o2"
    Expect 'R5.38 letterhead.pdf is unchanged (SHA-256)' ((Get-FileHash -LiteralPath $letterheadPdf -Algorithm SHA256).Hash -eq $lhHash) 'hash changed'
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
