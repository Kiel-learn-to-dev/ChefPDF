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

$work = Join-Path $env:TEMP ('chef-native-initials-' + [guid]::NewGuid().ToString('N'))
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

function Ensure-Visible([string]$Id, [string]$DialogId) {
    for ($i = 0; $i -lt 16; $i++) {
        $st = State
        $scale = [double]$st.controls.scale
        $c = Ctrl $st $Id
        $d = Ctrl $st $DialogId
        if ($null -eq $c -or $null -eq $c.bounds -or $null -eq $d) { throw "no bounds for $Id" }
        # Vùng nhìn thấy của thân hộp thoại: bỏ phần đầu (~90) và chân (~110) của khung.
        $top = [double]$d.bounds[1] + 90
        $bottom = [double]$d.bounds[1] + [double]$d.bounds[3] - 110
        $cTop = [double]$c.bounds[1]; $cBottom = $cTop + [double]$c.bounds[3]
        if ($cTop -ge $top -and $cBottom -le $bottom) { return }
        $cx = [int](([double]$d.bounds[0] + [double]$d.bounds[2] / 2) * $scale)
        $cy = [int](([double]$d.bounds[1] + [double]$d.bounds[3] / 2) * $scale)
        $dir = if ($cTop -lt $top) { 200 } else { -200 }
        Send "scroll $cx $cy $dir" | Out-Null
        Start-Sleep -Milliseconds 200
    }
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
for label in ["Hello Page 1", "Hello Page 2", "Hello Page 3"]:
    pdf.add_blank_page(page_size=(612, 792))
    pg = pdf.pages[-1]
    pg.Resources = pikepdf.Dictionary(Font=pikepdf.Dictionary(F1=font))
    pg.Contents = pdf.make_stream(f"BT /F1 24 Tf 72 700 Td ({label}) Tj ET".encode())
pdf.save(sys.argv[1])
'@
    [void](Run-Py $mkSample @($samplePdf))
    $sampleHash = (Get-FileHash -LiteralPath $samplePdf -Algorithm SHA256).Hash

    $mkPfx = @'
import sys, datetime
from cryptography import x509
from cryptography.x509.oid import NameOID
from cryptography.hazmat.primitives import hashes, serialization
from cryptography.hazmat.primitives.asymmetric import rsa
from cryptography.hazmat.primitives.serialization import pkcs12
key = rsa.generate_private_key(public_exponent=65537, key_size=2048)
name = x509.Name([x509.NameAttribute(NameOID.COMMON_NAME, 'Chef E2E Signer'), x509.NameAttribute(NameOID.ORGANIZATION_NAME, 'Chef E2E Org')])
now = datetime.datetime.now(datetime.timezone.utc)
cert = (x509.CertificateBuilder().subject_name(name).issuer_name(name).public_key(key.public_key())
        .serial_number(x509.random_serial_number()).not_valid_before(now - datetime.timedelta(days=1))
        .not_valid_after(now + datetime.timedelta(days=365)).sign(key, hashes.SHA256()))
data = pkcs12.serialize_key_and_certificates(b'e2e', key, cert, None, serialization.BestAvailableEncryption(b'pw123'))
open(sys.argv[1], 'wb').write(data)
'@
    $pfxPath = Join-Path $work 'e2e-signer.pfx'
    [void](Run-Py $mkPfx @($pfxPath))
    $env:CHEF_E2E_OPEN_PFX = $pfxPath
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
        return ($null -ne $s.view -and [int]$s.view.pageCount -eq 3)
    } 'initial 3-page sample.pdf loaded'

    # -----------------------------------------------------------------------
    # Mật khẩu & quyền viết tay (R5.44): đặt mật khẩu, lưu, đọc lại bằng pikepdf
    # -----------------------------------------------------------------------
    $probe = 'import pypdfium2 as pdfium,sys
