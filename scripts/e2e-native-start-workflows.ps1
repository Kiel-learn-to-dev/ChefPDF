#requires -Version 7.0
<#
.SYNOPSIS
  Windows E2E for R5.68: drop PDFs onto a sample workflow tile on the Start screen.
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

$work = Join-Path $env:TEMP ('chef-native-startwf-' + [guid]::NewGuid().ToString('N'))
$dataDir = Join-Path $work 'userdata'
$outDir = Join-Path $work 'out'
$log = Join-Path $work 'app.log'
$samplePdf = Join-Path $work 'sample.pdf'
$extractedTxt = Join-Path $work 'sample.txt'
$flowJson = Join-Path $work 'flow.json'
$compressedPdf = Join-Path $work 'sample-nen.pdf'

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
    New-Item -ItemType Directory -Force -Path $work, $dataDir | Out-Null
    $settingsJson = (@{ theme = 'light'; language = 'vi'; defaultSaveDir = $work; recentFiles = @(); prefs = @{} } | ConvertTo-Json -Depth 4)
    [System.IO.File]::WriteAllText((Join-Path $dataDir 'settings.json'), $settingsJson, [System.Text.UTF8Encoding]::new($false))

    $mkSample = @'
import pikepdf, sys
pdf = pikepdf.new()
pdf.add_blank_page(page_size=(612, 792))
pdf.save(sys.argv[1])
'@
    $a = Join-Path $work 'a.pdf'; $b = Join-Path $work 'b.pdf'; $c = Join-Path $work 'c.pdf'; $bad = Join-Path $work 'note.txt'
    foreach ($f in @($a, $b, $c)) { [void](Run-Py $mkSample @($f)) }
    Set-Content -LiteralPath $bad -Value 'x'

    $env:CHEF_E2E = '1'
    $env:CHEF_USER_DATA_DIR = $dataDir
    try {
        $proc = Start-Process -FilePath $Exe -PassThru -RedirectStandardError $log -WindowStyle Hidden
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

    WaitFor { $w = (Send 'startworkflows') | ConvertFrom-Json; return (@($w.names).Count -ge 1) } 'sample workflows on Start screen'
    $names = @(((Send 'startworkflows') | ConvertFrom-Json).names)
    Expect 'R5.68 start screen lists sample workflows' ($names.Count -ge 1) "names=$($names -join ',')"

    # merge workflow with a single file asks for more files
    Send "workflowdrop 0 $a" | Out-Null
    WaitFor { $w = (Send 'startworkflows') | ConvertFrom-Json; return ((-not $w.running) -and $w.message -match '2 file') } 'merge needs more files'
    Expect 'R5.68 merge workflow with one file asks for more' $true ''

    # (1) one file runs the workflow
    Send "workflowdrop 4 $a" | Out-Null
    WaitFor { $w = (Send 'startworkflows') | ConvertFrom-Json; return ((-not $w.running) -and $w.message -match 'xong') } 'single drop finished' 90
    $w = (Send 'startworkflows') | ConvertFrom-Json
    $outs = @(Get-ChildItem -LiteralPath $work -Filter 'a_word*' -ErrorAction SilentlyContinue)
    Expect 'R5.68 one dropped file runs the workflow' ($outs.Count -ge 1 -and $w.message -match 'xong 1') "message=$($w.message) outputs=$($outs.Count)"

    # (2) several files run as one batch; the non-PDF is rejected without stopping the rest
    Send "workflowdrop 4 $b|$c|$bad" | Out-Null
    WaitFor { $w = (Send 'startworkflows') | ConvertFrom-Json; return ((-not $w.running) -and $w.message -match 'xong 2') } 'batch drop finished' 90
    $w = (Send 'startworkflows') | ConvertFrom-Json
    $bo = @(Get-ChildItem -LiteralPath $work -Filter 'b_word*'; Get-ChildItem -LiteralPath $work -Filter 'c_word*')
    Expect 'R5.68 several dropped files run one batch' ($bo.Count -ge 2) "message=$($w.message) outputs=$($bo.Count)"

    # only a non-PDF: nothing runs and the reason is shown
    Send "workflowdrop 4 $bad" | Out-Null
    WaitFor { $w = (Send 'startworkflows') | ConvertFrom-Json; return ($w.message -match 'PDF') } 'non-PDF reported'
    Expect 'R5.68 non-PDF drop is rejected' $true ''
}
catch {
    Write-Output "ERROR: $($_.Exception.Message)"
    Write-Output "STACK: $($_.ScriptStackTrace)"
    if ($proc) {
        Write-Output "PROC exited=$($proc.HasExited)"
        try { Write-Output ("STARTWF: " + (Send "startworkflows")) } catch {}
        try { Write-Output ("JOBS: " + ((State).jobs | ConvertTo-Json -Compress -Depth 5)) } catch {}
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
