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
from pikepdf import Dictionary, Name
pdf = pikepdf.new()
font = pdf.make_indirect(pikepdf.Dictionary(
    Type=pikepdf.Name.Font, Subtype=pikepdf.Name.Type1, BaseFont=pikepdf.Name.Helvetica
))
ocg = pdf.make_indirect(Dictionary(Type=Name.OCG, Name=pikepdf.String('Ban nhap')))
for label in ["Hello Page 1", "Hello Page 2"]:
    pdf.add_blank_page(page_size=(612, 792))
    pg = pdf.pages[-1]
    pg.Resources = pikepdf.Dictionary(Font=pikepdf.Dictionary(F1=font), Properties=Dictionary(L1=ocg))
    body = f"BT /F1 24 Tf 72 700 Td ({label}) Tj ET"
    if label.endswith('1'):
        body += " /OC /L1 BDC BT /F1 12 Tf 72 600 Td (Layer secret) Tj ET EMC"
    pg.Contents = pdf.make_stream(body.encode())
pdf.Root.OCProperties = Dictionary(OCGs=pikepdf.Array([ocg]), D=Dictionary(Order=pikepdf.Array([ocg]), OFF=pikepdf.Array([ocg])))
link = pdf.make_indirect(Dictionary(Type=Name.Annot, Subtype=Name.Link, Rect=pikepdf.Array([72, 100, 200, 120]),
    A=Dictionary(S=Name.URI, URI=pikepdf.String('https://example.com/a'))))
pdf.pages[0].obj.Annots = pikepdf.Array([link])
pdf.attachments['secret.txt'] = pikepdf.AttachedFileSpec(pdf, b'internal notes', filename='secret.txt')
pdf.docinfo['/Author'] = 'An Nguyen'
pdf.Root.OpenAction = pikepdf.Dictionary(S=pikepdf.Name.JavaScript, JS=pikepdf.String('app.alert(1)'))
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

    # -----------------------------------------------------------------------
    # Soi file viết tay (R5.47, R5.46): quét khi mở, liệt kê, gỡ qua revision, hoàn tác
    # -----------------------------------------------------------------------
    $rev0 = Get-CurrentRevisionIndex
    Open-Command 'soi file' 'Soi file' 'inspect-dialog'
    WaitFor { return ($null -ne (Ctrl (State) 'inspect-cat-0')) } 'findings listed (first category checkbox)' 60
    Expect 'R5.47 hand-written inspect dialog replaces schema dialog' ($null -eq (Ctrl (State) 'op-inspect.hiddenData')) 'schema dialog still present'

    # Số liệu độc lập từ pikepdf (không đi qua lõi) để đối chiếu với giao diện.
    $expectJson = Run-Py @'
import pikepdf, sys, json
pdf = pikepdf.open(sys.argv[1])
js = 0
oa = pdf.Root.get('/OpenAction')
if oa is not None and str(oa.get('/S')) == '/JavaScript':
    js += 1
links = 0
for pg in pdf.pages:
    for a in pg.obj.get('/Annots', []):
        act = a.get('/A')
        if act is not None and str(act.get('/S')) == '/URI':
            links += 1
off = pdf.Root.OCProperties.D.get('/OFF', [])
fonts = set()
for pg in pdf.pages:
    for name, f in pg.Resources.Font.items():
        if '/FontDescriptor' not in f:
            fonts.add(str(f.BaseFont))
print(json.dumps({'metadata': len(pdf.docinfo), 'embeddedFiles': len(pdf.attachments), 'javascript': js,
                  'hiddenLayers': len(off), 'externalLinks': links, 'fontsNotEmbedded': len(fonts), 'pages': len(pdf.pages)}))
'@ @($samplePdf)
    $expect = $expectJson | ConvertFrom-Json
    $catName = @{
        metadata = 'Metadata (tác giả, tiêu đề, phần mềm...)'
        embeddedFiles = 'File đính kèm'
        javascript = 'JavaScript'
        hiddenLayers = 'Lớp ẩn (OCG)'
        externalLinks = 'Liên kết ra ngoài'
    }
    $snap = State
    $rows = @()
    foreach ($c in @($snap.controls.controls | Where-Object { $_.id -like 'inspect-cat-*' })) {
        $idx = [int]($c.id -replace '^inspect-cat-', '')
        $items = Ctrl $snap "inspect-items-$idx"
        $n = if ($items -and $items.name -match '(\d+)') { [int]$Matches[1] } else { -1 }
        $rows += [pscustomobject]@{ Index = $idx; Name = [string]$c.name; Items = $n }
    }
    $names = @($rows | ForEach-Object { $_.Name })
    foreach ($cat in $catName.Keys) {
        Expect "R5.47 category '$cat' listed" ($names -contains $catName[$cat]) "names=$($names -join ' | ')"
        $row = $rows | Where-Object { $_.Name -eq $catName[$cat] } | Select-Object -First 1
        Expect "R5.47 '$cat' item count matches pikepdf ($($expect.$cat))" ($null -ne $row -and $row.Items -eq [int]$expect.$cat) "ui=$($row.Items) pikepdf=$($expect.$cat)"
    }
    # Nhóm chỉ báo cáo (font chưa nhúng): không có ô tick, nhận ra bằng nút "Xem N mục" không đi kèm ô tick.
    $checkIdx = @($rows | ForEach-Object { $_.Index })
    $lone = @($snap.controls.controls | Where-Object { $_.id -like 'inspect-items-*' } |
        Where-Object { $checkIdx -notcontains [int]($_.id -replace '^inspect-items-', '') })
    $loneN = if ($lone.Count -eq 1 -and $lone[0].name -match '(\d+)') { [int]$Matches[1] } else { -1 }
    Expect "R5.47 report-only group (fonts not embedded) count matches pikepdf ($($expect.fontsNotEmbedded))" ($loneN -eq [int]$expect.fontsNotEmbedded) "ui=$loneN lone=$($lone.Count)"
    Expect 'R5.47 no unexpected extra categories' ($rows.Count -eq $catName.Count) "rows=$($rows.Count) names=$($names -join ' | ')"
    $run = Ctrl $snap 'inspect-dialog-run'
    Expect 'R5.47 remove button counts the removable groups' ($run.name -match "\($($catName.Count)\)") "run='$($run.name)'"

    # Mỗi nhóm có mô tả tiếng Việt: khóa gợi ý/chỉ báo có đủ cho mọi nhóm của lõi (mô tả hiện trong hộp thoại).
    $hintCheck = Run-Py @'
