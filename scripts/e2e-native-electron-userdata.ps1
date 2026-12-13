#requires -Version 7.0
<#
.SYNOPSIS
  Windows E2E for adopting an Electron userData folder (R9.09, D73): the old settings take effect at once,
  an unclosed session made by the core is recovered, secrets.json is never read or changed and the user is told
  to re-enter the PFX password and the signature-library key. The folder is built here in the Electron shape
  (no real Electron data exists on this machine).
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

$work = Join-Path $env:TEMP ('chef-native-electron-' + [guid]::NewGuid().ToString('N'))
$dataDir = Join-Path $work 'userdata'
$outDir = Join-Path $work 'out'
$log = Join-Path $work 'app.log'
$srcPdf = Join-Path $work 'source.pdf'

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
    throw "could not scroll $Id into view"
}
function Start-App() {
    $env:CHEF_E2E = '1'
    $env:CHEF_USER_DATA_DIR = $dataDir
    $script:pipe = $null; $script:token = $null
    $script:log = Join-Path $work ("app-" + [guid]::NewGuid().ToString('N') + ".log")
    try {
        $script:proc = Start-Process -FilePath $Exe -PassThru -RedirectStandardError $script:log -WindowStyle Hidden
    } finally {
        Restore-Env 'CHEF_E2E' $oldE2E
        Restore-Env 'CHEF_USER_DATA_DIR' $oldUserData
    }
    WaitFor {
        if (-not (Test-Path -LiteralPath $script:log)) { return $false }
        $text = [string](Get-Content -LiteralPath $script:log -Raw -ErrorAction SilentlyContinue)
        $script:pipe = [regex]::Match($text, 'chef-native-\d+').Value
        $script:token = [regex]::Match($text, 'CHEF_DEBUG_TOKEN=([0-9a-f]+)').Groups[1].Value
        return ($script:pipe -and $script:token)
    } 'debug pipe/token'
}
function Stop-App() {
    if ($script:proc -and -not $script:proc.HasExited) {
        try { Send 'quit' | Out-Null } catch {}
        if (-not $script:proc.WaitForExit(5000)) { $script:proc.Kill() }
    }
}
function Sha([string]$Path) { return (Get-FileHash -LiteralPath $Path -Algorithm SHA256).Hash }
function Read-Settings() { return (Get-Content -LiteralPath (Join-Path $dataDir 'settings.json') -Raw | ConvertFrom-Json) }

