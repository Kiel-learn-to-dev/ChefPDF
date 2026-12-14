#requires -Version 7.0
<#
.SYNOPSIS
  Kịch bản RAM của điểm kiểm R7.13: sửa đoạn trong file 300 trang chữ (Helvetica, ba đoạn mỗi trang) với lõi
  thật. Bật Sửa chữ, sửa một đoạn ở trang 1 và ghi, sang trang cuối (đọc dòng của trang đó), lưu; tệp đã lưu có
  đoạn mới. Chạy dưới scripts/measure-native-ram.ps1 để lấy đỉnh RAM.
#>
[CmdletBinding()]
param([string]$Exe)

$ErrorActionPreference = 'Stop'
$repo = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
if (-not $Exe) { $Exe = Join-Path $repo 'apps\native\target\debug\chef-app.exe' }
if (-not (Test-Path -LiteralPath $Exe)) { throw "chef-app.exe not found: $Exe" }

$work = Join-Path $env:TEMP ('chef-native-ram-text300-' + [guid]::NewGuid().ToString('N'))
$dataDir = Join-Path $work 'userdata'
$source = Join-Path $work 'text300.pdf'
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

function Lines([int]$Page) { return @((TE).lines | Where-Object { $_.pageIndex -eq $Page }) }
function Near([double]$A, [double]$B, [double]$Tol) { return [Math]::Abs($A - $B) -le $Tol }
function Para-Lines([string]$ParaId) { return @(Lines 0 | Where-Object paragraphId -eq $ParaId) }
function Open-Box([object]$Line, [double]$Fraction) {
    Click-Line $Line $Fraction 'double'
    WaitFor { -not [string]::IsNullOrEmpty((TE).selection.text) } "a word in '$($Line.text)' is selected"
    Send 'keystroke enter' | Out-Null
    WaitFor { $null -ne (TE).session } 'the edit box opens'
}

$bigPy = @'
import sys
from reportlab.pdfgen import canvas
cv = canvas.Canvas(sys.argv[1], pagesize=(612, 792))
for n in range(300):
    cv.setFont("Helvetica", 12)
    y = 720
    for p in range(3):
        for k in range(3):
            cv.drawString(72, y, f"Page {n + 1} paragraph {p + 1} line {k + 1} with some words to wrap and edit.")
            y -= 14
        y -= 30
    cv.showPage()
cv.save()
'@
function Line-On([int]$Page, [string]$Text) {
    return (TE).lines | Where-Object { $_.pageIndex -eq $Page -and $_.text -like "*$Text*" } | Select-Object -First 1
}

try {
    New-Item -ItemType Directory -Force -Path $work, $dataDir | Out-Null
    Py @('-c', $bigPy, $source) | Out-Null
    $env:CHEF_E2E = '1'
    $env:CHEF_USER_DATA_DIR = $dataDir
    $proc = Start-Process -FilePath $Exe -ArgumentList ('"' + $source + '"') -PassThru -RedirectStandardError $log -WindowStyle Hidden
    WaitFor { (Get-Content $log -Raw -ErrorAction SilentlyContinue) -match 'CHEF_DEBUG_TOKEN=' } 'debug pipe startup'
    $logText = Get-Content $log -Raw
    $script:pipe = [regex]::Match($logText, 'chef-native-\d+').Value
    $script:token = [regex]::Match($logText, 'CHEF_DEBUG_TOKEN=([0-9a-f]+)').Groups[1].Value
    WaitFor { $c = Control 'text-edit-mode'; $null -ne $c -and -not $c.disabled } 'text edit button enabled' 120
    Send 'action toggletextedit' | Out-Null
    WaitFor { $null -ne (Line-On 0 'Page 1 paragraph 2 line 2') } 'lines of page 1 read' 120
    Open-Box (Line-On 0 'Page 1 paragraph 2 line 2') 0.3
    Send 'action selectall' | Out-Null
    WaitFor { $t = (TE).session; $t.inputAnchor -eq 0 -and $t.inputCaret -eq $t.inputText.Length } 'the paragraph is selected'
    $new = 'Edited paragraph in a three hundred page file, written by the RAM scenario of R7.13.'
    Send "char $new" | Out-Null
    WaitFor { (TE).session.inputText -eq $new } 'typed'
    Send 'keystroke ctrl-enter' | Out-Null
    WaitFor { $null -eq (TE).session -and $null -ne (Line-On 0 'three hundred page') } 'the paragraph is written and read back' 120
    for ($k = 0; $k -lt 299; $k++) { Send 'action nextpage' | Out-Null }
    WaitFor { $null -ne (Line-On 299 'Page 300 paragraph 1') } 'lines of the last page read' 120
    Send 'keystroke ctrl-s' | Out-Null
    WaitFor { ((State).tabs | Where-Object active | Select-Object -First 1).dirty -eq $false } 'saved' 120
    $text = Py @('-c', $readText, $source)
    if ($text -notmatch 'three hundred page file') { throw "the saved page lacks the edit: $text" }
    $checks++; Write-Host 'OK  edited, read the last page and saved'
    try { Send 'quit' | Out-Null } catch { }
    Write-Output "PASS R7.13 RAM scenario: paragraph edit in 300 pages ($checks checks)"
} finally {
    if ($proc -and -not $proc.HasExited) { Stop-Process -Id $proc.Id -Force -ErrorAction SilentlyContinue }
    Restore-Env 'CHEF_E2E' $oldE2E
    Restore-Env 'CHEF_USER_DATA_DIR' $oldUserData
    Remove-Item -LiteralPath $work -Recurse -Force -ErrorAction SilentlyContinue
}
