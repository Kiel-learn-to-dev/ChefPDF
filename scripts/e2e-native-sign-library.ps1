#requires -Version 7.0
<#
.SYNOPSIS
  R6.07 E2E: hand-written sign dialog opened from the command palette, signs with a generated .pfx
  through the real chef-core (sign.pades), applies it as a revision and checks the saved signature.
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

$work = Join-Path $env:TEMP ('chef-native-sign-' + [guid]::NewGuid().ToString('N'))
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
import sys
from reportlab.pdfgen import canvas
cv = canvas.Canvas(sys.argv[1], pagesize=(612, 792))
cv.setFont("Helvetica", 12)
cv.drawString(72, 700, "Contract to sign")
cv.showPage()
cv.drawString(72, 700, "Trang 2")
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
    $sigImg = Join-Path $work 'sig.png'
    [void](Run-Py 'import sys; from PIL import Image; im=Image.new("RGBA",(200,80),(255,255,255,0)); [im.putpixel((x,40),(200,0,0,255)) for x in range(10,190)]; im.save(sys.argv[1])' @($sigImg))
    $env:CHEF_E2E_OPEN_IMAGES = $sigImg
    $env:CHEF_E2E = '1'
    $env:CHEF_USER_DATA_DIR = $dataDir
    try {
        $proc = Start-Process -FilePath $Exe -ArgumentList ('"' + $samplePdf + '"') -PassThru -RedirectStandardError $log -WindowStyle Hidden
    } finally {
        Restore-Env 'CHEF_E2E' $oldE2E
        Restore-Env 'CHEF_USER_DATA_DIR' $oldUserData
        Remove-Item Env:CHEF_E2E_OPEN_PFX -ErrorAction SilentlyContinue
        Remove-Item Env:CHEF_E2E_OPEN_IMAGES -ErrorAction SilentlyContinue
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

    $libDir = Join-Path $dataDir 'library'
    function Type-Into([string]$Id, [string]$Text) {
        ClickControl $Id
        Start-Sleep -Milliseconds 300
        Send 'action selectall' | Out-Null
        Start-Sleep -Milliseconds 150
        Send "char $Text" | Out-Null
        WaitFor { $v = [string](Ctrl (State) $Id).value; return ($v.Length -gt 0) } "typed into $Id" 20
        Start-Sleep -Milliseconds 200
    }
    function PickedFiles() { return @(Get-ChildItem $env:TEMP -Filter 'chef-sigpick-*.png' -ErrorAction SilentlyContinue) }

    # 1) Tạo thư viện thật và thêm một ảnh.
    Open-Command 'thu vien chu ky' 'Thư viện chữ ký & con dấu' 'lib-dialog'
    Type-Into 'lib-password' 'matkhau123'
    Type-Into 'lib-confirm' 'matkhau123'
    ClickControl 'lib-dialog-run'
    WaitFor { $null -ne (Ctrl (State) 'lib-add') } 'library vault created' 60
    ClickControl 'lib-add'
    WaitFor { Test-Path (Join-Path $libDir 'sig-index.json') } 'item added to the library' 30
    ClickControl 'lib-dialog-cancel'
    WaitFor { $null -eq (Ctrl (State) 'lib-dialog') } 'library dialog closed' 20

    # 2) Ký bằng ảnh lấy từ thư viện.
    function ScrollTo([string]$Id) {
        # Ngưỡng theo px logic (không phụ thuộc DPR): đầu hộp thoại che đến khoảng 190, chân hộp thoại từ khoảng 750.
        $prevY = $null; $still = 0
        foreach ($i in 1..50) {
            $st = State
            $c = Ctrl $st $Id
            if ($null -ne $c -and $null -ne $c.bounds) {
                $top = [double]$c.bounds[1]; $bottom = $top + [double]$c.bounds[3]
                if ($top -gt 200 -and $bottom -lt 740) { return }
                # Cuộn mà vị trí đứng yên hai lần liền: hết đường cuộn (hộp ngắn hoặc điều khiển ở đáy), bấm như đang thấy.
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
            Send "scroll 590 400 -240" | Out-Null
            Start-Sleep -Milliseconds 200
        }
        ClickControl $Id
        $opt = "$Id-opt-$Idx"
        WaitFor { $null -ne (Ctrl (State) $opt) } "select option '$opt'" 20
        ClickControl $opt
    }
    function Prepare-SignDialog() {
        Open-Command 'ky tai lieu' 'Ký tài liệu' 'sign-dialog'
        ClickControl 'sign-pick'
        ClickControl 'sign-password'
        Start-Sleep -Milliseconds 400
        Send 'char pw123' | Out-Null
        WaitFor { $v = (Ctrl (State) 'sign-password').value; return ([string]$v -ne '') } 'password typed' 20
        PickSelect 'sign-placement' 1
        WaitFor { $null -ne (Ctrl (State) 'sign-image') } 'image layout choices appear' 20
        PickSelect 'sign-image' 1
        WaitFor { $null -ne (Ctrl (State) 'sign-image-lib') } 'library button appears' 20
    }
    function Pick-FromLibrary() {
        ClickAt 'sign-image-lib'
        WaitFor { $null -ne (Ctrl (State) 'sign-lib-password') } 'library asks for the password' 20
        ScrollTo 'sign-lib-password'
        Type-Into 'sign-lib-password' 'sai-mat-khau'
        ClickAt 'sign-lib-unlock'
        Start-Sleep -Seconds 2
        Expect 'R6.07 a wrong library password lists nothing' ($null -eq (Ctrl (State) 'NamedInteger("sign-lib-row", 0)')) 'rows visible after a wrong password'
        ScrollTo 'sign-lib-password'
        Type-Into 'sign-lib-password' 'matkhau123'
        ClickAt 'sign-lib-unlock'
        WaitFor { $null -ne (Ctrl (State) 'NamedInteger("sign-lib-row", 0)') } 'library rows appear after the right password' 30
        ClickAt 'NamedInteger("sign-lib-row", 0)'
        WaitFor { (PickedFiles).Count -eq 1 } 'decrypted image written for the signing job' 20
    }

    Prepare-SignDialog
    Pick-FromLibrary
    ClickControl 'sign-dialog-cancel'
    WaitFor { $null -eq (Ctrl (State) 'sign-dialog') } 'sign dialog closed on cancel' 20
    Expect 'R6.07 cancelling the dialog deletes the decrypted image' ((PickedFiles).Count -eq 0) 'decrypted image left after cancel'

    Prepare-SignDialog
    Pick-FromLibrary
    PickSelect 'sign-date' 2
    ClickAt 'sign-tz'
    Start-Sleep -Milliseconds 300
    ClickControl 'sign-dialog-run'
    WaitFor { $s = State; return ($null -eq (Ctrl $s 'sign-dialog') -and (Get-CurrentRevisionIndex) -eq 1) } 'signature applied as a revision' 90
    Send 'action saveedit' | Out-Null
    $probe = @'
import sys, pikepdf
d = pikepdf.open(sys.argv[1])
acro = d.Root.get("/AcroForm")
sig = [x for x in acro.Fields if x.get("/FT") == "/Sig"] if acro and "/Fields" in acro else []
def has_image(res, depth=0):
    if res is None or depth > 4: return False
    xo = res.get("/XObject")
    if xo is None: return False
    for k in xo.keys():
        o = xo[k]
        if o.get("/Subtype") == "/Image": return True
        if o.get("/Subtype") == "/Form" and has_image(o.get("/Resources"), depth + 1): return True
    return False
if not sig:
    print("nosig")
else:
    f = sig[0]
    w = float(f.Rect[2]) - float(f.Rect[0])
    ap = f.get("/AP")
    n = ap.get("/N") if ap is not None else None
    print("sig", "visible" if w > 1 else "hidden", "image" if (n is not None and has_image(n.get("/Resources"))) else "noimage")
'@
    WaitFor { try { $o = Run-Py $probe @($samplePdf); if ($o -match '^sig') { return $true }; Send 'action saveedit' | Out-Null; return $false } catch { return $false } } 'saved file carries a signature' 120
    Start-Sleep -Seconds 1
    $o = Run-Py $probe @($samplePdf)
    Expect 'R6.15 the signature box is visible and carries the chosen image' ($o -eq 'sig visible image') "probe=$o"
    $textProbe = @'
import sys, re, pikepdf
d = pikepdf.open(sys.argv[1])
f = [x for x in d.Root.AcroForm.Fields if x.get("/FT") == "/Sig"][0]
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
    $shown = Run-Py $textProbe @($samplePdf)
    Expect 'R6.14 the box shows the date in words, with the time zone' ($shown -match '\d{2}\s+\S+\s+\d{2}\s+\S+\s+\d{4}' -and $shown -notmatch '\d{2}/\d{2}/\d{4}' -and $shown -match 'UTC[+-]\d{2}:\d{2}') "text=$shown"
    Expect 'R6.07 the decrypted image is deleted once signing has run' ((PickedFiles).Count -eq 0) 'decrypted image left after signing'
    Expect 'R6.14 the box also shows the signer organization' ($shown -match 'Chef E2E Org') "text=$shown"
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
