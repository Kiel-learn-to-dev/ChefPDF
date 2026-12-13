#requires -Version 7.0
<#
.SYNOPSIS
  Windows E2E for the manual update check in Settings > About (R9.08): newer / up to date / no release /
  unreadable answer / network failure, with a local file standing in for the GitHub release list.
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

$work = Join-Path $env:TEMP ('chef-native-updcheck-' + [guid]::NewGuid().ToString('N'))
$dataDir = Join-Path $work 'userdata'
$outDir = Join-Path $work 'out'
$log = Join-Path $work 'app.log'
$releases = Join-Path $work 'releases.json'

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
function Ensure-Visible([string]$Id) {
    for ($i = 0; $i -lt 20; $i++) {
        $st = State
        $scale = [double]$st.controls.scale
        $c = Ctrl $st $Id
        $d = Ctrl $st 'settings'
        if ($null -eq $c -or $null -eq $c.bounds -or $null -eq $d) { throw "no bounds for $Id" }
        $top = [double]$d.bounds[1] + 80
        $bottom = [double]$d.bounds[1] + [double]$d.bounds[3] - 55
        $cTop = [double]$c.bounds[1]; $cBottom = $cTop + [double]$c.bounds[3]
        if ($cTop -ge $top -and $cBottom -le $bottom) { return }
        $cx = [int](([double]$d.bounds[0] + [double]$d.bounds[2] / 2) * $scale)
        $cy = [int](([double]$d.bounds[1] + [double]$d.bounds[3] / 2) * $scale)
        $dir = if ($cTop -lt $top) { 200 } else { -200 }
        Send "scroll $cx $cy $dir" | Out-Null
        Start-Sleep -Milliseconds 200
    }
    $st = State; $c = Ctrl $st $Id; $d = Ctrl $st 'settings'
    throw "could not scroll $Id into view: control=$($c.bounds -join ',') dialog=$($d.bounds -join ',') scale=$($st.controls.scale)"
}
function Status-Text() { $c = Ctrl (State) 'about-update-status'; if ($null -eq $c) { return '' } else { return [string]$c.value } }
# Ghi danh sách release giả, bấm "Kiểm tra bản mới", chờ kết quả MỚI (khác kết quả trước) rồi trả về chữ.
function Check-With([AllowNull()][string]$Json) {
    if ($null -eq $Json) { Remove-Item -LiteralPath $releases -Force -ErrorAction SilentlyContinue }
    else { [System.IO.File]::WriteAllText($releases, $Json, [System.Text.UTF8Encoding]::new($false)) }
    $prev = Status-Text
    Ensure-Visible 'about-check-update'
    ClickControl 'about-check-update'
    WaitFor { $t = Status-Text; return ($t.Length -gt 0 -and $t -ne $prev) } 'a new update-check result' 40
    return (Status-Text)
}

function Start-App([string]$Url) {
    $env:CHEF_E2E = '1'
    $env:CHEF_USER_DATA_DIR = $dataDir
    $env:CHEF_E2E_RELEASES_URL = $Url
    $script:pipe = $null; $script:token = $null
    $script:log = Join-Path $work ("app-" + [guid]::NewGuid().ToString('N') + ".log")
    try {
        $script:proc = Start-Process -FilePath $Exe -PassThru -RedirectStandardError $script:log -WindowStyle Hidden
    } finally {
        Restore-Env 'CHEF_E2E' $oldE2E
        Restore-Env 'CHEF_USER_DATA_DIR' $oldUserData
        Remove-Item Env:CHEF_E2E_RELEASES_URL -ErrorAction SilentlyContinue
    }
    WaitFor {
        if (-not (Test-Path -LiteralPath $script:log)) { return $false }
        $text = [string](Get-Content -LiteralPath $script:log -Raw -ErrorAction SilentlyContinue)
        $script:pipe = [regex]::Match($text, 'chef-native-\d+').Value
        $script:token = [regex]::Match($text, 'CHEF_DEBUG_TOKEN=([0-9a-f]+)').Groups[1].Value
        return ($script:pipe -and $script:token)
    } 'debug pipe/token'
    Start-Sleep -Milliseconds 800
    Send 'action opensettings' | Out-Null
    WaitFor { $null -ne (Ctrl (State) 'settings') } 'settings dialog open'
}
function Stop-App() {
    if ($script:proc -and -not $script:proc.HasExited) {
        try { Send 'quit' | Out-Null } catch {}
        if (-not $script:proc.WaitForExit(5000)) { $script:proc.Kill() }
    }
}

