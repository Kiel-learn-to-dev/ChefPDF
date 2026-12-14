#requires -Version 7.0
<#
.SYNOPSIS
  R7.05 E2E: hàng định dạng chữ (D14, D66), theo `format-row.spec.ts` của bản Electron. Trên contract.pdf:
  chọn đoạn "trong vòng 30 ngày", rồi đậm, căn giữa, khoảng dòng 16, tăng cỡ; sau mỗi thay đổi đoạn vẫn được
  chọn (hàng không khóa) và hiện trạng thái mới. Lưu: mọi dòng của đoạn có cỡ mới. Mỗi Hoàn tác bỏ đúng một
  thay đổi. Khung sửa đang mở có chữ đã đổi: bấm Đậm ghi chữ cùng kiểu trong một bản sửa. Ba bề rộng cửa sổ:
  điều khiển nằm trong cửa sổ, không đè nhau, vùng trang bắt đầu dưới hàng.
#>
[CmdletBinding()]
param([string]$Exe)

$ErrorActionPreference = 'Stop'
$repo = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
if (-not $Exe) { $Exe = Join-Path $repo 'apps\native\target\debug\chef-app.exe' }
if (-not (Test-Path -LiteralPath $Exe)) { throw "chef-app.exe not found: $Exe" }

$work = Join-Path $env:TEMP ('chef-native-text-format-' + [guid]::NewGuid().ToString('N'))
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
function Fmt() { return (State).formatRow }
function Lines([int]$Page) { return @((TE).lines | Where-Object { $_.pageIndex -eq $Page }) }
function Wait-Job([string]$OpId, [int]$Count, [string]$What) { WaitFor { (Job-Count $OpId) -ge $Count } $What }
function Wait-Selected([string]$What) {
    WaitFor { $f = Fmt; $null -ne $f -and -not $f.locked -and $null -ne $f.format } $What
}
function Click-Option([string]$SelectId, [int]$Index) {
    Click-Control $SelectId
    Click-Control "$SelectId-opt-$Index"
}
function Type-Field([string]$Id, [string]$Text) {
    Click-Control $Id
    Send 'action selectall' | Out-Null
    Start-Sleep -Milliseconds 200
    Send "char $Text" | Out-Null
    WaitFor { (Control $Id).value -eq $Text } "typed '$Text' into $Id"
    Send 'keystroke enter' | Out-Null
}
function Bounds([string]$Id) { return (Control $Id).bounds }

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
    if ($null -ne (Fmt)) { throw 'the format row shows with the mode off' }
    Send 'action toggletextedit' | Out-Null
    WaitFor { $null -ne (Fmt) -and (Fmt).locked } 'the row shows, locked, with nothing selected'
    WaitFor { $null -ne (Line-With 'trong vòng 30 ngày') } 'lines read'
    WaitFor { (Fmt).fonts -gt 0 } 'fonts listed for the font box'

    # ---- (1) bold, centre, line spacing, size in a row ----
    Click-Line (Line-With 'trong vòng 30 ngày') 0.3 'double'
    Wait-Selected 'the paragraph is selected and the row unlocks'
    $start = [double](Fmt).format.fontSize
    $alignStart = (Fmt).format.align
    $paraId = (TE).selection.paragraphId
    if (-not ($start -gt 0)) { throw "no font size: $start" }
    if ((Control 'fmt-size').value -ne "$start") { throw "size box shows $((Control 'fmt-size').value), not $start" }
    $checks++; Write-Host "OK  the row shows size $start and alignment $alignStart"

    Click-Control 'fmt-bold'
    Wait-Job 'text.styleParagraph' 1 'Bold is one styleParagraph'
    WaitFor { (Fmt).format.bold -eq $true -and -not (Fmt).locked } 'bold shown and the paragraph still selected'
    Click-Option 'fmt-align' 2
    Wait-Job 'text.styleParagraph' 2 'Centre is one styleParagraph'
    WaitFor { (Fmt).format.align -eq 'center' -and -not (Fmt).locked } 'centre shown'
    Type-Field 'fmt-line-spacing' '16'
    Wait-Job 'text.styleParagraph' 3 'line spacing is one styleParagraph'
    WaitFor { -not (Fmt).locked -and (Control 'fmt-line-spacing').value -eq '' } 'line spacing box empties again (pitch is not read back)'
    Click-Control 'fmt-bigger'
    Wait-Job 'text.styleParagraph' 4 'bigger is one styleParagraph'
    WaitFor { [double](Fmt).format.fontSize -eq $start + 1 } 'size + 1 shown'
    $f = (Fmt).format
    if (-not $f.bold -or $f.align -ne 'center' -or (Fmt).locked) { throw "the row lost the state: $($f | ConvertTo-Json -Compress)" }
    if ((Control 'fmt-size').value -ne "$($start + 1)") { throw "size box shows $((Control 'fmt-size').value)" }
    $checks++; Write-Host 'OK  four changes in a row keep the paragraph selected and show the new state'

    # Trên đĩa mọi dòng của đoạn có cỡ mới.
    $paraId = (TE).selection.paragraphId
    $lineTexts = @(Lines 0 | Where-Object paragraphId -eq $paraId | ForEach-Object { $_.text.Trim() })
    if ($lineTexts.Count -lt 2) { throw "the paragraph must have two lines, got $($lineTexts.Count)" }
    Save-Doc 'format'
    foreach ($t in $lineTexts) {
        $needle = $t.Substring(0, [Math]::Min(12, $t.Length))
        $saved = (Py @('-I', $checkPy, $source, 'font-size', '0', $needle)) | ConvertFrom-Json
        if ([Math]::Abs([double]$saved.size - ($start + 1)) -gt 0.15) { throw "line '$needle' saved at size $($saved.size), not $($start + 1)" }
    }
    $checks++; Write-Host "OK  every line of the paragraph is saved at size $($start + 1)"

    # Mỗi Hoàn tác bỏ đúng một thay đổi; đoạn vẫn được chọn.
    Click-Control 'viewer-undo'
    WaitFor { [double](Fmt).format.fontSize -eq $start -and -not (Fmt).locked } 'undo 1 removes only the size'
    if (-not (Fmt).format.bold -or (Fmt).format.align -ne 'center') { throw 'undo 1 removed more than the size' }
    Click-Control 'viewer-undo'
    Start-Sleep -Milliseconds 600
    WaitFor { -not (Fmt).locked -and (Fmt).format.align -eq 'center' -and (Fmt).format.bold } 'undo 2 removes the line spacing (nothing visible)'
    Click-Control 'viewer-undo'
    WaitFor { -not (Fmt).locked -and (Fmt).format.align -eq $alignStart } 'undo 3 removes the centre'
    if (-not (Fmt).format.bold) { throw 'undo 3 removed the bold too' }
    Click-Control 'viewer-undo'
    WaitFor { -not (Fmt).locked -and (Fmt).format.bold -eq $false } 'undo 4 removes the bold'
    $checks++; Write-Host 'OK  one Undo is one change and the paragraph stays selected'
    Save-Doc 'undone'

    # ---- Khung đang mở có chữ đã đổi: Đậm ghi chữ và kiểu trong một bản sửa ----
    $edits0 = Job-Count 'text.editParagraph'
    $styles0 = Job-Count 'text.styleParagraph'
    Send 'keystroke enter' | Out-Null
    WaitFor { $null -ne (TE).session } 'the box opens on the selected paragraph'
    Send 'action end' | Out-Null
    WaitFor { $t = (TE).session; $t.inputCaret -eq $t.inputText.Length } 'caret at the end'
    Send 'action backspace' | Out-Null
    WaitFor { -not (TE).session.inputText.EndsWith('.') } 'the final period is deleted in the box'
    $typed = (TE).session.inputText
    Click-Control 'fmt-bold'
    Wait-Job 'text.editParagraph' ($edits0 + 1) 'Bold with typed text is one editParagraph'
    WaitFor { $null -eq (TE).session -and -not (Fmt).locked -and (Fmt).format.bold } 'the box closes and the paragraph is bold'
    if ((Job-Count 'text.styleParagraph') -ne $styles0) { throw 'the style must go with the text in one revision' }
    $now = (@(Lines 0 | Where-Object paragraphId -eq (TE).selection.paragraphId | ForEach-Object { $_.text.Trim() }) -join ' ')
    if ($now -ne $typed) { throw "the typed text was not kept: '$now' vs '$typed'" }
    $checks++; Write-Host 'OK  a format change with typed text writes text and style in one revision'

    # ---- (2) ba bề rộng: điều khiển trong cửa sổ, không đè nhau, trang dưới hàng ----
    $ids = @('fmt-add-text', 'fmt-edit', 'fmt-font', 'fmt-smaller', 'fmt-size', 'fmt-bigger', 'fmt-bold', 'fmt-italic', 'fmt-align', 'fmt-indent', 'fmt-line-spacing', 'fmt-colour-0', 'fmt-colour')
    foreach ($w in 1280, 1000, 800) {  # 800: bề rộng tối thiểu của cửa sổ (MIN_SIZE)
        Send "resize $w 800" | Out-Null
        WaitFor { $r = Bounds 'format-row'; $null -ne $r -and [Math]::Abs($r[2] - $w) -le 24 } "row laid out at width $w"
        Start-Sleep -Milliseconds 300
        $row = Bounds 'format-row'
        $boxes = @()
        foreach ($id in $ids) {
            $b = Bounds $id
            if ($null -eq $b) { throw "$id has no bounds at width $w" }
            if ($b[0] -lt $row[0] - 1 -or $b[0] + $b[2] -gt $row[0] + $row[2] + 1 -or $b[1] -lt $row[1] - 1 -or $b[1] + $b[3] -gt $row[1] + $row[3] + 1) {
                throw "$id is outside the row at width $w"
            }
            $boxes += , @($id, $b)
        }
        for ($i = 0; $i -lt $boxes.Count; $i++) {
            for ($j = $i + 1; $j -lt $boxes.Count; $j++) {
                $a = $boxes[$i][1]; $c = $boxes[$j][1]
                $overlap = $a[0] + 1 -lt $c[0] + $c[2] -and $c[0] + 1 -lt $a[0] + $a[2] -and $a[1] + 1 -lt $c[1] + $c[3] -and $c[1] + 1 -lt $a[1] + $a[3]
                if ($overlap) { throw "$($boxes[$i][0]) overlaps $($boxes[$j][0]) at width $w" }
            }
        }
        $page = (State).forms.page0Rect
        $line = Line-With 'Hợp đồng số 1'
        if ($null -ne $line -and $line.bounds[1] -lt $row[1] + $row[3]) { throw "page text is under the row at width $w" }
        $checks++; Write-Host "OK  width $w : $($ids.Count) controls inside a $([int]$row[3]) px row, no overlap"
    }

    try { Send 'quit' | Out-Null } catch { }
    Write-Output "PASS R7.05 format row E2E ($checks checks)"
} finally {
    if ($proc -and -not $proc.HasExited) { Stop-Process -Id $proc.Id -Force -ErrorAction SilentlyContinue }
    Restore-Env 'CHEF_E2E' $oldE2E
    Restore-Env 'CHEF_USER_DATA_DIR' $oldUserData
    Remove-Item -LiteralPath $work -Recurse -Force -ErrorAction SilentlyContinue
}
