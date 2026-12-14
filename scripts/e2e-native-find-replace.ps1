#requires -Version 7.0
<#
.SYNOPSIS
  R7.10 E2E: tìm và thay chữ trên cả tài liệu (D10), theo bước (a), (b) của `demo-v07.spec.ts`. hop_dong.pdf
  (bốn trang, "Công ty ABC" ở sáu chỗ, bộ font con của Be Vietnam Pro). (a) Sửa câu ở trang 1. (b) Ctrl+H:
  tìm không dấu "cong ty abc" (Bỏ qua dấu tiếng Việt), thay bằng "Công ty Hoa Sen"; Xem trước đếm 6 kết quả
  và không đổi tài liệu; Thay tất cả là một `text.findReplace` (một bản sửa), báo "Đã thay 6 chỗ trên 4
  trang."; lưu: chữ của mỗi trang là chữ cũ với đúng hai thay đổi, chữ mới có glyph trong font nhúng.
  (c) Hoàn tác: tên công ty trở lại, câu đã sửa vẫn còn.
#>
[CmdletBinding()]
param([string]$Exe)

$ErrorActionPreference = 'Stop'
$repo = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
if (-not $Exe) { $Exe = Join-Path $repo 'apps\native\target\debug\chef-app.exe' }
if (-not (Test-Path -LiteralPath $Exe)) { throw "chef-app.exe not found: $Exe" }

$work = Join-Path $env:TEMP ('chef-native-find-replace-' + [guid]::NewGuid().ToString('N'))
$dataDir = Join-Path $work 'userdata'
$source = Join-Path $work 'hop_dong.pdf'
$log = Join-Path $work 'app.log'
$proc = $null
$oldE2E = $env:CHEF_E2E
$oldUserData = $env:CHEF_USER_DATA_DIR
$checks = 0

