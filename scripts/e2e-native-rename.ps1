#requires -Version 7.0
<#
.SYNOPSIS
  R5.66 E2E: batch rename through the real core: the preview changes nothing on disk, apply renames (a colliding
  target gets a suffix and the existing file is untouched), and "Hoàn tác đổi tên" restores every name.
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

$work = Join-Path $env:TEMP ('chef-native-rename-' + [guid]::NewGuid().ToString('N'))
$dataDir = Join-Path $work 'userdata'
$outDir = Join-Path $work 'out'
$log = Join-Path $work 'app.log'
$fileA = Join-Path $work 'a.pdf'
$fileB = Join-Path $work 'b.pdf'
$hostPdf = Join-Path $work 'host.pdf'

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


function Field-Value([string]$Id) { return [string](Ctrl (State) $Id).value }
function Type-Field([string]$Id, [string]$Text) {
    ClickControl $Id
    Send 'key 35' | Out-Null
    $len = (Field-Value $Id).Length
    for ($i = 0; $i -lt $len + 2; $i++) { Send 'key 8' | Out-Null }
    Start-Sleep -Milliseconds 150
    Send "char $Text" | Out-Null
    WaitFor { (Field-Value $Id) -eq $Text } "type '$Text' into $Id" 8
}
function Open-Op([string]$Query, [string]$OpId, [string]$DialogId) {
    Send 'action openpalette' | Out-Null
    WaitFor { $s = State; return ($s.palette.open -and $s.palette.query -eq '') } "palette open for $OpId"
    Send "char $Query" | Out-Null
    WaitFor { $s = State; return ($s.palette.query -eq $Query -and @($s.palette.results | ? id -eq $OpId).Count -gt 0) } "palette result $OpId"
    $s = State
    $want = [array]::IndexOf(@($s.palette.results | % { $_.id }), $OpId)
    for ($k = [int]$s.palette.selected; $k -lt $want; $k++) { Send 'key 40' | Out-Null; Start-Sleep -Milliseconds 80 }
    WaitFor { (State).palette.selected -eq $want } "selected $OpId"
    Send 'action submit' | Out-Null
    WaitFor { $null -ne (Ctrl (State) $DialogId) } "dialog '$DialogId' open"
}
function Revision-File() {
    $metaFile = Get-ChildItem -LiteralPath (Join-Path $dataDir 'sessions') -Filter 'meta.json' -Recurse | Select-Object -First 1
    $meta = Get-Content -LiteralPath $metaFile.FullName -Raw | ConvertFrom-Json
    return (Join-Path $metaFile.DirectoryName ('rev-{0:D4}.pdf' -f [int]$meta.revision))
}
$script:dlg = ''
function Ensure-Visible([string]$Id) {
    for ($i = 0; $i -lt 20; $i++) {
        $st = State
        $scale = [double]$st.controls.scale
        $c = Ctrl $st $Id
        $d = Ctrl $st $script:dlg
        if ($null -eq $c -or $null -eq $c.bounds -or $null -eq $d) { throw "no bounds for $Id" }
        $top = [double]$d.bounds[1] + 90
        $bottom = [double]$d.bounds[1] + [double]$d.bounds[3] - 60
        $cTop = [double]$c.bounds[1]; $cBottom = $cTop + [double]$c.bounds[3]
        if ($cTop -ge $top -and $cBottom -le $bottom) { return }
        $cx = [int](([double]$d.bounds[0] + [double]$d.bounds[2] / 2) * $scale)
        $cy = [int](([double]$d.bounds[1] + [double]$d.bounds[3] / 2) * $scale)
        $dir = if ($cTop -lt $top) { 200 } else { -200 }
        Send "scroll $cx $cy $dir" | Out-Null
        Start-Sleep -Milliseconds 200
    }
    throw "could not scroll $Id into view"
}
function Start-App([string]$Pdfs) {
    $env:CHEF_E2E = '1'
    $env:CHEF_USER_DATA_DIR = $dataDir
    $env:CHEF_E2E_OPEN_PDFS = $Pdfs
    $script:pipe = $null; $script:token = $null
    $script:log = Join-Path $work ("app-" + [guid]::NewGuid().ToString('N') + ".log")
    try {
        $script:proc = Start-Process -FilePath $Exe -ArgumentList ('"' + $hostPdf + '"') -PassThru -RedirectStandardError $script:log -WindowStyle Hidden
    } finally {
        Restore-Env 'CHEF_E2E' $oldE2E
        Restore-Env 'CHEF_USER_DATA_DIR' $oldUserData
        Remove-Item Env:CHEF_E2E_OPEN_PDFS -ErrorAction SilentlyContinue
    }
    WaitFor {
        if (-not (Test-Path -LiteralPath $script:log)) { return $false }
        $text = [string](Get-Content -LiteralPath $script:log -Raw -ErrorAction SilentlyContinue)
        $script:pipe = [regex]::Match($text, 'chef-native-\d+').Value
        $script:token = [regex]::Match($text, 'CHEF_DEBUG_TOKEN=([0-9a-f]+)').Groups[1].Value
        return ($script:pipe -and $script:token)
    } 'debug pipe/token'
    WaitFor { $s = State; return ($null -ne $s.view -and [int]$s.view.pageCount -ge 1) } 'host document loaded'
    Start-Sleep -Milliseconds 400
}
function Stop-App() {
    if ($script:proc -and -not $script:proc.HasExited) {
        try { Send 'quit' | Out-Null } catch {}
        if (-not $script:proc.WaitForExit(5000)) { $script:proc.Kill() }
    }
}

