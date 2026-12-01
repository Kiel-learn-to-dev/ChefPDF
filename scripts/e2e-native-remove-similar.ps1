#requires -Version 7.0
<#
.SYNOPSIS
  R5.41 E2E: gỡ đối tượng giống đối tượng đã chọn trên mọi trang (content.removeSimilar), có hoàn tác.
#>
[CmdletBinding()]
param([string]$Exe)

$ErrorActionPreference = 'Stop'
$repo = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
if (-not $Exe) { $Exe = Join-Path $repo 'apps\native\target\debug\chef-app.exe' }
if (-not (Test-Path -LiteralPath $Exe)) { throw "chef-app.exe not found: $Exe" }

$work = Join-Path $env:TEMP ('chef-native-removesimilar-' + [guid]::NewGuid().ToString('N'))
$dataDir = Join-Path $work 'userdata'
$source = Join-Path $work 'similar.pdf'
$log = Join-Path $work 'app.log'
$proc = $null
$oldE2E = $env:CHEF_E2E
$oldUserData = $env:CHEF_USER_DATA_DIR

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
        if (& $Predicate) { return }
        Start-Sleep -Milliseconds 120
    }
    $snapshot = if ($script:pipe -and $script:token) { Send 'state' } else { 'state unavailable' }
    throw "Timed out waiting for $What. $snapshot $(Get-Content $log -Raw -ErrorAction SilentlyContinue)"
}
function Click-Control([string]$Id) {
    WaitFor { $c = Control $Id; $null -ne $c -and $null -ne $c.bounds } "bounds for $Id"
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
        Write-Host $output
    } finally { Pop-Location }
}
function Job-Count([string]$OpId) {
    return @((State).jobs.items | Where-Object { $_.opId -eq $OpId -and $_.status -eq 'finished' }).Count
}
function Click-Page([int]$X, [int]$Y) {
    $scale = [double](State).controls.scale
    Send "click $([int]($X * $scale)) $([int]($Y * $scale))" | Out-Null
}
function Save-Doc([string]$What) {
    WaitFor { $save = Control 'viewer-save'; $null -ne $save -and -not $save.disabled } "$What save control"
    Click-Control 'viewer-save'
    WaitFor { ((State).tabs | Where-Object active | Select-Object -First 1).dirty -eq $false } "$What save"
}
$fixturePy = @'
from reportlab.pdfgen import canvas
import sys
c = canvas.Canvas(sys.argv[1], pagesize=(612, 792))
for page in range(3):
    if page < 2:
        c.setFillColorRGB(0.2, 0.4, 0.8)
        c.rect(50, 92, 510, 600, stroke=0, fill=1)   # cùng nội dung và kích thước trên trang 1 và 2
    else:
        c.setFillColorRGB(0.1, 0.7, 0.2)
        c.rect(100, 200, 200, 120, stroke=0, fill=1)  # trang 3: hình khác, phải còn nguyên
    c.setFillColorRGB(0, 0, 0)
    c.setFont("Helvetica", 18)
    c.drawString(72, 740, f"Page {page + 1}")
    c.showPage()
c.save()
'@
$verifyPy = @'
import pikepdf, sys
mode, path = sys.argv[1:]
with pikepdf.open(path) as pdf:
    counts = []
    for page in pdf.pages:
        counts.append(sum(1 for i in pikepdf.parse_content_stream(page) if str(i.operator) == 're'))
    print('RECTS', counts)
    if mode == 'removed':
        assert counts == [0, 0, 1], counts
    elif mode == 'original':
        assert counts == [1, 1, 1], counts
print('VERIFIED', mode)
'@

try {
    New-Item -ItemType Directory -Force -Path $work, $dataDir | Out-Null
    Py $fixturePy @($source)

    $env:CHEF_E2E = '1'
    $env:CHEF_USER_DATA_DIR = $dataDir
    $proc = Start-Process -FilePath $Exe -ArgumentList ('"' + $source + '"') -PassThru -RedirectStandardError $log -WindowStyle Hidden
    WaitFor { (Get-Content $log -Raw -ErrorAction SilentlyContinue) -match 'CHEF_DEBUG_TOKEN=' } 'debug pipe startup'
    $logText = Get-Content $log -Raw
    $script:pipe = [regex]::Match($logText, 'chef-native-\d+').Value
    $script:token = [regex]::Match($logText, 'CHEF_DEBUG_TOKEN=([0-9a-f]+)').Groups[1].Value

    WaitFor { $c = Control 'object-select'; $null -ne $c -and -not $c.disabled } 'object select button'
    Click-Control 'object-select'
    WaitFor { (Control 'object-select').name -match 'Bật|On' } 'object mode on'

    Click-Page 705 400
    WaitFor { (Job-Count 'content.hitTest') -ge 1 } 'hit test on the blue rectangle (page 1)'
    Start-Sleep -Milliseconds 300
    Send 'keystroke ctrl-shift-delete' | Out-Null
    WaitFor { (Job-Count 'content.removeSimilar') -ge 1 } 'removeSimilar job'
    WaitFor { ((State).tabs | Where-Object active | Select-Object -First 1).dirty -eq $true } 'removeSimilar revision'
    Save-Doc 'remove similar'
    Py $verifyPy @('removed', $source)
    Write-Output 'PASS R5.41 similar objects removed on pages 1-2, page 3 untouched'

    Send 'keystroke ctrl-z' | Out-Null
    WaitFor { (Control 'viewer-undo').disabled -eq $true } 'undo available then used'
    Save-Doc 'undo'
    Py $verifyPy @('original', $source)
    Write-Output 'PASS R5.41 undo restores all three pages'

    try { Send 'quit' | Out-Null } catch { }
    Write-Output 'PASS R5.41 remove similar E2E'
} finally {
    if ($proc -and -not $proc.HasExited) { Stop-Process -Id $proc.Id -Force -ErrorAction SilentlyContinue }
    Restore-Env 'CHEF_E2E' $oldE2E
    Restore-Env 'CHEF_USER_DATA_DIR' $oldUserData
    Remove-Item -LiteralPath $work -Recurse -Force -ErrorAction SilentlyContinue
}
