#requires -Version 7.0
<#
.SYNOPSIS
  R6.11 E2E: hand-written sign dialog opened from the command palette, signs with a generated .pfx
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
    $tplFile = Join-Path $work 'exported.chef-template.json'
    $env:CHEF_E2E_SAVE_JSON = $tplFile
    $env:CHEF_E2E_OPEN_JSON = $tplFile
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
        Remove-Item Env:CHEF_E2E_SAVE_JSON -ErrorAction SilentlyContinue
        Remove-Item Env:CHEF_E2E_OPEN_JSON -ErrorAction SilentlyContinue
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

    function SettingsJson() { return (Get-Content -LiteralPath (Join-Path $dataDir 'settings.json') -Raw | ConvertFrom-Json) }
    function Entries() { return @((SettingsJson).signTemplates) }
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

    Open-Command 'mau chu ky' 'Mẫu chữ ký' 'tpl-dialog'
    Expect 'R6.11 no templates yet, the editor is hidden' ($null -eq (Ctrl (State) 'tpl-name')) 'editor visible with nothing selected'

    ClickControl 'tpl-new'
    WaitFor { (Entries).Count -eq 1 } 'new template saved to settings' 20
    WaitFor { $null -ne (Ctrl (State) 'tpl-name') } 'editor appears for the new template' 20
    Type-Into 'tpl-name' 'Mau A'
    ClickAt 'NamedInteger("tpl-line", 1)'
    PickSelect 'tpl-date' 2
    ClickAt 'NamedInteger("tpl-flag", 0)'
    ClickAt 'NamedInteger("tpl-flag", 1)'
    PickSelect 'tpl-tcolor' 2
    PickSelect 'tpl-bcolor' 3
    ClickControl 'tpl-dialog-run'
    WaitFor { (@(Entries)[0]).name -eq 'Mau A' } 'template saved with its new name' 20
    $e0 = @(Entries)[0]
    $org = @($e0.template.lines | Where-Object { $_.source -eq 'organization' -and $_.enabled -ne $false }).Count
    Expect 'R6.13 the organization line was switched on' ($org -eq 1) "lines=$($e0.template.lines | ConvertTo-Json -Compress)"
    Expect 'R6.14 the date format and time zone were saved' (($e0.template.dateFormat -like "*tháng*") -and ($e0.template.showTimezone -eq $true)) "tpl=$($e0.template | ConvertTo-Json -Compress -Depth 5)"
    Expect 'R6.15 bold was saved' ($e0.template.bold -eq $true) 'bold missing'
    Expect 'R6.16 the text and border colours were saved' (($e0.template.textColor -eq '#C62828') -and ($e0.template.border.color -eq '#1E8E3E')) "tpl=$($e0.template | ConvertTo-Json -Compress -Depth 5)"
    Expect 'R6.11 the entry keeps an id' (([string]$e0.id).Length -gt 5) 'no id'

    ClickAt 'tpl-dup'
    WaitFor { (Entries).Count -eq 2 } 'template duplicated' 20
    $copy = @(Entries)[1]
    Expect 'R6.11 the copy has its own id, a copy name and the same configuration' (($copy.id -ne $e0.id) -and ($copy.name -like 'Mau A*(*') -and ($copy.template.bold -eq $true) -and ($copy.template.dateFormat -eq $e0.template.dateFormat)) "copy=$($copy | ConvertTo-Json -Compress -Depth 5)"

    ClickAt 'tpl-default'
    WaitFor { (SettingsJson).signTemplateDefault -eq $copy.id } 'copy set as the default' 20
    ClickAt 'tpl-del'
    Start-Sleep -Milliseconds 600
    Expect 'R6.11 deleting the default template asks first and keeps it' (((Entries).Count -eq 2) -and ((SettingsJson).signTemplateDefault -eq $copy.id)) 'deleted without asking'
    ClickAt 'tpl-del'
    WaitFor { (Entries).Count -eq 1 } 'default template deleted after confirming' 20
    Expect 'R6.11 deleting the default clears the default id' ([string](SettingsJson).signTemplateDefault -eq '') 'default id left behind'

    ClickAt 'NamedInteger("tpl-row", 0)'
    ClickAt 'tpl-export'
    WaitFor { Test-Path $tplFile } 'template exported to a file' 20
    $file = Get-Content -LiteralPath $tplFile -Raw | ConvertFrom-Json
    Expect 'R6.12 the exported file has the template format and no image paths' (($file.format -eq 'chef-sign-template') -and ($file.template.name -eq 'Mau A') -and ($null -eq $file.template.image)) "file=$($file | ConvertTo-Json -Compress -Depth 4)"
    ClickAt 'tpl-import'
    WaitFor { (Entries).Count -eq 2 } 'template imported' 20
    $imp = @(Entries)[1]
    Expect 'R6.12 the imported template matches the exported one' (($imp.name -eq 'Mau A') -and ($imp.template.bold -eq $true) -and ($imp.template.dateFormat -eq $e0.template.dateFormat) -and ($imp.id -ne $e0.id)) "imp=$($imp | ConvertTo-Json -Compress -Depth 5)"

    # Mẫu mặc định được chọn sẵn khi ký.
    ClickAt 'NamedInteger("tpl-row", 0)'
    ClickAt 'tpl-default'
    WaitFor { (SettingsJson).signTemplateDefault -eq $e0.id } 'first template set as default' 20
    Send 'scroll 590 400 -900' | Out-Null
    Start-Sleep -Milliseconds 500
    Send "screenshot $(Join-Path $env:TEMP 'chef-sigstudio.bmp')" | Out-Null
    ClickControl 'tpl-dialog-cancel'
    WaitFor { $null -eq (Ctrl (State) 'tpl-dialog') } 'studio closed' 20

    Open-Command 'ky tai lieu' 'Ký tài liệu' 'sign-dialog'
    ClickControl 'sign-pick'
    ClickControl 'sign-password'
    Start-Sleep -Milliseconds 400
    Send 'char pw123' | Out-Null
    WaitFor { $v = (Ctrl (State) 'sign-password').value; return ([string]$v -ne '') } 'password typed' 20
    PickSelect 'sign-placement' 1
    WaitFor { $null -ne (Ctrl (State) 'sign-tpl') } 'saved templates are offered when signing' 20
    ClickControl 'sign-dialog-run'
    WaitFor { $s = State; return ($null -eq (Ctrl $s 'sign-dialog') -and (Get-CurrentRevisionIndex) -eq 1) } 'signature applied as a revision' 90
    Send 'action saveedit' | Out-Null
    $probe = @'