import json, sys
sys.path.insert(0, sys.argv[2])
from chef_core.ops.inspect import CATEGORIES
flat = {}
def walk(d, p=''):
    for k, v in d.items():
        if isinstance(v, dict):
            walk(v, p + k + '.')
        else:
            flat[p + k] = v
walk(json.load(open(sys.argv[1], encoding='utf-8')))
missing = []
for cat, (_sev, fix) in CATEGORIES.items():
    key = ('inspect.hint.' if fix else 'inspect.noFix.') + cat
    if not str(flat.get(key, '')).strip() or not str(flat.get('inspect.cat.' + cat, '')).strip():
        missing.append(key)
print('ok' if not missing else 'missing: ' + ','.join(missing))
'@ @((Join-Path $repo 'apps\native\assets\i18n\vi.json'), (Join-Path $repo 'core'))
    Expect 'R5.47 every category has a Vietnamese label and hint' ($hintCheck -eq 'ok') "got $hintCheck"

    # "Xem N mục" mở danh sách: các dòng bên dưới bị đẩy xuống khi mở, trở về chỗ cũ khi đóng.
    $y0 = [double](Ctrl (State) 'inspect-items-1').bounds[1]
    ClickControl 'inspect-items-0'
    WaitFor { return ([double](Ctrl (State) 'inspect-items-1').bounds[1] -gt $y0 + 1) } 'item list expanded (rows below move down)' 10
    $yOpen = [double](Ctrl (State) 'inspect-items-1').bounds[1]
    Expect 'R5.47 Xem N mục expands the item list' ($yOpen -gt $y0 + 1) "y0=$y0 open=$yOpen"
    ClickControl 'inspect-items-0'
    WaitFor { return ([double](Ctrl (State) 'inspect-items-1').bounds[1] -le $y0 + 1) } 'item list collapsed' 10
    $yShut = [double](Ctrl (State) 'inspect-items-1').bounds[1]
    Expect 'R5.47 Xem N mục toggles the list closed again' ([math]::Abs($yShut - $y0) -le 1) "y0=$y0 closed=$yShut"

    # Soi chỉ đọc: quét (và quét lại) không tạo revision, không đổi file gốc.
    ClickControl 'inspect-rescan'
    Start-Sleep -Milliseconds 1500
    WaitFor { return ($null -ne (Ctrl (State) 'inspect-cat-0') -and $null -ne (Ctrl (State) 'inspect-rescan')) } 'rescan finished' 30
    Expect 'R5.47 scanning does not add a revision' ((Get-CurrentRevisionIndex) -eq $rev0) "rev=$((Get-CurrentRevisionIndex)) rev0=$rev0"
    Expect 'R5.47 scanning leaves the source file untouched' ((Get-FileHash -LiteralPath $samplePdf -Algorithm SHA256).Hash -eq $sampleHash) 'source changed'
    Send "screenshot $(Join-Path $env:TEMP 'chef-inspect-dialog.bmp')" | Out-Null
    ClickControl 'inspect-dialog-run'
    WaitFor {
        $s = State
        $undo = Ctrl $s 'viewer-undo'
        return ($null -eq (Ctrl $s 'inspect-dialog') -and (Get-CurrentRevisionIndex) -gt $rev0 -and $null -ne $undo -and (-not $undo.disabled))
    } 'inspect.removeHidden applied and revision reloaded'
    $probe = 'import pikepdf,sys,glob
root=sys.argv[1]
revs=sorted(glob.glob(root+"/**/*.pdf",recursive=True))
print(len(revs))'
    Expect 'R5.46 cleaning created a revision' ((Get-CurrentRevisionIndex) -eq 1) "got rev $((Get-CurrentRevisionIndex))"
    Send 'action undoedit' | Out-Null
    WaitFor { return ((Get-CurrentRevisionIndex) -eq 0) } 'inspect clean undone'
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
