#requires -Version 7.0
<#
.SYNOPSIS
  R6.20 E2E: sign dialog placing the signature below an anchor text (sign.findAnchors, sign.placeFromAnchor,
  sign.pades) through the real chef-core.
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

$work = Join-Path $env:TEMP ('chef-native-signanchor-' + [guid]::NewGuid().ToString('N'))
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
from reportlab.pdfbase import pdfmetrics
from reportlab.pdfbase.ttfonts import TTFont
pdfmetrics.registerFont(TTFont("Arial", "C:/Windows/Fonts/arial.ttf"))
cv = canvas.Canvas(sys.argv[1], pagesize=(612, 792))
cv.setFont("Helvetica", 12)
cv.drawString(72, 700, "Contract to sign")
cv.drawString(300, 300, "SIGNER")
cv.setFont("Arial", 12)
cv.drawString(72, 600, "GIÁM ĐỐC")
cv.drawString(72, 450, "GIÁM ĐỐC")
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
        return ($null -ne $s.view -and [int]$s.view.pageCount -eq 1)
    } 'initial 1-page sample.pdf loaded'

    function ScrollTo([string]$Id) {
        $prevY = $null; $still = 0
        foreach ($i in 1..50) {
            $c = Ctrl (State) $Id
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
    Open-Command 'ky tai lieu' 'Ký tài liệu' 'sign-dialog'
    $run = Ctrl (State) 'sign-dialog-run'
    Expect 'R6.20 sign button is disabled until a certificate file is chosen' ($null -ne $run -and $run.disabled) 'run enabled without a file'
    ClickControl 'sign-pick'
    ClickControl 'sign-password'
    Start-Sleep -Milliseconds 400
    Send 'char pw123' | Out-Null
    WaitFor { $v = (Ctrl (State) 'sign-password').value; return ([string]$v -ne '') } 'password typed' 20
    ClickControl 'sign-reason'
    Start-Sleep -Milliseconds 400
    Send 'char Duyet hop dong' | Out-Null
    WaitFor { $v = (Ctrl (State) 'sign-reason').value; return ([string]$v -match 'Duyet hop dong') } 'reason typed' 20
    PickSelect 'sign-placement' 2
    ClickControl 'sign-anchor'
    Start-Sleep -Milliseconds 400
    Send 'char signer' | Out-Null
    WaitFor { $v = (Ctrl (State) 'sign-anchor').value; return ([string]$v -eq 'signer') } 'anchor typed' 20
    Send "screenshot $(Join-Path $env:TEMP 'chef-sign-dialog.bmp')" | Out-Null
    ClickControl 'sign-dialog-run'
    WaitFor { $s = State; return ($null -eq (Ctrl $s 'sign-dialog') -and (Get-CurrentRevisionIndex) -eq 1) } 'signature applied as a revision' 90
    Expect 'R6.20 signing created revision 1' ((Get-CurrentRevisionIndex) -eq 1) "rev $((Get-CurrentRevisionIndex))"
    Send 'action saveedit' | Out-Null
    $probe = 'import pikepdf,sys; d=pikepdf.open(sys.argv[1]); f=d.Root.AcroForm.Fields; s=[x for x in f if x.get("/FT")=="/Sig"]; v=s[0].V if s else None; r=[float(x) for x in s[0].Rect] if s else [0,0,0,0]; vis=(r[2]-r[0]>1); below=(r[3]<=300 and r[0]<=330<=r[2]); print("signed" if v is not None else "unsigned", str(v.get("/Reason")) if v is not None else "", "visible" if vis else "hidden", "below" if (vis and below) else "misplaced")'
    WaitFor { $o = Run-Py $probe @($samplePdf); return ($o -match '^signed') } 'saved file carries a signature' 60
    Start-Sleep -Seconds 1
    $o = Run-Py $probe @($samplePdf)
    Expect 'R6.20 visible signature box sits below the anchor text' ($o -eq 'signed Duyet hop dong visible below') "probe=$o"
    $verify = 'import sys,warnings; warnings.simplefilter("ignore"); from pyhanko.pdf_utils.reader import PdfFileReader; r=PdfFileReader(open(sys.argv[1],"rb")); print(len(r.embedded_signatures))'
    $n = Run-Py $verify @($samplePdf)
    Expect 'R6.20 one embedded signature' ($n -eq '1') "count=$n"

    function Open-AnchorSign([string]$Anchor) {
        Open-Command 'ky tai lieu' 'Ký tài liệu' 'sign-dialog'
        ClickControl 'sign-pick'
        ClickControl 'sign-password'
        Start-Sleep -Milliseconds 400
        Send 'char pw123' | Out-Null
        WaitFor { $v = (Ctrl (State) 'sign-password').value; return ([string]$v -ne '') } 'password typed' 20
        PickSelect 'sign-placement' 2
        ClickControl 'sign-anchor'
        Start-Sleep -Milliseconds 300
        Send 'action selectall' | Out-Null
        Start-Sleep -Milliseconds 150
        Send "char $Anchor" | Out-Null
        WaitFor { $v = (Ctrl (State) 'sign-anchor').value; return ([string]$v -eq $Anchor) } "anchor '$Anchor' typed" 20
    }

    # 2) Chữ mốc có dấu, gõ không dấu; bên phải chỗ cuối cùng. Chữ mốc lần trước được nhớ thành nút.
    Open-Command 'ky tai lieu' 'Ký tài liệu' 'sign-dialog'
    PickSelect 'sign-placement' 2
    $chip = Ctrl (State) 'NamedInteger("sign-anchor-chip", 0)'
    Expect 'R6.20 the anchor used last time is offered as a button' ($null -ne $chip -and [string]$chip.name -eq 'signer') "chip=$($chip | ConvertTo-Json -Compress)"
    Send 'key 27' | Out-Null
    WaitFor { $null -eq (Ctrl (State) 'sign-dialog') } 'sign dialog closed' 20
    Open-AnchorSign 'giam doc'
    PickSelect 'sign-anchor-pos' 2
    PickSelect 'sign-anchor-which' 1
    ScrollTo 'sign-dialog-run'
    ClickControl 'sign-dialog-run'
    WaitFor { $s = State; return ($null -eq (Ctrl $s 'sign-dialog') -and (Get-CurrentRevisionIndex) -eq 2) } 'second signature applied' 90
    Send 'action saveedit' | Out-Null
    $probe2 = 'import pikepdf,sys; d=pikepdf.open(sys.argv[1]); s=[x for x in d.Root.AcroForm.Fields if x.get("/FT")=="/Sig"]; r=[float(x) for x in s[-1].Rect] if len(s)>1 else [0,0,0,0]; print(len(s), "right" if r[0]>=120 else "notright", "last" if (r[1]<=462 and r[3]>=445) else "notlast", ",".join(str(round(x)) for x in r))'
    WaitFor { $o = Run-Py $probe2 @($samplePdf); return ($o -match '^2 ') } 'saved file carries the second signature' 60
    Start-Sleep -Seconds 1
    $o2 = Run-Py $probe2 @($samplePdf)
    Expect 'R6.20 "giam doc" finds "GIÁM ĐỐC"; the box sits right of the last occurrence' ($o2 -match '^2 right last ') "probe=$o2"
    $n2 = Run-Py 'import sys,warnings,logging; warnings.simplefilter("ignore"); logging.disable(logging.CRITICAL); from pyhanko.pdf_utils.reader import PdfFileReader; from pyhanko.sign.validation import validate_pdf_signature; r=PdfFileReader(open(sys.argv[1],"rb")); print(" ".join("intact" if validate_pdf_signature(x).intact else "broken" for x in r.embedded_signatures))' @($samplePdf)
    Expect 'R6.20 both signatures stay intact' ($n2 -eq 'intact intact') "verify=$n2"

    # 3) Không tìm thấy chữ mốc: báo, không ký, không tạo bước mới.
    Open-AnchorSign 'khong co chu nay'
    ClickControl 'sign-dialog-run'
    Start-Sleep -Seconds 6
    Expect 'R6.20 a missing anchor is reported and nothing is signed' (($null -ne (Ctrl (State) 'sign-dialog')) -and ((Get-CurrentRevisionIndex) -eq 2)) "rev $((Get-CurrentRevisionIndex))"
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
