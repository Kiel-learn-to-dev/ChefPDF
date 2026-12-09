#requires -Version 7.0
<#
.SYNOPSIS
  R6.12 / R6.13 / R6.14 E2E: certificate-bound templates (auto-switch across two .pfx certs
  without mixing), signer display override + custom text line in Studio & signed PDF, Verify panel
  showing real certificate signer name (unaffected by display override), and default signing
  location persistence.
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

$work = Join-Path $env:TEMP ('chef-native-sigbind-' + [guid]::NewGuid().ToString('N'))
$dataDir = Join-Path $work 'userdata'
$outDir = Join-Path $work 'out'
$log = Join-Path $work 'app.log'
$samplePdf = Join-Path $work 'sample.pdf'

$oldE2E = $env:CHEF_E2E
$oldUserData = $env:CHEF_USER_DATA_DIR
$oldPfx = $env:CHEF_E2E_OPEN_PFX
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

function ScrollTo([string]$Id) {
    $prevY = $null; $still = 0
    foreach ($i in 1..50) {
        $st = State
        $c = Ctrl $st $Id
        if ($null -ne $c -and $null -ne $c.bounds) {
            $top = [double]$c.bounds[1]; $bottom = $top + [double]$c.bounds[3]
            if ($top -gt 200 -and $bottom -lt 740) { return }
            if ($null -ne $prevY -and $top -eq $prevY) { $still++ } else { $still = 0 }
            if ($still -ge 2) { return }
            $prevY = $top
            $dy = if ($top -le 200) { 120 } else { -120 }
        } else { $dy = -120 }
        Send "scroll 590 400 $dy" | Out-Null
        Start-Sleep -Milliseconds 200
    }
    throw "could not scroll '$Id' into view"
}

function ClickAt([string]$Id) { ScrollTo $Id; ClickControl $Id }

function PickSelect([string]$Id, [int]$Idx) {
    ScrollTo $Id
    $c = Ctrl (State) $Id
    if ($null -ne $c -and $null -ne $c.bounds -and [double]$c.bounds[1] -gt 520) {
        Send 'scroll 590 400 -240' | Out-Null
        Start-Sleep -Milliseconds 200
    }
    ClickControl $Id
    $opt = "$Id-opt-$Idx"
    WaitFor { $null -ne (Ctrl (State) $opt) } "select option '$opt'" 20
    ClickControl $opt
}

