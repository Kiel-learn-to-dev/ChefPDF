#requires -Version 7.0
<#
.SYNOPSIS
  Windows E2E for schema-driven OpDialog (Revision, Output, Standalone modes) and PickerDialog
  opened via the command palette and executed against real chef-core.
.DESCRIPTION
  Windows only. Requires chef-app.exe, pdfium.dll, and core/.venv.
  Also covers the hand-written scan dialog (R5.23, R5.26, R5.27): colour modes and file size against the
  core, presets (built-in, saved, reloaded after a restart), page range, and the size limit on a 20-page
  photo-scan fixture built from tests/e2e/fixtures/demo_v08_photos.py.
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
$photoDir = Join-Path $work 'photos'
$photoPdf = Join-Path $work 'photos20.pdf'
$coreRun = Join-Path $work 'core_run.py'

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

    # Text-rich Letter pages: legibility at 200 dpi is measured against this source.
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
    ops = [f"BT /F1 24 Tf 72 700 Td ({label}) Tj ET"]
    for k in range(18):
        ops.append(f"BT /F1 11 Tf 72 {660 - k * 18} Td (Line {k + 1}: the quick brown fox jumps over the lazy dog 0123456789) Tj ET")
    pg.Contents = pdf.make_stream("\n".join(ops).encode())
