#requires -Version 7.0
<#
.SYNOPSIS
  R6.23 E2E: hand-written sign dialog opened from the command palette, signs with a generated .pfx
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

    function Type-Into([string]$Id, [string]$Text) {
        ClickControl $Id
        Start-Sleep -Milliseconds 300
        Send 'action selectall' | Out-Null
        Start-Sleep -Milliseconds 150
        Send "char $Text" | Out-Null
        WaitFor { $v = [string](Ctrl (State) $Id).value; return ($v.Length -gt 0) } "typed into $Id" 20
        Start-Sleep -Milliseconds 200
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
            Send "scroll 590 400 -240" | Out-Null
            Start-Sleep -Milliseconds 200
        }
        ClickControl $Id
        $opt = "$Id-opt-$Idx"
        WaitFor { $null -ne (Ctrl (State) $opt) } "select option '$opt'" 20
        ClickControl $opt
    }
    function Open-Sign() {
        Open-Command 'ky tai lieu' 'Ký tài liệu' 'sign-dialog'
        ClickControl 'sign-pick'
        ClickControl 'sign-password'
        Start-Sleep -Milliseconds 400
        Send 'char pw123' | Out-Null
        WaitFor { $v = (Ctrl (State) 'sign-password').value; return ([string]$v -ne '') } 'password typed' 20
    }
    function SaveAndWait([int]$Revision) {
        WaitFor { $s = State; return ($null -eq (Ctrl $s 'sign-dialog') -and (Get-CurrentRevisionIndex) -eq $Revision) } "revision $Revision applied" 90
        Send 'action saveedit' | Out-Null
        Start-Sleep -Seconds 2
        Send 'action saveedit' | Out-Null
        Start-Sleep -Seconds 1
    }
    $fields = @'
import sys, pikepdf
d = pikepdf.open(sys.argv[1])
out = []
for f in d.Root.AcroForm.Fields:
    if f.get("/FT") == "/Sig":
        r = [round(float(x)) for x in f.Rect]
        out.append("%s:%s:%s" % (str(f.get("/T")), "signed" if "/V" in f else "empty", ",".join(map(str, r))))
print(";".join(out))
'@
    $verify = 'import sys,warnings,logging; warnings.simplefilter("ignore"); logging.disable(logging.CRITICAL); from pyhanko.pdf_utils.reader import PdfFileReader; from pyhanko.sign.validation import validate_pdf_signature; r=PdfFileReader(open(sys.argv[1],"rb")); sigs=r.embedded_signatures; print(len(sigs), " ".join("intact" if validate_pdf_signature(x).intact else "broken" for x in sigs), " ".join(str(x.sig_object["/ByteRange"][3] + x.sig_object["/ByteRange"][2]) for x in sigs))'
    function Probe([string]$Script) {
        try { return (Run-Py $Script @($samplePdf)) } catch { return 'ERR' }
    }

    # 1) Tạo ô ký trống cho người khác.
    Open-Sign
    ClickAt 'sign-add-field'
    SaveAndWait 1
    WaitFor { (Probe $fields) -match 'empty' } 'empty field saved' 60
    $f1 = Probe $fields
    Expect 'R6.23 an empty signature field is created for someone else' ($f1 -match '^Signature1:empty:36,') "fields=$f1"

    # 1b) Ô trống thứ hai cùng trang: xếp lên trên, không đè ô thứ nhất.
    Open-Sign
    ClickAt 'sign-add-field'
    SaveAndWait 2
    WaitFor { ((Probe $fields) -split ';').Count -eq 2 } 'second empty field saved' 60
    $f1b = Probe $fields
    $parts = $f1b -split ';'
    $r1 = @((($parts[0] -split ':')[2] -split ',') | ForEach-Object { [int]$_ })
    $r2 = @((($parts[1] -split ':')[2] -split ',') | ForEach-Object { [int]$_ })
    Expect 'R6.23 a second empty field is stacked above the first, not on top of it' ($parts[1] -match '^Signature2:empty:' -and $r2[1] -ge $r1[3]) "fields=$f1b"

    # 2) Chọn ô cụ thể: ký vào ô thứ hai, ô thứ nhất vẫn trống, không tạo thêm ô.
    Open-Sign
    PickSelect 'sign-placement' 3
    WaitFor { $null -ne (Ctrl (State) 'sign-field') } 'empty-field picker loaded' 60
    PickSelect 'sign-field' 1
    ClickControl 'sign-dialog-run'
    SaveAndWait 3
    WaitFor { (Probe $fields) -match 'signed' } 'signature saved in the chosen field' 60
    $f2 = Probe $fields
    Expect 'R6.23 signing goes into the chosen field (the second), the first stays empty' ($f2 -match '^Signature1:empty:' -and $f2 -match ';Signature2:signed:' -and ($f2 -split ';').Count -eq 2) "fields=$f2"

    # 3) Người thứ hai ký vào ô còn lại: chữ ký trước vẫn hợp lệ, thứ tự ký được ghi.
    Open-Sign
    PickSelect 'sign-placement' 3
    WaitFor { $null -ne (Ctrl (State) 'sign-field') } 'empty-field picker loaded again' 60
    ClickControl 'sign-dialog-run'
    SaveAndWait 4
    WaitFor { (Probe $verify) -match '^2 ' } 'two signatures saved' 60
    $v = Probe $verify
    Expect 'R6.23 the second signer does not break the first signature' ($v -match '^2 intact intact ') "verify=$v"
    $ends = ($v -split ' ')[3..4]
    Expect 'R6.23 the signing order is recorded in the file (first signature ends before the second)' ([int64]$ends[0] -lt [int64]$ends[1]) "verify=$v"
    $f3 = Probe $fields
    Expect 'R6.23 both ready-made fields are signed and no new field is created' ($f3 -match '^Signature1:signed:' -and $f3 -match ';Signature2:signed:' -and ($f3 -split ';').Count -eq 2) "fields=$f3"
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
