#requires -Version 7.0
<#
.SYNOPSIS
  Native RAM scenario for checkpoint R5.28: convert.pdfToImages over a large image PDF (about 305 MB, 31 pages)
  against real chef-core. Run it under scripts/measure-native-ram.ps1 to get the peak memory.
.DESCRIPTION
  Windows only. Fixture: core/.venv/Scripts/python.exe scripts/gen-perf-large-fixture.py F:\ChefPDF-perf\big305.pdf
  (keep it outside %TEMP%). The script checks that every page produced one image, so a figure is only reported
  for a conversion that really happened.
#>
[CmdletBinding()]
param([string]$Exe, [string]$Pdf = 'F:\ChefPDF-perf\big305.pdf', [string]$Pages = '1-31', [int]$ExpectedImages = 31)

$ErrorActionPreference = 'Stop'
$repo = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
if (-not $Exe) { $Exe = Join-Path $repo 'apps\native\target\debug\chef-app.exe' }
if (-not (Test-Path -LiteralPath $Exe)) { throw "chef-app.exe not found: $Exe" }
if (-not (Test-Path -LiteralPath $Pdf)) { throw "fixture not found: $Pdf (see scripts/gen-perf-large-fixture.py)" }

$work = Join-Path $env:TEMP ('chef-native-ram-pdf2img-' + [guid]::NewGuid().ToString('N'))
$dataDir = Join-Path $work 'userdata'
$outDir = Join-Path $work 'out'
$log = Join-Path $work 'app.log'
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


try {
    New-Item -ItemType Directory -Force -Path $work, $dataDir, $outDir | Out-Null
    $settingsJson = (@{ theme = 'light'; language = 'vi'; defaultSaveDir = $outDir; recentFiles = @(); prefs = @{} } | ConvertTo-Json -Depth 4)
    [System.IO.File]::WriteAllText((Join-Path $dataDir 'settings.json'), $settingsJson, [System.Text.UTF8Encoding]::new($false))
    $env:CHEF_E2E = '1'
    $env:CHEF_USER_DATA_DIR = $dataDir
    try {
        $proc = Start-Process -FilePath $Exe -ArgumentList ('"' + $Pdf + '"') -PassThru -RedirectStandardError $log -WindowStyle Hidden
    } finally {
        Restore-Env 'CHEF_E2E' $oldE2E
        Restore-Env 'CHEF_USER_DATA_DIR' $oldUserData
    }
    WaitFor {
        if (-not (Test-Path -LiteralPath $log)) { return $false }
        $text = [string](Get-Content -LiteralPath $log -Raw -ErrorAction SilentlyContinue)
        $script:pipe = [regex]::Match($text, 'chef-native-\d+').Value
        $script:token = [regex]::Match($text, 'CHEF_DEBUG_TOKEN=([0-9a-f]+)').Groups[1].Value
        return ($script:pipe -and $script:token)
    } 'debug pipe/token' 60
    WaitFor { $s = State; return ($null -ne $s.view -and [int]$s.view.pageCount -eq $ExpectedImages) } 'large pdf loaded' 120

    Send 'action openpalette' | Out-Null
    WaitFor { $s = State; return ($s.palette.open -and $s.palette.query -eq '') } 'palette open'
    Send 'char pdf to image' | Out-Null
    WaitFor { $s = State; return ($s.palette.query -eq 'pdf to image' -and @($s.palette.results | ? id -eq 'convert.pdfToImages').Count -gt 0) } 'palette result'
    $s = State
    $want = [array]::IndexOf(@($s.palette.results | % { $_.id }), 'convert.pdfToImages')
    for ($k = [int]$s.palette.selected; $k -lt $want; $k++) { Send 'key 40' | Out-Null; Start-Sleep -Milliseconds 80 }
    WaitFor { (State).palette.selected -eq $want } 'selected pdfToImages'
    Send 'action submit' | Out-Null
    WaitFor { $null -ne (Ctrl (State) 'op-convert.pdfToImages') } 'dialog open'
    for ($try = 0; $try -lt 4; $try++) {
        ClickControl 'schema-ConvertPdfToImagesParams-pages'
        Start-Sleep -Milliseconds 400
        Send 'action selectall' | Out-Null
        Start-Sleep -Milliseconds 200
        Send "char $Pages" | Out-Null
        Start-Sleep -Milliseconds 200
        if ([string](Ctrl (State) 'schema-ConvertPdfToImagesParams-pages').value -eq $Pages) { break }
    }
    ClickControl 'op-convert.pdfToImages-run'
    WaitFor {
        $s = State
        return ($null -eq (Ctrl $s 'op-convert.pdfToImages')) -or ($null -ne (Ctrl $s 'op-convert.pdfToImages-result'))
    } 'conversion finished' 600
    $imgs = @(Get-ChildItem -LiteralPath $outDir -Recurse -Include '*.png', '*.jpg' -ErrorAction SilentlyContinue)
    Expect "R5.28 $ExpectedImages pages of the $([math]::Round((Get-Item -LiteralPath $Pdf).Length / 1MB)) MB file became images" ($imgs.Count -eq $ExpectedImages) "got $($imgs.Count)"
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
