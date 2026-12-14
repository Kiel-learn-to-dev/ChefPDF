#requires -Version 7.0
<#
.SYNOPSIS
  R7.07 E2E: Thêm văn bản (D1, D66), theo `text-merged.spec.ts` của bản Electron. Trên contract.pdf, chế độ
  Sửa chữ, nút "Thêm văn bản" của hàng định dạng: bấm vào chỗ trống của trang mở khung nháp tại điểm đó, có
  tiêu điểm ngay (phím gõ liền sau lần bấm không mất); gõ tiếng Việt (cả phím cách thật); Ctrl+Enter ghi một
  `overlay.addText`; dòng mới nằm đúng chỗ khung (sai số 4 px ngang, 12 px dọc); lưu: tệp có chữ đúng dấu.
  Chữ mới là chữ thường (D66): Sửa nó, lưu, tệp có bản đã sửa. Esc bỏ khung chữ khác, không ghi, tài liệu
  không bẩn. Khung có chữ chặn bản sửa khác (D64); bấm ra ngoài ghi khung.
#>
[CmdletBinding()]
param([string]$Exe)

$ErrorActionPreference = 'Stop'
$repo = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
if (-not $Exe) { $Exe = Join-Path $repo 'apps\native\target\debug\chef-app.exe' }
if (-not (Test-Path -LiteralPath $Exe)) { throw "chef-app.exe not found: $Exe" }

$work = Join-Path $env:TEMP ('chef-native-text-add-' + [guid]::NewGuid().ToString('N'))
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
$checkPy = Join-Path $repo 'tests\e2e\fixtures\textedit_check.py'
$blank = @{ x = 330.0; y = 380.0 }   # chỗ trống của trang 1 (pt), như BLANK của text-merged.spec.ts
function Fmt() { return (State).formatRow }
function Page-Point([double]$X, [double]$Y) {
    $s = State
    $r = $s.forms.page0Rect
    $k = ($r[2] - $r[0]) / 612.0
    $scale = [double]$s.controls.scale
    return @([int](($r[0] + $X * $k) * $scale), [int](($r[1] + $Y * $k) * $scale))
}
function Draft() { return (TE).draft }
function Text-Of([string]$File) { return ((Py @('-I', $checkPy, $File, 'text', '0') | ConvertFrom-Json).text -replace '\s+', ' ') }

