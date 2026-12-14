#requires -Version 7.0
<#
.SYNOPSIS
  R6.01/R6.03 E2E: hand-written certificates dialog opened from the command palette, reads the Windows
  personal store through the real chef-core, refreshes and closes.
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

$work = Join-Path $env:TEMP ('chef-native-certs-' + [guid]::NewGuid().ToString('N'))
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
pdf.docinfo['/Author'] = 'An Nguyen'
pdf.Root.OpenAction = pikepdf.Dictionary(S=pikepdf.Name.JavaScript, JS=pikepdf.String('app.alert(1)'))
pdf.save(sys.argv[1])
'@
    [void](Run-Py $mkSample @($samplePdf))
    $sampleHash = (Get-FileHash -LiteralPath $samplePdf -Algorithm SHA256).Hash

    # Ba chứng thư mẫu: sắp hết hạn (10 ngày, như cũ), đã hết hạn (3 ngày trước) và còn hạn lâu (400 ngày, có MST).
    $mkPfx = @'
import sys, datetime
from cryptography import x509
from cryptography.x509.oid import NameOID, ObjectIdentifier
from cryptography.hazmat.primitives import hashes, serialization
from cryptography.hazmat.primitives.asymmetric import rsa
from cryptography.hazmat.primitives.serialization import pkcs12
out, cn, org, start_days, end_days = sys.argv[1], sys.argv[2], sys.argv[3], int(sys.argv[4]), int(sys.argv[5])
mst = sys.argv[6] if len(sys.argv) > 6 else ''
key = rsa.generate_private_key(public_exponent=65537, key_size=2048)
attrs = [x509.NameAttribute(NameOID.COMMON_NAME, cn), x509.NameAttribute(NameOID.ORGANIZATION_NAME, org)]
if mst:
    attrs.append(x509.NameAttribute(ObjectIdentifier('0.9.2342.19200300.100.1.1'), 'MST:' + mst))
name = x509.Name(attrs)
now = datetime.datetime.now(datetime.timezone.utc)
cert = (x509.CertificateBuilder().subject_name(name).issuer_name(name).public_key(key.public_key())
        .serial_number(x509.random_serial_number()).not_valid_before(now + datetime.timedelta(days=start_days))
        .not_valid_after(now + datetime.timedelta(days=end_days)).sign(key, hashes.SHA256()))
