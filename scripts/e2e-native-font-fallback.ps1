#requires -Version 7.0
<#
.SYNOPSIS
  R7.06 E2E: font gốc hoặc font thay thế, cảnh báo ký tự (D8, D9), theo bước (a) của `demo-v07.spec.ts`.
  hop_dong.pdf vẽ bằng bộ font con của Be Vietnam Pro (chỉ có ký tự đã dùng). (1) Sửa một đoạn chỉ bằng
  ký tự bộ con đã có: xem trước không báo gì, ghi xong font của dòng giữ nguyên, không có dòng báo. (2) Gõ
  câu có ớ mà bộ con không có: xem trước báo trong hàng định dạng (một ghi chú, nằm trong hàng), ghi
  xong dòng báo nói đúng một lần; lưu, mọi ký tự của câu mới có glyph trong font nhúng. (3) Chuỗi giao
  diện của ghi chú lấy từ vi.json (unit test `font_fallback`); ở đây: ký tự vô hình hiện U+XXXX.
#>
[CmdletBinding()]
param([string]$Exe)

$ErrorActionPreference = 'Stop'
$repo = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
if (-not $Exe) { $Exe = Join-Path $repo 'apps\native\target\debug\chef-app.exe' }
if (-not (Test-Path -LiteralPath $Exe)) { throw "chef-app.exe not found: $Exe" }

$work = Join-Path $env:TEMP ('chef-native-font-fallback-' + [guid]::NewGuid().ToString('N'))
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

