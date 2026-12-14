#requires -Version 7.0
<#
.SYNOPSIS
  Windows E2E for schema-driven OpDialog (Revision, Output, Standalone modes) and PickerDialog
  opened via the command palette and executed against real chef-core.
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

$work = Join-Path $env:TEMP ('chef-native-opdialogs-' + [guid]::NewGuid().ToString('N'))
$dataDir = Join-Path $work 'userdata'
$outDir = Join-Path $work 'out'
$log = Join-Path $work 'app.log'
$samplePdf = Join-Path $work 'sample.pdf'
$extractedTxt = Join-Path $work 'sample.txt'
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
font = pdf.make_indirect(pikepdf.Dictionary(
    Type=pikepdf.Name.Font, Subtype=pikepdf.Name.Type1, BaseFont=pikepdf.Name.Helvetica
))
for label in ["Hello Page 1", "Hello Page 2"]:
    pdf.add_blank_page(page_size=(612, 792))
    pg = pdf.pages[-1]
    pg.Resources = pikepdf.Dictionary(Font=pikepdf.Dictionary(F1=font))
    pg.Contents = pdf.make_stream(f"BT /F1 24 Tf 72 700 Td ({label}) Tj ET".encode())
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
        return ($null -ne $s.view -and [int]$s.view.pageCount -eq 2)
    } 'initial 2-page sample.pdf loaded'

    # -----------------------------------------------------------------------
    # Mật khẩu & quyền viết tay (R5.44): đặt mật khẩu, lưu, đọc lại bằng pikepdf
    # -----------------------------------------------------------------------
    $rev0 = Get-CurrentRevisionIndex
    Open-Command 'dat mat khau' 'Đặt mật khẩu' 'security-dialog'
    Expect 'R5.44 hand-written security dialog replaces schema dialog' ($null -eq (Ctrl (State) 'op-security.encrypt')) 'schema dialog still present'
    $runBtn = Ctrl (State) 'security-dialog-run'
    Expect 'R5.44 apply disabled until passwords are typed' ($runBtn.disabled -eq $true) 'run enabled with empty form'
    ClickControl 'sec-user'
    Send 'char Abc12345' | Out-Null
    ClickControl 'sec-user-confirm'
    Send 'char Abc12345' | Out-Null
    WaitFor { $c = Ctrl (State) 'security-dialog-run'; return ($null -ne $c -and (-not $c.disabled)) } 'apply enabled after matching passwords'
    ClickControl 'sec-perm-2'  # bỏ quyền sao chép nội dung (copyContent)
    Send "screenshot $(Join-Path $env:TEMP 'chef-security-dialog.bmp')" | Out-Null
    ClickControl 'security-dialog-run'
    WaitFor { return ($null -eq (Ctrl (State) 'security-dialog')) } 'security dialog closed'
    WaitFor { $t = @((State).tabs) | Select-Object -First 1; return ($null -ne $t -and $t.dirty) } 'tab dirty after pending encryption'
    Send 'action saveedit' | Out-Null
    $probe = 'import pikepdf,sys
try:
    pikepdf.open(sys.argv[1]).close(); print("open-without-password")
except pikepdf.PasswordError:
    print("needs-password")
