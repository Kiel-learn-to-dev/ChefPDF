#requires -Version 7.0
<#
.SYNOPSIS
  R6.21 E2E: signing with level B-T through the real chef-core against a LOCAL RFC 3161 server (no real TSA is called): the
  first configured server is dead, the second answers (fallback); level B-B carries no timestamp and calls no server.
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

$work = Join-Path $env:TEMP ('chef-native-signcertify-' + [guid]::NewGuid().ToString('N'))
$dataDir = Join-Path $work 'userdata'
$outDir = Join-Path $work 'out'
$log = Join-Path $work 'app.log'
$samplePdf = Join-Path $work 'sample.pdf'
$extractedTxt = Join-Path $work 'sample.txt'
$compressedPdf = Join-Path $work 'sample-nen.pdf'

$oldE2E = $env:CHEF_E2E
$oldUserData = $env:CHEF_USER_DATA_DIR
$proc = $null
$tsaProc = $null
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


    $mkSample = @'
import sys
from reportlab.pdfgen import canvas
cv = canvas.Canvas(sys.argv[1], pagesize=(612, 792))
cv.setFont("Helvetica", 12)
cv.drawString(72, 700, "Contract to sign")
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
    # A local RFC 3161 timestamp server (never a real one). Every request is appended to a hits file.
    $tsaScript = @'
import sys, datetime
from http.server import ThreadingHTTPServer, BaseHTTPRequestHandler
from asn1crypto import tsp, x509 as ax, keys
from cryptography import x509
from cryptography.x509.oid import NameOID, ExtendedKeyUsageOID
from cryptography.hazmat.primitives import hashes, serialization
from cryptography.hazmat.primitives.asymmetric import rsa
from pyhanko.sign.timestamps.dummy_client import DummyTimeStamper
port_file, hits_file = sys.argv[1], sys.argv[2]
key = rsa.generate_private_key(public_exponent=65537, key_size=2048)
name = x509.Name([x509.NameAttribute(NameOID.COMMON_NAME, 'Chef E2E TSA')])
now = datetime.datetime.now(datetime.timezone.utc)
cert = (x509.CertificateBuilder().subject_name(name).issuer_name(name).public_key(key.public_key())
        .serial_number(x509.random_serial_number()).not_valid_before(now - datetime.timedelta(days=1))
        .not_valid_after(now + datetime.timedelta(days=30))
        .add_extension(x509.BasicConstraints(ca=False, path_length=None), critical=True)
        .add_extension(x509.ExtendedKeyUsage([ExtendedKeyUsageOID.TIME_STAMPING]), critical=True)
        .sign(key, hashes.SHA256()))
stamper = DummyTimeStamper(
    tsa_cert=ax.Certificate.load(cert.public_bytes(serialization.Encoding.DER)),
    tsa_key=keys.PrivateKeyInfo.load(key.private_bytes(serialization.Encoding.DER, serialization.PrivateFormat.PKCS8, serialization.NoEncryption())),
    certs_to_embed=None)
class H(BaseHTTPRequestHandler):
    def log_message(self, *a): pass
    def do_POST(self):
        body = self.rfile.read(int(self.headers.get('Content-Length', '0')))
        reply = stamper.request_tsa_response(tsp.TimeStampReq.load(body)).dump()
        with open(hits_file, 'a') as f: f.write('hit\n')
        self.send_response(200); self.send_header('Content-Type', 'application/timestamp-reply')
        self.send_header('Content-Length', str(len(reply))); self.end_headers(); self.wfile.write(reply)