try {
    New-Item -ItemType Directory -Force -Path $work, $dataDir | Out-Null
    Py @((Join-Path $repo 'tests\e2e\fixtures\textedit_corpus.py'), $work) | Out-Null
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
    WaitFor { $null -ne (Line-With 'trong vòng 30 ngày') -and $null -ne (State).forms.page0Rect } 'lines read'

    # ---- Esc bỏ khung, không ghi ----
    Click-Control 'fmt-add-text'
    WaitFor { (TE).addingText } 'the add-text tool is on'
    # `mouse` gửi thẳng WM_LBUTTONDOWN/UP vào hàng thông điệp như `char` (lệnh `click` thì đi qua hàng đợi
    # của kênh debug): chữ đến ngay sau lần bấm, trước khi khung mới kịp vẽ, như khi gõ thật nhanh.
    $p = Page-Point $blank.x $blank.y
    Send "mouse down $($p[0]) $($p[1])" | Out-Null
    Send "mouse up $($p[0]) $($p[1])" | Out-Null
    Send 'char không ghi' | Out-Null
    WaitFor { (Draft).text -eq 'không ghi' } 'keys typed right after the press reach the new box'
    Send 'keystroke escape' | Out-Null
    WaitFor { $null -eq (Draft) } 'Esc drops the box'
    Start-Sleep -Milliseconds 500
    if ((Job-Count 'overlay.addText') -ne 0) { throw 'Esc wrote the box' }
    if (((State).tabs | Where-Object active | Select-Object -First 1).dirty) { throw 'Esc made the document dirty' }
    $checks++; Write-Host 'OK  Esc writes nothing and the document stays clean'

    # ---- Viết chữ tiếng Việt tại điểm đã bấm ----
    WaitFor { (TE).addingText } 'the tool is still on'
    $p = Page-Point $blank.x $blank.y
    Send "click $($p[0]) $($p[1])" | Out-Null
    WaitFor { $null -ne (Draft) -and $null -ne (TE).draftFrame } 'the box opens where the page was pressed'
    $frame = (TE).draftFrame
    $s = State
    $r = $s.forms.page0Rect; $k = ($r[2] - $r[0]) / 612.0
    if ([Math]::Abs($frame[0] - ($r[0] + $blank.x * $k)) -gt 1 -or [Math]::Abs($frame[1] - ($r[1] + $blank.y * $k)) -gt 1) {
        throw "the box is not at the pressed point: $($frame -join ',')"
    }
    if ([Math]::Abs((Draft).x - $blank.x) -gt 1 -or [Math]::Abs((Draft).y - $blank.y) -gt 1) { throw "draft point $((Draft).x),$((Draft).y)" }
    $checks++; Write-Host "OK  the box sits at the pressed point ($([int](Draft).x), $([int](Draft).y) pt)"
    Send 'char Ghi chú mới:' | Out-Null
    WaitFor { (Draft).text -eq 'Ghi chú mới:' } 'first words typed'
    Send 'key 32' | Out-Null
    WaitFor { (Draft).text -eq 'Ghi chú mới: ' } 'a real Space key reaches the box'
    Send 'char đã kiểm tra' | Out-Null
    WaitFor { (Draft).text -eq 'Ghi chú mới: đã kiểm tra' } 'the Vietnamese text is typed'
    # D64: khung có chữ chặn bản sửa khác.
    Send 'action rotatepage' | Out-Null
    WaitFor { (State).message -like 'Đang mở khung sửa chữ.*' } 'another edit is refused with the reason'
    Start-Sleep -Milliseconds 300
    if ($null -eq (Draft) -or (Draft).text -ne 'Ghi chú mới: đã kiểm tra') { throw 'another edit dropped the typed box' }
    if ((Job-Count 'page.rotate') -ne 0 -or (Job-Count 'pages.rotate') -ne 0) { throw 'the rotation ran over the typed box' }
    $checks++; Write-Host 'OK  another edit does not drop the typed box'
    Send 'keystroke ctrl-enter' | Out-Null
    WaitFor { (Job-Count 'overlay.addText') -eq 1 -and $null -eq (Draft) } 'Ctrl+Enter writes one overlay.addText and closes the box'
    WaitFor { $null -ne (Line-With 'Ghi chú mới') } 'the new line is read back'
    $line = Line-With 'Ghi chú mới'
    $dxp = [Math]::Abs(($line.bounds[0]) - $frame[0]); $dyp = [Math]::Abs(($line.bounds[1]) - $frame[1])
    if ($dxp -gt 4 -or $dyp -gt 12) { throw "the written line is at $($line.bounds -join ','), the box was at $($frame -join ',') (dx $dxp, dy $dyp)" }
    $checks++; Write-Host ("OK  the written line sits where the box was (dx {0:N1} px, dy {1:N1} px)" -f $dxp, $dyp)
    Save-Doc 'added'
    $saved = Text-Of $source
    if ($saved -notlike '*Ghi chú mới: đã kiểm tra*') { throw "the saved page lacks the new text: $saved" }
    $checks++; Write-Host 'OK  saved: the Vietnamese text has its marks'

    # ---- Chữ mới là chữ thường (D66): Sửa nó ----
    Click-Control 'fmt-add-text'
    WaitFor { -not (TE).addingText } 'the add-text tool is off'
    Click-Line (Line-With 'Ghi chú mới') 0.3 'double'
    WaitFor { $null -ne (TE).selection } 'the new text is selected like any text'
    Send 'keystroke enter' | Out-Null
    WaitFor { $null -ne (TE).session } 'Sửa opens the box on it'
    Send 'keystroke ctrl-end' | Out-Null
    WaitFor { $t = (TE).session; $t.inputCaret -eq $t.inputText.Length } 'caret at the end'
    Send 'key 32' | Out-Null   # kênh debug cắt khoảng trắng đầu của tham số: phím cách gửi riêng
    WaitFor { (TE).session.inputText.EndsWith(' ') } 'a space after the text'
    Send 'char (đã sửa)' | Out-Null
    WaitFor { (TE).session.inputText -like '*(đã sửa)' } 'the edit is typed'
    Send 'keystroke ctrl-enter' | Out-Null
    WaitFor { $null -eq (TE).session -and (Job-Count 'text.editParagraph') -ge 1 } 'the edit is written'
    Save-Doc 'edited'
    $saved = Text-Of $source
    if ($saved -notlike '*Ghi chú mới: đã kiểm tra (đã sửa)*') { throw "the saved page lacks the edit: $saved" }
    $checks++; Write-Host 'OK  the added text is edited like any text and saved'

    # ---- Bấm ra ngoài khung có chữ thì ghi nó ----
    Click-Control 'fmt-add-text'
    WaitFor { (TE).addingText } 'the tool is on again'
    WaitFor { $null -eq (TE).reading -and @((State).jobs.items | Where-Object { $_.status -eq 'running' }).Count -eq 0 } 'the page is read again (no job running)'
    $p = Page-Point 330 300   # còn trong cửa sổ (trang phóng to ~1,66 px/pt)
    Send "click $($p[0]) $($p[1])" | Out-Null
    WaitFor { $null -ne (Draft) } 'a second box opens'
    Send 'char Dòng thứ hai' | Out-Null
    WaitFor { (Draft).text -eq 'Dòng thứ hai' } 'typed in the second box'
    $p = Page-Point 100 340
    Send "click $($p[0]) $($p[1])" | Out-Null
    WaitFor { (Job-Count 'overlay.addText') -eq 2 -and $null -eq (Draft) } 'a press outside writes the box'
    WaitFor { $null -ne (Line-With 'Dòng thứ hai') } 'the second text is read back'

    try { Send 'quit' | Out-Null } catch { }
    Write-Output "PASS R7.07 add text E2E ($checks checks)"
} finally {
    if ($proc -and -not $proc.HasExited) { Stop-Process -Id $proc.Id -Force -ErrorAction SilentlyContinue }
    Restore-Env 'CHEF_E2E' $oldE2E
    Restore-Env 'CHEF_USER_DATA_DIR' $oldUserData
    Remove-Item -LiteralPath $work -Recurse -Force -ErrorAction SilentlyContinue
}
