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
$oldOpenPdfs = $env:CHEF_E2E_OPEN_PDFS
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
    $file = Join-Path $env:TEMP ('chef-e2e-' + [guid]::NewGuid().ToString('N') + '.py')
    [System.IO.File]::WriteAllText($file, $Script, [System.Text.UTF8Encoding]::new($false))
    try {
        $out = & $py -X utf8 $file @PyArgs 2>&1
        if ($LASTEXITCODE -ne 0) {
            throw "Python helper failed ($LASTEXITCODE): $($out -join "`n")"
        }
        return (($out | Out-String).Trim())
    } finally { Remove-Item -LiteralPath $file -ErrorAction SilentlyContinue }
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
import sys
from PIL import Image
from reportlab.pdfgen import canvas
from reportlab.lib.utils import ImageReader
from reportlab.pdfbase import pdfmetrics
from reportlab.pdfbase.ttfonts import TTFont
pdfmetrics.registerFont(TTFont("Arial", r"C:\Windows\Fonts\arial.ttf"))
pdfmetrics.registerFont(TTFont("ArialBold", r"C:\Windows\Fonts\arialbd.ttf"))
c = canvas.Canvas(sys.argv[1], pagesize=(595, 842))
c.setFont("ArialBold", 20)
c.drawString(72, 780, "Báo cáo tiếng Việt: Nguyễn Thị Hương")
c.setFont("Arial", 12)
rows = [["Mã", "Tên hàng", "Số lượng"], ["A1", "Bút bi", "10"], ["A2", "Vở kẻ ngang", "25"]]
x0, y0, cw, rh = 72, 740, 150, 28
for r, row in enumerate(rows):
    for col, val in enumerate(row):
        c.drawString(x0 + col * cw + 6, y0 - r * rh - 19, val)
for i in range(len(rows) + 1):
    c.line(x0, y0 - i * rh, x0 + 3 * cw, y0 - i * rh)
for j in range(4):
    c.line(x0 + j * cw, y0, x0 + j * cw, y0 - len(rows) * rh)
c.setFont("Arial", 12)
c.drawString(72, 630, "Đây là đoạn văn bản thường nằm dưới bảng, dùng để kiểm tra kiểu đoạn.")
img = Image.new("RGB", (240, 140))
img.putdata([(x % 256, (y * 2) % 256, 120) for y in range(140) for x in range(240)])
c.drawImage(ImageReader(img), 72, 450, width=240, height=140)
c.showPage()
c.setFont("ArialBold", 16)
c.drawString(72, 780, "Trang hai: Đường Lê Lợi, Thành phố Hồ Chí Minh")
c.setFont("Arial", 12)
bl = [["Sản phẩm", "Đơn giá", "Kho"], ["Cam sành", "25000", "Hà Nội"], ["Quýt đường", "30000", "Đà Nẵng"], ["Bưởi da xanh", "45000", "Cần Thơ"]]
for r, row in enumerate(bl):
    for col, val in enumerate(row):
        c.drawString(72 + col * 170, 700 - r * 22, val)
c.save()
'@
    [void](Run-Py $mkSample @($samplePdf))
    $sampleHash = (Get-FileHash -LiteralPath $samplePdf -Algorithm SHA256).Hash

    # R5.58: lô xuất gồm hai PDF tốt và một file hỏng; danh sách file do hộp chọn file (giả lập bằng biến môi trường) trả về.
    $batchIn = Join-Path $work 'batch-in'
    New-Item -ItemType Directory -Force -Path $batchIn | Out-Null
    $batchA = Join-Path $batchIn 'a.pdf'
    $batchBad = Join-Path $batchIn 'b-hong.pdf'
    $batchC = Join-Path $batchIn 'c.pdf'
    Copy-Item -LiteralPath $samplePdf -Destination $batchA
    Copy-Item -LiteralPath $samplePdf -Destination $batchC
    [System.IO.File]::WriteAllBytes($batchBad, [System.Text.Encoding]::ASCII.GetBytes('this is not a pdf file at all'))

    $env:CHEF_E2E = '1'
    $env:CHEF_USER_DATA_DIR = $dataDir
    $env:CHEF_E2E_OPEN_PDFS = "$batchA;$batchBad;$batchC"
    try {
        $proc = Start-Process -FilePath $Exe -ArgumentList ('"' + $samplePdf + '"') -PassThru -RedirectStandardError $log -WindowStyle Hidden
    } finally {
        Restore-Env 'CHEF_E2E' $oldE2E
        Restore-Env 'CHEF_USER_DATA_DIR' $oldUserData
        Restore-Env 'CHEF_E2E_OPEN_PDFS' $oldOpenPdfs
    }
    WaitFor {
        if (-not (Test-Path -LiteralPath $log)) { return $false }
        $text = [string](Get-Content -LiteralPath $log -Raw -ErrorAction SilentlyContinue)
        $script:pipe = [regex]::Match($text, 'chef-native-\d+').Value
        $script:token = [regex]::Match($text, 'CHEF_DEBUG_TOKEN=([0-9a-f]+)').Groups[1].Value
        return ($script:pipe -and $script:token)
    } 'debug pipe/token'
    WaitFor { $s = State; return ($null -ne $s.view -and [int]$s.view.pageCount -eq 2) } 'sample loaded'

    function Export-As([int]$FormatIndex, [string]$OutFile, [int]$ModeIndex = -1) {
        Open-Command 'export' 'Xuất tài liệu' 'export-dialog'
        ClickControl 'export-format'
        ClickControl "export-format-opt-$FormatIndex"
        WaitFor { $c = Ctrl (State) 'export-format'; return ($null -ne $c) } 'format select visible'
        if ($ModeIndex -ge 0) {
            ClickControl 'export-mode'
            ClickControl "export-mode-opt-$ModeIndex"
            WaitFor { $c = Ctrl (State) 'export-mode'; return ($null -ne $c) } 'mode select visible'
        }
        ClickControl 'export-dialog-run'
        WaitFor { return (Test-Path -LiteralPath $OutFile) } "output $OutFile written" 120
        Start-Sleep -Milliseconds 800
        ClickControl 'export-dialog-close'
        WaitFor { return ($null -eq (Ctrl (State) 'export-dialog')) } 'export dialog closed'
    }

    # R5.52: bảng kẻ đủ dòng cột sang Excel
    $xlsx = Join-Path $work 'sample.xlsx'
    Export-As 7 $xlsx
    $cells = Run-Py 'import openpyxl,sys; wb=openpyxl.load_workbook(sys.argv[1]); vals=[str(c.value) for ws in wb.worksheets for r in ws.iter_rows() for c in r if c.value is not None]; j="|".join(vals); print("bik" if "Bút bi" in j and "Vở kẻ ngang" in j and "25" in j else "missing: "+j)' @($xlsx)
    Expect 'R5.52 xlsx opens and holds the table cells' ($cells -eq 'bik') "cells=$cells"

    # R5.55 / R5.52: xuất từng định dạng qua hộp thoại rồi mở bằng trình đọc tương ứng.
    # Markdown và HTML tạo thư mục ảnh <tên>_files và không dùng lại thư mục có sẵn, nên dọn sang thư mục riêng sau mỗi lần.
    function Move-Aside([string]$Name) {
        $dest = Join-Path $work ('keep-' + $Name)
        New-Item -ItemType Directory -Force -Path $dest | Out-Null
        Get-ChildItem -LiteralPath $work -Filter 'sample.*' | Where-Object { $_.Extension -ne '.pdf' -and $_.Extension -ne '.xlsx' } | Move-Item -Destination $dest
        $folder = Join-Path $work 'sample_files'
        if (Test-Path -LiteralPath $folder) { Move-Item -LiteralPath $folder -Destination $dest }
        return $dest
    }

    $md = Join-Path $work 'sample.md'
    Export-As 1 $md
    $mdInfo = Run-Py @'
import sys, os, re, json
from PIL import Image
md = open(sys.argv[1], encoding='utf-8').read()
d = os.path.dirname(sys.argv[1])
refs = re.findall(r'!\[[^\]]*\]\(([^)]+)\)', md)
img_ok = bool(refs) and all(r.startswith('sample_files/') and os.path.isfile(os.path.join(d, r)) for r in refs)
if img_ok:
    for r in refs:
        with Image.open(os.path.join(d, r)) as im:
            im.verify()
lines = md.splitlines()
print(json.dumps({
    'heading': any(l.startswith('# ') and 'Nguyễn Thị Hương' in l for l in lines),
    'tableRow': '| A1 | Bút bi | 10 |' in md and '| Mã | Tên hàng | Số lượng |' in md and '| --- | --- | --- |' in md,
    'tableRow2': '| A2 | Vở kẻ ngang | 25 |' in md,
    'borderlessRow': any(l.startswith('|') and ('Cam sành' in l or 'Bưởi da xanh' in l) for l in lines),
    'borderlessText': 'Cam sành' in md and 'Bưởi da xanh' in md and 'Cần Thơ' in md,
    'imgOk': img_ok, 'imgs': len(refs)}, ensure_ascii=False))
'@ @($md)
    $mi = $mdInfo | ConvertFrom-Json
    Expect 'R5.55 md opens with heading and Vietnamese text' ($mi.heading) $mdInfo
    Expect 'R5.55 md images sit in sample_files and open as images' ($mi.imgOk -and $mi.imgs -ge 1) $mdInfo
    Expect 'R5.52 md: ruled table is a Markdown table (header, separator, rows)' ($mi.tableRow -and $mi.tableRow2) $mdInfo
    Expect 'R5.52 md: unruled table is not turned into a table' (-not $mi.borderlessRow) $mdInfo
    Expect 'R5.52 md: unruled table text is kept' ($mi.borderlessText) $mdInfo
    [void](Move-Aside 'md')

    $html = Join-Path $work 'sample.html'
    Export-As 2 $html
    $htmlInfo = Run-Py @'
import sys, os, json
from html.parser import HTMLParser
class P(HTMLParser):
    def __init__(self):
        super().__init__()
        self.tables, self.imgs, self.tags, self.text = [], [], set(), []
        self.row = None
        self.cell = None
    def handle_starttag(self, tag, attrs):
        self.tags.add(tag)
        if tag == 'table': self.tables.append([])
        if tag == 'tr': self.row = []
        if tag in ('td', 'th'): self.cell = ''
        if tag == 'img': self.imgs.append(dict(attrs).get('src'))
    def handle_endtag(self, tag):
        if tag in ('td', 'th') and self.cell is not None and self.row is not None:
            self.row.append(self.cell.strip()); self.cell = None
        if tag == 'tr' and self.row is not None and self.tables:
            self.tables[-1].append(self.row); self.row = None
    def handle_data(self, data):
        self.text.append(data)
        if self.cell is not None: self.cell += data
p = P()
p.feed(open(sys.argv[1], encoding='utf-8').read())
d = os.path.dirname(sys.argv[1])
text = ' '.join(p.text)
print(json.dumps({
    'tables': len(p.tables),
    'ruled': any(['A1', 'Bút bi', '10'] in t and ['A2', 'Vở kẻ ngang', '25'] in t for t in p.tables),
    'borderless': any('Cam sành' in c for t in p.tables for r in t for c in r),
    'h1': 'h1' in p.tags, 'text': 'Nguyễn Thị Hương' in text and 'Cam sành' in text,
    'imgs': len(p.imgs), 'imgOk': bool(p.imgs) and all(i and os.path.isfile(os.path.join(d, i.replace('/', os.sep))) for i in p.imgs)}, ensure_ascii=False))
'@ @($html)
    $hi = $htmlInfo | ConvertFrom-Json
    Expect 'R5.55 html opens with heading and Vietnamese text' ($hi.h1 -and $hi.text) $htmlInfo
    Expect 'R5.55 html images exist beside the file' ($hi.imgOk) $htmlInfo
    Expect 'R5.52 html: ruled table is an HTML table with its rows' ($hi.ruled) $htmlInfo
    Expect 'R5.52 html: unruled table is not turned into a table' (-not $hi.borderless) $htmlInfo
    [void](Move-Aside 'html')

    $txt = Join-Path $work 'sample.txt'
    Export-As 3 $txt
    $t = [System.IO.File]::ReadAllText($txt, [System.Text.Encoding]::UTF8)
    Expect 'R5.55 txt opens with Vietnamese text and table cells' ($t.Contains('Nguyễn Thị Hương') -and $t.Contains('Bút bi') -and $t.Contains('Hồ Chí Minh')) "txt=$($t.Substring(0, [math]::Min(200, $t.Length)))"

    $jsonFile = Join-Path $work 'sample.json'
    Export-As 4 $jsonFile
    $jsonInfo = Run-Py 'import json,sys; d=json.load(open(sys.argv[1],encoding="utf-8")); t=json.dumps(d,ensure_ascii=False); print(type(d).__name__, "Nguyễn Thị Hương" in t, "Vở kẻ ngang" in t, "Hồ Chí Minh" in t)' @($jsonFile)
    Expect 'R5.55 json parses and holds the Vietnamese text and table' ($jsonInfo -eq 'dict True True True') "got $jsonInfo"

    $epub = Join-Path $work 'sample.epub'
    Export-As 5 $epub
    $epubInfo = Run-Py @'
import sys, zipfile, json
import xml.etree.ElementTree as ET
z = zipfile.ZipFile(sys.argv[1])
names = z.namelist()
first = z.infolist()[0]
text = ''
for n in names:
    if n.endswith(('.xhtml', '.html')):
        ET.fromstring(z.read(n))
        text += z.read(n).decode('utf-8')
    if n.endswith(('.opf', '.ncx')) or n == 'META-INF/container.xml':
        ET.fromstring(z.read(n))
print(json.dumps({'mimetype': names[0] == 'mimetype' and z.read('mimetype') == b'application/epub+zip' and first.compress_type == 0,
                  'container': 'META-INF/container.xml' in names, 'text': 'Nguyễn Thị Hương' in text and 'Bút bi' in text,
                  'image': any(n.lower().endswith(('.png', '.jpg', '.jpeg')) for n in names)}, ensure_ascii=False))
'@ @($epub)
    $ei = $epubInfo | ConvertFrom-Json
    Expect 'R5.55 epub is a valid package (mimetype first and stored, container, XHTML parses)' ($ei.mimetype -and $ei.container) $epubInfo
    Expect 'R5.55 epub holds the text, table and image' ($ei.text -and $ei.image) $epubInfo

    $odt = Join-Path $work 'sample.odt'
    Export-As 6 $odt
    $odtInfo = Run-Py @'
import sys, zipfile, json
import xml.etree.ElementTree as ET
z = zipfile.ZipFile(sys.argv[1])
names = z.namelist()
content = z.read('content.xml')
ET.fromstring(content)
ET.fromstring(z.read('META-INF/manifest.xml'))
c = content.decode('utf-8')
print(json.dumps({'mimetype': names[0] == 'mimetype' and z.read('mimetype') == b'application/vnd.oasis.opendocument.text',
                  'text': 'Nguyễn Thị Hương' in c and 'Bút bi' in c, 'table': '<table:table ' in c,
                  'image': any(n.startswith('Pictures/') for n in names)}, ensure_ascii=False))
'@ @($odt)
    $oi = $odtInfo | ConvertFrom-Json
    Expect 'R5.55 odt is a valid package (mimetype first, content and manifest parse)' ($oi.mimetype) $odtInfo
    Expect 'R5.55 odt holds the text, table and image' ($oi.text -and $oi.table -and $oi.image) $odtInfo

    # xlsx đã xuất ở R5.52: mỗi bảng kẻ một trang tính "Bảng k - trang p"; chữ thường (kể cả bảng không kẻ) nằm riêng ở trang "Toàn bộ"
    $xl = Run-Py 'import openpyxl,sys,json; wb=openpyxl.load_workbook(sys.argv[1]); tabs=[w for w in wb.worksheets if w.title.startswith("Bảng")]; allv=lambda ws:[str(c.value) for r in ws.iter_rows() for c in r if c.value is not None]; tv=[v for w in tabs for v in allv(w)]; prose=wb["Toàn bộ"] if "Toàn bộ" in wb.sheetnames else None; pv=allv(prose) if prose is not None else []; print(json.dumps({"sheets":wb.sheetnames,"tables":len(tabs),"tableHasBorderless":any("Cam sành" in v for v in tv),"tableHasProse":any("Nguyễn Thị Hương" in v or "Đây là đoạn văn bản" in v for v in tv),"otherSheets":[w.title for w in wb.worksheets if not w.title.startswith("Bảng") and w.title != "Toàn bộ"],"proseSheetHasText":any("Nguyễn Thị Hương" in v for v in pv),"tableCells":"Bút bi" in tv and "25" in tv}, ensure_ascii=False))' @($xlsx)
    $xi = $xl | ConvertFrom-Json
    Expect 'R5.52 xlsx: only the ruled table becomes a table sheet' ($xi.tables -eq 1 -and $xi.tableCells -and -not $xi.tableHasBorderless) $xl
    Expect 'R5.55 xlsx: table sheets hold only table cells; body text sits in its own "Toàn bộ" sheet and nothing else is added (decision R5.55, 2026-12-14)' ((-not $xi.tableHasProse) -and $xi.proseSheetHasText -and (@($xi.otherSheets).Count -eq 0)) $xl

    # R5.56: hai chế độ Word
    $docxEditable = Join-Path $work 'sample-editable.docx'
    $docxLayout = Join-Path $work 'sample-layout.docx'
    $docxOut = Join-Path $work 'sample.docx'
    Export-As 0 $docxOut 0
    Move-Item -LiteralPath $docxOut -Destination $docxEditable
    Export-As 0 $docxOut 1
    Move-Item -LiteralPath $docxOut -Destination $docxLayout
    $docxProbe = @'
import sys, json
import docx
from docx.oxml.ns import qn
d = docx.Document(sys.argv[1])
W = '{http://schemas.openxmlformats.org/wordprocessingml/2006/main}'
styles = [p.style.name for p in d.paragraphs]
frames = d.element.body.findall(f'.//{W}framePr')
text = ' '.join(p.text for p in d.paragraphs) + ' ' + ' '.join(c.text for t in d.tables for r in t.rows for c in r.cells)
print(json.dumps({
    'opens': True, 'headings': sum(1 for s in styles if s.startswith('Heading')), 'frames': len(frames),
    'anchored': bool(frames) and all(f.get(qn('w:hAnchor')) == 'page' and f.get(qn('w:vAnchor')) == 'page' and f.get(qn('w:x')) is not None and f.get(qn('w:y')) is not None for f in frames),
    'sections': len(d.sections), 'tables': len(d.tables),
    'floatTable': any(t._tbl.find(f'{W}tblPr/{W}tblpPr') is not None for t in d.tables),
    'text': 'Nguyễn Thị Hương' in text and 'Bút bi' in text and 'Hồ Chí Minh' in text,
    'paragraphs': len([p for p in d.paragraphs if p.text.strip()])}, ensure_ascii=False))
'@
    $de = (Run-Py $docxProbe @($docxEditable)) | ConvertFrom-Json
    $dl = (Run-Py $docxProbe @($docxLayout)) | ConvertFrom-Json
    Expect 'R5.56 editable mode: Heading styles and flowing paragraphs, no positioned frames' ($de.headings -ge 2 -and $de.frames -eq 0 -and $de.paragraphs -ge 3) ($de | ConvertTo-Json -Compress)
    Expect 'R5.56 editable mode: table is a real Word table and text is complete' ($de.tables -ge 1 -and $de.text -and $de.sections -eq 1) ($de | ConvertTo-Json -Compress)
    Expect 'R5.56 layout mode: blocks are positioned in page-anchored frames, one section per page' ($dl.frames -ge 5 -and $dl.anchored -and $dl.sections -eq 2) ($dl | ConvertTo-Json -Compress)
    Expect 'R5.56 layout mode: table is floating and text is complete' ($dl.floatTable -and $dl.text) ($dl | ConvertTo-Json -Compress)
    Expect 'R5.56 both Word files open in python-docx' ($de.opens -and $dl.opens) 'python-docx failed'
    Expect 'R5.56 the two modes produce different files' ((Get-FileHash $docxEditable).Hash -ne (Get-FileHash $docxLayout).Hash) 'identical'

    # R5.57: làm mới thành PDF sạch, font tiếng Việt đúng, số trang gần gốc
    $fresh = Join-Path $work 'sample.pdf'
    $refreshOut = Join-Path $work 'sample-lam-moi.pdf'
    Open-Command 'export' 'Xuất tài liệu' 'export-dialog'
    ClickControl 'export-format'
    ClickControl 'export-format-opt-8'
    $outPath = (Ctrl (State) 'export-output')
    Send "screenshot $(Join-Path $env:TEMP 'chef-tools5docs-refresh.bmp')" | Out-Null
    ClickControl 'export-dialog-run'
    WaitFor { return ((Get-ChildItem -LiteralPath $work -Filter '*.pdf' | Where-Object { $_.Name -ne 'sample.pdf' }).Count -ge 1) } 'refreshed pdf written' 120
    Start-Sleep -Milliseconds 800
    $refreshed = (Get-ChildItem -LiteralPath $work -Filter '*.pdf' | Where-Object { $_.Name -ne 'sample.pdf' } | Select-Object -First 1).FullName
    $info = Run-Py 'import pypdfium2 as pdfium,sys; d=pdfium.PdfDocument(sys.argv[1]); t=" ".join(p.get_textpage().get_text_range() for p in d); print(len(d), "Nguyễn Thị Hương" in t, "Hồ Chí Minh" in t)' @($refreshed)
    Expect 'R5.57 refreshed pdf opens' ($info -match '^\d+ ') "got $info"
    Expect 'R5.57 Vietnamese text is preserved' ($info -match 'True True') "got $info"
    $pages = [int](($info -split ' ')[0])
    Expect 'R5.57 page count close to source' ([math]::Abs($pages - 2) -le 1) "pages=$pages"
    Expect 'R5.57 source pdf unchanged' ((Get-FileHash -LiteralPath $samplePdf -Algorithm SHA256).Hash -eq $sampleHash) 'source changed'

    # R5.58: xuất hàng loạt (export.batch) hai PDF tốt và một file hỏng: mỗi file tốt ra một kết quả, lỗi không dừng lô, có tiến độ
    ClickControl 'export-dialog-close'
    WaitFor { return ($null -eq (Ctrl (State) 'export-dialog')) } 'export dialog closed before batch'
    Open-Command 'xuat hang' 'Xuất tài liệu hàng loạt' 'op-export.batch'
    ClickControl 'NamedInteger("op-browse", 0)'
    WaitFor { return ($null -ne (Ctrl (State) 'schema-file-remove-files-2')) } 'three files listed'
    Expect 'R5.58 the file list holds exactly the three chosen PDFs' ($null -eq (Ctrl (State) 'schema-file-remove-files-3')) 'more than 3 files listed'
    ClickControl 'op-export.batch-run'
    WaitFor { return ($null -ne (Ctrl (State) 'op-export.batch-result')) } 'batch result shown' 120
    $outA = Join-Path $batchIn 'a_export.md'
    $outC = Join-Path $batchIn 'c_export.md'
    Expect 'R5.58 each good file gets its own output (a, c)' ((Test-Path -LiteralPath $outA) -and (Test-Path -LiteralPath $outC)) ("files=" + ((Get-ChildItem -LiteralPath $batchIn | ForEach-Object Name) -join ','))
    Expect 'R5.58 the corrupt file in the middle did not stop the batch (c after b is exported)' (Test-Path -LiteralPath $outC) 'c not exported'
    Expect 'R5.58 the corrupt file produced no output' (@(Get-ChildItem -LiteralPath $batchIn | Where-Object { $_.Name -like 'b-hong_export*' }).Count -eq 0) 'output for corrupt file exists'
    $batchText = if (Test-Path -LiteralPath $outA) { [System.IO.File]::ReadAllText($outA, [System.Text.Encoding]::UTF8) } else { '' }
    Expect 'R5.58 batch outputs hold the document text' ($batchText.Contains('Nguyễn Thị Hương') -and $batchText.Contains('| A1 | Bút bi | 10 |')) "md=$($batchText.Substring(0, [math]::Min(120, $batchText.Length)))"
    $batchJob = (State).jobs.items | Where-Object { $_.opId -eq 'export.batch' } | Select-Object -First 1
    Expect 'R5.58 job progress covers every file (done=total=3, finished)' ($null -ne $batchJob -and $batchJob.status -eq 'finished' -and [int]$batchJob.done -eq 3 -and [int]$batchJob.total -eq 3 -and [double]$batchJob.progress -eq 1.0) ($batchJob | ConvertTo-Json -Compress)
    Expect 'R5.58 input PDFs are untouched' ((Get-FileHash -LiteralPath $batchA -Algorithm SHA256).Hash -eq $sampleHash -and (Get-FileHash -LiteralPath $batchC -Algorithm SHA256).Hash -eq $sampleHash) 'input changed'
    ClickControl 'op-export.batch-close'
    WaitFor { return ($null -eq (Ctrl (State) 'op-export.batch')) } 'batch dialog closed'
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
    Restore-Env 'CHEF_E2E_OPEN_PDFS' $oldOpenPdfs
    if ($proc -and -not $proc.HasExited) { Stop-Process -Id $proc.Id -Force -ErrorAction SilentlyContinue }
    if (Test-Path -LiteralPath $work) { Remove-Item -LiteralPath $work -Recurse -Force -ErrorAction SilentlyContinue }
}

Write-Output "FAILS: $script:fails"
if ($script:fails -gt 0) { exit 1 }
exit 0