pdf.save(sys.argv[1])
'@
    [void](Run-Py $mkSample @($samplePdf))
    $sampleHash = (Get-FileHash -LiteralPath $samplePdf -Algorithm SHA256).Hash

    # Runs scan.rasterize in-process on a source (same core op the Electron build calls): prints the size.
    [System.IO.File]::WriteAllText($coreRun, @'
import sys, json, pathlib, tempfile

def main():
    from chef_core.ops import load_builtin_ops
    from chef_core.ops.base import OpContext, get_op
    src = pathlib.Path(sys.argv[1])
    params = {"dpi": int(sys.argv[2]), "color": sys.argv[3], "jpegQuality": int(sys.argv[4])}
    if sys.argv[5] != "all":
        params["pages"] = [int(x) for x in sys.argv[5].split(",")]
    load_builtin_ops()
    spec = get_op("scan.rasterize")
    model = spec.params_model.model_validate(params)
    with tempfile.TemporaryDirectory() as t:
        t = pathlib.Path(t)
        work = t / "w"
        work.mkdir()
        out = t / "o.pdf"
        spec.run(OpContext(job_id="x", work_dir=work, input_path=src, result_path=out), model)
        print("SIZE", out.stat().st_size)

if __name__ == "__main__":
    main()
'@, [System.Text.UTF8Encoding]::new($false))

    function Core-Size([string]$Src, [int]$Dpi, [string]$Color, [int]$Quality, [string]$Pages) {
        $out = & $py $coreRun $Src $Dpi $Color $Quality $Pages 2>&1
        if ($LASTEXITCODE -ne 0) { throw "core_run failed: $($out -join "`n")" }
        $m = [regex]::Match(($out | Out-String), 'SIZE (\d+)')
        if (-not $m.Success) { throw "core_run gave no size: $($out -join "`n")" }
        return [int64]$m.Groups[1].Value
    }

    # 20 photo pages (demo-v08 scenes) placed into A4 pages: a scan-like multi-page fixture.
    & $py (Join-Path $repo 'tests\e2e\fixtures\demo_v08_photos.py') $photoDir | Out-Null
    if ($LASTEXITCODE -ne 0) { throw 'demo_v08_photos.py failed' }
    [void](Run-Py @'
import img2pdf, sys, glob, pathlib
files = sorted(glob.glob(sys.argv[1] + "/p*.jpg"))[:20]
layout = img2pdf.get_layout_fun((img2pdf.mm_to_pt(210), img2pdf.mm_to_pt(297)), fit=img2pdf.FitMode.into)
pathlib.Path(sys.argv[2]).write_bytes(img2pdf.convert(files, layout_fun=layout))
print(len(files))
'@ @($photoDir, $photoPdf))

    function Start-App([string]$Pdf, [int]$Pages) {
        $script:pipe = $null
        $script:token = $null
        $script:log = Join-Path $work ('app-' + [guid]::NewGuid().ToString('N') + '.log')
        $env:CHEF_E2E = '1'
        $env:CHEF_USER_DATA_DIR = $dataDir
        try {
            $script:proc = Start-Process -FilePath $Exe -ArgumentList ('"' + $Pdf + '"') -PassThru -RedirectStandardError $script:log -WindowStyle Hidden
        } finally {
            Restore-Env 'CHEF_E2E' $oldE2E
            Restore-Env 'CHEF_USER_DATA_DIR' $oldUserData
        }
        WaitFor {
            if (-not (Test-Path -LiteralPath $script:log)) { return $false }
            $text = [string](Get-Content -LiteralPath $script:log -Raw -ErrorAction SilentlyContinue)
            $script:pipe = [regex]::Match($text, 'chef-native-\d+').Value
            $script:token = [regex]::Match($text, 'CHEF_DEBUG_TOKEN=([0-9a-f]+)').Groups[1].Value
            return ($script:pipe -and $script:token)
        } 'debug pipe/token'
        WaitFor {
            $s = State
            return ($null -ne $s.view -and [int]$s.view.pageCount -eq $Pages)
        } "initial $Pages-page document loaded"
    }
    function Stop-App() {
        if ($script:proc -and -not $script:proc.HasExited) {
            try { Send 'quit' | Out-Null } catch {}
            [void]$script:proc.WaitForExit(8000)
            if (-not $script:proc.HasExited) { Stop-Process -Id $script:proc.Id -Force -ErrorAction SilentlyContinue }
        }
    }

    function Ensure-Visible([string]$Id) {
        for ($i = 0; $i -lt 16; $i++) {
            $st = State
            $scale = [double]$st.controls.scale
            $c = Ctrl $st $Id
            $d = Ctrl $st 'scan-dialog'
            if ($null -eq $c -or $null -eq $c.bounds -or $null -eq $d) { throw "no bounds for $Id" }
            # Visible part of the dialog body: skip the header (~90) and footer (~110).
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
    function Field-Value([string]$Id) { return [string](Ctrl (State) $Id).value }
    function Type-Field([string]$Id, [string]$Text) {
        Ensure-Visible $Id
        ClickControl $Id
        Send 'key 35' | Out-Null
        $len = (Field-Value $Id).Length
        for ($i = 0; $i -lt $len + 2; $i++) { Send 'key 8' | Out-Null }
        Start-Sleep -Milliseconds 150
        Send "char $Text" | Out-Null
        WaitFor { (Field-Value $Id) -eq $Text } "type '$Text' into $Id" 8
    }
    # Opens a combobox, moves the highlight by Delta rows (negative = up), confirms and checks the shown value.
    function Pick-Option([string]$Id, [int]$Delta, [string]$Expected) {
        Ensure-Visible $Id
        ClickControl $Id
        Start-Sleep -Milliseconds 150
        $key = if ($Delta -ge 0) { 40 } else { 38 }
        for ($k = 0; $k -lt [Math]::Abs($Delta); $k++) { Send "key $key" | Out-Null; Start-Sleep -Milliseconds 100 }
        Send 'key 13' | Out-Null
        WaitFor { (Field-Value $Id) -eq $Expected } "$Id shows '$Expected'" 8
    }
    function Open-Scan() { Open-Command 'ban scan' 'Chuyển thành bản scan' 'scan-dialog' }
    function Cancel-Scan() {
        if ($null -ne (Ctrl (State) 'scan-dialog')) {
            ClickControl 'scan-dialog-cancel'
            WaitFor { $null -eq (Ctrl (State) 'scan-dialog') } 'scan dialog closed'
        }
    }

    function Revision-File() {
        $metaFile = Get-ChildItem -LiteralPath (Join-Path $dataDir 'sessions') -Filter 'meta.json' -Recurse | Select-Object -First 1
        $meta = Get-Content -LiteralPath $metaFile.FullName -Raw | ConvertFrom-Json
        return (Join-Path $metaFile.DirectoryName ('rev-{0:D4}.pdf' -f [int]$meta.revision))
    }
    function Run-Scan([int]$TimeoutSeconds = 180) {
        # The session folder appears with the first edit (index -1 before it): wait for the revision after revision 0.
        $rev0 = [Math]::Max(0, (Get-CurrentRevisionIndex))
        ClickControl 'scan-dialog-run' 120
        WaitFor { return ($null -eq (Ctrl (State) 'scan-dialog') -and (Get-CurrentRevisionIndex) -gt $rev0) } 'scan.rasterize applied' $TimeoutSeconds
        $file = Revision-File
        $copy = Join-Path $work ('rev-copy-' + [guid]::NewGuid().ToString('N') + '.pdf')
        Copy-Item -LiteralPath $file -Destination $copy
        return $copy
    }
    function Undo-Scan() {
        $rev0 = Get-CurrentRevisionIndex
        Send 'action undoedit' | Out-Null
        WaitFor { return ((Get-CurrentRevisionIndex) -lt $rev0) } 'scan undone' 120
    }

    function Inspect-Pdf([string]$Path) {
        $r = Run-Py @'
import pikepdf, sys, json, warnings
warnings.simplefilter("ignore")
out = []
with pikepdf.Pdf.open(sys.argv[1]) as pdf:
    for page in pdf.pages:
        imgs = list(page.images.values())
        mb = [float(x) for x in page.MediaBox]
        d = {"w": round(mb[2] - mb[0], 2), "h": round(mb[3] - mb[1], 2), "n": len(imgs)}
        if imgs:
            im = imgs[0]
            d["filter"] = str(im.get("/Filter"))
            d["cs"] = str(im.get("/ColorSpace"))
            d["pw"] = int(im.Width)
            d["ph"] = int(im.Height)
            d["bpc"] = int(im.BitsPerComponent)
        res = page.get("/Resources")
        d["font"] = bool(res is not None and "/Font" in res and len(res.Font.keys()) > 0)
        out.append(d)
print(json.dumps(out))
'@ @($Path)
        return @((($r -split "`n" | Select-Object -Last 1).Trim()) | ConvertFrom-Json)
    }

    # Mean absolute difference to the source render and dark-pixel counts, both at 200 dpi in gray.
    function Legibility([string]$Src, [string]$Out) {
        $r = Run-Py @'
import pypdfium2 as pdfium, sys, json
from PIL import ImageChops, ImageStat
def render(path):
    doc = pdfium.PdfDocument(path)
    page = doc[0]
    bmp = page.render(scale=200 / 72, grayscale=True, fill_color=(255, 255, 255, 255))
    img = bmp.to_pil().convert("L")
    bmp.close(); page.close(); doc.close()
    return img
a, b = render(sys.argv[1]), render(sys.argv[2])
dark = lambda im: sum(1 for v in im.getdata() if v < 128)
diff = float(ImageStat.Stat(ImageChops.difference(a, b)).mean[0]) if a.size == b.size else -1
print(json.dumps({"size": list(b.size), "src": list(a.size), "diff": round(diff, 3), "srcDark": dark(a), "outDark": dark(b)}))
'@ @($Src, $Out)
        return (($r -split "`n" | Select-Object -Last 1).Trim()) | ConvertFrom-Json
    }

    # Pixel probe of the dialog band under the estimate row (fit result line, then the loss warning).
    function Band-Probe([string]$Tag) {
        $st = State
        $scale = [double]$st.controls.scale
        $d = Ctrl $st 'scan-dialog'
        $est = Ctrl $st 'scan-estimate'
        $dpi = Ctrl $st 'schema-ScanRasterizeParams-dpi'
        $shot = Join-Path $work "band-$Tag.bmp"
        Send "screenshot $shot" | Out-Null
        WaitFor { (Test-Path -LiteralPath $shot) -and (Get-Item -LiteralPath $shot).Length -gt 1000 } 'screenshot written' 10
        Start-Sleep -Milliseconds 200
        $x0 = [int](([double]$d.bounds[0] + 20) * $scale)
        $x1 = [int](([double]$d.bounds[0] + [double]$d.bounds[2] - 20) * $scale)
        $y0 = [int](([double]$est.bounds[1] + [double]$est.bounds[3] + 2) * $scale)
        $y1 = [int](([double]$dpi.bounds[1] - 32) * $scale)
        $r = Run-Py @'
import sys, hashlib
from PIL import Image
im = Image.open(sys.argv[1]).convert("RGB")
x0, y0, x1, y1 = [int(v) for v in sys.argv[2:6]]
c = im.crop((x0, y0, x1, y1))
px = list(c.getdata())
red = sum(1 for r, g, b in px if r > 170 and g < 90 and b < 90)
ink = sum(1 for r, g, b in px if r < 110 and g < 110 and b < 110)
print(red, ink, hashlib.md5(c.tobytes()).hexdigest()[:10])
'@ @($shot, "$x0", "$y0", "$x1", "$y1")
        $parts = (($r -split "`n" | Select-Object -Last 1).Trim()) -split ' '
        return [pscustomobject]@{ Red = [int]$parts[0]; Ink = [int]$parts[1]; Hash = $parts[2]; Band = "$y0-$y1" }
    }

    $mb = 1048576
    $settingsFile = Join-Path $dataDir 'settings.json'
    $coreLabels = (Run-Py @'
import sys, json
from chef_core.ops.scan_presets import describe_presets
print(json.dumps(describe_presets(), ensure_ascii=True))
'@ @()) -split "`n" | Select-Object -Last 1 | ConvertFrom-Json

    # =======================================================================
    # Phase 1: sample.pdf (2 pages)
    # =======================================================================
    Start-App $samplePdf 2

    # -----------------------------------------------------------------------
    # Scan dialog viết tay (R5.26): thay hộp thoại schema, preset đổi dpi, chạy tạo revision + Undo
    # -----------------------------------------------------------------------
    $rev0 = Get-CurrentRevisionIndex
    Open-Command 'ban scan' 'Chuyển thành bản scan' 'scan-dialog'
    Expect 'R5.26 hand-written scan dialog replaces schema dialog' ($null -eq (Ctrl (State) 'op-scan.rasterize')) 'schema dialog still present'
    # R5.27 (1): cảnh báo mất chữ hiện ngay khi mở, trước mọi lần chạy (dò chữ đỏ ngay dưới hàng ước tính)
    $warn0 = Band-Probe 'open'
    Expect 'R5.27 loss warning drawn on open, before any run' ($warn0.Red -gt 40 -and (Get-CurrentRevisionIndex) -eq $rev0) "red=$($warn0.Red) band=$($warn0.Band) rev=$(Get-CurrentRevisionIndex)"
    $warnText = [string](Ctrl (State) 'scan-warning').value
    Expect 'R5.27 loss warning text names the lost text, on open' ($warnText -like 'Chữ sẽ mất:*') "scan-warning=$warnText"
    # Ước tính (scan.preview): nút chạy xong, hộp thoại còn mở
    ClickControl 'scan-estimate'
    WaitFor { $c = Ctrl (State) 'scan-estimate'; return ($null -ne $c -and (-not $c.disabled)) } 'estimate finished' 90
    Expect 'R5.25 dialog open after estimate' ($null -ne (Ctrl (State) 'scan-dialog')) 'dialog closed'
    $shot = Join-Path $env:TEMP 'chef-scan-dialog.bmp'
    Send "screenshot $shot" | Out-Null
    # R5.27: dò thiết lập để file <= 5 MB (scan.fitSize); nút khóa trong lúc chạy rồi mở lại, hộp thoại còn mở.
    ClickControl 'scan-fit-run'
    WaitFor { $c = Ctrl (State) 'scan-fit-run'; return ($null -ne $c -and (-not $c.disabled)) } 'fit finished' 90
    Expect 'R5.27 dialog still open after fit' ($null -ne (Ctrl (State) 'scan-dialog')) 'dialog closed'
    Send "screenshot $($shot -replace '\.bmp$','-fit.bmp')" | Out-Null
    $fitSmall = Band-Probe 'fit-small'
    Expect 'R5.27 fit result line drawn under the estimate' ($fitSmall.Ink -gt 100) "ink=$($fitSmall.Ink) band=$($fitSmall.Band)"
    Expect 'R5.27 loss warning still drawn after fit' ($fitSmall.Red -gt 40) "red=$($fitSmall.Red)"
    Cancel-Scan

    # R5.26 (1): năm preset có sẵn khớp lõi (nhãn + tham số), chọn từng cái qua combobox
    $labels = @('Tùy chỉnh') + @($coreLabels | ForEach-Object { [string]$_.labelVi })
    Open-Scan
    Expect 'R5.26 five built-in presets exist in the core list' ($coreLabels.Count -eq 5) "core presets=$($coreLabels.Count)"
    Expect 'R5.26 default preset shows Tùy chỉnh' ((Field-Value 'scan-preset') -eq 'Tùy chỉnh') "got '$(Field-Value 'scan-preset')'"
    $idx = 0
    $colorLabels = @{}
    for ($n = 1; $n -le $coreLabels.Count; $n++) {
        $preset = $coreLabels[$n - 1]
        Pick-Option 'scan-preset' ($n - $idx) $labels[$n]
        $idx = $n
        Start-Sleep -Milliseconds 300
        $p = $preset.params
        $okDpi = (Field-Value 'schema-ScanRasterizeParams-dpi') -eq [string]$p.dpi
        $okQ = $true
        if ($null -ne $p.jpegQuality) { $okQ = (Field-Value 'schema-ScanRasterizeParams-jpegQuality') -eq [string]$p.jpegQuality }
        $okT = $true
        if ($null -ne $p.threshold) { $okT = (Field-Value 'schema-ScanRasterizeParams-threshold') -eq [string]$p.threshold }
        Expect "R5.26 preset '$($preset.labelVi)' applies its core params to the form" ($okDpi -and $okQ -and $okT) "dpi=$(Field-Value 'schema-ScanRasterizeParams-dpi') q=$(Field-Value 'schema-ScanRasterizeParams-jpegQuality') thr=$(Field-Value 'schema-ScanRasterizeParams-threshold') color=$(Field-Value 'schema-ScanRasterizeParams-color') effects=$(Field-Value 'schema-ScanRasterizeParams-effectsPreset') want=$($p | ConvertTo-Json -Compress)"
        $colorLabels[[string]$p.color] = Field-Value 'schema-ScanRasterizeParams-color'
        Write-Output "  preset $($preset.name): color=$(Field-Value 'schema-ScanRasterizeParams-color') effects=$(Field-Value 'schema-ScanRasterizeParams-effectsPreset')"
    }
    Cancel-Scan

    # R5.26 (2): lưu preset tự tạo (dpi 300), đóng, mở lại thì chọn được và khôi phục dpi
    Open-Scan
    Expect 'R5.26 reopened dialog starts from the default dpi' ((Field-Value 'schema-ScanRasterizeParams-dpi') -eq '200') "got $(Field-Value 'schema-ScanRasterizeParams-dpi')"
    Type-Field 'schema-ScanRasterizeParams-dpi' '300'
    Ensure-Visible 'scan-preset-name'
    ClickControl 'scan-preset-name'
    Send 'char MauThu' | Out-Null
    ClickControl 'scan-preset-save'
    WaitFor { return ((Get-Content -LiteralPath $settingsFile -Raw) -match 'MauThu') } 'preset saved to settings.json'
    Expect 'R5.26 user preset stored with dpi' ((Get-Content -LiteralPath $settingsFile -Raw) -match '"dpi"') 'no params'
    $saved = @((Get-Content -LiteralPath $settingsFile -Raw | ConvertFrom-Json).scanPresets)
    Expect 'R5.26 stored preset keeps dpi 300 and drops pages/outputPath' ($saved.Count -eq 1 -and $saved[0].name -eq 'MauThu' -and [int]$saved[0].params.dpi -eq 300 -and $null -eq $saved[0].params.pages -and $null -eq $saved[0].params.outputPath) "saved=$($saved | ConvertTo-Json -Compress -Depth 5)"
    Cancel-Scan
    Open-Scan
    Expect 'R5.26 reopened dialog is back at dpi 200 before choosing the preset' ((Field-Value 'schema-ScanRasterizeParams-dpi') -eq '200') "got $(Field-Value 'schema-ScanRasterizeParams-dpi')"
    Pick-Option 'scan-preset' 6 'MauThu'
    WaitFor { (Field-Value 'schema-ScanRasterizeParams-dpi') -eq '300' } 'saved preset restores dpi 300' 8
    Expect 'R5.26 saved preset selectable after reopening and restores dpi' ((Field-Value 'schema-ScanRasterizeParams-dpi') -eq '300') "got $(Field-Value 'schema-ScanRasterizeParams-dpi')"
    Expect 'R5.26 delete enabled for a user preset' (-not (Ctrl (State) 'scan-preset-delete').disabled) 'delete disabled'
    Cancel-Scan

    # R5.23 + R5.26 (3): chế độ màu, kích thước ảnh ở 200 dpi, chữ nhìn được, kích thước file so với lõi
    function Color-Delta([string]$From, [string]$To) {
        $order = @('color', 'gray', 'bw')
        return ([array]::IndexOf($order, $To) - [array]::IndexOf($order, $From))
    }
    $colorShown = @{ color = $colorLabels['color']; gray = 'Thang xám'; bw = $colorLabels['bw'] }
    Write-Output "  colour labels: $($colorShown | ConvertTo-Json -Compress)"

    # (a) màu, chỉ trang 1 (ô trang được điền sẵn từ trang hiện tại): trang 2 giữ nguyên
    Open-Scan
    Expect 'R5.26 page range pre-filled with the current page' ((Field-Value 'schema-ScanRasterizeParams-pages') -eq '1') "got '$(Field-Value 'schema-ScanRasterizeParams-pages')'"
    Pick-Option 'schema-ScanRasterizeParams-color' (Color-Delta 'gray' 'color') $colorShown['color']
    $out = Run-Scan
    $info = Inspect-Pdf $out
    Expect 'R5.23 color: JPEG RGB image, 1700x2200 at 200 dpi on a Letter page' ($info[0].n -eq 1 -and $info[0].filter -match 'DCTDecode' -and $info[0].cs -match 'DeviceRGB' -and $info[0].pw -eq 1700 -and $info[0].ph -eq 2200) ($info[0] | ConvertTo-Json -Compress)
    Expect 'R5.26 pages=1: only page 1 became an image' ($info.Count -eq 2 -and $info[0].n -eq 1 -and (-not $info[0].font) -and $info[1].n -eq 0 -and $info[1].font) ($info | ConvertTo-Json -Compress)
    $core = Core-Size $samplePdf 200 'color' 75 '0'
    $native = (Get-Item -LiteralPath $out).Length
    Expect 'R5.23 color: size matches the core run with the same params (within 3%)' ([Math]::Abs($native - $core) -le 0.03 * $core) "native=$native core=$core"
    Undo-Scan

    # (b) xám, hai trang: văn bản nhìn được ở 200 dpi
    Open-Scan
    Type-Field 'schema-ScanRasterizeParams-pages' '1-2'
    $out = Run-Scan
    $info = Inspect-Pdf $out
    Expect 'R5.23 gray: JPEG gray images 1700x2200 on both pages' ($info.Count -eq 2 -and $info[0].n -eq 1 -and $info[1].n -eq 1 -and $info[0].filter -match 'DCTDecode' -and $info[0].cs -match 'DeviceGray' -and $info[1].cs -match 'DeviceGray' -and $info[0].pw -eq 1700 -and $info[0].ph -eq 2200) ($info | ConvertTo-Json -Compress)
    $leg = Legibility $samplePdf $out
    Expect 'R5.23 gray 200 dpi: scanned page looks like the source (same size, mean diff < 12)' ($leg.size[0] -eq $leg.src[0] -and $leg.size[1] -eq $leg.src[1] -and $leg.diff -ge 0 -and $leg.diff -lt 12) ($leg | ConvertTo-Json -Compress)
    Expect 'R5.23 gray 200 dpi: text strokes survive (dark pixels within 0.7..1.4 of the source)' ($leg.srcDark -gt 2000 -and $leg.outDark -ge 0.7 * $leg.srcDark -and $leg.outDark -le 1.4 * $leg.srcDark) ($leg | ConvertTo-Json -Compress)
    $core = Core-Size $samplePdf 200 'gray' 75 '0,1'
    $native = (Get-Item -LiteralPath $out).Length
    Expect 'R5.23 gray: size matches the core run with the same params (within 3%)' ([Math]::Abs($native - $core) -le 0.03 * $core) "native=$native core=$core"
    Undo-Scan

    # (c) đen trắng: CCITT G4 1 bit
    Open-Scan
    Type-Field 'schema-ScanRasterizeParams-pages' '1-2'
    Pick-Option 'schema-ScanRasterizeParams-color' (Color-Delta 'gray' 'bw') $colorShown['bw']
    $out = Run-Scan
    $info = Inspect-Pdf $out
    Expect 'R5.23 bw: CCITT G4 1-bit images 1700x2200' ($info.Count -eq 2 -and $info[0].filter -match 'CCITTFaxDecode' -and $info[0].bpc -eq 1 -and $info[0].pw -eq 1700 -and $info[0].ph -eq 2200) ($info | ConvertTo-Json -Compress)
    $leg = Legibility $samplePdf $out
    Expect 'R5.23 bw 200 dpi: text strokes survive (dark pixels within 0.7..1.5 of the source)' ($leg.srcDark -gt 2000 -and $leg.outDark -ge 0.7 * $leg.srcDark -and $leg.outDark -le 1.5 * $leg.srcDark) ($leg | ConvertTo-Json -Compress)
    $core = Core-Size $samplePdf 200 'bw' 75 '0,1'
    $native = (Get-Item -LiteralPath $out).Length
    Expect 'R5.23 bw: size matches the core run with the same params (within 3%)' ([Math]::Abs($native - $core) -le 0.03 * $core) "native=$native core=$core"
    Undo-Scan

    # R5.24: hiệu ứng scan. Mỗi hiệu ứng bật tắt riêng, cùng hạt giống cho cùng điểm ảnh, mỗi trang một kiểu nhiễu.
    function Fx-Scan([int[]]$On) {
        Open-Scan
        Type-Field 'schema-ScanRasterizeParams-pages' '1-2'
        foreach ($i in $On) { Ensure-Visible "scan-fx-$i"; ClickControl "scan-fx-$i"; Start-Sleep -Milliseconds 200 }
        $o = Run-Scan
        Undo-Scan
        return $o
    }
    $fxPlain = Fx-Scan @()
    $fxNoise1 = Fx-Scan @(1)
    $fxNoise2 = Fx-Scan @(1)
    $fxTint = Fx-Scan @(2)
    $fxProbe = Run-Py @'
import sys, json, io, warnings
warnings.simplefilter("ignore")
import numpy as np, pikepdf
from pikepdf import PdfImage
def pages(path):
    out = []
    with pikepdf.Pdf.open(path) as pdf:
        for page in pdf.pages:
            im = PdfImage(list(page.images.values())[0]).as_pil_image().convert("L")
            out.append(np.asarray(im, dtype=np.int16))
    return out
plain, n1, n2, tint = (pages(a) for a in sys.argv[1:5])
blank = (slice(1500, 2100), slice(100, 1600))   # vùng dưới trang, không có chữ
def d(a, b, k): return (a[k] - b[k])[blank]
same_seed = all(np.array_equal(n1[k], n2[k]) for k in range(2))
noise_std = [float(d(n1, plain, k).std()) for k in range(2)]
tint_std = [float(d(tint, plain, k).std()) for k in range(2)]
tint_shift = [float(abs(d(tint, plain, k).mean())) for k in range(2)]
changed_noise = all(not np.array_equal(n1[k], plain[k]) for k in range(2))
changed_tint = all(not np.array_equal(tint[k], plain[k]) for k in range(2))
a, b = d(n1, plain, 0).ravel().astype(float), d(n1, plain, 1).ravel().astype(float)
corr = float(np.corrcoef(a, b)[0, 1]) if a.std() > 0 and b.std() > 0 else 1.0
print(json.dumps({"same": same_seed, "noiseStd": noise_std, "tintStd": tint_std, "tintShift": tint_shift,
                  "chN": changed_noise, "chT": changed_tint, "corr": corr}))
'@ @($fxPlain, $fxNoise1, $fxNoise2, $fxTint)
    $fx = (($fxProbe -split "`n" | Select-Object -Last 1).Trim()) | ConvertFrom-Json
    Expect 'R5.24 same seed gives identical pixels on both pages' ([bool]$fx.same) ($fx | ConvertTo-Json -Compress)
    Expect 'R5.24 noise alone changes the page and adds grain on blank paper' ([bool]$fx.chN -and $fx.noiseStd[0] -gt 0.8 -and $fx.noiseStd[1] -gt 0.8) ($fx | ConvertTo-Json -Compress)
    Expect 'R5.24 tint alone changes the page without adding grain' ([bool]$fx.chT -and $fx.tintStd[0] -lt $fx.noiseStd[0] / 2 -and $fx.tintShift[0] -gt 0.5) ($fx | ConvertTo-Json -Compress)
    Expect 'R5.24 different pages get different noise' ($fx.corr -lt 0.5) ($fx | ConvertTo-Json -Compress)

    # R5.26: chạy bằng preset tự tạo như cũ (tạo revision) rồi hoàn tác
    Open-Scan
    Type-Field 'schema-ScanRasterizeParams-pages' '1-2'
    $rev0 = Get-CurrentRevisionIndex
    ClickControl 'scan-dialog-run'
    WaitFor {
        $s = State
        $undo = Ctrl $s 'viewer-undo'
        return ($null -eq (Ctrl $s 'scan-dialog') -and (Get-CurrentRevisionIndex) -gt $rev0 -and $null -ne $undo -and (-not $undo.disabled))
    } 'scan.rasterize applied and revision reloaded'
    Expect 'R5.26 scan created revision' ((Get-CurrentRevisionIndex) -eq $rev0 + 1) "got rev $((Get-CurrentRevisionIndex))"
    Send 'action undoedit' | Out-Null
    WaitFor { return ((Get-CurrentRevisionIndex) -eq 0) } 'scan undone'
    Stop-App
    # Phase 1 session folder would be picked up by Get-CurrentRevisionIndex/Revision-File; start phase 2 clean.
    Remove-Item -LiteralPath (Join-Path $dataDir 'sessions') -Recurse -Force -ErrorAction SilentlyContinue

    # =======================================================================
    # Phase 2: fixture ảnh chụp 20 trang (demo-v08), cùng thư mục dữ liệu: preset tải lại sau khi khởi động lại
    # =======================================================================
    Start-App $photoPdf 20
    Open-Scan
    Expect 'R5.26 saved preset is listed after restarting the app' ((@((Get-Content -LiteralPath $settingsFile -Raw | ConvertFrom-Json).scanPresets).Count) -eq 1) 'settings lost the preset'
    Pick-Option 'scan-preset' 6 'MauThu'
    WaitFor { (Field-Value 'schema-ScanRasterizeParams-dpi') -eq '300' } 'preset restores dpi 300 after restart' 8
    Expect 'R5.26 saved preset restores dpi after an app restart' ((Field-Value 'schema-ScanRasterizeParams-dpi') -eq '300') "got $(Field-Value 'schema-ScanRasterizeParams-dpi')"
    Type-Field 'schema-ScanRasterizeParams-pages' '1-20'
    Type-Field 'schema-ScanRasterizeParams-dpi' '200'
    # Điều kiện đầu: với cài đặt gốc (200 dpi, JPEG 75, màu preset) file vượt 5 MiB, nên dò thật sự phải đổi thiết lập
    $baseColor = 'gray'
    $baseSize = Core-Size $photoPdf 200 $baseColor 75 'all'
    Write-Output "  base scan size (core) = $baseSize"
    Expect 'R5.27 precondition: base settings exceed 5 MiB on the photo fixture' ($baseSize -gt 5 * $mb) "base=$baseSize"
    Type-Field 'scan-fit' '5'
    ClickControl 'scan-fit-run'
    WaitFor { $c = Ctrl (State) 'scan-fit-run'; return ($null -ne $c -and (-not $c.disabled)) } 'fit finished (20 pages)' 180
    $fitDpi = Field-Value 'schema-ScanRasterizeParams-dpi'
    $fitQ = Field-Value 'schema-ScanRasterizeParams-jpegQuality'
    Write-Output "  fit(5 MB) -> dpi=$fitDpi quality=$fitQ color=$(Field-Value 'schema-ScanRasterizeParams-color')"
    Expect 'R5.27 fit changed the settings away from the base (dpi or quality lowered)' ($fitDpi -ne '200' -or $fitQ -ne '75') "dpi=$fitDpi q=$fitQ"
    $okProbe = Band-Probe 'fit-5mb'
    Expect 'R5.27 fit result line drawn for the 5 MB limit' ($okProbe.Ink -gt 100) "ink=$($okProbe.Ink) band=$($okProbe.Band)"
    $fitText = [string](Ctrl (State) 'scan-fit-result').value
    Expect 'R5.27 reachable fit sentence states the chosen dpi and quality' ($fitText -match "^Đã chọn $fitDpi dpi, chất lượng $fitQ\. Ước tính ") "scan-fit-result=$fitText"
    $out = Run-Scan 240
    $realSize = (Get-Item -LiteralPath $out).Length
    $info = Inspect-Pdf $out
    Write-Output "  scanned file with fitted settings = $realSize bytes ($([Math]::Round($realSize / $mb, 2)) MiB); image0=$($info[0] | ConvertTo-Json -Compress)"
    $coreFit = Core-Size $photoPdf ([int]$fitDpi) 'gray' ([int]$fitQ) 'all'
    Write-Output "  core run at the fitted settings = $coreFit bytes"
    Expect 'R5.27 native file matches the core run at the fitted settings (within 3%)' ([Math]::Abs($realSize - $coreFit) -le 0.03 * $coreFit) "native=$realSize core=$coreFit"
    Expect 'R5.27 file with the fitted settings is <= 5 MiB, all 20 pages scanned' ($realSize -le 5 * $mb -and $info.Count -eq 20 -and @($info | Where-Object { $_.n -ne 1 }).Count -eq 0) "size=$realSize pages=$($info.Count)"
    Undo-Scan

    # R5.27 (3): giới hạn không thể đạt -> báo không đạt, thiết lập thấp nhất (100 dpi, chất lượng 30)
    Open-Scan
    Type-Field 'schema-ScanRasterizeParams-pages' '1-20'
    Type-Field 'scan-fit' '0.01'
    ClickControl 'scan-fit-run'
    WaitFor { $c = Ctrl (State) 'scan-fit-run'; return ($null -ne $c -and (-not $c.disabled)) } 'unreachable fit finished' 180
    $uDpi = Field-Value 'schema-ScanRasterizeParams-dpi'
    $uQ = Field-Value 'schema-ScanRasterizeParams-jpegQuality'
    Write-Output "  fit(0.01 MB) -> dpi=$uDpi quality=$uQ"
    Expect 'R5.27 impossible limit falls to the smallest settings (100 dpi, quality 30)' ($uDpi -eq '100' -and $uQ -eq '30') "dpi=$uDpi q=$uQ"
    $badProbe = Band-Probe 'fit-unreachable'
    Expect 'R5.27 unreachable message drawn and different from the reachable one' ($badProbe.Ink -gt 100 -and $badProbe.Hash -ne $okProbe.Hash) "ink=$($badProbe.Ink) hash=$($badProbe.Hash) vs $($okProbe.Hash)"
    $badText = [string](Ctrl (State) 'scan-fit-result').value
    Expect 'R5.27 unreachable sentence says the limit is not reached and gives the closest settings' (($badText -match '^Không đạt được ≤ 0[.,]01 MB') -and ($badText -match "Gần nhất: $uDpi dpi, chất lượng $uQ,")) "scan-fit-result=$badText"
    Cancel-Scan

    # R5.25: ước lượng dung lượng cả file so với file thật (ba bộ thiết lập), xem trước không ghi file, cập nhật nhanh
    function Parse-Size([string]$Text) {
        $m = [regex]::Match($Text, '~\s*([\d.,]+)\s*(B|KB|MB|GB)')
        if (-not $m.Success) { return -1 }
        $n = [double]::Parse(($m.Groups[1].Value -replace ',', '.'), [Globalization.CultureInfo]::InvariantCulture)
        $mult = @{ B = 1; KB = 1024; MB = 1MB; GB = 1GB }[$m.Groups[2].Value]
        return [int64]($n * $mult)
    }
    function Wait-Estimate([string]$Previous, [int]$Seconds = 90) {
        WaitFor { $c = Ctrl (State) 'scan-estimate-text'; return ($null -ne $c -and [string]$c.value -match '^~' -and [string]$c.value -ne $Previous) } 'estimate text' $Seconds
        return [string](Ctrl (State) 'scan-estimate-text').value
    }
    Open-Scan
    Type-Field 'schema-ScanRasterizeParams-pages' '1-20'
    $revBefore = Get-CurrentRevisionIndex
    $filesBefore = @(Get-ChildItem -LiteralPath $outDir -Recurse -File -ErrorAction SilentlyContinue).Count
    $worst = 0.0
    $prev = ''
    foreach ($combo in @(@(200, 75), @(150, 60), @(100, 40))) {
        Type-Field 'schema-ScanRasterizeParams-dpi' ([string]$combo[0])
        Type-Field 'schema-ScanRasterizeParams-jpegQuality' ([string]$combo[1])
        ClickControl 'scan-estimate'
        $text = Wait-Estimate $prev
        $prev = $text
        $est = Parse-Size $text
        $real = Core-Size $photoPdf $combo[0] $baseColor $combo[1] 'all'
        $err = [Math]::Abs($est - $real) / [double]$real
        Write-Output "  estimate dpi=$($combo[0]) q=$($combo[1]): '$text' est=$est real=$real err=$([Math]::Round($err * 100, 1))%"
        if ($err -gt $worst) { $worst = $err }
    }
    Expect 'R5.25 estimate is within 15% of the real file on three settings' ($worst -lt 0.15) "worst=$([Math]::Round($worst * 100, 1))%"
    Expect 'R5.25 preview wrote no file and made no revision' ((Get-CurrentRevisionIndex) -eq $revBefore -and @(Get-ChildItem -LiteralPath $outDir -Recurse -File -ErrorAction SilentlyContinue).Count -eq $filesBefore) 'preview left a file or revision'
    # Đổi thiết lập thì ước lượng tự cập nhật, đo từ ký tự cuối đến khi chữ đổi
    ClickControl 'schema-ScanRasterizeParams-jpegQuality'
    Send 'key 35' | Out-Null
    for ($i = 0; $i -lt 4; $i++) { Send 'key 8' | Out-Null }
    Start-Sleep -Milliseconds 300
    $before = [string](Ctrl (State) 'scan-estimate-text').value
    $sw = [Diagnostics.Stopwatch]::StartNew()
    Send 'char 90' | Out-Null
    $changed = $false
    while ($sw.ElapsedMilliseconds -lt 8000) {
        $v = [string](Ctrl (State) 'scan-estimate-text').value
        if ($v -match '^~' -and $v -ne $before) { $changed = $true; break }
        Start-Sleep -Milliseconds 40
    }
    $ms = $sw.ElapsedMilliseconds
    Write-Output "  estimate refreshed after $ms ms"
    Expect 'R5.25 changing a setting refreshes the estimate in under 1 second' ($changed -and $ms -lt 1000) "changed=$changed ms=$ms"
    Cancel-Scan
    Stop-App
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