try {
    New-Item -ItemType Directory -Force -Path $work, $dataDir, $outDir | Out-Null
    $settingsJson = (@{ theme = 'light'; language = 'vi'; defaultSaveDir = $outDir; recentFiles = @(); prefs = @{} } | ConvertTo-Json -Depth 4)
    [System.IO.File]::WriteAllText((Join-Path $dataDir 'settings.json'), $settingsJson, [System.Text.UTF8Encoding]::new($false))

    Start-App ('file:///' + ($releases -replace '\\', '/'))

    # 1. Có bản mới
    $t = Check-With '[{"tag_name":"v9.9.9","html_url":"https://example.test/r999","prerelease":false,"draft":false},{"tag_name":"v9.9.10-beta.1","html_url":"https://example.test/beta","prerelease":true,"draft":false}]'
    Write-Output "INFO newer: $t"
    Expect 'R9.08 a newer release is reported with its version (the pre-release is ignored)' ($t -eq 'Có bản mới 9.9.9.') "status=$t"
    Expect 'R9.08 a newer release offers the download page button' ($null -ne (Ctrl (State) 'about-open-release')) 'no about-open-release'

    # 2. Đã mới nhất (cùng phiên bản của app)
    $t = Check-With '[{"tag_name":"v1.4.0","html_url":"https://example.test/r140","prerelease":false,"draft":false},{"tag_name":"v1.3.0","html_url":"https://example.test/r130","prerelease":false,"draft":false}]'
    Write-Output "INFO current: $t"
    Expect 'R9.08 the same version is reported as up to date' ($t -match '^Bạn đang dùng bản mới nhất \(1\.4\.0\)\.$') "status=$t"
    Expect 'R9.08 no download button when up to date' ($null -eq (Ctrl (State) 'about-open-release')) 'about-open-release still shown'

    # 3. Chưa có bản phát hành
    $t = Check-With '[]'
    Write-Output "INFO none: $t"
    Expect 'R9.08 an empty release list says there is nothing to compare' ($t -eq 'Chưa có bản phát hành nào để so sánh.') "status=$t"

    # 4. Phản hồi không đọc được
    $t = Check-With 'this is not json'
    Write-Output "INFO garbage: $t"
    Expect 'R9.08 an unreadable answer is reported, not shown as a version' ($t -like 'Không kiểm tra được: phản hồi không đọc được*') "status=$t"

    # 5. Mất mạng: khởi động lại với địa chỉ trỏ vào cổng đóng, curl báo không kết nối được
    Stop-App
    Start-App 'http://127.0.0.1:9/releases'
    $t = Check-With '[]'
    Write-Output "INFO offline: $t"
    Expect 'R9.08 a failed connection is reported in Vietnamese with the curl reason' (($t -like 'Không kiểm tra được: *') -and ($t -match '(?i)connect|kết nối')) "status=$t"
    Expect 'R9.08 the app is still running and the dialog still open after the failure' ((-not $script:proc.HasExited) -and ($null -ne (Ctrl (State) 'settings'))) 'app or dialog gone'
    Expect 'R9.08 the button is enabled again after the failed check' (-not [bool](Ctrl (State) 'about-check-update').disabled) 'button stays disabled'

    # Tiêu chí 2: không có token trong cài đặt đã lưu
    $saved = Get-Content -LiteralPath (Join-Path $dataDir 'settings.json') -Raw
    Expect 'R9.08 no GitHub token is stored in settings.json' ($saved -notmatch '(?i)token|ghp_|github_pat') 'token-like text in settings'
}
catch {
    Write-Output "ERROR: $($_.Exception.Message)"
    $script:fails++
}
finally {
    Stop-App
    Start-Sleep -Milliseconds 300
    Remove-Item -LiteralPath $work -Recurse -Force -ErrorAction SilentlyContinue
}
if ($script:fails -gt 0) { Write-Output "FAILS: $script:fails"; exit 1 }
Write-Output 'ALL PASS'