$inDir = Join-Path $work 'in'
function Names() { return @((Get-ChildItem -LiteralPath $inDir -File | ForEach-Object { $_.Name }) | Sort-Object) }
function Run-Naming([string]$Query, [string]$OpId, [string]$Def, [string]$Pdfs, [bool]$Undo) {
    Start-App $Pdfs
    $script:dlg = "op-$OpId"
    Open-Op $Query $OpId "op-$OpId"
    ClickControl 'NamedInteger("op-browse", 0)'
    WaitFor { $null -ne (Ctrl (State) 'schema-file-remove-files-2') } 'three files listed'
    Ensure-Visible "schema-$Def-template"; Type-Field "schema-$Def-template" 'HS-{seq:2}'
    ClickControl "op-$OpId-run"
    WaitFor { $null -ne (Ctrl (State) "op-$OpId-result") } "$OpId finished" 90
    $script:items = [string](Ctrl (State) "op-$OpId-result-items").value
    Write-Host "INFO $OpId items: $script:items"
    if ($Undo) {
        $script:namesAfterApply = Names
        $script:hashAfterApply = (Get-FileHash -LiteralPath (Join-Path $inDir 'HS-02.pdf') -Algorithm SHA256).Hash
        Expect 'R5.66 (2) the undo button is offered after apply' ($null -ne (Ctrl (State) 'op-rename-undo')) 'no op-rename-undo'
        ClickControl 'op-rename-undo'
        WaitFor { [string](Ctrl (State) "op-$OpId-result").name -eq 'Đã hoàn tác' } 'undo finished' 60
        $script:undoItems = [string](Ctrl (State) "op-$OpId-result-items").value
        Write-Host "INFO undo items: $script:undoItems"
        Expect 'R5.66 (2) after the undo the button is gone' ($null -eq (Ctrl (State) 'op-rename-undo')) 'button still there'
    }
    Stop-App
}