data = pkcs12.serialize_key_and_certificates(b'e2e', key, cert, None, serialization.BestAvailableEncryption(b'pw123'))
open(out, 'wb').write(data)
'@
    $pfxPath = Join-Path $work 'e2e-signer.pfx'
    $pfxExpired = Join-Path $work 'e2e-expired.pfx'
    $pfxLong = Join-Path $work 'e2e-long.pfx'
    [void](Run-Py $mkPfx @($pfxPath, 'Chef E2E Signer', 'Chef E2E Org', '-1', '10'))
    [void](Run-Py $mkPfx @($pfxExpired, 'Chef E2E Expired', 'Chef E2E Org', '-400', '-3'))
    [void](Run-Py $mkPfx @($pfxLong, 'Chef E2E Long', 'Chef E2E Org', '-1', '400', '0101234567'))
    $env:CHEF_E2E_OPEN_PFX = "$pfxPath|$pfxPath|$pfxExpired|$pfxLong|$pfxPath|$pfxPath"
    $env:CHEF_E2E = '1'
    $env:CHEF_USER_DATA_DIR = $dataDir
    try {
        $proc = Start-Process -FilePath $Exe -ArgumentList ('"' + $samplePdf + '"') -PassThru -RedirectStandardError $log -WindowStyle Hidden
    } finally {
        Restore-Env 'CHEF_E2E' $oldE2E
        Restore-Env 'CHEF_USER_DATA_DIR' $oldUserData
        Remove-Item Env:CHEF_E2E_OPEN_PFX -ErrorAction SilentlyContinue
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
    # Hộp thoại Chứng thư & token viết tay (R6.01, R6.03): đọc kho Windows qua lõi thật, làm mới, đóng
    # -----------------------------------------------------------------------
    # Thẻ chứng thư không phải điều khiển trong cây gỡ lỗi: đo màu điểm ảnh của vùng thẻ trong ảnh chụp cửa sổ
    # (ngay dưới nút "Đọc chứng thư"). Chữ nhắc hạn màu cảnh báo, chữ và viền khi hết hạn màu đỏ.
    $countColors = @'
import sys
from PIL import Image
bmp, x1, y1, x2, y2 = sys.argv[1], *map(int, sys.argv[2:6])
im = Image.open(bmp).convert('RGB').crop((x1, y1, x2, y2))
def near(p, c): return abs(p[0]-c[0]) + abs(p[1]-c[1]) + abs(p[2]-c[2]) < 20
px = list(zip(*[iter(im.tobytes())] * 3))
warn = sum(1 for p in px if near(p, (183, 121, 31)))
danger = sum(1 for p in px if near(p, (217, 61, 61)))
print(f'{warn} {danger}')
'@
    function Read-Pfx([string]$Tag) {
        ClickControl 'certs-pick'
        ClickControl 'certs-password'
        Send "char pw123" | Out-Null
        ClickControl 'certs-read'
        WaitFor { $c = Ctrl (State) 'certs-read'; return ($null -ne $c -and (-not $c.disabled)) } "pfx '$Tag' read finished"
        Start-Sleep -Milliseconds 900
        $snap = State
        $rd = Ctrl $snap 'certs-read'
        $sc = [double]$snap.controls.scale
        $bmp = Join-Path $work "card-$Tag.bmp"
        Send "screenshot $bmp" | Out-Null
        $x1 = [int]($rd.bounds[0] * $sc)
        $y1 = [int](($rd.bounds[1] + $rd.bounds[3] + 4) * $sc)
        $x2 = [int](($rd.bounds[0] + 640) * $sc)
        $y2 = [int](($rd.bounds[1] + $rd.bounds[3] + 4 + 150) * $sc)
        $parts = (Run-Py $countColors @($bmp, "$x1", "$y1", "$x2", "$y2")) -split '\s+'
        $card = Ctrl $snap 'certs-pfx-card'
        return @{ scale = $sc; warn = [int]$parts[0]; danger = [int]$parts[1]; card = $(if ($null -ne $card) { [string]$card.value } else { '' }) }
    }

    Open-Command 'chung thu' 'Chứng thư & token' 'certs-dialog'
    Expect 'R6.01 hand-written certs dialog replaces schema dialogs' ($null -eq (Ctrl (State) 'op-sign.listStoreCertificates')) 'schema dialog still present'
    WaitFor {
        $c = Ctrl (State) 'certs-refresh'
        return ($null -ne $c -and (-not $c.disabled))
    } 'sign.listStoreCertificates finished (refresh enabled)' 60
    Start-Sleep -Milliseconds 800
    Send "screenshot $(Join-Path $env:TEMP 'chef-certs-dialog.bmp')" | Out-Null
    ClickControl 'certs-dialog-run'
    WaitFor {
        $c = Ctrl (State) 'certs-refresh'
        return ($null -ne $c -and (-not $c.disabled))
    } 're-read finished' 60
    # R6.02/R6.03: chọn .pfx (qua biến E2E), nhập mật khẩu, đọc thẻ; mật khẩu bị xóa khỏi ô sau khi gửi
    $readBefore = Ctrl (State) 'certs-read'
    Expect 'R6.02 read is disabled until a pfx file is chosen' ($null -ne $readBefore -and $readBefore.disabled) 'read enabled without a file'
    ClickControl 'certs-pick'
    ClickControl 'certs-password'
    Send "char pw123" | Out-Null
    ClickControl 'certs-read'
    Start-Sleep -Seconds 4
    $pw = Ctrl (State) 'certs-password'
    Expect 'R6.02 password is not kept after reading' ($null -eq $pw.value -or [string]$pw.value -eq '') "value: $($pw.value)"
    Send "screenshot $(Join-Path $env:TEMP 'chef-certs-pfx.bmp')" | Out-Null

    # R6.03 tiêu chí 2 và 3: ba chứng thư .pfx liên tiếp (10 ngày, hết hạn, còn hạn lâu); chứng thư còn lâu là đối chứng
    $soon = Read-Pfx 'soon'
    # Số điểm ảnh tỉ lệ theo scale²: ngưỡng 100 điểm ở scale 1 (đo được 174 ở scale 1); cũ là 600 cố định, chỉ đúng ở scale ~1,75.
    Expect 'R6.03 10-day cert shows the amber reminder' ($soon.warn -ge (100 * $soon.scale * $soon.scale)) "warn=$($soon.warn) danger=$($soon.danger) scale=$($soon.scale)"
    Expect 'R6.03 10-day cert card shows the subject, issuer, organization and the soon level' (($soon.card -like '*title=Chef E2E Signer|*') -and ($soon.card -like '*issuer=Chef E2E Signer|*') -and ($soon.card -like '*|expiry=soon|*') -and ($soon.card -like '*organization=Chef E2E Org*')) "card=$($soon.card)"
    Expect 'R6.03 10-day cert is not red' ($soon.danger -le 60) "warn=$($soon.warn) danger=$($soon.danger)"
    $expired = Read-Pfx 'expired'
    Expect 'R6.03 expired cert shows the red expired state' ($expired.danger -ge 1500) "warn=$($expired.warn) danger=$($expired.danger)"
    Expect 'R6.03 expired cert card carries the expired level' (($expired.card -like '*title=Chef E2E Expired|*') -and ($expired.card -like '*|expiry=expired|*')) "card=$($expired.card)"
    Expect 'R6.03 expired cert is not shown as a mere reminder' ($expired.warn -le 60) "warn=$($expired.warn) danger=$($expired.danger)"
    $long = Read-Pfx 'long'
    Expect 'R6.03 long-lived cert shows neither reminder nor red state' (($long.warn -le 60) -and ($long.danger -le 60)) "warn=$($long.warn) danger=$($long.danger)"
    Expect 'R6.03 long-lived cert card shows its tax code and no reminder level' (($long.card -like '*title=Chef E2E Long|*') -and ($long.card -like '*|expiry=none|*') -and ($long.card -like '*taxCode=0101234567*')) "card=$($long.card)"
    # R6.02 tiêu chí 1 và 2: mật khẩu sai báo tiếng Việt; mật khẩu (đúng và sai) không nằm trong log hay dữ liệu người dùng
    $wrong = 'SaiMatKhau-E2E-7731'
    ClickControl 'certs-pick'
    ClickControl 'certs-password'
    Send "char $wrong" | Out-Null
    ClickControl 'certs-read'
    WaitFor { $e = Ctrl (State) 'certs-pfx-error'; return ($null -ne $e) } 'wrong-password error shown' 30
    $err = [string](Ctrl (State) 'certs-pfx-error').value
    Write-Output "INFO wrong password message: $err"
    Expect 'R6.02 (1) a wrong password reports an error and no card' ($err.Length -gt 0 -and $null -eq (Ctrl (State) 'certs-pfx-card')) "err='$err'"
    Expect 'R6.02 (1) the message is Vietnamese and mentions the password' (($err -match 'mật khẩu') -and ($err -cmatch '[ậắếềổờựơưđ]')) "err='$err'"
    Expect 'R6.02 (1) the wrong password is not echoed back in the message' (-not $err.Contains($wrong)) "err='$err'"
    $pwAfterWrong = Ctrl (State) 'certs-password'
    Expect 'R6.02 (2) the password box is cleared after the wrong attempt' ($null -eq $pwAfterWrong.value -or [string]$pwAfterWrong.value -eq '') "value: $($pwAfterWrong.value)"
    $ok = Read-Pfx 'again'
    Expect 'R6.02 (1) the correct password then shows the card again' ($ok.card -like '*title=Chef E2E Signer|*') "card=$($ok.card)"
    # (2) grep của mọi thứ app và lõi ghi ra: stderr, và mọi file dưới userData (phiên, log, cài đặt)
    Send 'key 27' | Out-Null
    WaitFor { return ($null -eq (Ctrl (State) 'certs-dialog')) } 'certs dialog closed'
    Start-Sleep -Milliseconds 500
    $needles = @($wrong, 'pw123')
    $leaks = @()
    $candidates = @($log) + @(Get-ChildItem -LiteralPath $dataDir -Recurse -File -ErrorAction SilentlyContinue | ForEach-Object { $_.FullName })
    foreach ($f in $candidates) {
        if (-not (Test-Path -LiteralPath $f)) { continue }
        try {
            $fs = [System.IO.File]::Open($f, 'Open', 'Read', 'ReadWrite,Delete')
            try { $ms = [System.IO.MemoryStream]::new(); $fs.CopyTo($ms); $bytes = $ms.ToArray() } finally { $fs.Dispose() }
        } catch { continue }
        $text = [System.Text.Encoding]::Latin1.GetString($bytes)
        foreach ($n in $needles) { if ($text.Contains($n)) { $leaks += "$([System.IO.Path]::GetFileName($f)) has '$n'" } }
    }
    Write-Output "INFO scanned $($candidates.Count) files for the passwords"
    Expect 'R6.02 (2) neither the wrong nor the right password appears in the app log or any file under userData' ($leaks.Count -eq 0) ($leaks -join '; ')
    Send 'key 27' | Out-Null
    WaitFor { return ($null -eq (Ctrl (State) 'certs-dialog')) } 'certs dialog closed with Esc'
    Expect 'R6.01 sample file bytes untouched' ((Get-FileHash -LiteralPath $samplePdf -Algorithm SHA256).Hash -eq $sampleHash) 'sample changed'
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
