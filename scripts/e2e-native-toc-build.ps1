#requires -Version 7.0
<#
.SYNOPSIS
  Windows E2E for R5.59 (automatic table of contents): heading preview, bookmarks from pages,
  contents page from detected headings with bookmark, checked with pikepdf/pdfium, then undo.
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

$work = Join-Path $env:TEMP ('chef-native-toc-build-' + [guid]::NewGuid().ToString('N'))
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

    # Báo cáo 4 trang, tiêu đề đậm cỡ lớn: 1. (trang 1), 2. và 2.1 (trang 2), 3. (trang 4); trang 3 chỉ có nội dung.
    $mkSample = @'
import sys
from reportlab.pdfgen import canvas
from reportlab.pdfbase import pdfmetrics
from reportlab.pdfbase.ttfonts import TTFont
pdfmetrics.registerFont(TTFont("Arial", r"C:\Windows\Fonts\arial.ttf"))
pdfmetrics.registerFont(TTFont("ArialBold", r"C:\Windows\Fonts\arialbd.ttf"))
c = canvas.Canvas(sys.argv[1], pagesize=(595, 842))
body = "Đây là đoạn nội dung thường của báo cáo, viết bằng tiếng Việt để kiểm tra mục lục tự động."
def page(heads):
    y = 780
    for size, text in heads:
        c.setFont("ArialBold", size); c.drawString(72, y, text); y -= size + 18
        c.setFont("Arial", 11)
        for _ in range(3):
            c.drawString(72, y, body); y -= 16
        y -= 14
    c.setFont("Arial", 11)
    while y > 120:
        c.drawString(72, y, body); y -= 16
    c.showPage()
page([(20, "1. Giới thiệu")])
page([(20, "2. Phương pháp"), (15, "2.1 Thu thập dữ liệu")])
page([])
page([(20, "3. Kết quả")])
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
    WaitFor { $s = State; return ($null -ne $s.view -and [int]$s.view.pageCount -eq 4) } 'sample loaded'


    # Hộp thoại mục lục có nhiều trường; cửa sổ cao để công tắc cuối ('Thêm vào dấu trang') nằm trong vùng nhìn thấy.
    Send 'resize 1280 1300' | Out-Null
    Start-Sleep -Milliseconds 600
    function Get-RevisionPdf() {
        $metaFile = Get-ChildItem -LiteralPath (Join-Path $dataDir 'sessions') -Filter 'meta.json' -Recurse | Select-Object -First 1
        $meta = Get-Content -LiteralPath $metaFile.FullName -Raw | ConvertFrom-Json
        return (Join-Path $metaFile.Directory.FullName ('rev-{0:D4}.pdf' -f [int]$meta.revision))
    }
    function Clear-And-Type([string]$Id, [string]$Text) {
        ClickControl $Id
        Send 'key 35' | Out-Null
        for ($k = 0; $k -lt 12; $k++) { Send 'key 8' | Out-Null }
        Start-Sleep -Milliseconds 200
        Send "char $Text" | Out-Null
        WaitFor { return ((Ctrl (State) $Id).value -eq $Text) } "field $Id = '$Text'"
    }
    function Wait-Revision([int]$Target, [string]$What) {
        WaitFor { return ((Get-CurrentRevisionIndex) -eq $Target) } $What 60
        Start-Sleep -Milliseconds 400
    }
    $outlineProbe = @'
import sys, json
import pikepdf
with pikepdf.open(sys.argv[1]) as pdf:
    index = {p.obj.objgen: i for i, p in enumerate(pdf.pages)}
    items = []
    with pdf.open_outline() as outline:
        def walk(nodes):
            for n in nodes:
                dest = n.destination
                page = index.get(dest[0].objgen) if dest is not None else None
                items.append([str(n.title), page])
                walk(n.children)
        walk(outline.root)
    print(json.dumps({'pages': len(pdf.pages), 'outline': items}, ensure_ascii=False))