function Restore-Env([string]$Name, [AllowNull()][string]$Value) {
    if ($null -eq $Value) { Remove-Item "Env:$Name" -ErrorAction SilentlyContinue }
    else { Set-Item "Env:$Name" $Value }
}
function Send([string]$Command) {
    $client = [System.IO.Pipes.NamedPipeClientStream]::new('.', $script:pipe, [System.IO.Pipes.PipeDirection]::InOut)
    try {
        $client.Connect(5000)
        $writer = [System.IO.StreamWriter]::new($client, [System.Text.UTF8Encoding]::new($false))
        $writer.AutoFlush = $true
        $reader = [System.IO.StreamReader]::new($client, [System.Text.UTF8Encoding]::new($false))
        $writer.WriteLine("$script:token $Command")
        $line = $reader.ReadLine()
        if (-not $line) { throw "No response to '$Command'." }
        $response = $line | ConvertFrom-Json
        if ($response.PSObject.Properties['ok'] -and $response.ok -eq $false) {
            throw "Debug command failed: $Command -- $($response.error)"
        }
        return $line
    } finally { $client.Dispose() }
}
function State() { return (Send 'state' | ConvertFrom-Json) }
function TE() { return (State).textEdit }
function Control([string]$Id) {
    return (State).controls.controls | Where-Object id -eq $Id | Select-Object -First 1
}
function WaitFor([scriptblock]$Predicate, [string]$What, [int]$Seconds = 60) {
    $deadline = [DateTime]::UtcNow.AddSeconds($Seconds)
    while ([DateTime]::UtcNow -lt $deadline) {
        if ($proc -and $proc.HasExited) {
            throw "chef-app exited ($($proc.ExitCode)) waiting for $What. $(Get-Content $log -Raw -ErrorAction SilentlyContinue)"
        }
        if (& $Predicate) { $script:checks++; Write-Host "OK  $What"; return }
        Start-Sleep -Milliseconds 120
    }
    $snapshot = if ($script:pipe -and $script:token) { (State).textEdit | ConvertTo-Json -Depth 6 -Compress } else { 'state unavailable' }
    throw "Timed out waiting for $What. textEdit=$snapshot message=$((State).message)"
}
function Click-Control([string]$Id) {
    WaitFor { $c = Control $Id; $null -ne $c -and $null -ne $c.bounds -and -not $c.disabled } "bounds for $Id"
    $snapshot = State
    $control = $snapshot.controls.controls | Where-Object id -eq $Id | Select-Object -First 1
    $scale = [double]$snapshot.controls.scale
    $x = [int](($control.bounds[0] + $control.bounds[2] / 2) * $scale)
    $y = [int](($control.bounds[1] + $control.bounds[3] / 2) * $scale)
    Send "click $x $y" | Out-Null
    Start-Sleep -Milliseconds 150
}
function Py([string[]]$PyArgs) {
    Push-Location (Join-Path $repo 'core')
    try {
        $output = & uv run --no-project python @PyArgs 2>&1
        if ($LASTEXITCODE -ne 0) { throw "python failed: $output" }
        return ($output -join "`n")
    } finally { Pop-Location }
}
function Job-Count([string]$OpId) {
    return @((State).jobs.items | Where-Object { $_.opId -eq $OpId -and $_.status -eq 'finished' }).Count
}
function Line-With([string]$Text) {
    return (TE).lines | Where-Object { $_.pageIndex -eq 0 -and $_.text -like "*$Text*" } | Select-Object -First 1
}
# Nhấp tại phần `Fraction` theo chiều ngang của dòng (tọa độ logic → vật lý).
function Click-Line([object]$Line, [double]$Fraction, [string]$Mods = '') {
    $scale = [double](State).controls.scale
    $x = [int](($Line.bounds[0] + $Line.bounds[2] * $Fraction) * $scale)
    $y = [int](($Line.bounds[1] + $Line.bounds[3] / 2) * $scale)
    Send ("click $x $y $Mods").Trim() | Out-Null
    Start-Sleep -Milliseconds 200
}
function Save-Doc([string]$What) {
    WaitFor { $save = Control 'viewer-save'; $null -ne $save -and -not $save.disabled } "$What save control"
    Click-Control 'viewer-save'
    WaitFor { ((State).tabs | Where-Object active | Select-Object -First 1).dirty -eq $false } "$What saved"
}
$checkPy = Join-Path $repo 'tests\e2e\fixtures\textedit_check.py'
$glyphPy = Join-Path $repo 'tests\e2e\fixtures\demo_v07_check.py'
$newSentence = 'Thanh toán trước ngày 15 tháng 12 năm 2026.'
function Fmt() { return (State).formatRow }
function Para-Lines([string]$ParaId) { return @((TE).lines | Where-Object { $_.pageIndex -eq 0 -and $_.paragraphId -eq $ParaId }) }
function Open-Box([string]$LineText) {
    Click-Line (Line-With $LineText) 0.3 'double'
    WaitFor { $null -ne (TE).selection -and -not (Fmt).locked } "'$LineText' selected"
    Send 'keystroke enter' | Out-Null
    WaitFor { $null -ne (TE).session -and (Fmt).previewed } "the box opens on '$LineText' and the first preview is back"
}
function Replace-Box([string]$Text) {
    Send 'action selectall' | Out-Null
    WaitFor { $s = (TE).session; [Math]::Min($s.inputAnchor, $s.inputCaret) -eq 0 -and [Math]::Max($s.inputAnchor, $s.inputCaret) -eq $s.inputText.Length } 'all the box text is selected'
    Send "char $Text" | Out-Null
    WaitFor { (TE).session.inputText -eq $Text -and (Fmt).previewed } "typed and previewed: $Text"
}
function Commit-Box([string]$What) {
    $n = Job-Count 'text.editParagraph'
    Send 'keystroke ctrl-enter' | Out-Null
    WaitFor { (Job-Count 'text.editParagraph') -ge $n + 1 -and $null -eq (TE).session } "$What written in one editParagraph"
    WaitFor { $null -ne (TE).selection } "$What re-read and selected again"
}
function Count-In([string]$Haystack, [string]$Needle) {
    if (-not $Haystack) { return 0 }
    return ([regex]::Matches($Haystack, [regex]::Escape($Needle))).Count
}