with pikepdf.open(sys.argv[1], password="Abc12345") as p: print("pages", len(p.pages))'
    WaitFor { $o = Run-Py $probe @($samplePdf); return ($o -match 'needs-password') } 'saved file needs a password' 60
    $o = Run-Py $probe @($samplePdf)
    Expect 'R5.44 file opens with the password' ($o -match 'pages 2') "got $o"
    $perm = Run-Py 'import pikepdf,sys; p=pikepdf.open(sys.argv[1], password="Abc12345"); print("extract="+str(p.allow.extract), "print="+str(p.allow.print_lowres))' @($samplePdf)
    Expect 'R5.44 copy permission removed, printing still allowed' ($perm -eq 'extract=False print=True') "got $perm"
    Expect 'R5.44 password not in log' (-not ((Get-Content -LiteralPath $log -Raw) -match 'Abc12345')) 'password found in log'

    # -----------------------------------------------------------------------
    # Gỡ mật khẩu (R5.45): mở lại hộp thoại, gỡ bảo vệ, lưu, file mở được không cần mật khẩu
    # -----------------------------------------------------------------------
    Open-Command 'dat mat khau' 'Đặt mật khẩu' 'security-dialog'
    # Ô gỡ nằm dưới form dài: cuộn thân hộp thoại cho tới khi nút gỡ nằm trong hộp.
    for ($i = 0; $i -lt 12; $i++) {
        $s = State
        $dlg = Ctrl $s 'security-dialog'
        $btn = Ctrl $s 'sec-remove-run'
        if ($btn.bounds[1] + $btn.bounds[3] -le $dlg.bounds[1] + $dlg.bounds[3] - 70) { break }
        $scale = [double]$s.controls.scale
        $mx = [int](($dlg.bounds[0] + $dlg.bounds[2] / 2.0) * $scale)
        $my = [int](($dlg.bounds[1] + $dlg.bounds[3] / 2.0) * $scale)
        Send "scroll $mx $my -300" | Out-Null
        Start-Sleep -Milliseconds 200
    }
    $revBefore = Get-CurrentRevisionIndex
    ClickControl 'sec-remove'
    Send 'char WrongPass1' | Out-Null
    ClickControl 'sec-remove-run'
    Start-Sleep -Seconds 3
    $dbg = State
    Write-Output "INFO wrong-password message: '$($dbg.message)'"
    Expect 'R5.45 wrong password shows a Vietnamese error, not a silent close' ([string]$dbg.message -eq 'Mật khẩu không đúng.') "message='$($dbg.message)'"
    Expect 'R5.45 wrong password leaves the tab clean' (-not [bool](@($dbg.tabs)[0].dirty)) 'tab became dirty'
    Expect 'R5.45 wrong password is not retried automatically' ($null -eq (Ctrl $dbg 'security-dialog')) 'dialog state unexpected'
    Expect 'R5.45 wrong password makes no revision' ((Get-CurrentRevisionIndex) -eq $revBefore) "rev $((Get-CurrentRevisionIndex)) vs $revBefore"
    # Hộp thoại đã đóng sau lần sai: mở lại và gỡ bằng mật khẩu đúng.
    Open-Command 'dat mat khau' 'Đặt mật khẩu' 'security-dialog'
    for ($i = 0; $i -lt 12; $i++) {
        $s = State
        $dlg = Ctrl $s 'security-dialog'
        $btn = Ctrl $s 'sec-remove-run'
        if ($btn.bounds[1] + $btn.bounds[3] -le $dlg.bounds[1] + $dlg.bounds[3] - 70) { break }
        $scale = [double]$s.controls.scale
        $mx = [int](($dlg.bounds[0] + $dlg.bounds[2] / 2.0) * $scale)
        $my = [int](($dlg.bounds[1] + $dlg.bounds[3] / 2.0) * $scale)
        Send "scroll $mx $my -300" | Out-Null
        Start-Sleep -Milliseconds 200
    }
    ClickControl 'sec-remove'
    Send 'char Abc12345' | Out-Null
    ClickControl 'sec-remove-run'
    WaitFor { return ($null -eq (Ctrl (State) 'security-dialog')) } 'security dialog closed after remove'
    WaitFor { $t = @((State).tabs) | Select-Object -First 1; return ($null -ne $t -and $t.dirty) } 'tab dirty after pending decrypt'
    Send 'action saveedit' | Out-Null
    WaitFor { $o = Run-Py $probe @($samplePdf); return ($o -match 'open-without-password') } 'saved file opens without a password' 60
    Expect 'R5.45 protection removed from saved file' ((Run-Py $probe @($samplePdf)) -match 'open-without-password') 'still protected'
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