import sys, pikepdf
d = pikepdf.open(sys.argv[1])
sig = [x for x in d.Root.AcroForm.Fields if x.get("/FT") == "/Sig"]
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
    Expect 'R6.15 the signature box is visible (text-only template)' ($o -eq 'sig visible noimage') "probe=$o"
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
    $colorProbe = @'
import sys, re, pikepdf
d = pikepdf.open(sys.argv[1])
f = [x for x in d.Root.AcroForm.Fields if x.get("/FT") == "/Sig"][0]
streams = []
def walk(form, depth=0):
    streams.append(form.read_bytes().decode("latin1"))
    res = form.get("/Resources")
    if res is not None and "/XObject" in res and depth < 4:
        for k in res.XObject.keys():
            o = res.XObject[k]
            if o.get("/Subtype") == "/Form": walk(o, depth + 1)
walk(f.AP.N)
text = "\n".join(streams)
fills = re.findall(r"([\d.]+) ([\d.]+) ([\d.]+) rg", text)
strokes = re.findall(r"([\d.]+) ([\d.]+) ([\d.]+) RG", text)
red = any(float(a) > 0.7 and float(b) < 0.3 and float(c) < 0.3 for a, b, c in fills)
green = any(float(a) < 0.3 and float(b) > 0.4 and float(c) < 0.4 for a, b, c in strokes)
print("red-text" if red else "no-red-text", "green-border" if green else "no-green-border")
'@
    $colors = Run-Py $colorProbe @($samplePdf)
    Expect 'R6.16 the signed box uses the chosen text and border colours' ($colors -eq 'red-text green-border') "probe=$colors"
    Expect 'R6.13 the organization line of the template is in the signed box' ($shown -match 'Chef E2E Org') "text=$shown"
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