'@
    $tocProbe = @'
import sys, json
import pikepdf
import pypdfium2 as pdfium
doc = pdfium.PdfDocument(sys.argv[1])
texts = [doc[i].get_textpage().get_text_range() for i in range(len(doc))]
expected = [("1. Giới thiệu", 0), ("2. Phương pháp", 1), ("2.1 Thu thập dữ liệu", 1), ("3. Kết quả", 3)]
shift = 1
first = texts[0]
with pikepdf.open(sys.argv[1]) as pdf:
    index = {p.obj.objgen: i for i, p in enumerate(pdf.pages)}
    links = [a for a in pdf.pages[0].obj.get('/Annots', []) if a.get('/Subtype') == '/Link']
    targets = [index[a['/A']['/D'][0].objgen] for a in links]
print(json.dumps({
    'pages': len(doc), 'title': 'Mục lục' in first,
    'titlesOnToc': all(t in first for t, _ in expected),
    'order': [first.index(t) for t, _ in expected] == sorted(first.index(t) for t, _ in expected),
    'lastNumber': first.rstrip().endswith('5'),
    'links': targets, 'linksExpected': [pg + shift for _, pg in expected],
    'headingOnTarget': all(t in texts[tg] for (t, _), tg in zip(expected, targets)),
}, ensure_ascii=False))
'@

    # 1. Dò tiêu đề: chỉ đọc, không tạo revision
    # Phiên làm việc (rev-0000) chỉ có từ lần sửa đầu tiên; dò tiêu đề chạy trên phiên tạm nên chưa có phiên nào.
    Expect 'R5.59 before any edit the undo button is off' ((Ctrl (State) 'viewer-undo').disabled -eq $true) 'undo enabled'
    Open-Command 'do tieu de' 'Dò tiêu đề cho mục lục' 'op-toc.preview'
    ClickControl 'op-toc.preview-run'
    WaitFor { return ($null -ne (Ctrl (State) 'op-toc.preview-result')) } 'toc.preview result' 60
    $prev = Ctrl (State) 'op-toc.preview-result'
    Expect 'R5.59 heading preview ran' ($prev.value -eq 'success') "value=$($prev.value)"
    Expect 'R5.59 heading preview is read-only (no revision, undo still off)' ((Get-CurrentRevisionIndex) -le 0 -and (Ctrl (State) 'viewer-undo').disabled -eq $true) "rev=$((Get-CurrentRevisionIndex))"
    ClickControl 'op-toc.preview-close'
    WaitFor { return ($null -eq (Ctrl (State) 'op-toc.preview')) } 'preview closed'

    # 2. Bookmark theo mẫu cho mọi trang
    Open-Command 'tao bookmark' 'Tạo bookmark từ trang' 'op-bookmarks.fromPages'
    Clear-And-Type 'schema-BookmarksFromPagesParams-pages' '1-4'
    ClickControl 'op-bookmarks.fromPages-run'
    Wait-Revision 1 'bookmarks.fromPages applied'
    WaitFor { return ($null -eq (Ctrl (State) 'op-bookmarks.fromPages')) } 'fromPages dialog closed' 30
    $o1 = (Run-Py $outlineProbe @((Get-RevisionPdf))) | ConvertFrom-Json
    $titles1 = @($o1.outline | ForEach-Object { $_[0] })
    $pages1 = @($o1.outline | ForEach-Object { $_[1] })
    Expect 'R5.59 bookmarks from pages: one per page with the template title' (($titles1 -join '|') -eq 'Trang 1|Trang 2|Trang 3|Trang 4') ($titles1 -join '|')
    Expect 'R5.59 bookmarks from pages point to their own pages' (($pages1 -join ',') -eq '0,1,2,3') ($pages1 -join ',')

    # 3. Trang mục lục từ tiêu đề dò được, kèm bookmark "Mục lục"
    Open-Command 'tao muc luc' 'Tạo trang mục lục' 'op-toc.insertPage'
    # Cuộn thân hộp thoại cho công tắc cuối lên trên chân hộp thoại.
    $sc = [double](State).controls.scale
    Send ("scroll {0} {1} -600" -f [int](600*$sc), [int](600*$sc)) | Out-Null
    WaitFor { return ([double](Ctrl (State) 'schema-TocInsertPageParams-addBookmark').bounds[1] -lt [double](Ctrl (State) 'op-toc.insertPage-run').bounds[1]) } 'addBookmark scrolled above the footer' 10
    ClickControl 'schema-TocInsertPageParams-addBookmark'
    WaitFor { return ((Ctrl (State) 'schema-TocInsertPageParams-addBookmark').checked -eq 'true') } 'addBookmark switched on' 10
    ClickControl 'op-toc.insertPage-run'
    Wait-Revision 2 'toc.insertPage applied'
    WaitFor { return ($null -eq (Ctrl (State) 'op-toc.insertPage')) } 'insertPage dialog closed' 30
    $revToc = Get-RevisionPdf
    $t = (Run-Py $tocProbe @($revToc)) | ConvertFrom-Json
    Expect 'R5.59 a contents page was added in front (5 pages)' ($t.pages -eq 5 -and $t.title) ($t | ConvertTo-Json -Compress)
    Expect 'R5.59 contents page lists exactly the detected headings, in order' ($t.titlesOnToc -and $t.order) ($t | ConvertTo-Json -Compress)
    Expect 'R5.59 contents entries show physical page numbers (last = 5)' ($t.lastNumber) ($t | ConvertTo-Json -Compress)
    Expect 'R5.59 contents links point to the heading pages (shifted by the new page)' ((($t.links) -join ',') -eq (($t.linksExpected) -join ',')) ("links=$($t.links -join ',') expected=$($t.linksExpected -join ',')")
    Expect 'R5.59 each linked page really holds its heading text' ($t.headingOnTarget) ($t | ConvertTo-Json -Compress)
    $o2 = (Run-Py $outlineProbe @($revToc)) | ConvertFrom-Json
    $titles2 = @($o2.outline | ForEach-Object { $_[0] })
    $pages2 = @($o2.outline | ForEach-Object { $_[1] })
    Expect 'R5.59 earlier bookmarks keep following their pages after the insert, plus a Mục lục bookmark on page 1' ((($titles2 -join '|') -eq 'Trang 1|Trang 2|Trang 3|Trang 4|Mục lục') -and (($pages2 -join ',') -eq '1,2,3,4,0')) ("$($titles2 -join '|') -> $($pages2 -join ',')")

    # 4. Hoàn tác từng bước
    Send 'action undoedit' | Out-Null
    Wait-Revision 1 'toc.insertPage undone'
    $u1 = (Run-Py $outlineProbe @((Get-RevisionPdf))) | ConvertFrom-Json
    Expect 'R5.59 undo removes the contents page and its bookmark' ($u1.pages -eq 4 -and (($u1.outline | ForEach-Object { $_[0] }) -join '|') -eq 'Trang 1|Trang 2|Trang 3|Trang 4') ($u1 | ConvertTo-Json -Compress -Depth 5)
    Send 'action undoedit' | Out-Null
    Wait-Revision 0 'bookmarks.fromPages undone'
    $u0 = (Run-Py $outlineProbe @((Get-RevisionPdf))) | ConvertFrom-Json
    Expect 'R5.59 second undo restores the document without bookmarks' ($u0.pages -eq 4 -and @($u0.outline).Count -eq 0) ($u0 | ConvertTo-Json -Compress -Depth 5)
    Expect 'R5.59 source file unchanged' ((Get-FileHash -LiteralPath $samplePdf -Algorithm SHA256).Hash -eq $sampleHash) 'source changed'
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