d = pdfium.PdfDocument(sys.argv[1])
print("pages", len(d), "KN", ",".join(str(i + 1) for i in range(len(d)) if "KN" in d[i].get_textpage().get_text_range()))'

    # (2) bỏ qua một trang: khoảng trang 1,3 trên file 3 trang, trang 2 không có chữ ký nháy
    Open-Command 'ky nhay' 'Chữ ký nháy' 'initials-dialog'
    Expect 'R5.33 hand-written initials dialog replaces schema dialog' ($null -eq (Ctrl (State) 'op-stamp.initials')) 'schema dialog still present'
    Send "screenshot $(Join-Path $env:TEMP 'chef-initials-dialog.bmp')" | Out-Null
    Ensure-Visible 'initials-pages' 'initials-dialog'
    ClickControl 'initials-pages'
    Send 'key 40' | Out-Null
    Send 'key 13' | Out-Null
    WaitFor { $null -ne (Ctrl (State) 'initials-range') } 'page range field shown' 10
    Ensure-Visible 'initials-range' 'initials-dialog'
    ClickControl 'initials-range'
    Send 'char 1,3' | Out-Null
    WaitFor { [string](Ctrl (State) 'initials-range').value -eq '1,3' } 'range 1,3 typed' 10
    ClickControl 'initials-dialog-run'
    WaitFor { $s = State; return ($null -eq (Ctrl $s 'initials-dialog') -and (Get-CurrentRevisionIndex) -eq 1) } 'initials on pages 1,3 applied' 60
    Expect 'R5.33 initials on a page range created revision 1' ((Get-CurrentRevisionIndex) -eq 1) "rev $((Get-CurrentRevisionIndex))"
    WaitFor { $t = @((State).tabs) | Select-Object -First 1; return ($null -ne $t -and $t.dirty) } 'tab dirty after the edit' 60
    Send 'action saveedit' | Out-Null
    WaitFor { $o = Run-Py $probe @($samplePdf); return ($o -match 'KN 1') } 'saved file has initials on page 1' 60
    $o = Run-Py $probe @($samplePdf)
    Expect 'R5.33 range 1,3 puts initials on pages 1 and 3 and skips page 2' ($o -eq 'pages 3 KN 1,3') "probe=$o"

    # (1) mọi trang: chọn "Tất cả"
    Open-Command 'ky nhay' 'Chữ ký nháy' 'initials-dialog'
    WaitFor { [string](Ctrl (State) 'initials-pages').value -match '^Tất cả' } 'dialog defaults to all pages' 10
    ClickControl 'initials-dialog-run'
    WaitFor { $s = State; return ($null -eq (Ctrl $s 'initials-dialog') -and (Get-CurrentRevisionIndex) -eq 2) } 'initials on all pages applied' 60
    Expect 'R5.33 initials on all pages created revision 2' ((Get-CurrentRevisionIndex) -eq 2) "rev $((Get-CurrentRevisionIndex))"
    WaitFor { $t = @((State).tabs) | Select-Object -First 1; return ($null -ne $t -and $t.dirty) } 'tab dirty after the edit' 60
    Send 'action saveedit' | Out-Null
    WaitFor { $o = Run-Py $probe @($samplePdf); return ($o -match 'KN 1,2,3') } 'saved file has initials on every page' 60
    Expect 'R5.33 initials appear on every page' ((Run-Py $probe @($samplePdf)) -eq 'pages 3 KN 1,2,3') 'initials missing'

    # (3) không chặn ký số về sau: ký file đã có chữ ký nháy, chữ ký phải hợp lệ và chữ ký nháy còn nguyên
    Open-Command 'ky tai lieu' 'Ký tài liệu' 'sign-dialog'
    ClickControl 'sign-pick'
    ClickControl 'sign-password'
    Start-Sleep -Milliseconds 400
    Send 'char pw123' | Out-Null
    WaitFor { $v = (Ctrl (State) 'sign-password').value; return ([string]$v -ne '') } 'password typed' 20
    ClickControl 'sign-dialog-run'
    WaitFor { $s = State; return ($null -eq (Ctrl $s 'sign-dialog') -and (Get-CurrentRevisionIndex) -eq 3) } 'signature applied after initials' 90
    Expect 'R5.33 signing after initials created revision 3' ((Get-CurrentRevisionIndex) -eq 3) "rev $((Get-CurrentRevisionIndex))"
    WaitFor { $t = @((State).tabs) | Select-Object -First 1; return ($null -ne $t -and $t.dirty) } 'tab dirty after the edit' 60
    Send 'action saveedit' | Out-Null
    $verify = 'import sys,warnings,logging; warnings.simplefilter("ignore"); logging.disable(logging.CRITICAL); from pyhanko.pdf_utils.reader import PdfFileReader; from pyhanko.sign.validation import validate_pdf_signature; r=PdfFileReader(open(sys.argv[1],"rb")); sigs=r.embedded_signatures; print(len(sigs), " ".join("intact" if validate_pdf_signature(x).intact else "broken" for x in sigs))'
    WaitFor { $v = Run-Py $verify @($samplePdf); return ($v -match '^1 ') } 'saved file carries a signature' 60
    $v = Run-Py $verify @($samplePdf)
    Expect 'R5.33 signing after initials gives one intact signature' ($v -eq '1 intact') "verify=$v"
    Expect 'R5.33 initials still on every page of the signed file' ((Run-Py $probe @($samplePdf)) -eq 'pages 3 KN 1,2,3') 'initials lost after signing'
}
catch {
    Write-Output "ERROR: $($_.Exception.Message)"
    Write-Output "STACK: $($_.ScriptStackTrace)"
    if ($proc) {
        try { Write-Output ("JOBS: " + ((State).jobs | ConvertTo-Json -Compress -Depth 5)) } catch {}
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