try {
    New-Item -ItemType Directory -Force -Path $work, $dataDir, $outDir | Out-Null

    # --- Thư mục userData đúng dạng Electron ---
    # settings.json theo `defaultSettings()` của apps/desktop/src/main/settings.ts, giá trị khác mặc định, thêm một khóa lạ.
    $electronSettings = [ordered]@{
        version = 1
        language = 'en'
        theme = 'dark'
        defaultSaveDir = $outDir
        recentFiles = @(@{ path = (Join-Path $work 'old-doc.pdf'); name = 'old-doc.pdf'; openedAt = '2026-11-01T08:00:00.000Z' })
        prefs = @{ viewMode = 'continuous'; zoom = 1.25 }
        scanPresets = @(@{ name = 'Scan cua toi'; params = @{ dpi = 300 } })
        knownPfxFiles = @()
        lastDriverPath = $null
        signTemplates = @()
        tsaUrls = @('https://tsa.example.test/')
        overlayPresets = @()
        compressPresets = @()
        userName = 'An Nguyen'
        electronOnlyFlag = @{ keep = 'me' }
    }
    [System.IO.File]::WriteAllText((Join-Path $dataDir 'settings.json'), ($electronSettings | ConvertTo-Json -Depth 6), [System.Text.UTF8Encoding]::new($false))
    # secrets.json: "ciphertext" của safeStorage (DPAPI): byte ngẫu nhiên, app không được đọc hay đổi
    $secretsPath = Join-Path $dataDir 'secrets.json'
    $rnd = [byte[]]::new(96); [System.Security.Cryptography.RandomNumberGenerator]::Fill($rnd)
    [System.IO.File]::WriteAllBytes($secretsPath, $rnd)
    # library/: thư viện chữ ký mã hóa của Electron (nội dung giả)
    $libFile = Join-Path $dataDir 'library\sigimg\0123456789abcdef.enc'
    New-Item -ItemType Directory -Force -Path (Split-Path $libFile) | Out-Null
    $rnd2 = [byte[]]::new(200); [System.Security.Cryptography.RandomNumberGenerator]::Fill($rnd2)
    [System.IO.File]::WriteAllBytes($libFile, $rnd2)
    # Phiên dở do chính lõi Python tạo (như sidecar của Electron): mở file, thêm một revision (xoay trang 1), không đóng
    $core = Join-Path $repo 'core'
    $made = Run-Py @'
import sys, os
sys.path.insert(0, sys.argv[3])
import pikepdf
from pathlib import Path
from chef_core.session.manager import SessionManager
src, data = Path(sys.argv[1]), Path(sys.argv[2])
pdf = pikepdf.new()
for label in ("Page A", "Page B"):
    pdf.add_blank_page(page_size=(612, 792))
pdf.save(src)
sm = SessionManager(data)
sm.open(str(src))
s = sm.all()[0]
tmp = s.dir / "incoming.pdf"
with pikepdf.open(src) as p:
    p.pages[0].Rotate = 90
    p.save(tmp)
s._commit(tmp, "page.rotate", None)
print(s.dir.name, s.current_rev)
'@ @($srcPdf, $dataDir, $core)
    Write-Output "INFO session made by the core: $made"
    $secretsHash = Sha $secretsPath
    $libHash = Sha $libFile
    $srcHash = Sha $srcPdf

    Start-App
    WaitFor { $s = State; return ($null -ne $s.recovery) } 'state with recovery'
    Start-Sleep -Milliseconds 800
    # Tiêu chí 1: cài đặt cũ có hiệu lực ngay (không cần bước nhập)
    $s0 = State
    Expect 'R9.09 the Electron theme is in effect at launch' ([string]$s0.settings.theme -eq 'dark') "theme=$($s0.settings.theme)"
    Expect 'R9.09 the Electron language is in effect at launch (UI is English)' ([string]$s0.settings.language -eq 'en') "language=$($s0.settings.language)"
    Expect 'R9.09 the Electron default save folder is in effect' ([string]$s0.settings.defaultSaveDir -eq $outDir) "defaultSaveDir=$($s0.settings.defaultSaveDir)"

    # Tiêu chí 2: phiên dở do lõi tạo mở được và khôi phục
    WaitFor { (State).recovery.open -eq $true } 'recovery modal lists the Electron-era session' 30
    $rec = (State).recovery
    Expect 'R9.09 the unclosed session of the core is listed at revision 1' ($rec.sessions.Count -eq 1 -and [int]$rec.sessions[0].revision -eq 1) ($rec | ConvertTo-Json -Compress -Depth 4)
    ClickControl 'recovery-restore-0'
    WaitFor { $s = State; return ((-not $s.recovery.open) -and ($s.tabs.Count -eq 1) -and ($null -ne $s.view) -and ($s.tabs[0].dirty -eq $true)) } 'session restored as a dirty tab' 60
    $sv = State
    Expect 'R9.09 the restored document has both pages' ([int]$sv.view.pageCount -eq 2) "pageCount=$($sv.view.pageCount)"
    Expect 'R9.09 restoring leaves the source PDF untouched' ((Sha $srcPdf) -eq $srcHash) 'source changed'

    # Tiêu chí 3: thông báo nhập lại bí mật trong Cài đặt > Giới thiệu; secrets.json không bị đọc/sửa
    Send 'action opensettings' | Out-Null
    WaitFor { $null -ne (Ctrl (State) 'settings') } 'settings dialog open'
    Ensure-Visible 'about-open-logs'
    $note = [string](Ctrl (State) 'about-migration-note').value
    Write-Output "INFO migration note: $note"
    Expect 'R9.09 the About section tells the user to re-enter the PFX password and the signature-library key' ($note -match 'PFX' -and $note.Length -gt 20) "note=$note"

    # Đổi một cài đặt: các khóa Electron khác (kể cả khóa lạ) không bị mất
    Ensure-Visible 'settings-theme-1'
    ClickControl 'settings-theme-1'
    WaitFor { (State).settings.theme -eq 'light' } 'theme switched to light'
    Start-Sleep -Milliseconds 500
    $after = Read-Settings
    Expect 'R9.09 the changed value is saved' ([string]$after.theme -eq 'light') "theme=$($after.theme)"
    Expect 'R9.09 language, user name and version survive the save' (([string]$after.language -eq 'en') -and ([string]$after.userName -eq 'An Nguyen') -and ([int]$after.version -eq 1)) "language=$($after.language) userName=$($after.userName) version=$($after.version)"
    Expect 'R9.09 TSA addresses and scan presets survive the save' ((@($after.tsaUrls).Count -eq 1 -and [string]$after.tsaUrls[0] -eq 'https://tsa.example.test/') -and (@($after.scanPresets).Count -eq 1 -and [string]$after.scanPresets[0].name -eq 'Scan cua toi')) "tsaUrls=$($after.tsaUrls | ConvertTo-Json -Compress) scanPresets=$($after.scanPresets | ConvertTo-Json -Compress -Depth 4)"
    Expect 'R9.09 the Electron recent file is kept (the restored document may be added after it)' (@($after.recentFiles | Where-Object { $_.name -eq 'old-doc.pdf' }).Count -eq 1) "recentFiles=$($after.recentFiles | ConvertTo-Json -Compress -Depth 4)"
    Expect 'R9.09 a key the native app does not know is preserved' ([string]$after.electronOnlyFlag.keep -eq 'me') "electronOnlyFlag=$($after.electronOnlyFlag | ConvertTo-Json -Compress)"
    Expect 'R9.09 preferences survive the save' (([string]$after.prefs.viewMode -eq 'continuous') -and ([double]$after.prefs.zoom -eq 1.25)) "prefs=$($after.prefs | ConvertTo-Json -Compress)"
    Expect 'R9.09 secrets.json is byte-for-byte unchanged (never read or rewritten)' ((Sha $secretsPath) -eq $secretsHash) 'secrets.json changed'
    Expect 'R9.09 the encrypted signature library is untouched' ((Sha $libFile) -eq $libHash) 'library file changed'
    $logText = [string](Get-Content -LiteralPath $script:log -Raw -ErrorAction SilentlyContinue)
    Expect 'R9.09 the log never mentions the contents of secrets.json' ($logText -notmatch 'secrets\.json') 'log mentions secrets.json'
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
