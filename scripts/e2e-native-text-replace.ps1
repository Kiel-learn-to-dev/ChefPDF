#requires -Version 7.0
<#
.SYNOPSIS
  R7.02 E2E: bôi đen rồi Sửa chọn đúng vùng (D65, D70). Trên contract.pdf (chữ tiếng Việt, font nhúng
  tập con), bật Sửa chữ, nhấp đúp chữ "vòng", Enter mở khung sửa với đúng "vòng" được chọn (con trỏ không
  nằm cuối), gõ "X" thay vùng đó, Ctrl+Enter ghi bằng text.editParagraph, lưu và đọc lại bằng pypdfium2.
  Ca Esc: chọn một từ, mở khung, gõ, Esc thì không gọi lõi và không đổi gì.
#>
[CmdletBinding()]
param([string]$Exe)

$ErrorActionPreference = 'Stop'
$repo = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
if (-not $Exe) { $Exe = Join-Path $repo 'apps\native\target\debug\chef-app.exe' }
if (-not (Test-Path -LiteralPath $Exe)) { throw "chef-app.exe not found: $Exe" }

$work = Join-Path $env:TEMP ('chef-native-text-replace-' + [guid]::NewGuid().ToString('N'))
$dataDir = Join-Path $work 'userdata'
$source = Join-Path $work 'contract.pdf'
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
$readText = 'import pypdfium2 as p,sys; d=p.PdfDocument(sys.argv[1]); print(d[0].get_textpage().get_text_range())'

