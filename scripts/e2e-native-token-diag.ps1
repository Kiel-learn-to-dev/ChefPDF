#requires -Version 7.0
<#
.SYNOPSIS
  R6.06 E2E: hand-written token diagnosis dialog opened from the command palette. Runs
  sign.driverScan and sign.diagnoseToken on the real chef-core. Step statuses depend on the drivers
  and tokens of this computer, so only the shape is checked: eight steps in ladder order, the
  signing self-test never runs (no PIN), rerun works, Esc closes.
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

$work = Join-Path $env:TEMP ('chef-native-diag-' + [guid]::NewGuid().ToString('N'))
$dataDir = Join-Path $work 'userdata'
$outDir = Join-Path $work 'out'
$log = Join-Path $work 'app.log'
$samplePdf = Join-Path $work 'sample.pdf'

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

function Run-Py([string]$Script, [string[]]$PyArgs) {
    $out = & $py -c $Script @PyArgs 2>&1
    if ($LASTEXITCODE -ne 0) {
        throw "Python helper failed ($LASTEXITCODE): $($out -join "`n")"
    }
    return (($out | Out-String).Trim())
}

try {
    New-Item -ItemType Directory -Force -Path $work, $dataDir, $outDir | Out-Null

    $settingsJson = (@{
        theme = 'light'
        language = 'vi'
        defaultSaveDir = $outDir
        recentFiles = @()
        prefs = @{}
    } | ConvertTo-Json -Depth 4)
    [System.IO.File]::WriteAllText((Join-Path $dataDir 'settings.json'), $settingsJson, [System.Text.UTF8Encoding]::new($false))

    $mkSample = @'
import pikepdf, sys
pdf = pikepdf.new()
pdf.add_blank_page(page_size=(612, 792))
pdf.save(sys.argv[1])
'@
    [void](Run-Py $mkSample @($samplePdf))
    $sampleHash = (Get-FileHash -LiteralPath $samplePdf -Algorithm SHA256).Hash

    $env:CHEF_E2E = '1'
    $env:CHEF_USER_DATA_DIR = $dataDir
    try {
        $proc = Start-Process -FilePath $Exe -ArgumentList ('"' + $samplePdf + '"') -PassThru -RedirectStandardError $log -WindowStyle Hidden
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
    } 'debug pipe/token'

    WaitFor {
        $s = State
        return ($null -ne $s.view -and [int]$s.view.pageCount -eq 1)
    } 'sample.pdf loaded'

    $ladder = @('driver_found', 'driver_loads', 'token_present', 'token_initialized',
        'certificate_readable', 'certificate_validity', 'pin_state', 'signing_self_test')

    function StepIds([object]$Snap) {
        return @($Snap.controls.controls | Where-Object { $_.id -like 'diag-step-*' } | ForEach-Object { ([string]$_.id).Substring(10) })
    }

    function Wait-Diagnosis([string]$What) {
        WaitFor {
            $s = State
            $run = Ctrl $s 'diag-dialog-run'
            return ($null -ne $run -and (-not $run.disabled) -and $null -ne (Ctrl $s 'diag-overall'))
        } $What 90
    }

    $scanClock = [System.Diagnostics.Stopwatch]::StartNew()
    Open-Command 'chan doan token' 'Chẩn đoán token' 'diag-dialog'
    Expect 'R6.06 hand-written diagnosis replaces schema dialog' ($null -eq (Ctrl (State) 'op-sign.diagnoseToken')) 'schema dialog still present'
    # R6.05 tiêu chí 1: trong lúc quét driver (chạy cùng chẩn đoán lần đầu) app vẫn trả lời giao thức gỡ lỗi
    $maxLatency = 0.0
    $polls = 0
    $scanDeadline = [DateTime]::UtcNow.AddSeconds(90)
    do {
        $lat = [System.Diagnostics.Stopwatch]::StartNew()
        $s = State
        $lat.Stop()
        $polls++
        if ($lat.Elapsed.TotalSeconds -gt $maxLatency) { $maxLatency = $lat.Elapsed.TotalSeconds }
        $run = Ctrl $s 'diag-dialog-run'
        $done = ($null -ne $run -and (-not $run.disabled) -and $null -ne (Ctrl $s 'diag-overall'))
        if (-not $done) { Start-Sleep -Milliseconds 100 }
    } until ($done -or [DateTime]::UtcNow -gt $scanDeadline)
    $scanClock.Stop()
    Wait-Diagnosis 'first diagnosis finished'
    Expect 'R6.05 the app keeps answering while the driver scan runs' ($maxLatency -lt 3.0 -and $polls -ge 1) "max State latency $([math]::Round($maxLatency, 2)) s over $polls polls"
    Expect 'R6.05 the driver scan finishes within 60 s' ($scanClock.Elapsed.TotalSeconds -lt 60) "scan + diagnosis took $([math]::Round($scanClock.Elapsed.TotalSeconds, 1)) s"
    $s = State
    $ids = StepIds $s
    Expect 'R6.06 eight steps in ladder order' (($ids -join ',') -eq ($ladder -join ',')) "steps: $($ids -join ',')"
    $self = Ctrl $s 'diag-step-signing_self_test'
    Expect 'R6.06 signing self-test never runs (no PIN)' ($null -ne $self -and ([string]$self.value).StartsWith('skipped')) "value: $($self.value)"
    $first = Ctrl $s 'diag-step-driver_found'
    Expect 'R6.06 every step shows a status word' ($null -ne $first -and ([string]$first.value) -match '^(ok|warn|fail|skipped) \|') "value: $($first.value)"
    $problems = @($s.controls.controls | Where-Object { $_.id -like 'diag-step-*' -and ([string]$_.value) -match '^(warn|fail) \|' })
    $noFix = @($problems | Where-Object { ([string]$_.value) -match '\| $' })
    Expect 'R6.06 each warn/fail step has a fix' ($noFix.Count -eq 0) "no fix: $((@($noFix | ForEach-Object { $_.id })) -join ',')"
    Expect 'R6.06 driver select present' ($null -ne (Ctrl $s 'diag-driver')) 'diag-driver missing'
    $copy = Ctrl $s 'diag-copy'
    Expect 'R6.06 copy report enabled after diagnosis' ($null -ne $copy -and (-not $copy.disabled)) 'copy disabled'
    Send "screenshot $(Join-Path $env:TEMP 'chef-token-diag.bmp')" | Out-Null

    # Chọn driver cụ thể (khi máy có driver): đường tham số modulePath đến lõi thật
    $opt = $null
    ClickControl 'diag-driver'
    Start-Sleep -Milliseconds 400
    # R6.05 tiêu chí 2: máy chủ dự án có driver Viettel V6 (viettel-ca_v6.dll); ô chọn liệt kê theo "CA · mẫu"
    $driverOpts = @((State).controls.controls | Where-Object { $_.id -like 'diag-driver-opt-*' -and $_.id -ne 'diag-driver-opt-0' })
    $optNames = @($driverOpts | ForEach-Object { [string]$_.name })
    Write-Output "INFO driver options: $($optNames -join ' ; ')"
    Expect 'R6.05 scan finds a Viettel V6 driver' (@($optNames | Where-Object { $_ -match 'Viettel.*V6' }).Count -gt 0) "driver options: $($optNames -join ' ; ')"
    try {
        WaitFor { $null -ne (Ctrl (State) 'diag-driver-opt-1') } 'driver option 1' 5
        $opt = Ctrl (State) 'diag-driver-opt-1'
    } catch {
        Write-Output 'SKIP R6.06 driver choice: no driver found on this computer'
        Send 'key 27' | Out-Null
        Start-Sleep -Milliseconds 300
    }
    if ($null -ne $opt) {
        ClickControl 'diag-driver-opt-1'
        WaitFor {
            $s = State
            $run = Ctrl $s 'diag-dialog-run'
            $found = Ctrl $s 'diag-step-driver_found'
            return ($null -ne $run -and (-not $run.disabled) -and $null -ne $found -and $null -ne (Ctrl $s 'diag-overall') -and ([string](Ctrl $s 'diag-driver').value) -ne '' )
        } 'diagnosis with chosen driver' 90
        $s = State
        $found = Ctrl $s 'diag-step-driver_found'
        $sel = Ctrl $s 'diag-driver'
        Expect 'R6.06 chosen driver reaches the core' (([string]$found.value).StartsWith('ok |')) "driver_found: $($found.value); select: $($sel.name) / $($sel.value)"
        Expect 'R6.06 chosen driver stays selected' ([string]$sel.value -eq [string]$opt.name -or [string]$sel.name -eq [string]$opt.name) "select: $($sel.name) / $($sel.value), option: $($opt.name)"
    }

    ClickControl 'diag-dialog-run'
    Wait-Diagnosis 'rerun finished'
    Expect 'R6.06 rerun keeps eight steps' ((StepIds (State)).Count -eq 8) 'step count changed'

    Send 'key 27' | Out-Null
    WaitFor { return ($null -eq (Ctrl (State) 'diag-dialog')) } 'diagnosis dialog closed with Esc'
    Expect 'R6.06 sample file bytes untouched' ((Get-FileHash -LiteralPath $samplePdf -Algorithm SHA256).Hash -eq $sampleHash) 'sample changed'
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