try {
    New-Item -ItemType Directory -Force -Path $work, $dataDir, $outDir, $inDir | Out-Null
    $settingsJson = (@{ theme = 'light'; language = 'vi'; defaultSaveDir = $outDir; recentFiles = @(); prefs = @{} } | ConvertTo-Json -Depth 4)
    [System.IO.File]::WriteAllText((Join-Path $dataDir 'settings.json'), $settingsJson, [System.Text.UTF8Encoding]::new($false))
    [void](Run-Py @'
import pikepdf, sys, os
d = sys.argv[1]
for name in ("a", "b", "c", "HS-02"):
    pdf = pikepdf.new()
    pdf.add_blank_page(page_size=(612, 792))
    pdf.docinfo["/Title"] = "file " + name
    pdf.save(os.path.join(d, name + ".pdf"))
'@ @($inDir))
    Copy-Item -LiteralPath (Join-Path $inDir 'a.pdf') -Destination $hostPdf
    $a = Join-Path $inDir 'a.pdf'; $b = Join-Path $inDir 'b.pdf'; $c = Join-Path $inDir 'c.pdf'
    $guard = Join-Path $inDir 'HS-02.pdf'
    $guardHash = (Get-FileHash -LiteralPath $guard -Algorithm SHA256).Hash
    $original = Names
    Write-Host "INFO start: $($original -join ', ')"

    # 1. Preview: lists the new names, changes nothing.
    Run-Naming 'xem truoc ten' 'naming.preview' 'NamingPreviewParams' "$a;$b;$c" $false
    Expect 'R5.66 (1) the preview lists the three new names, the colliding one with a suffix' (($script:items -match 'a\.pdf → HS-01\.pdf') -and ($script:items -match 'b\.pdf → HS-02 \(2\)\.pdf') -and ($script:items -match 'c\.pdf → HS-03\.pdf')) "items=$script:items"
    Expect 'R5.66 (1) the preview changes nothing on disk' ((($original -join '|') -eq ((Names) -join '|')) -and ((Get-FileHash -LiteralPath $guard -Algorithm SHA256).Hash -eq $guardHash)) "now: $((Names) -join ', ')"

    # 2. Apply, then undo from the result.
    Run-Naming 'doi ten file' 'naming.apply' 'NamingApplyParams' "$a;$b;$c" $true
    $want = @('HS-01.pdf', 'HS-02 (2).pdf', 'HS-02.pdf', 'HS-03.pdf') | Sort-Object
    Expect 'R5.66 apply renamed the three files; the originals are gone' ((($script:namesAfterApply -join '|') -eq ($want -join '|'))) "after apply: $($script:namesAfterApply -join ', ')"
    Expect 'R5.66 (3) the existing HS-02.pdf was not overwritten (same bytes)' ($script:hashAfterApply -eq $guardHash) 'HS-02.pdf changed'
    Expect 'R5.66 (2) the undo restores every original name and removes the new ones' ((($original -join '|') -eq ((Names) -join '|'))) "after undo: $((Names) -join ', ')"
    Expect 'R5.66 (3) the existing file is still untouched after the undo' ((Get-FileHash -LiteralPath $guard -Algorithm SHA256).Hash -eq $guardHash) 'HS-02.pdf changed by undo'
    Expect 'R5.66 (2) the undo result lists the reverse renames' (($script:undoItems -match 'HS-01\.pdf → a\.pdf') -and ($script:undoItems -match 'HS-02 \(2\)\.pdf → b\.pdf') -and ($script:undoItems -match 'HS-03\.pdf → c\.pdf')) "undo=$script:undoItems"
}
catch {
    Write-Output "ERROR: $($_.Exception.Message)"
    Write-Output "STACK: $($_.ScriptStackTrace)"
    if ($script:log -and (Test-Path -LiteralPath $script:log)) { Write-Output "=== APP LOG ==="; Get-Content -LiteralPath $script:log -Raw | Write-Output }
    throw
}
finally {
    Restore-Env 'CHEF_E2E' $oldE2E
    Restore-Env 'CHEF_USER_DATA_DIR' $oldUserData
    Stop-App
    if (Test-Path -LiteralPath $work) { Remove-Item -LiteralPath $work -Recurse -Force -ErrorAction SilentlyContinue }
}

Write-Output "FAILS: $script:fails"
if ($script:fails -gt 0) { exit 1 }
exit 0
