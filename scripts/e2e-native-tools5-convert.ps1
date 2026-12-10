#requires -Version 7.0
<#
.SYNOPSIS
  Windows E2E for convert.imagesToPdf (R5.13): multi-pick images, reorder, remove, run
  executed against real chef-core.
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

$work = Join-Path $env:TEMP ('chef-native-tools5convert-' + [guid]::NewGuid().ToString('N'))
$dataDir = Join-Path $work 'userdata'
$outDir = Join-Path $work 'out'
$log = Join-Path $work 'app.log'
$samplePdf = Join-Path $work 'sample.pdf'
$extractedTxt = Join-Path $work 'sample.txt'
$imgA = Join-Path $work 'a.png'
$imgB = Join-Path $work 'b.png'
$outPdf = Join-Path $work 'images-out.pdf'
$oldOpenImages = $env:CHEF_E2E_OPEN_IMAGES
$oldSavePdf = $env:CHEF_E2E_SAVE_PDF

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
    $settingsJson = (@{ theme = 'light'; language = 'vi'; defaultSaveDir = $outDir; recentFiles = @(); prefs = @{} } | ConvertTo-Json -Depth 4)
    [System.IO.File]::WriteAllText((Join-Path $dataDir 'settings.json'), $settingsJson, [System.Text.UTF8Encoding]::new($false))

    [void](Run-Py @'
import pikepdf, sys
pdf = pikepdf.new()
font = pdf.make_indirect(pikepdf.Dictionary(Type=pikepdf.Name.Font, Subtype=pikepdf.Name.Type1, BaseFont=pikepdf.Name.Helvetica))
for label in ["Hello Page 1", "Hello Page 2"]:
    pdf.add_blank_page(page_size=(612, 792))
    pg = pdf.pages[-1]
    pg.Resources = pikepdf.Dictionary(Font=pikepdf.Dictionary(F1=font))
    pg.Contents = pdf.make_stream(f"BT /F1 24 Tf 72 700 Td ({label}) Tj ET".encode())
import PIL.Image, io
img = PIL.Image.new("RGB", (40, 30), (10, 160, 60))
buf = io.BytesIO(); img.save(buf, "PNG")
xo = pikepdf.Stream(pdf, img.tobytes())
xo.Type = pikepdf.Name.XObject; xo.Subtype = pikepdf.Name.Image
xo.Width = 40; xo.Height = 30; xo.ColorSpace = pikepdf.Name.DeviceRGB; xo.BitsPerComponent = 8
p0 = pdf.pages[0]
p0.Resources.XObject = pikepdf.Dictionary(Im1=pdf.make_indirect(xo))
p0.Contents = pdf.make_stream(b"BT /F1 24 Tf 72 700 Td (Hello Page 1) Tj ET q 80 0 0 60 72 500 cm /Im1 Do Q")
pdf.save(sys.argv[1])
'@ @($samplePdf))
    [void](Run-Py @'
from PIL import Image
import sys
Image.new("RGB", (200, 100), (200, 30, 30)).save(sys.argv[1])
Image.new("RGB", (100, 200), (30, 30, 200)).save(sys.argv[2])
'@ @($imgA, $imgB))

    $env:CHEF_E2E = '1'
    $env:CHEF_USER_DATA_DIR = $dataDir
    $env:CHEF_E2E_OPEN_IMAGES = "$imgA;$imgB"
    $env:CHEF_E2E_SAVE_PDF = $outPdf
    try {
        $proc = Start-Process -FilePath $Exe -ArgumentList ('"' + $samplePdf + '"') -PassThru -RedirectStandardError $log -WindowStyle Hidden
    } finally {
        Restore-Env 'CHEF_E2E' $oldE2E
        Restore-Env 'CHEF_USER_DATA_DIR' $oldUserData
        Restore-Env 'CHEF_E2E_OPEN_IMAGES' $oldOpenImages
        Restore-Env 'CHEF_E2E_SAVE_PDF' $oldSavePdf
    }
    WaitFor {
        if (-not (Test-Path -LiteralPath $log)) { return $false }
        $text = [string](Get-Content -LiteralPath $log -Raw -ErrorAction SilentlyContinue)
        $script:pipe = [regex]::Match($text, 'chef-native-\d+').Value
        $script:token = [regex]::Match($text, 'CHEF_DEBUG_TOKEN=([0-9a-f]+)').Groups[1].Value
        return ($script:pipe -and $script:token)
    } 'debug pipe/token'
    WaitFor { $s = State; return ($null -ne $s.view -and [int]$s.view.pageCount -eq 2) } 'sample.pdf loaded'

    function Image-Widths() {
        return ((Run-Py @'
import pikepdf, sys, warnings
warnings.simplefilter('ignore')
with pikepdf.Pdf.open(sys.argv[1]) as pdf:
    out = []
    for page in pdf.pages:
        imgs = list(page.images.values())
        out.append(str(int(imgs[0].Width)) if imgs else "none")
    print(",".join(out))
'@ @($outPdf)) -split "`n" | Select-Object -Last 1).Trim()
    }
    function Browse-Images([int]$Index = 0) {
        $s = State
        $browse = $s.controls.controls | Where-Object { $_.id -like "*op-browse*, $Index)" } | Select-Object -First 1
        if ($null -eq $browse) { throw "no browse control. controls: $(($s.controls.controls | % { $_.id }) -join ', ')" }
        ClickControl $browse.id
    }

    # --- 1. chọn hai ảnh một lần, đổi chỗ, chạy ---
    Open-Command 'image to pdf' 'Ảnh → PDF' 'op-convert.imagesToPdf'
    Browse-Images
    WaitFor { $null -ne (Ctrl (State) 'schema-file-down-images-0') } 'image rows after multi-pick'
    Expect 'R5.13 both images listed' ($null -ne (Ctrl (State) 'schema-file-down-images-1')) 'second row missing'
    Expect 'R5.13 first row cannot move up' ([bool](Ctrl (State) 'schema-file-up-images-0').disabled) 'up not disabled'
    ClickControl 'schema-file-down-images-0'
    Browse-Images 1
    ClickControl 'op-convert.imagesToPdf-run'
    WaitFor { Test-Path -LiteralPath $outPdf } 'images-out.pdf written' 60
    Start-Sleep -Milliseconds 400
    $w = Image-Widths
    Expect 'R5.13 reordered: b then a (widths 100,200)' ($w -eq '100,200') "got '$w'"
    ClickControl 'op-convert.imagesToPdf-close'
    WaitFor { $null -eq (Ctrl (State) 'op-convert.imagesToPdf') } 'dialog closed'
    Remove-Item -LiteralPath $outPdf -Force

    # --- 2. bỏ một ảnh khỏi danh sách ---
    Open-Command 'image to pdf' 'Ảnh → PDF' 'op-convert.imagesToPdf'
    Browse-Images
    WaitFor { $null -ne (Ctrl (State) 'schema-file-remove-images-1') } 'image rows'
    ClickControl 'schema-file-remove-images-0'
    WaitFor { $null -eq (Ctrl (State) 'schema-file-remove-images-1') } 'one row left'
    Browse-Images 1
    ClickControl 'op-convert.imagesToPdf-run'
    WaitFor { Test-Path -LiteralPath $outPdf } 'images-out.pdf written (2)' 60
    Start-Sleep -Milliseconds 400
    $w = Image-Widths
    Expect 'R5.13 removed first image: only b (width 100)' ($w -eq '100') "got '$w'"
    ClickControl 'op-convert.imagesToPdf-close'


    # --- 3. các thao tác chuyển đổi và công cụ khác chạy với mặc định lấy từ tài liệu đang mở ---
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
    function Run-Dialog([string]$DialogId) {
        ClickControl "$DialogId-run"
        WaitFor {
            $s = State
            return ($null -eq (Ctrl $s $DialogId)) -or ($null -ne (Ctrl $s "$DialogId-result"))
        } "$DialogId finished" 60
    }
    function Close-Dialog([string]$DialogId) {
        if ($null -ne (Ctrl (State) $DialogId)) {
            ClickControl "$DialogId-close"
            WaitFor { $null -eq (Ctrl (State) $DialogId) } "$DialogId closed"
        }
    }
    function New-PdfNames() { return @(Get-ChildItem -LiteralPath $work -Filter '*.pdf' | % { $_.Name }) }

    # R5.17 chuyển đổi màu (sửa tại chỗ, hoàn tác được)
    $rev0 = Get-CurrentRevisionIndex
    Open-Op 'chuyen mau' 'color.convert' 'op-color.convert'
    Run-Dialog 'op-color.convert'
    WaitFor { (Get-CurrentRevisionIndex) -gt $rev0 } 'color.convert made a revision'
    Expect 'R5.17 color.convert created a revision' ((Get-CurrentRevisionIndex) -gt $rev0) 'no revision'
    Close-Dialog 'op-color.convert'
    Send 'action undoedit' | Out-Null
    $base = [math]::Max(0, $rev0)
    WaitFor { (Get-CurrentRevisionIndex) -eq $base } 'color.convert undone'
    Expect 'R5.17 color.convert undone' ((Get-CurrentRevisionIndex) -eq $base) 'not undone'

    # R5.21 tối ưu cho web, R5.22 sửa file hỏng: ghi ra file mới cạnh file nguồn
    foreach ($case in @(
        @{ Q = 'toi uu web'; Id = 'doc.optimizeWeb'; Tag = 'R5.21' },
        @{ Q = 'sua file hong'; Id = 'doc.repair'; Tag = 'R5.22' })) {
        $before = New-PdfNames
        Open-Op $case.Q $case.Id "op-$($case.Id)"
        Run-Dialog "op-$($case.Id)"
        Close-Dialog "op-$($case.Id)"
        $after = New-PdfNames
        $new = @($after | ? { $before -notcontains $_ })
        Expect "$($case.Tag) $($case.Id) wrote one new PDF" ($new.Count -eq 1) "new: $($new -join ',')"
        if ($new.Count -eq 1) {
            $pages = Run-Py 'import pikepdf,sys; print(len(pikepdf.Pdf.open(sys.argv[1]).pages))' @((Join-Path $work $new[0]))
            Expect "$($case.Tag) output has 2 pages" ($pages -eq '2') "got '$pages'"
            if ($case.Id -eq 'doc.optimizeWeb') {
                $lin = Run-Py 'import pikepdf,sys,pypdfium2 as p; print(pikepdf.Pdf.open(sys.argv[1]).is_linearized, len(p.PdfDocument(sys.argv[1])))' @((Join-Path $work $new[0]))
                Expect 'R5.21 output is linearized and pdfium opens it' ($lin -eq 'True 2') "got '$lin'"
            }
            Remove-Item -LiteralPath (Join-Path $work $new[0]) -Force
        }
    }

    # R5.20 sửa metadata: giá trị lưu đọc lại đúng, có hoàn tác
    $rev0 = Get-CurrentRevisionIndex
    Open-Op 'metadata' 'doc.setMetadata' 'op-doc.setMetadata'
    ClickControl 'schema-DocSetMetadataParams-title'
    Send 'char Hop dong E2E' | Out-Null
    ClickControl 'schema-DocSetMetadataParams-author'
    Start-Sleep -Milliseconds 400
    Send 'char Chef Tester' | Out-Null
    Run-Dialog 'op-doc.setMetadata'
    WaitFor { (Get-CurrentRevisionIndex) -gt $rev0 } 'doc.setMetadata made a revision'
    Close-Dialog 'op-doc.setMetadata'
    $latest = Get-ChildItem -LiteralPath (Join-Path $dataDir 'sessions') -Recurse -Filter '*.pdf' | Sort-Object LastWriteTimeUtc | Select-Object -Last 1
    $meta = Run-Py 'import pikepdf,sys
with pikepdf.open(sys.argv[1]) as pdf:
    m = pdf.docinfo; print(str(m.get("/Title")) + "|" + str(m.get("/Author")))' @($latest.FullName)
    Expect 'R5.20 title and author saved' ($meta -eq 'Hop dong E2E|Chef Tester') "got '$meta'"
    Send 'action undoedit' | Out-Null
    WaitFor { (Get-CurrentRevisionIndex) -eq [math]::Max(0, $rev0) } 'doc.setMetadata undone'
    Expect 'R5.20 doc.setMetadata undone' ((Get-CurrentRevisionIndex) -eq [math]::Max(0, $rev0)) 'not undone'

    # R5.18 trích xuất văn bản
    Open-Op 'trich van ban' 'doc.extractText' 'op-doc.extractText'
    Run-Dialog 'op-doc.extractText'
    Close-Dialog 'op-doc.extractText'
    $txt = @(Get-ChildItem -LiteralPath $work -Filter '*.txt')
    Expect 'R5.18 extractText wrote a .txt' ($txt.Count -eq 1) "got $($txt.Count)"
    if ($txt.Count -eq 1) {
        $content = Get-Content -LiteralPath $txt[0].FullName -Raw
        Expect 'R5.18 text has both pages' (($content -match 'Hello Page 1') -and ($content -match 'Hello Page 2')) "got '$content'"
    }

    # R5.12 PDF sang ảnh
    Open-Op 'pdf to image' 'convert.pdfToImages' 'op-convert.pdfToImages'
    Run-Dialog 'op-convert.pdfToImages'
    Close-Dialog 'op-convert.pdfToImages'
    $pngs = @(Get-ChildItem -LiteralPath $outDir -Recurse -Include '*.png','*.jpg' -ErrorAction SilentlyContinue)
    # Mặc định chỉ trang đang chọn (trường pages được điền sẵn), nên 1 ảnh PNG.
    Expect 'R5.12 pdfToImages wrote one PNG for the selected page' ($pngs.Count -eq 1 -and $pngs[0].Extension -eq '.png') "got $($pngs.Count)"
    if ($pngs.Count -eq 1) {
        $dim = Run-Py 'from PIL import Image; import sys; im=Image.open(sys.argv[1]); print(im.size[0], im.size[1])' @($pngs[0].FullName)
        $wh = $dim -split ' '
        Expect 'R5.12 150 dpi Letter is about 1275x1650 (+-1 px)' ([math]::Abs([int]$wh[0] - 1275) -le 1 -and [math]::Abs([int]$wh[1] - 1650) -le 1) "got '$dim'"
    }

    # R5.12 tiêu chí 3: TIFF nhiều trang (trang 1-2 vào một file, mở được bằng PIL)
    Open-Op 'pdf to image' 'convert.pdfToImages' 'op-convert.pdfToImages'
    for ($try = 0; $try -lt 4; $try++) {
        ClickControl 'schema-ConvertPdfToImagesParams-pages'
        Start-Sleep -Milliseconds 400
        Send 'action selectall' | Out-Null
        Start-Sleep -Milliseconds 200
        Send 'char 1-2' | Out-Null
        Start-Sleep -Milliseconds 200
        if ([string](Ctrl (State) 'schema-ConvertPdfToImagesParams-pages').value -eq '1-2') { break }
    }
    ClickControl 'schema-ConvertPdfToImagesParams-format'
    WaitFor { @((State).controls.controls | Where-Object { $_.id -like 'schema-ConvertPdfToImagesParams-format-opt-*' -and [string]$_.name -match 'TIFF' }).Count -gt 0 } 'TIFF option listed' 10
    $tiffOpt = @((State).controls.controls | Where-Object { $_.id -like 'schema-ConvertPdfToImagesParams-format-opt-*' -and [string]$_.name -match 'TIFF' })[0]
    ClickControl ([string]$tiffOpt.id)
    ClickControl 'schema-ConvertPdfToImagesParams-multiPageTiff'
    Run-Dialog 'op-convert.pdfToImages'
    Close-Dialog 'op-convert.pdfToImages'
    $tifs = @(Get-ChildItem -LiteralPath $outDir -Recurse -Include '*.tif','*.tiff' -ErrorAction SilentlyContinue)
    Expect 'R5.12 multi-page TIFF written as one file' ($tifs.Count -eq 1) "got $($tifs.Count)"
    if ($tifs.Count -eq 1) {
        $frames = Run-Py 'from PIL import Image; import sys; im=Image.open(sys.argv[1]); print(getattr(im, "n_frames", 1))' @($tifs[0].FullName)
        Expect 'R5.12 multi-page TIFF opens with two pages' ($frames -eq '2') "frames '$frames'"
    }

    # R5.18 trích xuất ảnh gốc: ảnh 40x30 nhúng ở trang 1 phải ra đúng kích thước gốc
    $before = @(Get-ChildItem -LiteralPath $work -Recurse -Include '*.png','*.jpg','*.jpeg','*.tif' -ErrorAction SilentlyContinue | ForEach-Object FullName)
    Open-Op 'trich xuat anh' 'doc.extractImages' 'op-doc.extractImages'
    Run-Dialog 'op-doc.extractImages'
    Close-Dialog 'op-doc.extractImages'
    $new = @(Get-ChildItem -LiteralPath $work -Recurse -Include '*.png','*.jpg','*.jpeg','*.tif' -ErrorAction SilentlyContinue | Where-Object { $before -notcontains $_.FullName })
    Expect 'R5.18 extractImages wrote the embedded image' ($new.Count -ge 1) "got $($new.Count)"
    if ($new.Count -ge 1) {
        $dim = Run-Py 'from PIL import Image; import sys; im=Image.open(sys.argv[1]); print(im.size[0], im.size[1])' @($new[0].FullName)
        Expect 'R5.18 extracted image keeps its original size 40x30' ($dim -eq '40 30') "got '$dim'"
    }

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
