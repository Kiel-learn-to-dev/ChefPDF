#requires -Version 7.0
<#
.SYNOPSIS
  R7.01 E2E: chế độ Sửa chữ (B11, D66). Nút trên thanh công cụ bật/tắt chế độ, thanh dưới hiện
  "Chế độ Chỉnh sửa" khi bật, chế độ Sửa chữ và chọn đối tượng loại trừ nhau, lệnh Ctrl+K
  (edit.textEdit, edit.addText) chạy, và ở chế độ Xem phím Enter trên chữ đang chọn bị khóa kèm thông báo.
#>
[CmdletBinding()]
param([string]$Exe)

$ErrorActionPreference = 'Stop'
$repo = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
if (-not $Exe) { $Exe = Join-Path $repo 'apps\native\target\debug\chef-app.exe' }
if (-not (Test-Path -LiteralPath $Exe)) { throw "chef-app.exe not found: $Exe" }

$work = Join-Path $env:TEMP ('chef-native-text-mode-' + [guid]::NewGuid().ToString('N'))
$dataDir = Join-Path $work 'userdata'
$source = Join-Path $work 'text.pdf'
$signed = Join-Path $work 'signed.pdf'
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
function Control([string]$Id) {
    return (State).controls.controls | Where-Object id -eq $Id | Select-Object -First 1
}
function WaitFor([scriptblock]$Predicate, [string]$What, [int]$Seconds = 45) {
    $deadline = [DateTime]::UtcNow.AddSeconds($Seconds)
    while ([DateTime]::UtcNow -lt $deadline) {
        if ($proc -and $proc.HasExited) {
            throw "chef-app exited ($($proc.ExitCode)) waiting for $What. $(Get-Content $log -Raw -ErrorAction SilentlyContinue)"
        }
        if (& $Predicate) { $script:checks++; Write-Host "OK  $What"; return }
        Start-Sleep -Milliseconds 120
    }
    $snapshot = if ($script:pipe -and $script:token) { Send 'state' } else { 'state unavailable' }
    throw "Timed out waiting for $What. $snapshot $(Get-Content $log -Raw -ErrorAction SilentlyContinue)"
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
function Py([string]$Code, [string[]]$PyArgs) {
    Push-Location (Join-Path $repo 'core')
    try {
        $output = & uv run --no-project python -c $Code @PyArgs 2>&1
        if ($LASTEXITCODE -ne 0) { throw "python check failed: $output" }
    } finally { Pop-Location }
}
# Bấm vùng trống của trang để tiêu điểm về viewer (sau khi bấm nút, tiêu điểm nằm ở nút).
function Focus-Viewer() {
    $scale = [double](State).controls.scale
    Send "click $([int](700 * $scale)) $([int](700 * $scale))" | Out-Null
    Start-Sleep -Milliseconds 300
}
function TextModeOn() { return (Control 'text-edit-mode').name -match 'Bật|On' }
function StatusLabel() { $c = Control 'status-mode'; if ($c) { return $c.name } return $null }

function Start-App([string]$Pdf, [string]$LogFile) {
    $script:log = $LogFile
    $script:proc = Start-Process -FilePath $Exe -ArgumentList ('"' + $Pdf + '"') -PassThru -RedirectStandardError $LogFile -WindowStyle Hidden
    WaitFor { (Get-Content $script:log -Raw -ErrorAction SilentlyContinue) -match 'CHEF_DEBUG_TOKEN=' } 'debug pipe startup'
    $logText = Get-Content $script:log -Raw
    $script:pipe = [regex]::Match($logText, 'chef-native-\d+').Value
    $script:token = [regex]::Match($logText, 'CHEF_DEBUG_TOKEN=([0-9a-f]+)').Groups[1].Value
}
function Stop-App() {
    try { Send 'quit' | Out-Null } catch { }
    if ($script:proc -and -not $script:proc.WaitForExit(15000)) { Stop-Process -Id $script:proc.Id -Force -ErrorAction SilentlyContinue }
}

# Chữ ký giả (đủ để lõi và viewer coi là tài liệu đã ký), như e2e-native-page-menu.
$signedPy = @'
import pikepdf, sys
pdf = pikepdf.Pdf.new()
page = pdf.add_blank_page(page_size=(612, 792))
sig = pdf.make_indirect(pikepdf.Dictionary(Type=pikepdf.Name.Sig, Filter=pikepdf.Name('/Adobe.PPKLite'), SubFilter=pikepdf.Name('/adbe.pkcs7.detached'), Contents=pikepdf.String(b'\x00' * 16), ByteRange=pikepdf.Array([0, 0, 0, 0])))
widget = pdf.make_indirect(pikepdf.Dictionary(Type=pikepdf.Name.Annot, Subtype=pikepdf.Name.Widget, FT=pikepdf.Name.Sig, T=pikepdf.String('Signature1'), V=sig, Rect=pikepdf.Array([0, 0, 0, 0]), F=132, P=page.obj))
page.obj.Annots = pikepdf.Array([widget])
pdf.Root.AcroForm = pikepdf.Dictionary(Fields=pikepdf.Array([widget]), SigFlags=3)
pdf.save(sys.argv[1], static_id=True)
'@

$fixturePy = @'
from reportlab.pdfgen import canvas
import sys
c = canvas.Canvas(sys.argv[1], pagesize=(612, 792))
c.setFont("Helvetica", 18)
c.drawString(72, 700, "Text edit mode fixture")
c.drawString(72, 660, "Second line of text")
c.save()
'@

try {
    New-Item -ItemType Directory -Force -Path $work, $dataDir | Out-Null
    Py $fixturePy @($source)

    $env:CHEF_E2E = '1'
    $env:CHEF_USER_DATA_DIR = $dataDir
    Start-App $source (Join-Path $work 'app.log')

    # Mở tài liệu: chế độ Xem (tắt), thanh dưới không có nhãn chế độ.
    WaitFor { $c = Control 'text-edit-mode'; $null -ne $c -and -not $c.disabled } 'text edit button enabled'
    WaitFor { -not (TextModeOn) -and $null -eq (StatusLabel) } 'starts in view mode without a status label'

    # (1) Một nút bật chế độ; (3) thanh dưới hiện "Chế độ Chỉnh sửa".
    Click-Control 'text-edit-mode'
    WaitFor { TextModeOn } 'button turns the mode on'
    WaitFor { (StatusLabel) -match 'Chế độ Chỉnh sửa|Edit mode' } 'footer shows the edit mode label'

    # Ở chế độ Sửa chữ, Enter trên chữ đang chọn không bị khóa.
    Focus-Viewer
    Send 'action selectalltext' | Out-Null
    Start-Sleep -Milliseconds 300
    Send 'keystroke enter' | Out-Null
    Start-Sleep -Milliseconds 500
    $msg = (State).message
    if ($msg -match 'chế độ Xem|View mode') { throw "Enter was locked while the edit mode is on: $msg" }
    $checks++; Write-Host 'OK  Enter is not locked in edit mode'

    # Chọn đối tượng và Sửa chữ loại trừ nhau.
    Click-Control 'object-select'
    WaitFor { (Control 'object-select').name -match 'Bật|On' } 'object mode on'
    WaitFor { -not (TextModeOn) -and $null -eq (StatusLabel) } 'object mode turns the text mode off'
    Click-Control 'text-edit-mode'
    WaitFor { TextModeOn } 'text mode back on'
    WaitFor { (Control 'object-select').name -match 'Tắt|Off' } 'text mode turns the object mode off'

    # Bấm lần nữa: tắt.
    Click-Control 'text-edit-mode'
    WaitFor { -not (TextModeOn) -and $null -eq (StatusLabel) } 'button turns the mode off'

    # (2) Chế độ Xem: Enter trên chữ đang chọn bị khóa, có thông báo.
    Focus-Viewer
    Send 'action selectalltext' | Out-Null
    Start-Sleep -Milliseconds 300
    Send 'keystroke enter' | Out-Null
    WaitFor { (State).message -match 'chế độ Xem|View mode' } 'view mode locks editing with a message'
    if (TextModeOn) { throw 'The lock message must not turn the mode on' }

    # Lệnh Ctrl+K: edit.textEdit bật/tắt, edit.addText bật chế độ.
    Send 'action toggletextedit' | Out-Null
    WaitFor { TextModeOn -and (StatusLabel) } 'command edit.textEdit turns the mode on'
    WaitFor { (State).message -notmatch 'chế độ Xem|View mode' } 'turning the mode on clears the lock message'
    Send 'action toggletextedit' | Out-Null
    WaitFor { -not (TextModeOn) } 'command edit.textEdit turns the mode off'
    Send 'action addtext' | Out-Null
    WaitFor { TextModeOn } 'command edit.addText turns the mode on'
    Stop-App

    # Tài liệu đã ký: không bật được, có thông báo (như Electron, overlay.signedBlocked).
    Py $signedPy @($signed)
    Start-App $signed (Join-Path $work 'app-signed.log')
    WaitFor { $c = Control 'text-edit-mode'; $null -ne $c -and -not $c.disabled } 'signed document: text edit button present'
    Send 'action toggletextedit' | Out-Null
    WaitFor { (State).message -match 'đã ký số|digitally signed' } 'signed document refuses the mode with a message'
    if (TextModeOn) { throw 'The text edit mode turned on for a signed document' }
    Send 'action addtext' | Out-Null
    Start-Sleep -Milliseconds 400
    if (TextModeOn) { throw 'Add text turned the mode on for a signed document' }
    $checks++; Write-Host 'OK  add text is refused on a signed document'
    Stop-App
    Write-Output "PASS R7.01 text edit mode E2E ($checks checks)"
} finally {
    if ($proc -and -not $proc.HasExited) { Stop-Process -Id $proc.Id -Force -ErrorAction SilentlyContinue }
    Restore-Env 'CHEF_E2E' $oldE2E
    Restore-Env 'CHEF_USER_DATA_DIR' $oldUserData
    Remove-Item -LiteralPath $work -Recurse -Force -ErrorAction SilentlyContinue
}