try {
    New-Item -ItemType Directory -Force -Path $work, $dataDir | Out-Null
    Py @((Join-Path $repo 'tests\e2e\fixtures\demo_v07_corpus.py'), $work) | Out-Null
    $env:CHEF_E2E = '1'
    $env:CHEF_USER_DATA_DIR = $dataDir
    $proc = Start-Process -FilePath $Exe -ArgumentList ('"' + $source + '"') -PassThru -RedirectStandardError $log -WindowStyle Hidden
    WaitFor { (Get-Content $log -Raw -ErrorAction SilentlyContinue) -match 'CHEF_DEBUG_TOKEN=' } 'debug pipe startup'
    $logText = Get-Content $log -Raw
    $script:pipe = [regex]::Match($logText, 'chef-native-\d+').Value
    $script:token = [regex]::Match($logText, 'CHEF_DEBUG_TOKEN=([0-9a-f]+)').Groups[1].Value
    Send 'resize 1280 800' | Out-Null
    WaitFor { $c = Control 'text-edit-mode'; $null -ne $c -and -not $c.disabled } 'text edit button enabled'
    Send 'action toggletextedit' | Out-Null
    WaitFor { $null -ne (Line-With 'Thanh toán trong vòng') -and $null -ne (Line-With 'Bên A là') } 'page 1 lines read'

    # ---- (1) chỉ ký tự bộ con đã có: font gốc giữ, không báo ----
    $bena = Line-With 'Bên A là'
    $fontBefore = $bena.fontName
    Open-Box 'Bên A là'
    $kept = 'Bên A là Công ty ABC, đại diện bởi giám đốc.'
    Replace-Box $kept
    if (@((Fmt).notes).Count -ne 0) { throw "a text the subset can write must not warn: $((Fmt).notes | ConvertTo-Json -Compress)" }
    $checks++; Write-Host 'OK  preview: the original font writes it, no note'
    Commit-Box 'the kept-font text'
    $after = Line-With 'Bên A là'
    if ($after.fontName -ne $fontBefore) { throw "the font changed: $fontBefore -> $($after.fontName)" }
    if ((State).message) { throw "no warning expected after writing, got: $((State).message)" }
    $checks++; Write-Host "OK  written with the original font ($fontBefore), no message"

    # ---- (2) ư, ớ không có trong bộ con: thay (bản đầy đủ của) font, báo đúng một lần ----
    Open-Box 'Thanh toán trong vòng'
    $original = (TE).session.inputText
    Replace-Box "$newSentence Mọi khoản phí do bên B chịu."
    $notes = @((Fmt).notes)
    if ($notes.Count -ne 1 -or $notes[0].tone -ne 'warn') { throw "one warn note expected: $($notes | ConvertTo-Json -Compress)" }
    $note = $notes[0].text
    # 'ư' có trong bộ con (chữ 'dự' ở trang 2); 'ớ' thì không.
    if ($note -notmatch 'Be Vietnam Pro' -or $note -notmatch 'ớ') { throw "the note must name the font and the letters: $note" }
    WaitFor { $null -ne (Control 'fmt-notes').bounds } 'the note is laid out'
    $row = (Control 'format-row').bounds
    $nb = (Control 'fmt-notes').bounds
    if ($null -eq $nb -or $nb[0] -lt $row[0] - 1 -or $nb[0] + $nb[2] -gt $row[0] + $row[2] + 1 -or $nb[1] -lt $row[1] - 1 -or $nb[1] + $nb[3] -gt $row[1] + $row[3] + 1) {
        throw "the note is not inside the format row: note $($nb -join ',') row $($row -join ',')"
    }
    $checks++; Write-Host "OK  preview note inside the format row: $note"
    Commit-Box 'the new sentence'
    $s = State
    $everywhere = (Count-In ([string]$s.message) $note) + (Count-In (($s.formatRow | ConvertTo-Json -Depth 6 -Compress)) $note) + (Count-In (($s.jobs | ConvertTo-Json -Depth 6 -Compress)) $note)
    if ($everywhere -ne 1) { throw "the warning must show exactly once after writing, found $everywhere (message: $($s.message))" }
    if ([string]$s.message -ne $note) { throw "the message is not the core's warning: '$($s.message)' vs '$note'" }
    $checks++; Write-Host 'OK  after writing the warning shows exactly once, in the status message'

    Save-Doc 'substituted'
    $text = (Py @('-I', $checkPy, $source, 'text', '0') | ConvertFrom-Json).text
    if (($text -replace '\s+', ' ') -notlike "*$newSentence*") { throw "the saved page lacks the new sentence: $text" }
    if ($text -like '*trong vòng 30 ngày*') { throw 'the old sentence is still there' }
    $glyphs = Py @('-I', $glyphPy, $source, 'glyphs', '0', $newSentence) | ConvertFrom-Json
    if ($glyphs.fonts -lt 1 -or @($glyphs.missing).Count -ne 0) { throw "letters without a glyph: $($glyphs.missing -join ' ') (fonts $($glyphs.fonts))" }
    $checks++; Write-Host "OK  saved: every letter of the new sentence has a glyph ($($glyphs.fonts) fonts)"

    # ---- (3) ký tự vô hình hiện U+XXXX ----
    Open-Box 'Thanh toán trước'
    $base = (TE).session.inputText
    Send 'action end' | Out-Null
    WaitFor { $t = (TE).session; $t.inputCaret -eq $t.inputText.Length } 'caret at the end'
    Send "char $([char]0x200B)" | Out-Null
    WaitFor { (TE).session.inputText.Length -eq $base.Length + 1 -and (Fmt).previewed } 'a zero-width space typed and previewed'
    $zw = @((Fmt).notes | Where-Object { $_.text -match 'U\+200B' })
    if ($zw.Count -ne 1 -or $zw[0].tone -ne 'error') { throw "the zero-width space must show as U+200B in one error note: $((Fmt).notes | ConvertTo-Json -Compress)" }
    if ($zw[0].text -notlike 'Font gốc không có đủ ký tự*') { throw "the note must be textEdit.err.TEXT_GLYPH_MISSING: $($zw[0].text)" }
    if (@((Fmt).notes | Where-Object { $_.text.Contains([string][char]0x200B) }).Count -gt 0) { throw 'an invisible character is shown raw in a note' }
    $checks++; Write-Host "OK  invisible character shown as its code: $($zw[0].text)"
    # Ghi lúc lõi từ chối: khung vẫn mở, chữ đã gõ còn nguyên (D64), không có bản sửa mới.
    $typed = (TE).session.inputText
    $edits = Job-Count 'text.editParagraph'
    Send 'keystroke ctrl-enter' | Out-Null
    WaitFor { $t = (TE).session; $null -ne $t -and -not $t.committing -and ((State).message -match 'U\+200B' -or @((Fmt).notes | Where-Object { $_.text -match 'U\+200B' }).Count -gt 0) } 'a refused write keeps the box open and says why'
    Start-Sleep -Milliseconds 400
    if ((TE).session.inputText -ne $typed) { throw 'the typed text was lost after a refused write' }
    if ((Job-Count 'text.editParagraph') -ne $edits) { throw 'a refused write made a revision' }
    $checks++; Write-Host 'OK  the refused write keeps the typed text'
    Send 'keystroke escape' | Out-Null
    WaitFor { $null -eq (TE).session } 'Esc drops the box'

    try { Send 'quit' | Out-Null } catch { }
    Write-Output "PASS R7.06 font fallback E2E ($checks checks)"
} finally {
    if ($proc -and -not $proc.HasExited) { Stop-Process -Id $proc.Id -Force -ErrorAction SilentlyContinue }
    Restore-Env 'CHEF_E2E' $oldE2E
    Restore-Env 'CHEF_USER_DATA_DIR' $oldUserData
    Remove-Item -LiteralPath $work -Recurse -Force -ErrorAction SilentlyContinue
}
