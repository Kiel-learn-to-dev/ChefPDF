#requires -Version 7.0
<#
.SYNOPSIS
  R6.27 + R6.28 E2E: the signature panel shows all three states on files signed with a generated test certificate:
  unknown (certificate not in the trust store), valid (after adding it in the trust dialog), invalid (file changed after
  signing). Signing is done by pyHanko directly with a PFX file; no USB token is touched.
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

$work = Join-Path $env:TEMP ('chef-native-verify-states-' + [guid]::NewGuid().ToString('N'))
$dataDir = Join-Path $work 'userdata'
$outDir = Join-Path $work 'out'
$log = Join-Path $work 'app.log'
$samplePdf = Join-Path $work 'sample.pdf'
$signedPdf = Join-Path $work 'signed.pdf'
$tamperedPdf = Join-Path $work 'tampered.pdf'
$warnedPdf = Join-Path $work 'warned.pdf'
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

    $mkAll = @'
import sys, datetime
import pikepdf
from cryptography import x509
from cryptography.x509.oid import NameOID
from cryptography.hazmat.primitives import hashes, serialization
from cryptography.hazmat.primitives.asymmetric import rsa
from cryptography.hazmat.primitives.serialization import pkcs12
from pyhanko.sign import signers
from pyhanko.pdf_utils.incremental_writer import IncrementalPdfFileWriter
work = sys.argv[1]
def path(name): return work + '/' + name
pdf = pikepdf.new()
font = pdf.make_indirect(pikepdf.Dictionary(Type=pikepdf.Name.Font, Subtype=pikepdf.Name.Type1, BaseFont=pikepdf.Name.Helvetica))
pdf.add_blank_page(page_size=(612, 792))
pg = pdf.pages[0]
pg.Resources = pikepdf.Dictionary(Font=pikepdf.Dictionary(F1=font))
pg.Contents = pdf.make_stream(b"BT /F1 24 Tf 72 700 Td (Hello Contract) Tj ET")
pdf.save(path('sample.pdf'), compress_streams=False)
now = datetime.datetime.now(datetime.timezone.utc)
def make(cn, issuer_name, issuer_key, ca, pathlen=None):
    key = rsa.generate_private_key(public_exponent=65537, key_size=2048)
    name = x509.Name([x509.NameAttribute(NameOID.COMMON_NAME, cn)])
    b = (x509.CertificateBuilder().subject_name(name).issuer_name(issuer_name or name).public_key(key.public_key())
         .serial_number(x509.random_serial_number()).not_valid_before(now - datetime.timedelta(days=1))
         .not_valid_after(now + datetime.timedelta(days=365))
         .add_extension(x509.BasicConstraints(ca=ca, path_length=pathlen), critical=True)
         .add_extension(x509.KeyUsage(digital_signature=True, content_commitment=not ca, key_encipherment=False, data_encipherment=False, key_agreement=False, key_cert_sign=ca, crl_sign=ca, encipher_only=False, decipher_only=False), critical=True))
    return key, b.sign(issuer_key or key, hashes.SHA256())
def save_signer(prefix, key, cert, others):
    open(path(prefix + '.pem'), 'wb').write(cert.public_bytes(serialization.Encoding.PEM))
    open(path(prefix + '.pfx'), 'wb').write(pkcs12.serialize_key_and_certificates(b'e2e', key, cert, others, serialization.BestAvailableEncryption(b'pw123')))
    return signers.SimpleSigner.load_pkcs12(path(prefix + '.pfx'), passphrase=b'pw123')
def sign(signer, src, dst, field):
    with open(src, 'rb') as inf:
        out = signers.sign_pdf(IncrementalPdfFileWriter(inf), signers.PdfSignatureMetadata(field_name=field, reason='E2E'), signer=signer)
    open(dst, 'wb').write(out.getvalue())
