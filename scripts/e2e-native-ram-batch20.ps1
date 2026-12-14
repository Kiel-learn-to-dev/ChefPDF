#requires -Version 7.0
<#
.SYNOPSIS
  Native RAM scenario for checkpoint R5.69: the workflow editor runs compress.pdf over a batch of 20 PDFs
  (about 1.5 MB each, noise JPEG pages) against real chef-core. Run it under scripts/measure-native-ram.ps1.
.DESCRIPTION
  Windows only. The script checks that every file produced its output, so a figure is only reported for a batch
  that really ran.
#>
[CmdletBinding()]
param([string]$Exe, [int]$Count = 20)

$ErrorActionPreference = 'Stop'
$repo = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
if (-not $Exe) { $Exe = Join-Path $repo 'apps\native\target\debug\chef-app.exe' }
if (-not (Test-Path -LiteralPath $Exe)) { throw "chef-app.exe not found: $Exe" }
$py = Join-Path $repo 'core\.venv\Scripts\python.exe'
if (-not (Test-Path -LiteralPath $py)) { throw "core/.venv python not found: $py" }

$work = Join-Path $env:TEMP ('chef-native-ram-batch-' + [guid]::NewGuid().ToString('N'))
$dataDir = Join-Path $work 'userdata'
$log = Join-Path $work 'app.log'
$flowJson = Join-Path $work 'flow.json'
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
    if ($LASTEXITCODE -ne 0) { throw "Python helper failed ($LASTEXITCODE): $($out -join "`n")" }
    return (($out | Out-String).Trim())
}

try {
    New-Item -ItemType Directory -Force -Path $work, $dataDir | Out-Null
    $settingsJson = (@{ theme = 'light'; language = 'vi'; defaultSaveDir = $work; recentFiles = @(); prefs = @{} } | ConvertTo-Json -Depth 4)
    [System.IO.File]::WriteAllText((Join-Path $dataDir 'settings.json'), $settingsJson, [System.Text.UTF8Encoding]::new($false))
    $mk = @'
import img2pdf, io, os, sys
from PIL import Image
pages = []
for _ in range(6):
    buf = io.BytesIO()
    Image.frombytes("RGB", (1500, 1100), os.urandom(1500 * 1100 * 3)).save(buf, "JPEG", quality=92)
    pages.append(buf.getvalue())
open(sys.argv[1], "wb").write(img2pdf.convert(pages))
'@
    $pdfs = @(1..$Count | ForEach-Object { Join-Path $work ("file{0:D2}.pdf" -f $_) })
    [void](Run-Py $mk @($pdfs[0]))
    foreach ($f in $pdfs[1..($Count - 1)]) { Copy-Item -LiteralPath $pdfs[0] -Destination $f }
    [void](Run-Py 'import json,sys; json.dump({"id":"wf-ram","name":"Batch RAM","version":1,"steps":[{"op":"compress.pdf","params":{}}],"inputs":{"accept":["pdf"]},"output":{"mode":"suffix","suffix":"_nen"}}, open(sys.argv[1],"w",encoding="utf8"))' @($flowJson))

    $env:CHEF_E2E = '1'
    $env:CHEF_USER_DATA_DIR = $dataDir
    $env:CHEF_E2E_OPEN_JSON = $flowJson
    $env:CHEF_E2E_OPEN_PDFS = ($pdfs -join ';')
    try {
        $proc = Start-Process -FilePath $Exe -ArgumentList ('"' + $pdfs[0] + '"') -PassThru -RedirectStandardError $log -WindowStyle Hidden
    } finally {
        Restore-Env 'CHEF_E2E' $oldE2E
        Restore-Env 'CHEF_USER_DATA_DIR' $oldUserData
        Remove-Item Env:CHEF_E2E_OPEN_PDFS -ErrorAction SilentlyContinue
        Remove-Item Env:CHEF_E2E_OPEN_JSON -ErrorAction SilentlyContinue
    }
    WaitFor {
        if (-not (Test-Path -LiteralPath $log)) { return $false }
        $text = [string](Get-Content -LiteralPath $log -Raw -ErrorAction SilentlyContinue)
        $script:pipe = [regex]::Match($text, 'chef-native-\d+').Value
        $script:token = [regex]::Match($text, 'CHEF_DEBUG_TOKEN=([0-9a-f]+)').Groups[1].Value
        return ($script:pipe -and $script:token)
    } 'debug pipe/token' 60
    WaitFor { $s = State; return ($null -ne $s.view -and [int]$s.view.pageCount -eq 6) } 'first batch pdf loaded' 60

    Open-Command 'quy trinh' 'Tạo quy trình' 'workflow-dialog'
    ClickControl 'wf-open'
    WaitFor { return ($null -ne (Ctrl (State) 'wf-sel-0') -and $null -eq (Ctrl (State) 'wf-sel-1')) } 'compress workflow loaded'
    ClickControl 'wf-files'
    WaitFor { return ($null -ne (Ctrl (State) "wf-file-del-$($Count - 1)")) } "all $Count files listed"
    Expect "R5.69 file list shows exactly $Count files" ($null -eq (Ctrl (State) "wf-file-del-$Count")) "rows beyond $Count"
    ClickControl 'workflow-dialog-run'
    WaitFor { $j = @((State).jobs.items | Where-Object opId -eq 'workflow.run'); return ($j.Count -gt 0 -and $j[0].status -ne 'running' -and $j[0].status -ne 'queued') } 'workflow.run ended' 900
    $job = @((State).jobs.items | Where-Object opId -eq 'workflow.run')[0]
    $outs = @(Get-ChildItem -LiteralPath $work -Filter '*_nen.pdf' -ErrorAction SilentlyContinue)
    Expect "R5.69 batch of $Count finished without error" ($job.status -eq 'finished' -and -not $job.error) ($job | ConvertTo-Json -Compress)
    Expect "R5.69 every one of $Count files has its output" ($outs.Count -eq $Count) "outputs: $($outs.Count)"
    Send 'quit' | Out-Null
    [void]$proc.WaitForExit(5000)
}
catch {
    Write-Output "ERROR: $($_.Exception.Message)"
    if (Test-Path -LiteralPath $log) { Get-Content -LiteralPath $log -Raw -ErrorAction SilentlyContinue | Write-Output }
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