try {
    New-Item -ItemType Directory -Force -Path $work, $dataDir | Out-Null
    Py @((Join-Path $repo 'tests\e2e\fixtures\textedit_corpus.py'), $work) | Out-Null
    if (-not (Test-Path -LiteralPath $source)) { throw 'contract.pdf was not generated' }

    $env:CHEF_E2E = '1'
    $env:CHEF_USER_DATA_DIR = $dataDir
    $proc = Start-Process -FilePath $Exe -ArgumentList ('"' + $source + '"') -PassThru -RedirectStandardError $log -WindowStyle Hidden
    WaitFor { (Get-Content $log -Raw -ErrorAction SilentlyContinue) -match 'CHEF_DEBUG_TOKEN=' } 'debug pipe startup'
    $logText = Get-Content $log -Raw
    $script:pipe = [regex]::Match($logText, 'chef-native-\d+').Value
    $script:token = [regex]::Match($logText, 'CHEF_DEBUG_TOKEN=([0-9a-f]+)').Groups[1].Value

    WaitFor { $c = Control 'text-edit-mode'; $null -ne $c -and -not $c.disabled } 'text edit button enabled'
    if (@((TE).linesPages).Count -ne 0) { throw 'Lines were read before the mode was on (lazy core)' }
    $checks++; Write-Host 'OK  no core read before the mode is on'
    Send 'action toggletextedit' | Out-Null
    WaitFor { (TE).active -and (@((TE).linesPages) -contains 0) } 'page 1 lines are read when the mode turns on'
    WaitFor { $null -ne (Line-With 'trong vòng 30 ngày') } 'the payment line is hit-testable'

    # Kéo chuột chọn một khoảng (cử chỉ chính của R7.02); Enter mở khung với đúng khoảng đó; Esc bỏ.
    $line = Line-With 'trong vòng 30 ngày'
    $scale = [double](State).controls.scale
    $yMid = [int](($line.bounds[1] + $line.bounds[3] / 2) * $scale)
    $xFrom = [int](($line.bounds[0] + $line.bounds[2] * (11.5 / 30.0)) * $scale)
    $xTo = [int](($line.bounds[0] + $line.bounds[2] * (15.5 / 30.0)) * $scale)
    Send "pointer down $xFrom $yMid" | Out-Null
    Send "pointer drag $([int](($xFrom + $xTo) / 2)) $yMid" | Out-Null
    Send "pointer drag $xTo $yMid" | Out-Null
    Send "pointer up $xTo $yMid" | Out-Null
    WaitFor { $sel = (TE).selection; $null -ne $sel -and [Math]::Abs($sel.caret - $sel.anchor) -ge 2 } 'dragging selects a range of characters'
    $sel = (TE).selection
    if ($sel.anchor -ge $sel.caret) { throw "a left-to-right drag keeps the anchor first: $($sel.anchor)..$($sel.caret)" }
    Send 'keystroke enter' | Out-Null
    WaitFor { $null -ne (TE).session } 'Enter opens the box on the dragged range'
    if ((TE).session.inputAnchor -ne $sel.anchor -or (TE).session.inputCaret -ne $sel.caret) {
        throw "box range $((TE).session.inputAnchor)..$((TE).session.inputCaret) differs from the drag $($sel.anchor)..$($sel.caret)"
    }
    $checks++; Write-Host "OK  the box selects the dragged range ($($sel.text))"
    Send 'keystroke escape' | Out-Null
    WaitFor { $null -eq (TE).session } 'Esc closes the box from the drag'

    # (1)(2) Nhấp đúp "vòng" (ký tự 17..21 trong 30), Enter mở khung với đúng "vòng" được chọn.
    $line = Line-With 'trong vòng 30 ngày'
    Click-Line $line (19.0 / 30.0) 'double'
    WaitFor { (TE).selection.text -eq 'vòng' } 'double click selects the word vòng'
    Send 'keystroke enter' | Out-Null
    WaitFor { $null -ne (TE).session } 'Enter opens the edit box'
    $session = (TE).session
    # Lõi gộp dòng này với dòng dưới thành một đoạn: khung chứa cả đoạn.
    if (-not $session.inputText.StartsWith('Thanh toán trong vòng 30 ngày.')) { throw "box text: $($session.inputText)" }
    if ($session.inputText -ne $session.original) { throw 'the box must start with the paragraph text' }
    if ($session.inputAnchor -ne 17 -or $session.inputCaret -ne 21) {
        throw "the box must select vòng (17..21), got $($session.inputAnchor)..$($session.inputCaret)"
    }
    $checks++; Write-Host 'OK  the box selects exactly the highlighted range; the caret is not at the end'

    Send 'char X' | Out-Null
    $expected = $session.original.Replace('trong vòng 30', 'trong X 30')
    WaitFor { (TE).session.inputText -eq $expected } 'typing replaces the selected word, nothing appended'
    Send 'keystroke ctrl-enter' | Out-Null
    WaitFor { (Job-Count 'text.editParagraph') -eq 1 } 'Ctrl+Enter writes the paragraph (text.editParagraph)'
    WaitFor { $null -eq (TE).session -and ((State).tabs | Where-Object active | Select-Object -First 1).dirty } 'the box closes on the new revision'
    Save-Doc 'replace'
    $text = (Py @('-c', $readText, $source)) -replace '\s+', ' '
    if ($text -notmatch 'trong X 30 ngày') { throw "saved text lacks the edit: $text" }
    if ($text -match 'vòng') { throw "saved text still has vòng: $text" }
    if ($text -notmatch 'Bên A là Công ty ABC') { throw "another line changed: $text" }
    if ($text -notmatch 'Mọi khoản phí do bên B chịu') { throw "another line changed: $text" }
    $checks++; Write-Host 'OK  saved PDF has the edit and the other lines unchanged'

    # (3) Esc: khung đóng, không gọi lõi, không đổi gì.
    WaitFor { (@((TE).linesPages) -contains 0) -and $null -ne (Line-With 'do bên B chịu') } 'lines re-read on the new revision'
    $line = Line-With 'do bên B chịu'
    Click-Line $line 0.05 'double'
    WaitFor { (TE).selection.text -eq 'do' } 'double click on the reflowed last line selects do'
    Send 'keystroke enter' | Out-Null
    WaitFor { $null -ne (TE).session } 'Enter opens the edit box again'
    Send 'char ZZZ' | Out-Null
    WaitFor { (TE).session.inputText -match 'ZZZ' } 'typed into the box'
    # D64: Hoàn tác trên thanh công cụ không được đóng khung và làm mất chữ đang gõ.
    Click-Control 'viewer-undo'
    WaitFor { (State).message -like '*khung sửa chữ*' } 'Undo while the box is open is refused with a hint'
    if ((TE).session.inputText -notmatch 'ZZZ') { throw 'the typed text was lost' }
    if ((Job-Count 'text.editParagraph') -ne 1) { throw 'Undo must not run while the box is open' }
    $checks++; Write-Host 'OK  the typed text survives a toolbar Undo'
    Send 'keystroke escape' | Out-Null
    WaitFor { $null -eq (TE).session } 'Esc closes the box'
    Start-Sleep -Milliseconds 800
    if ((Job-Count 'text.editParagraph') -ne 1) { throw 'Esc must not call text.editParagraph' }
    if (((State).tabs | Where-Object active | Select-Object -First 1).dirty) { throw 'Esc made the document dirty' }
    $checks++; Write-Host 'OK  Esc writes nothing and the document stays clean'

    # Bấm ra ngoài khung cũng ghi (D64).
    $line = Line-With 'do bên B chịu'
    Click-Line $line 0.05 'double'
    WaitFor { (TE).selection.text -eq 'do' } 'word selected for the click-outside case'
    Send 'keystroke enter' | Out-Null
    WaitFor { $null -ne (TE).session } 'box open for the click-outside case'
    Send 'char Y' | Out-Null
    WaitFor { (TE).session.inputText -match 'Y bên B chịu' } 'typed Y over the selected word do'
    $heading = Line-With 'Hợp đồng số 1'
    Click-Line $heading 0.5
    WaitFor { (Job-Count 'text.editParagraph') -eq 2 } 'clicking outside the box writes the paragraph'
    WaitFor { $null -eq (TE).session } 'the box closes after the click-outside write'
    Save-Doc 'click outside'
    $text = (Py @('-c', $readText, $source)) -replace '\s+', ' '
    if ($text -notmatch 'Y bên B chịu') { throw "saved text lacks the click-outside edit: $text" }
    if ($text -notmatch 'trong X 30 ngày') { throw "the first edit was lost: $text" }
    $checks++; Write-Host 'OK  click-outside edit saved on top of the first edit'

    try { Send 'quit' | Out-Null } catch { }
    Write-Output "PASS R7.02 text replace E2E ($checks checks)"
} finally {
    if ($proc -and -not $proc.HasExited) { Stop-Process -Id $proc.Id -Force -ErrorAction SilentlyContinue }
    Restore-Env 'CHEF_E2E' $oldE2E
    Restore-Env 'CHEF_USER_DATA_DIR' $oldUserData
    Remove-Item -LiteralPath $work -Recurse -Force -ErrorAction SilentlyContinue
}
