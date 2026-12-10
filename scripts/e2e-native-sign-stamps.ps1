#requires -Version 7.0
<#
.SYNOPSIS
  R6.26 E2E: sign dialog with the seam stamp and initials on every page (sign.stampAndSign) through the real
  chef-core; stamps first, then one signature.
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

$work = Join-Path $env:TEMP ('chef-native-signstamps-' + [guid]::NewGuid().ToString('N'))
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

function Get-RevisionCount() {
    $sessionsRoot = Join-Path $dataDir 'sessions'
    $metaFile = Get-ChildItem -LiteralPath $sessionsRoot -Filter 'meta.json' -Recurse -ErrorAction SilentlyContinue | Select-Object -First 1
    if ($null -eq $metaFile) { return 0 }
    return @((Get-Content -LiteralPath $metaFile.FullName -Raw | ConvertFrom-Json).revisions).Count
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
cv.drawString(72, 700, "Second page")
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
    $stampPng = Join-Path $work 'seam.png'
    [void](Run-Py 'import sys; from PIL import Image; Image.new("RGBA", (300, 200), (200, 30, 30, 255)).save(sys.argv[1])' @($stampPng))
    $env:CHEF_E2E_OPEN_IMAGES = $stampPng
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
    function Fill-SignDialog([string]$Password, [string]$Reason) {
        ClickControl 'sign-pick'
        ClickControl 'sign-password'
        Start-Sleep -Milliseconds 400
        Send "char $Password" | Out-Null
        WaitFor { $v = (Ctrl (State) 'sign-password').value; return ([string]$v -ne '') } 'password typed' 20
        ClickControl 'sign-reason'
        Start-Sleep -Milliseconds 400
        Send "char $Reason" | Out-Null
        WaitFor { $v = (Ctrl (State) 'sign-reason').value; return ([string]$v -match $Reason) } 'reason typed' 20
        ClickAt 'sign-seam'
        ClickAt 'sign-seam-pick'
        ClickAt 'sign-initials'
    }

    Open-Command 'ky tai lieu' 'Ký tài liệu' 'sign-dialog'
    $run = Ctrl (State) 'sign-dialog-run'
    Expect 'R6.26 sign button is disabled until a certificate file is chosen' ($null -ne $run -and $run.disabled) 'run enabled without a file'

    # R6.26 tiêu chí 3: sai mật khẩu .pfx thì ký và đóng dấu đều không để lại gì (không revision mới, file không đổi)
    $hashBefore = (Get-FileHash -LiteralPath $samplePdf -Algorithm SHA256).Hash
    $revBefore = Get-CurrentRevisionIndex
    $revCountBefore = Get-RevisionCount
    Fill-SignDialog 'saimatkhau' 'Thu sai'
    ClickControl 'sign-dialog-run'
    WaitFor {
        $s = State
        return (@($s.jobs.items | Where-Object { $_.opId -eq 'sign.stampAndSign' -and $_.status -ne 'running' -and $_.status -ne 'queued' }).Count -gt 0)
    } 'wrong-password sign job finished' 90
    $badJob = @((State).jobs.items | Where-Object { $_.opId -eq 'sign.stampAndSign' })[0]
    Expect 'R6.26 wrong .pfx password fails the stamp-and-sign job' ($badJob.status -eq 'failed' -and ([string]$badJob.error) -match 'password') "job=$($badJob | ConvertTo-Json -Compress)"
    # Phiên có thể được lập khi việc ký bắt đầu (bản gốc là revision 0); thất bại thì không được thêm revision nào sau đó
    Expect 'R6.26 failed attempt adds no revision' ((Get-RevisionCount) -le 1 -and (Get-CurrentRevisionIndex) -le 0) "revisions before=$revCountBefore now=$(Get-RevisionCount); index before=$revBefore now=$(Get-CurrentRevisionIndex)"
    Expect 'R6.26 failed attempt leaves the file bytes unchanged' ((Get-FileHash -LiteralPath $samplePdf -Algorithm SHA256).Hash -eq $hashBefore) 'sample file changed after a failed sign'

    # Lần ký đúng mật khẩu trên cùng tài liệu: dấu đóng đúng một lần, chữ ký còn nguyên
    Open-Command 'ky tai lieu' 'Ký tài liệu' 'sign-dialog'
    Fill-SignDialog 'pw123' 'Duyet hop dong'
    Send "screenshot $(Join-Path $env:TEMP 'chef-sign-dialog.bmp')" | Out-Null
    ClickControl 'sign-dialog-run'
    WaitFor { $s = State; return ($null -eq (Ctrl $s 'sign-dialog') -and (Get-CurrentRevisionIndex) -eq 1) } 'signature applied as a revision' 90
    Expect 'R6.26 signing created revision 1' ((Get-CurrentRevisionIndex) -eq 1) "rev $((Get-CurrentRevisionIndex))"
    WaitFor {
        $ok = @((State).jobs.items | Where-Object { $_.opId -eq 'sign.stampAndSign' -and $_.status -eq 'finished' })
        return ($ok.Count -eq 1)
    } 'stamp-and-sign job finished' 60
    Send 'action saveedit' | Out-Null
    $probe = @'
import pikepdf, sys, warnings
warnings.simplefilter("ignore")
import pypdfium2 as pdfium
d = pikepdf.open(sys.argv[1])
sig = any(x.get("/FT") == "/Sig" for x in d.Root.AcroForm.Fields) if "/AcroForm" in d.Root else False
pdf = pdfium.PdfDocument(sys.argv[1])
kn = sum(pdf[i].get_textpage().get_text_range().count("KN") for i in range(len(pdf)))
imgs = 0
for pg in d.pages:
    stack = [pg.Resources]
    found = False
    while stack:
        r = stack.pop()
        xo = r.get("/XObject")
        if xo is None:
            continue
        for k, v in xo.items():
            if v.get("/Subtype") == "/Image":
                found = True
            elif "/Resources" in v:
                stack.append(v.Resources)
    imgs += 1 if found else 0
print("signed" if sig else "unsigned", "kn=%d" % kn, "img=%d" % imgs)
'@
    WaitFor { $o = Run-Py $probe @($samplePdf); return ($o -match '^signed') } 'saved file carries a signature' 60
    Start-Sleep -Seconds 1
    $o = Run-Py $probe @($samplePdf)
    Expect 'R6.26 signed, initials and seam image on both pages' ($o -eq 'signed kn=2 img=2') "probe=$o"
    $verify = 'import sys,warnings; warnings.simplefilter("ignore"); from pyhanko.pdf_utils.reader import PdfFileReader; print(len(PdfFileReader(open(sys.argv[1],"rb")).embedded_signatures))'
    $n = Run-Py $verify @($samplePdf)
    Expect 'R6.26 one embedded signature' ($n -eq '1') "count=$n"

    # R6.26 tiêu chí 2: dấu đóng trước, ký sau => chữ ký bao trọn file, chưa có sửa đổi nào sau khi ký
    $integrity = @'
import sys, warnings
warnings.simplefilter("ignore")
from pyhanko.pdf_utils.reader import PdfFileReader
from pyhanko.sign.validation import validate_pdf_signature
from pyhanko_certvalidator import ValidationContext
r = PdfFileReader(open(sys.argv[1], "rb"))
emb = r.embedded_signatures[0]
vc = ValidationContext(trust_roots=[emb.signer_cert])
st = validate_pdf_signature(emb, vc)
print("intact=%s valid=%s coverage=%s mod=%s" % (st.intact, st.valid, st.coverage.name, st.modification_level.name))
'@
    $integ = Run-Py $integrity @($samplePdf)
    Expect 'R6.26 signature stays intact after stamping' ($integ -eq 'intact=True valid=True coverage=ENTIRE_FILE mod=NONE') "pyHanko: $integ"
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