srv = ThreadingHTTPServer(('127.0.0.1', 0), H)
open(port_file, 'w').write(str(srv.server_address[1]))
srv.serve_forever()
'@
    $deadPort = Run-Py 'import socket; s = socket.socket(); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1])' @()
    $tsaFile = Join-Path $work 'tsa.py'
    [System.IO.File]::WriteAllText($tsaFile, $tsaScript, [System.Text.UTF8Encoding]::new($false))
    $portFile = Join-Path $work 'tsa.port'
    $hitsFile = Join-Path $work 'tsa.hits'
    $tsaProc = Start-Process -FilePath $py -ArgumentList @('"' + $tsaFile + '"', '"' + $portFile + '"', '"' + $hitsFile + '"') -PassThru -WindowStyle Hidden
    WaitFor { (Test-Path -LiteralPath $portFile) -and ([string](Get-Content -LiteralPath $portFile -Raw)).Trim() -ne '' } 'local TSA listening' 30
    $livePort = ([string](Get-Content -LiteralPath $portFile -Raw)).Trim()
    function Hits() { if (Test-Path -LiteralPath $hitsFile) { return @(Get-Content -LiteralPath $hitsFile).Count } else { return 0 } }
    Write-Output "INFO local TSA on port $livePort, dead port $deadPort"
    $probeTs = 'import sys,warnings; warnings.simplefilter("ignore"); from pyhanko.pdf_utils.reader import PdfFileReader; r=PdfFileReader(open(sys.argv[1],"rb")); sigs=r.embedded_signatures; u=(sigs[0].signer_info["unsigned_attrs"].native or []) if sigs else []; print(len(sigs), "ts" if any(a["type"]=="signature_time_stamp_token" for a in u) else "nots")'
    function Run-Session([int]$LevelIdx, [string[]]$Urls, [string]$Tag) {
        [void](Run-Py $mkSample @($samplePdf))
        $settings = (@{ theme = 'light'; language = 'vi'; defaultSaveDir = $outDir; recentFiles = @(); prefs = @{}; tsaUrls = $Urls } | ConvertTo-Json -Depth 4)
        [System.IO.File]::WriteAllText((Join-Path $dataDir 'settings.json'), $settings, [System.Text.UTF8Encoding]::new($false))
        Get-ChildItem -LiteralPath (Join-Path $dataDir 'sessions') -ErrorAction SilentlyContinue | Remove-Item -Recurse -Force -ErrorAction SilentlyContinue
        $log = Join-Path $work "app-$Tag.log"
        $script:log = $log
        $script:pipe = $null; $script:token = $null
        $env:CHEF_E2E_OPEN_PFX = $pfxPath
        $env:CHEF_E2E = '1'
        $env:CHEF_USER_DATA_DIR = $dataDir
        try {
            $script:proc = Start-Process -FilePath $Exe -ArgumentList ('"' + $samplePdf + '"') -PassThru -RedirectStandardError $log -WindowStyle Hidden
        } finally {
            Restore-Env 'CHEF_E2E' $oldE2E
            Restore-Env 'CHEF_USER_DATA_DIR' $oldUserData
            Remove-Item Env:CHEF_E2E_OPEN_PFX -ErrorAction SilentlyContinue
        }
        $proc = $script:proc
        WaitFor {
            if (-not (Test-Path -LiteralPath $log)) { return $false }
            $text = [string](Get-Content -LiteralPath $log -Raw -ErrorAction SilentlyContinue)
            $script:pipe = [regex]::Match($text, 'chef-native-\d+').Value
            $script:token = [regex]::Match($text, 'CHEF_DEBUG_TOKEN=([0-9a-f]+)').Groups[1].Value
            return ($script:pipe -and $script:token)
        } 'debug pipe/token'
        WaitFor { $st = State; return ($null -ne $st.view -and [int]$st.view.pageCount -eq 1) } "$Tag document loaded"
        Open-Command 'ky tai lieu' 'Ký tài liệu' 'sign-dialog'
        ClickControl 'sign-pick'
        ClickControl 'sign-password'
        Start-Sleep -Milliseconds 400
        Send 'char pw123' | Out-Null
        WaitFor { $v = (Ctrl (State) 'sign-password').value; return ([string]$v -ne '') } 'password typed' 20
        if ($LevelIdx -gt 0) {
            ClickControl 'sign-level'
            WaitFor { $null -ne (Ctrl (State) "sign-level-opt-$LevelIdx") } 'level options' 20
            ClickControl "sign-level-opt-$LevelIdx"
        }
        ClickControl 'sign-dialog-run'
        WaitFor { $st = State; return ($null -eq (Ctrl $st 'sign-dialog') -and (Get-CurrentRevisionIndex) -eq 1) } 'signature applied as a revision' 120
        Send 'action saveedit' | Out-Null
        $script:saveTry = 0
        WaitFor { try { $o = Run-Py $probeTs @($samplePdf) } catch { $o = '' }; if ($o -match '^1 ') { return $true }; $script:saveTry++; if ($script:saveTry % 4 -eq 0) { Send 'action saveedit' | Out-Null }; return $false } 'saved file carries a signature' 90
        Start-Sleep -Seconds 1
        $res = Run-Py $probeTs @($samplePdf)
        Send 'quit' | Out-Null
        [void]$script:proc.WaitForExit(5000)
        if (-not $script:proc.HasExited) { Stop-Process -Id $script:proc.Id -Force -ErrorAction SilentlyContinue }
        return $res
    }

    # B-T with the first server dead and the second alive: the signature still gets its timestamp from the second one.
    $before = Hits
    $res = Run-Session 1 @("http://127.0.0.1:$deadPort/tsa", "http://127.0.0.1:$livePort/tsa") 'bt'
    Write-Output "INFO B-T result: $res; TSA hits $before -> $(Hits)"
    Expect 'R6.21 (3) level B-T: the signature in the file carries a timestamp token' ($res -eq '1 ts') "probe=$res"
    Expect 'R6.21 (1) the first (dead) server is skipped and the second one answers (pyHanko asks twice: size probe and real request)' ((Hits) -ge ($before + 1)) "hits $before -> $(Hits)"
    # B-B (the default) with the same settings: no timestamp, the server is not called.
    $before = Hits
    $res = Run-Session 0 @("http://127.0.0.1:$deadPort/tsa", "http://127.0.0.1:$livePort/tsa") 'bb'
    Write-Output "INFO B-B result: $res; TSA hits $before -> $(Hits)"
    Expect 'R6.21 (3) level B-B: the signature carries no timestamp token' ($res -eq '1 nots') "probe=$res"
    Expect 'R6.21 (3) level B-B: no timestamp server is called' ((Hits) -eq $before) "hits $before -> $(Hits)"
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
    if ($tsaProc -and -not $tsaProc.HasExited) { Stop-Process -Id $tsaProc.Id -Force -ErrorAction SilentlyContinue }
    if (Test-Path -LiteralPath $work) { Remove-Item -LiteralPath $work -Recurse -Force -ErrorAction SilentlyContinue }
}

Write-Output "FAILS: $script:fails"
if ($script:fails -gt 0) { exit 1 }
exit 0