$oldName = 'Công ty ABC'
$newName = 'Công ty Hoa Sen'
$oldSentence = 'Thanh toán trong vòng 30 ngày kể từ ngày nghiệm thu.'
function Norm([string]$S) { return ($S -replace '\s+', ' ').Trim() }
function Page-Text([int]$Page) { return Norm ((Py @('-I', $checkPy, $source, 'text', "$Page") | ConvertFrom-Json).text) }
function Dirty() { return ((State).tabs | Where-Object active | Select-Object -First 1).dirty }
function Status() { $c = Control 'fr-status'; if ($c) { return $c.name } else { return $null } }

try {
    New-Item -ItemType Directory -Force -Path $work, $dataDir | Out-Null
    Py @((Join-Path $repo 'tests\e2e\fixtures\demo_v07_corpus.py'), $work) | Out-Null
    $before = @(0..3 | ForEach-Object { Page-Text $_ })
    $names = ($before | ForEach-Object { Count-In $_ $oldName } | Measure-Object -Sum).Sum
    if ($names -ne 6) { throw "the corpus must have the company name six times, got $names" }
    $env:CHEF_E2E = '1'
    $env:CHEF_USER_DATA_DIR = $dataDir
    $proc = Start-Process -FilePath $Exe -ArgumentList ('"' + $source + '"') -PassThru -RedirectStandardError $log -WindowStyle Hidden
    WaitFor { (Get-Content $log -Raw -ErrorAction SilentlyContinue) -match 'CHEF_DEBUG_TOKEN=' } 'debug pipe startup'
    $logText = Get-Content $log -Raw
    $script:pipe = [regex]::Match($logText, 'chef-native-\d+').Value
    $script:token = [regex]::Match($logText, 'CHEF_DEBUG_TOKEN=([0-9a-f]+)').Groups[1].Value
    Send 'resize 1280 800' | Out-Null
    WaitFor { $c = Control 'text-edit-mode'; $null -ne $c -and -not $c.disabled } 'text edit button enabled'

    # ---- (a) sửa câu ở trang 1 ----
    Send 'action toggletextedit' | Out-Null
    WaitFor { $null -ne (Line-With 'trong vòng 30 ngày') } 'lines read'
    Open-Box 'trong vòng 30 ngày'
    # Đoạn gồm câu này và "Mọi khoản phí do bên B chịu.": chỉ thay câu, giữ câu sau.
    $boxText = (TE).session.inputText
    if ($boxText -notlike "$oldSentence*") { throw "the box does not start with the sentence: $boxText" }
    Replace-Box ($newSentence + $boxText.Substring($oldSentence.Length))
    Commit-Box 'the new sentence'
    Send 'action toggletextedit' | Out-Null
    WaitFor { -not (TE).active -and (TE).viewerFocused } 'text edit mode off, the page has the focus'
    Send 'keystroke ctrl-s' | Out-Null
    WaitFor { -not (Dirty) } 'Ctrl+S right after the write saves (the page has the focus back)'
    $checks++; Write-Host 'OK  (a) the sentence is rewritten and saved'

    # ---- (b) Ctrl+H, tìm không dấu, xem trước rồi thay tất cả ----
    Send 'keystroke ctrl-h' | Out-Null
    WaitFor { $null -ne (Control 'fr-find') } 'Ctrl+H opens Find & replace'
    Click-Control 'fr-find'
    Send 'char cong ty abc' | Out-Null
    WaitFor { (Control 'fr-find').value -eq 'cong ty abc' } 'typed the text to find without marks'
    Click-Control 'fr-replace'
    Send "char $newName" | Out-Null
    WaitFor { (Control 'fr-replace').value -eq $newName } 'typed the replacement'
    Click-Control 'fr-preview'
    WaitFor { $null -ne (Status) } 'the preview answers'
    if ((Status) -ne 'Không tìm thấy chữ nào.') { throw "without 'ignore marks' nothing should match, got: $(Status)" }
    $checks++; Write-Host 'OK  without "Bỏ qua dấu" the accentless text finds nothing'
    Click-Control 'fr-diacritics'
    WaitFor { (Control 'fr-diacritics').checked -eq 'true' -and $null -eq (Status) } 'ignore marks is on and the old preview is dropped'
    Click-Control 'fr-preview'
    WaitFor { (Status) -eq 'Tìm thấy 6 kết quả.' } 'the preview finds six places'
    if (Dirty) { throw 'the preview changed the document' }
    $checks++; Write-Host 'OK  (b) the preview finds 6 places and leaves the document as it was'
    Click-Control 'find-replace-dialog-run'
    WaitFor { $null -eq (Control 'fr-find') -and (Dirty) -and (State).message -eq 'Đã thay 6 chỗ trên 4 trang.' } 'Replace all is one revision that says 6 places on 4 pages'
    $checks++; Write-Host "OK  replaced: $((State).message)"
    Send 'keystroke ctrl-s' | Out-Null
    WaitFor { -not (Dirty) } 'saved'
    for ($i = 0; $i -lt 4; $i++) {
        $text = Page-Text $i
        $expected = Norm ($before[$i].Replace($oldSentence, $newSentence).Replace($oldName, $newName))
        if ($text -ne $expected) { throw "page $($i + 1): expected '$expected', got '$text'" }
    }
    if ((Page-Text 1) -notlike "*Điều 2. Bên B cam kết hợp tác cùng $newName*") { throw 'page 2 lacks the new name in Article 2' }
    $checks++; Write-Host 'OK  every saved page is the old text with exactly the two changes'
    # Như demo-v07: câu mới (ư, ớ ngoài bộ font con) có glyph trong font nhúng. Font con của ReportLab không
    # có cmap Unicode nên phép kiểm này chỉ đúng với chữ do lõi viết bằng font thay thế.
    $g = Py @('-I', $glyphPy, $source, 'glyphs', '0', $newSentence) | ConvertFrom-Json
    if ($g.fonts -lt 1 -or $g.missing.Count -gt 0) { throw "page 1: the embedded fonts lack $($g.missing -join ',')" }
    $checks++; Write-Host 'OK  the new sentence has its glyphs in the embedded fonts'

    # ---- (c) hoàn tác ----
    Send 'keystroke ctrl-z' | Out-Null
    WaitFor { Dirty } 'undo'
    Send 'keystroke ctrl-s' | Out-Null
    WaitFor { -not (Dirty) } 'saved after undo'
    for ($i = 0; $i -lt 4; $i++) {
        $text = Page-Text $i
        $expected = Norm ($before[$i].Replace($oldSentence, $newSentence))
        if ($text -ne $expected) { throw "after undo, page $($i + 1): expected '$expected', got '$text'" }
    }
    $checks++; Write-Host 'OK  (c) one undo brings the name back and keeps the sentence'
    try { Send 'quit' | Out-Null } catch { }
    [void]$proc.WaitForExit(10000)

    # ---- (d) đúng nguyên văn tiêu chí 1: "nghi dinh" tìm được "nghị định" ở sáu chỗ (đ không tách dấu) ----
    $ndPy = @'
import sys
from pathlib import Path
import chef_core
from reportlab.pdfbase import pdfmetrics
from reportlab.pdfbase.ttfonts import TTFont
from reportlab.pdfgen import canvas
fonts = Path(chef_core.__file__).parent / "resources" / "fonts"
pdfmetrics.registerFont(TTFont("VN", str(fonts / "BeVietnamPro-Regular.ttf")))
cv = canvas.Canvas(sys.argv[1], pagesize=(612, 792))
pages = [
    ["Căn cứ Nghị định số 15/2026 của Chính phủ.", "Thực hiện theo nghị định đã ban hành."],
    ["NGHỊ ĐỊNH VỀ HÓA ĐƠN ĐIỆN TỬ", "Phụ lục kèm theo nghị định này.", "Nghị định có hiệu lực từ ngày ký."],
    ["Bãi bỏ các nghị định trái với quy định này."],
]
for lines in pages:
    y = 720
    for text in lines:
        cv.setFont("VN", 12)
        cv.drawString(72, y, text)
        y -= 30
    cv.showPage()
cv.save()
'@
    $source = Join-Path $work 'nghi_dinh.pdf'
    Py @('-c', $ndPy, $source) | Out-Null
    $log = Join-Path $work 'app2.log'
    $proc = Start-Process -FilePath $Exe -ArgumentList ('"' + $source + '"') -PassThru -RedirectStandardError $log -WindowStyle Hidden
    WaitFor { (Get-Content $log -Raw -ErrorAction SilentlyContinue) -match 'CHEF_DEBUG_TOKEN=' } 'second app: debug pipe startup'
    $logText = Get-Content $log -Raw
    $script:pipe = [regex]::Match($logText, 'chef-native-\d+').Value
    $script:token = [regex]::Match($logText, 'CHEF_DEBUG_TOKEN=([0-9a-f]+)').Groups[1].Value
    WaitFor { $c = Control 'viewer-save'; $null -ne $c } 'second document open'
    $ndBefore = @(0..2 | ForEach-Object { Page-Text $_ })
    Send 'keystroke ctrl-h' | Out-Null
    WaitFor { $null -ne (Control 'fr-find') } 'Ctrl+H on the decree file'
    Click-Control 'fr-find'
    Send 'char nghi dinh' | Out-Null
    WaitFor { (Control 'fr-find').value -eq 'nghi dinh' } 'typed "nghi dinh"'
    Click-Control 'fr-replace'
    Send 'char quyết định' | Out-Null
    WaitFor { (Control 'fr-replace').value -eq 'quyết định' } 'typed the replacement'
    Click-Control 'fr-diacritics'
    WaitFor { (Control 'fr-diacritics').checked -eq 'true' } 'ignore marks on'
    Click-Control 'fr-preview'
    WaitFor { (Status) -eq 'Tìm thấy 6 kết quả.' } '"nghi dinh" finds the six "nghị định" (Nghị định, NGHỊ ĐỊNH too)'
    Click-Control 'find-replace-dialog-run'
    WaitFor { $null -eq (Control 'fr-find') -and (State).message -like 'Đã thay 6 chỗ trên 3 trang.*' } 'replaced six places on three pages'
    Send 'keystroke ctrl-s' | Out-Null
    WaitFor { -not (Dirty) } 'decree file saved'
    $all = (0..2 | ForEach-Object { Page-Text $_ }) -join ' '
    if ($all -match '(?i)nghị định') { throw "a 'nghị định' is left: $all" }
    if ((Count-In $all 'quyết định') -ne 6) { throw "expected six 'quyết định': $all" }
    for ($i = 0; $i -lt 3; $i++) {
        $expected = Norm ([regex]::Replace($ndBefore[$i], '(?i)nghị định', 'quyết định'))
        if ((Page-Text $i) -ne $expected) { throw "decree page $($i + 1): expected '$expected', got '$(Page-Text $i)'" }
    }
    $checks++; Write-Host 'OK  (d) "nghi dinh" replaces the six "nghị định" and nothing else'

    try { Send 'quit' | Out-Null } catch { }
    Write-Output "PASS R7.10 find and replace E2E ($checks checks)"
} finally {
    if ($proc -and -not $proc.HasExited) { Stop-Process -Id $proc.Id -Force -ErrorAction SilentlyContinue }
    Restore-Env 'CHEF_E2E' $oldE2E
    Restore-Env 'CHEF_USER_DATA_DIR' $oldUserData
    Remove-Item -LiteralPath $work -Recurse -Force -ErrorAction SilentlyContinue
}