function Type-Into([string]$Id, [string]$Text) {
    ClickAt $Id
    Start-Sleep -Milliseconds 300
    Send 'action selectall' | Out-Null
    Start-Sleep -Milliseconds 150
    Send "char $Text" | Out-Null
    WaitFor { $v = [string](Ctrl (State) $Id).value; return ($v.Length -gt 0) } "typed into $Id" 20
    Start-Sleep -Milliseconds 200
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
import sys
from reportlab.pdfgen import canvas
cv = canvas.Canvas(sys.argv[1], pagesize=(612, 792))
cv.setFont("Helvetica", 12)
cv.drawString(72, 700, "Contract for cert binding test")
cv.showPage()
cv.drawString(72, 700, "Page 2")
cv.showPage()
cv.save()
'@
    [void](Run-Py $mkSample @($samplePdf))

    $mkPfx = @'
import sys, datetime
from cryptography import x509
from cryptography.x509.oid import NameOID
from cryptography.hazmat.primitives import hashes, serialization
from cryptography.hazmat.primitives.asymmetric import rsa
from cryptography.hazmat.primitives.serialization import pkcs12

out_path, cn, org = sys.argv[1], sys.argv[2], sys.argv[3]
key = rsa.generate_private_key(public_exponent=65537, key_size=2048)
name = x509.Name([
    x509.NameAttribute(NameOID.COMMON_NAME, cn),
    x509.NameAttribute(NameOID.ORGANIZATION_NAME, org),
])
now = datetime.datetime.now(datetime.timezone.utc)
cert = (x509.CertificateBuilder().subject_name(name).issuer_name(name).public_key(key.public_key())
        .serial_number(x509.random_serial_number()).not_valid_before(now - datetime.timedelta(days=1))
        .not_valid_after(now + datetime.timedelta(days=365)).sign(key, hashes.SHA256()))
data = pkcs12.serialize_key_and_certificates(b'e2e', key, cert, None, serialization.BestAvailableEncryption(b'pw123'))
open(out_path, 'wb').write(data)
'@
    $pfxA = Join-Path $work 'certA.pfx'
    $pfxB = Join-Path $work 'certB.pfx'
    [void](Run-Py $mkPfx @($pfxA, 'Chef Cert A', 'Org Alpha'))
    [void](Run-Py $mkPfx @($pfxB, 'Chef Cert B', 'Org Beta'))

    # Trình tự mở PFX:
    # 1. Studio đọc Cert A -> gắn Mau A
    # 2. Studio đọc Cert B -> gắn Mau B
    # 3. Studio đọc Cert A -> kiểm tra tự chuyển sang Mau A
    # 4. SignDialog đọc Cert A -> tự chọn Mau A
    # 5. SignDialog đọc Cert B -> tự đổi sang Mau B
    # 6. SignDialog đọc Cert A -> tự đổi về Mau A rồi ký
    $env:CHEF_E2E_OPEN_PFX = "$pfxA|$pfxB|$pfxA|$pfxA|$pfxB|$pfxA"
    $env:CHEF_E2E = '1'
    $env:CHEF_USER_DATA_DIR = $dataDir
    try {
        $proc = Start-Process -FilePath $Exe -ArgumentList ('"' + $samplePdf + '"') -PassThru -RedirectStandardError $log -WindowStyle Hidden
    } finally {
        Restore-Env 'CHEF_E2E' $oldE2E
        Restore-Env 'CHEF_USER_DATA_DIR' $oldUserData
        Restore-Env 'CHEF_E2E_OPEN_PFX' $oldPfx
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

    function SettingsJson() { return (Get-Content -LiteralPath (Join-Path $dataDir 'settings.json') -Raw | ConvertFrom-Json) }
    function Entries() { return @((SettingsJson).signTemplates) }

    # -----------------------------------------------------------------------
    # 1. Studio: ghi đè tên người ký + dòng tùy ý + gắn 2 mẫu cho 2 chứng thư
    # -----------------------------------------------------------------------
    Open-Command 'mau chu ky' 'Mẫu chữ ký' 'tpl-dialog'
    ClickControl 'tpl-new'
    WaitFor { (Entries).Count -eq 1 } 'Mau A created' 20
    Type-Into 'tpl-name' 'Mau A'
    Type-Into 'tpl-signer-override' 'Giam doc hien thi'
    Type-Into 'tpl-custom-line' 'Phong Phap che'
    ClickControl 'tpl-dialog-run'
    WaitFor { (@(Entries)[0]).name -eq 'Mau A' } 'Mau A saved' 20
    $eA = @(Entries)[0]
    $signerOverrideLine = $eA.template.lines | Where-Object { $_.source -eq 'signerName' } | Select-Object -First 1
    $customLine = $eA.template.lines | Where-Object { $_.source -eq 'custom' } | Select-Object -First 1
    Expect 'R6.13 signer display override and custom line are saved' (($signerOverrideLine.text -eq 'Giam doc hien thi') -and ($customLine.text -eq 'Phong Phap che')) "lines=$($eA.template.lines | ConvertTo-Json -Compress)"

    ClickAt 'NamedInteger("tpl-data-source", 1)'
    ClickAt 'tpl-pick-pfx'
    WaitFor { $null -ne (Ctrl (State) 'tpl-pfx-password') } 'password box for cert A' 20
    Type-Into 'tpl-pfx-password' 'pw123'
    ClickAt 'tpl-read-cert'
    WaitFor { $null -ne (Ctrl (State) 'tpl-bind-cert') } 'bind checkbox appears after reading cert A' 30
    Expect 'R6.12 studio clears cert password on read' ([string](Ctrl (State) 'tpl-pfx-password').value -eq '') 'password still in input'
    ClickAt 'tpl-bind-cert'
    WaitFor { [string](@(Entries)[0]).certFingerprint -ne '' } 'Mau A bound to cert A' 20
    $fpA = [string](@(Entries)[0]).certFingerprint

    ClickAt 'tpl-new'
    WaitFor { (Entries).Count -eq 2 } 'Mau B created' 20
    Type-Into 'tpl-name' 'Mau B'
    ClickControl 'tpl-dialog-run'
    WaitFor { (@(Entries)[1]).name -eq 'Mau B' } 'Mau B saved' 20

    ClickAt 'tpl-pick-pfx'
    Type-Into 'tpl-pfx-password' 'pw123'
    ClickAt 'tpl-read-cert'
    WaitFor {
        $s = State
        $btn = Ctrl $s 'tpl-read-cert'
        $pw = Ctrl $s 'tpl-pfx-password'
        $chk = Ctrl $s 'tpl-bind-cert'
        return ($null -ne $btn -and (-not $btn.disabled) -and [string]$pw.value -eq '' -and $null -ne $chk -and $chk.checked -eq 'false')
    } 'cert B read and not mixed with cert A binding' 30
    Expect 'R6.12 Mau B starts unbound after reading cert B' ((Ctrl (State) 'tpl-name').value -eq 'Mau B') 'unexpected template switch'

    ClickAt 'tpl-bind-cert'
    WaitFor { [string](@(Entries)[1]).certFingerprint -ne '' } 'Mau B bound to cert B' 20
    $fpB = [string](@(Entries)[1]).certFingerprint
    Expect 'R6.12 two certificates keep distinct bindings without mixing' (($fpA -ne '') -and ($fpB -ne '') -and ($fpA -ne $fpB) -and ([string](@(Entries)[0]).certFingerprint -eq $fpA)) "fpA=$fpA fpB=$fpB"

    # Đọc lại Cert A trong Studio -> tự chuyển sang Mau A
    ClickAt 'tpl-pick-pfx'
    Type-Into 'tpl-pfx-password' 'pw123'
    ClickAt 'tpl-read-cert'
    WaitFor { [string](Ctrl (State) 'tpl-name').value -eq 'Mau A' } 'studio auto-switched back to Mau A for cert A' 30
    Expect 'R6.12 studio auto-switches to the bound template when reading its certificate' ((Ctrl (State) 'tpl-name').value -eq 'Mau A') 'did not switch to Mau A'

    ClickControl 'tpl-dialog-cancel'
    WaitFor { $null -eq (Ctrl (State) 'tpl-dialog') } 'studio closed' 20

    # -----------------------------------------------------------------------
    # 2. SignDialog: tự đổi mẫu theo chứng thư, lưu nơi ký mặc định, ký thật
    # -----------------------------------------------------------------------
    Open-Command 'ky tai lieu' 'Ký tài liệu' 'sign-dialog'
    PickSelect 'sign-placement' 1

    ClickAt 'sign-pick'
    Type-Into 'sign-password' 'pw123'
    ClickAt 'sign-read-cert'
    WaitFor {
        $s = State
        $b = Ctrl $s 'sign-read-cert'
        $tpl = Ctrl $s 'sign-tpl'
        return ($null -ne $b -and (-not $b.disabled) -and $null -ne $tpl -and $tpl.value -eq 'Mau A')
    } 'SignDialog selects Mau A for cert A' 30

    ClickAt 'sign-pick'
    ClickAt 'sign-read-cert'
    WaitFor {
        $s = State
        $b = Ctrl $s 'sign-read-cert'
        $tpl = Ctrl $s 'sign-tpl'
        return ($null -ne $b -and (-not $b.disabled) -and $null -ne $tpl -and $tpl.value -eq 'Mau B')
    } 'SignDialog switches to Mau B for cert B' 30
    Expect 'R6.12 sign dialog switches bound templates cleanly between cert A and cert B' ((Ctrl (State) 'sign-tpl').value -eq 'Mau B') "tpl=$((Ctrl (State) 'sign-tpl').value)"

    ClickAt 'sign-pick'
    ClickAt 'sign-read-cert'
    WaitFor {
        $s = State
        $b = Ctrl $s 'sign-read-cert'
        $tpl = Ctrl $s 'sign-tpl'
        return ($null -ne $b -and (-not $b.disabled) -and $null -ne $tpl -and $tpl.value -eq 'Mau A')
    } 'SignDialog switches back to Mau A for cert A' 30

    Type-Into 'sign-location' 'Ha Noi'
    ClickControl 'sign-dialog-run'
    WaitFor { $s = State; return ($null -eq (Ctrl $s 'sign-dialog') -and (Get-CurrentRevisionIndex) -eq 1) } 'signed revision applied' 90
    Send 'action saveedit' | Out-Null

    $textProbe = @'
import sys, re, pikepdf
d = pikepdf.open(sys.argv[1])
sig = [x for x in d.Root.AcroForm.Fields if x.get("/FT") == "/Sig"]
if not sig:
    print("NOSIG")
    sys.exit(0)
f = sig[0]
def cmap_of(font):
    tu = font.get("/ToUnicode")
    if tu is None: return {}
    txt = tu.read_bytes().decode("latin1")
    m = {}
    for blk in re.findall(r"beginbfchar(.*?)endbfchar", txt, re.S):
        for a, b in re.findall(r"<([0-9A-Fa-f]+)>\s*<([0-9A-Fa-f]+)>", blk):
            m[int(a, 16)] = bytes.fromhex(b).decode("utf-16-be", "replace")
    for blk in re.findall(r"beginbfrange(.*?)endbfrange", txt, re.S):
        for a, b, c in re.findall(r"<([0-9A-Fa-f]+)>\s*<([0-9A-Fa-f]+)>\s*<([0-9A-Fa-f]+)>", blk):
            base = int(c, 16)
            for i, code in enumerate(range(int(a, 16), int(b, 16) + 1)):
                m[code] = chr(base + i)
    return m
def unescape(lit):
    out = []; i = 0
    while i < len(lit):
        c = lit[i]
        if c == "\\" and i + 1 < len(lit):
            n = lit[i + 1]
            if n.isdigit():
                j = i + 1; oct_ = ""
                while j < len(lit) and len(oct_) < 3 and lit[j] in "01234567":
                    oct_ += lit[j]; j += 1
                out.append(int(oct_, 8)); i = j; continue
            out.append(ord(n)); i += 2; continue
        out.append(ord(c)); i += 1
    return out
def text_of(form, depth=0):
    out = []
    res = form.get("/Resources")
    fonts = {}; xobjs = {}
    if res is not None:
        if "/Font" in res:
            for k in res.Font.keys(): fonts[str(k)] = cmap_of(res.Font[k])
        if "/XObject" in res:
            for k in res.XObject.keys(): xobjs[str(k)] = res.XObject[k]
    data = form.read_bytes().decode("latin1")
    cur = {}
    for m in re.finditer(r"(/[^\s/]+)\s+[-\d.]+\s+Tf|(/[^\s/]+)\s+Do|\(", data):
        if m.group(1): cur = fonts.get(m.group(1), {})
        elif m.group(2):
            if depth < 4 and m.group(2) in xobjs and xobjs[m.group(2)].get("/Subtype") == "/Form":
                out.append(text_of(xobjs[m.group(2)], depth + 1))
        else:
            i = m.end(); lit = ""
            while i < len(data) and data[i] != ")":
                if data[i] == "\\" and i + 1 < len(data):
                    lit += data[i:i + 2]; i += 2
                else:
                    lit += data[i]; i += 1
            if data[i + 1:].lstrip().startswith("Tj"):
                out.append("".join(cur.get(code, chr(code)) for code in unescape(lit)) + " ")
    return "".join(out)
print(text_of(f.AP.N).encode('ascii', 'replace').decode('ascii'))
'@
    WaitFor { try { $o = Run-Py $textProbe @($samplePdf); if ($o -ne 'NOSIG' -and $o.Length -gt 0) { return $true }; Send 'action saveedit' | Out-Null; return $false } catch { return $false } } 'signed PDF saved with appearance stream' 120
    Start-Sleep -Milliseconds 500
    $shown = Run-Py $textProbe @($samplePdf)
    Expect 'R6.13 signed box renders override display text and custom line instead of cert CN' (($shown -match 'Giam doc hien thi') -and ($shown -match 'Phong Phap che') -and ($shown -notmatch 'Chef Cert A')) "text=$shown"

    # -----------------------------------------------------------------------
    # 3. Verify Panel: luôn hiển thị người ký thật của chứng thư
    # -----------------------------------------------------------------------
    Open-Command 'kiem tra chu ky' 'Kiểm tra chữ ký' 'verify-dialog'
    WaitFor {
        $s = State
        $r = Ctrl $s 'verify-refresh'
        $sig = Ctrl $s 'verify-sig-0'
        return ($null -ne $r -and (-not $r.disabled) -and $null -ne $sig)
    } 'verify panel scanned signed document' 60
    $card = Ctrl (State) 'verify-sig-0'
    Expect 'R6.13 verify panel shows real certificate signer info, not display override' (($card.name -match 'Org Alpha|Chef Cert A') -and ($card.name -notmatch 'Giam doc hien thi') -and ($card.value -match '\d{4}-\d{2}-\d{2}')) "card=$($card | ConvertTo-Json -Compress)"
    Send 'key 27' | Out-Null
    WaitFor { $null -eq (Ctrl (State) 'verify-dialog') } 'verify dialog closed' 20

    # -----------------------------------------------------------------------
    # 4. Nơi ký mặc định được nhớ khi mở lại SignDialog
    # -----------------------------------------------------------------------
    Open-Command 'ky tai lieu' 'Ký tài liệu' 'sign-dialog'
    WaitFor { $null -ne (Ctrl (State) 'sign-location') } 'sign dialog reopened' 20
    $loc = [string](Ctrl (State) 'sign-location').value
    Expect 'R6.14 default signing location is pre-filled from settings' ($loc -eq 'Ha Noi') "loc=$loc"
    ClickControl 'sign-dialog-cancel'
    WaitFor { $null -eq (Ctrl (State) 'sign-dialog') } 'sign dialog closed' 20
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
    Restore-Env 'CHEF_E2E_OPEN_PFX' $oldPfx
    if ($proc -and -not $proc.HasExited) { Stop-Process -Id $proc.Id -Force -ErrorAction SilentlyContinue }
    if (Test-Path -LiteralPath $work) { Remove-Item -LiteralPath $work -Recurse -Force -ErrorAction SilentlyContinue }
}

Write-Output "FAILS: $script:fails"
if ($script:fails -gt 0) { exit 1 }
exit 0