# 1. a self-signed signer that is its own root (certificate "Chef States Signer"; the .pem is the file to trust)
key, cert = make('Chef States Signer', None, None, True)
own = save_signer('own', key, cert, None)
sign(own, path('sample.pdf'), path('signed.pdf'), 'Signature1')
data = open(path('signed.pdf'), 'rb').read()
assert data.count(b'Hello Contract') == 1
open(path('tampered.pdf'), 'wb').write(data.replace(b'Hello Contract', b'Jello Contract'))
# the same signer signs a second time: the first signature now has a later change in the file (a signature field added)
sign(own, path('signed.pdf'), path('warned.pdf'), 'Signature2')
# 2. root -> intermediate -> leaf; only the root is trusted, the intermediate travels in the PFX and in the signature
root_key, root = make('Chef States Root', None, None, True)
inter_key, inter = make('Chef States Intermediate', root.subject, root_key, True, 0)
leaf_key, leaf = make('Chef States Leaf', inter.subject, inter_key, False)
open(path('chainroot.pem'), 'wb').write(root.public_bytes(serialization.Encoding.PEM))
chain_signer = save_signer('leaf', leaf_key, leaf, [inter])
sign(chain_signer, path('sample.pdf'), path('chain.pdf'), 'Signature1')
'@
    [void](Run-Py $mkAll @($work.Replace('\', '/')))
    $ownPem = Join-Path $work 'own.pem'
    $chainRootPem = Join-Path $work 'chainroot.pem'
    $chainPdf = Join-Path $work 'chain.pdf'

    function Start-App([string]$Pdf, [string]$LogName, [string]$Cert) {
        $script:pipe = $null; $script:token = $null
        $script:log = Join-Path $work $LogName
        $log = $script:log
        $env:CHEF_E2E_OPEN_CERT = $Cert
        $env:CHEF_E2E = '1'
        $env:CHEF_USER_DATA_DIR = $dataDir
        try {
            $script:proc = Start-Process -FilePath $Exe -ArgumentList ('"' + $Pdf + '"') -PassThru -RedirectStandardError $log -WindowStyle Hidden
        } finally {
            Restore-Env 'CHEF_E2E' $oldE2E
            Restore-Env 'CHEF_USER_DATA_DIR' $oldUserData
            Remove-Item Env:CHEF_E2E_OPEN_CERT -ErrorAction SilentlyContinue
        }
        $proc = $script:proc
        WaitFor {
            if (-not (Test-Path -LiteralPath $log)) { return $false }
            $text = [string](Get-Content -LiteralPath $log -Raw -ErrorAction SilentlyContinue)
            $script:pipe = [regex]::Match($text, 'chef-native-\d+').Value
            $script:token = [regex]::Match($text, 'CHEF_DEBUG_TOKEN=([0-9a-f]+)').Groups[1].Value
            return ($script:pipe -and $script:token)
        } 'debug pipe/token'
        WaitFor { $st = State; return ($null -ne $st.view -and [int]$st.view.pageCount -eq 1) } "$LogName document loaded"
    }
    function Stop-App() {
        Send 'quit' | Out-Null
        [void]$script:proc.WaitForExit(5000)
        if (-not $script:proc.HasExited) { Stop-Process -Id $script:proc.Id -Force -ErrorAction SilentlyContinue }
    }
    function Verify-Card([int]$Index = 0) {
        # Opens the signature panel (or refreshes it), returns the card name ("<status> · <signer>") of signature $Index.
        $existing = Ctrl (State) 'verify-dialog'
        if ($null -eq $existing) { Open-Command 'kiem tra chu ky' 'Kiểm tra chữ ký' 'verify-dialog' }
        else { ClickControl 'verify-refresh' }
        Start-Sleep -Milliseconds 400
        WaitFor { $c = Ctrl (State) "verify-sig-$Index"; $e = Ctrl (State) 'verify-error'; if ($null -ne $e) { throw "verify error: $($e.value)" }; return ($null -ne $c) } 'signature card' 90
        return [string](Ctrl (State) "verify-sig-$Index").name
    }
    function Close-Verify() { Send 'key 27' | Out-Null; WaitFor { $null -eq (Ctrl (State) 'verify-dialog') } 'verify dialog closed' }
    function Chain-Text() {
        ClickControl 'verify-detail-0'
        WaitFor { $null -ne (Ctrl (State) 'verify-chain-0') } 'chain shown' 20
        return [string](Ctrl (State) 'verify-chain-0').value
    }
    function Add-Trust() {
        Open-Command 'kho tin cay' 'Kho chứng thư tin cậy' 'trust-dialog'
        WaitFor { $c = Ctrl (State) 'trust-add'; return ($null -ne $c -and (-not $c.disabled)) } 'trust list loaded' 60
        Start-Sleep -Milliseconds 600
        ClickControl 'trust-dialog-run'
        WaitFor { @((State).controls.controls | Where-Object { $_.id -like 'trust-remove-*' }).Count -eq 1 } 'test certificate added to the trust store' 60
        Start-Sleep -Milliseconds 400
        Send 'key 27' | Out-Null
        WaitFor { $null -eq (Ctrl (State) 'trust-dialog') } 'trust dialog closed'
    }
    function Remove-Trust() {
        Open-Command 'kho tin cay' 'Kho chứng thư tin cậy' 'trust-dialog'
        WaitFor { $c = Ctrl (State) 'trust-add'; return ($null -ne $c -and (-not $c.disabled)) } 'trust list loaded' 60
        Start-Sleep -Milliseconds 600
        $ids = @((State).controls.controls | Where-Object { $_.id -like 'trust-remove-*' } | ForEach-Object { $_.id })
        if ($ids.Count -ne 1) { throw "expected one user certificate, found $($ids.Count)" }
        ClickControl $ids[0]
        WaitFor { @((State).controls.controls | Where-Object { $_.id -like 'trust-remove-*' }).Count -eq 0 } 'test certificate removed' 60
        Send 'key 27' | Out-Null
        WaitFor { $null -eq (Ctrl (State) 'trust-dialog') } 'trust dialog closed'
    }

    # Session 1: signed.pdf (a self-signed signer). Not in the trust store: unknown; after adding it: valid.
    Start-App $signedPdf 'app1.log' $ownPem
    $card = Verify-Card
    Write-Output "INFO untrusted card: $card"
    Expect 'R6.27 (1) a correctly signed file whose certificate is not in the trust store reads "Chưa xác định"' ($card -like 'Chưa xác định ·*' -and $card -like '*Chef States Signer*') "card=$card"
    Expect 'R6.28 (3) the certificate outside the store is reported as not trusted in the chain' ((Chain-Text) -match 'Chưa tin cậy') 'chain does not say "Chưa tin cậy"'
    Close-Verify
    Add-Trust
    $card = Verify-Card
    Write-Output "INFO trusted card: $card"
    Expect 'R6.27 (1) after adding the certificate to the trust store the same file reads exactly "Hợp lệ"' ($card -like 'Hợp lệ ·*' -and $card -like '*Chef States Signer*') "card=$card"
    $chainText = Chain-Text
    Expect 'R6.28 (3) the chain now marks the certificate as trusted' ($chainText -match 'Tin cậy' -and $chainText -notmatch 'Chưa tin cậy') "chain=$chainText"
    Close-Verify
    Stop-App

    # Session 2 (same user data, certificate still trusted): one changed byte inside the signed range.
    Start-App $tamperedPdf 'app2.log' $ownPem
    $card = Verify-Card
    Write-Output "INFO tampered card: $card"
    Expect 'R6.27 (1) a file changed after signing reads "Không hợp lệ" even though the certificate is trusted' ($card -like 'Không hợp lệ ·*') "card=$card"
    Close-Verify
    Stop-App

    # Session 3: the same signer signed again; the first signature is intact but the file changed after it: valid, with a warning.
    Start-App $warnedPdf 'app3.log' $ownPem
    $card = Verify-Card 0
    Write-Output "INFO warned card (first signature): $card"
    Expect 'R6.27 (1) the first signature of a file that was signed again reads "Hợp lệ, có cảnh báo"' ($card -like 'Hợp lệ, có cảnh báo ·*') "card=$card"
    $card2 = [string](Ctrl (State) 'verify-sig-1').name
    Write-Output "INFO second signature: $card2"
    Expect 'R6.27 (1) the last signature of the same file reads "Hợp lệ"' ($card2 -like 'Hợp lệ ·*') "card=$card2"
    Close-Verify
    Remove-Trust
    Stop-App

    # Session 4: root -> intermediate -> leaf. Without the root: unknown (even though the revocation lookup of the chain finds
    # no data, which alone would only be a warning); with the root: valid with the revocation warning. The chain shows all three.
    Start-App $chainPdf 'app4.log' $chainRootPem
    $card = Verify-Card
    Write-Output "INFO chain, root not trusted: $card"
    Expect 'R6.27 (1) a signature whose chain ends in a root outside the store reads "Chưa xác định", not valid with warnings' ($card -like 'Chưa xác định ·*') "card=$card"
    $chainText = Chain-Text
    Expect 'R6.27 (2) the chain shows the certificates it carries, leaf and intermediate, as not trusted' ($chainText -match 'Chef States Leaf' -and $chainText -match 'Chef States Intermediate' -and $chainText -notmatch 'Chef States Root' -and $chainText -notmatch '(?<!Chưa )[Tt]in cậy') "chain=$chainText"
    Close-Verify
    Add-Trust
    $card = Verify-Card
    Write-Output "INFO chain, root trusted: $card"
    Expect 'R6.27 (1) with its root in the store the chain is accepted (a warning remains: the test certificates carry no revocation data)' ($card -like 'Hợp lệ, có cảnh báo ·*') "card=$card"
    $chainText = Chain-Text
    Expect 'R6.27 (2) with the root trusted the chain lists the whole path: leaf, intermediate and root, all trusted' ($chainText -match 'Chef States Leaf' -and $chainText -match 'Chef States Intermediate' -and $chainText -match 'Chef States Root' -and $chainText -notmatch 'Chưa tin cậy') "chain=$chainText"
    Close-Verify
    Remove-Trust
    Stop-App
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
