#requires -Version 7.0
<#
.SYNOPSIS
  Peak working set (native + core) while merging and splitting a ~300 MB PDF (R5.10). Needs %TEMP%\chef-perfig300.pdf (scripts/gen-perf-large-fixture.py)
  executed against real chef-core.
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

$work = Join-Path $env:TEMP ('chef-native-memmergesplit-' + [guid]::NewGuid().ToString('N'))
$dataDir = Join-Path $work 'userdata'
$outDir = Join-Path $work 'out'
$log = Join-Path $work 'app.log'
$samplePdf = Join-Path $env:TEMP 'chef-perf\big300.pdf'
$extractedTxt = Join-Path $work 'sample.txt'
$imgA = Join-Path $work 'a.png'
$imgB = Join-Path $work 'b.png'
$outPdf = Join-Path $work 'images-out.pdf'
$oldOpenImages = $env:CHEF_E2E_OPEN_IMAGES
$oldSavePdf = $env:CHEF_E2E_SAVE_PDF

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
    if (-not (Test-Path -LiteralPath $samplePdf)) { throw "fixture missing: $samplePdf" }
    New-Item -ItemType Directory -Force -Path $work, $dataDir, $outDir | Out-Null
    $settingsJson = (@{ theme = 'light'; language = 'vi'; defaultSaveDir = $outDir; recentFiles = @(); prefs = @{} } | ConvertTo-Json -Depth 4)
    [System.IO.File]::WriteAllText((Join-Path $dataDir 'settings.json'), $settingsJson, [System.Text.UTF8Encoding]::new($false))
    $env:CHEF_E2E = '1'
    $env:CHEF_USER_DATA_DIR = $dataDir
    $env:CHEF_E2E_OPEN_PDFS = $samplePdf
    $env:CHEF_E2E_SAVE_PDF = (Join-Path $outDir 'merged.pdf')
    try {
        $proc = Start-Process -FilePath $Exe -ArgumentList ('"' + $samplePdf + '"') -PassThru -RedirectStandardError $log -WindowStyle Hidden
    } finally {
        Restore-Env 'CHEF_E2E' $oldE2E
        Restore-Env 'CHEF_USER_DATA_DIR' $oldUserData
        Remove-Item Env:CHEF_E2E_OPEN_PDFS -ErrorAction SilentlyContinue
        Remove-Item Env:CHEF_E2E_SAVE_PDF -ErrorAction SilentlyContinue
    }
    WaitFor {
        if (-not (Test-Path -LiteralPath $log)) { return $false }
        $text = [string](Get-Content -LiteralPath $log -Raw -ErrorAction SilentlyContinue)
        $script:pipe = [regex]::Match($text, 'chef-native-\d+').Value
        $script:token = [regex]::Match($text, 'CHEF_DEBUG_TOKEN=([0-9a-f]+)').Groups[1].Value
        return ($script:pipe -and $script:token)
    } 'debug pipe/token'
    WaitFor { $s = State; return ($null -ne $s.view -and [int]$s.view.pageCount -ge 1) } 'big300 loaded' 120

    function Tree-MB() {
        $all = @(Get-CimInstance Win32_Process | Select-Object ProcessId, ParentProcessId, WorkingSetSize)
        $set = [System.Collections.Generic.HashSet[int]]::new(); [void]$set.Add($proc.Id)
        do { $ch = $false; foreach ($r in $all) { if ($set.Contains([int]$r.ParentProcessId) -and $set.Add([int]$r.ProcessId)) { $ch = $true } } } while ($ch)
        $sum = 0; foreach ($r in $all) { if ($set.Contains([int]$r.ProcessId)) { $sum += [double]$r.WorkingSetSize } }
        return [math]::Round($sum / 1MB, 1)
    }
    function Measure-Run([string]$What, [string]$DoneId) {
        $peak = Tree-MB
        $deadline = [DateTime]::UtcNow.AddSeconds(300)
        while ([DateTime]::UtcNow -lt $deadline) {
            $mb = Tree-MB; if ($mb -gt $peak) { $peak = $mb }
            if ($null -ne (Ctrl (State) $DoneId)) { break }
            Start-Sleep -Milliseconds 250
        }
        for ($i = 0; $i -lt 4; $i++) { $mb = Tree-MB; if ($mb -gt $peak) { $peak = $mb }; Start-Sleep -Milliseconds 250 }
        Write-Host ("MEM {0}: start {1} MB, peak {2} MB" -f $What, $script:base, $peak)
        return $peak
    }
    $script:base = Tree-MB
    Write-Output "MEM opened big300 (~300 MB file): $($script:base) MB"

    # tách (mặc định: một nửa mỗi file)
    Send 'action opensplit' | Out-Null
    WaitFor { $null -ne (Ctrl (State) 'split-dialog') } 'split open'
    ClickControl 'split-dialog-run'
    $p1 = Measure-Run 'split' 'split-dialog-result'
    Expect 'R5.10 split finished' ($null -ne (Ctrl (State) 'split-dialog-result')) 'no result'
    ClickControl 'split-dialog-close'
    WaitFor { $null -eq (Ctrl (State) 'split-dialog') } 'split closed'

    # ghép với chính file (thêm 1 file nữa)
    Send 'action openmerge' | Out-Null
    WaitFor { $null -ne (Ctrl (State) 'merge-dialog') } 'merge open'
    ClickControl 'merge-add'
    WaitFor { $r = Ctrl (State) 'merge-dialog-run'; return ($null -ne $r -and -not $r.disabled) } 'merge run enabled' 120
    ClickControl 'merge-dialog-run'
    $p2 = Measure-Run 'merge (2 x 300 MB)' 'merge-dialog-result'
    Expect 'R5.10 merge finished' ($null -ne (Ctrl (State) 'merge-dialog-result')) 'no result'
    $out = Join-Path $outDir 'merged.pdf'
    Expect 'R5.10 merged.pdf written' (Test-Path -LiteralPath $out) 'missing'
    Send 'quit' | Out-Null
    [void]$proc.WaitForExit(5000)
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
