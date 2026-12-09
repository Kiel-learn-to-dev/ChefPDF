#requires -Version 7.0
<#
.SYNOPSIS
  R6.16 E2E: a library logo and a coloured check mark in a signature template. Creates the encrypted
  library with a "logo" item, picks it in the studio, then signs: a locked library blocks signing, after
  unlocking the logo and check mark are in the signed box and the decrypted logo is deleted.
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

$work = Join-Path $env:TEMP ('chef-native-siglogo-' + [guid]::NewGuid().ToString('N'))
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


    $libDir = Join-Path $dataDir 'library'
    function PickedNames() { return @(Get-ChildItem $env:TEMP -Filter 'chef-sigpick-*.png' -ErrorAction SilentlyContinue | ForEach-Object Name) }
    function NewPicked() { return @(PickedNames | Where-Object { $script:pickedBefore -notcontains $_ }) }
    $script:pickedBefore = PickedNames

    # 1) Thư viện mã hóa có một mục loại "Logo".
    Open-Command 'thu vien chu ky' 'Thư viện chữ ký & con dấu' 'lib-dialog'
    Type-Into 'lib-password' 'matkhau123'
    Type-Into 'lib-confirm' 'matkhau123'
    ClickControl 'lib-dialog-run'
    WaitFor { $null -ne (Ctrl (State) 'lib-add') } 'library vault created' 60
    ClickAt 'NamedInteger("lib-kind", 3)'
    ClickAt 'lib-add'
    $indexFile = Join-Path $libDir 'sig-index.json'
    WaitFor { (Test-Path $indexFile) -and (@((Get-Content $indexFile -Raw | ConvertFrom-Json).items | Where-Object kind -eq 'logo').Count -eq 1) } 'logo item added to the library' 30
    $logoId = [string](@((Get-Content $indexFile -Raw | ConvertFrom-Json).items | Where-Object kind -eq 'logo')[0].id)
    ClickAt 'NamedInteger("lib-kind", 0)'
    ClickAt 'lib-add'
    WaitFor { @((Get-Content $indexFile -Raw | ConvertFrom-Json).items).Count -eq 2 } 'signature item added to the library' 30
    $sigId = [string](@((Get-Content $indexFile -Raw | ConvertFrom-Json).items | Where-Object kind -ne 'logo')[0].id)
    ClickControl 'lib-dialog-cancel'
    WaitFor { $null -eq (Ctrl (State) 'lib-dialog') } 'library dialog closed' 20

    # 2) Studio: dấu ✓ màu đỏ và logo từ thư viện.
    Open-Command 'mau chu ky' 'Mẫu chữ ký' 'tpl-dialog'
    ClickControl 'tpl-new'
    WaitFor { (Entries).Count -eq 1 } 'new template saved to settings' 20
    WaitFor { $null -ne (Ctrl (State) 'tpl-name') } 'editor appears for the new template' 20
    WaitFor { $null -ne (Ctrl (State) 'tpl-logo') } 'studio editor appears for the new template' 20
    Expect 'R6.16 the check colour is hidden while the check mark is off' ($null -eq (Ctrl (State) 'tpl-ccolor')) 'check colour shown without a check mark'
    ClickAt 'NamedInteger("tpl-flag", 2)'
    WaitFor { $null -ne (Ctrl (State) 'tpl-ccolor') } 'check colour choices appear' 20
    PickSelect 'tpl-ccolor' 2
    ScrollTo 'tpl-logo'
    $logoCtrl = Ctrl (State) 'tpl-logo'
    if ($null -ne $logoCtrl -and $null -ne $logoCtrl.bounds -and [double]$logoCtrl.bounds[1] -gt 520) {
        Send "scroll 590 400 -240" | Out-Null
        Start-Sleep -Milliseconds 200
    }
    ClickControl 'tpl-logo'
    WaitFor { $null -ne (Ctrl (State) 'tpl-logo-opt-1') } 'logo options appear' 20
    Expect 'R6.16 the studio offers the library logo' ($null -ne (Ctrl (State) 'tpl-logo-opt-1')) 'no logo choice'
    ClickControl 'tpl-logo-opt-1'
    Send 'scroll 590 400 -900' | Out-Null
    Start-Sleep -Milliseconds 400
    Send "screenshot $(Join-Path $env:TEMP 'chef-sigstudio-logo.bmp')" | Out-Null
    ClickControl 'tpl-dialog-run'
    WaitFor { [string](@(Entries)[0]).libraryRefs.logo -eq $logoId } 'template saved with the logo reference' 20
    $e0 = @(Entries)[0]
    Expect 'R6.16 the logo is stored as a library reference, not a path' (([string]$e0.libraryRefs.logo -eq $logoId) -and ($null -eq $e0.template.logo)) "entry=$($e0 | ConvertTo-Json -Compress -Depth 5)"
    Expect 'R6.16 the check mark and its colour were saved' (($e0.template.checkmark -eq $true) -and ($e0.template.checkColor -eq '#C62828')) "tpl=$($e0.template | ConvertTo-Json -Compress -Depth 5)"

    PickSelect 'tpl-logo' 0
    ClickControl 'tpl-dialog-run'
    WaitFor { $null -eq (@(Entries)[0]).libraryRefs } 'logo removed from the template' 20
    Expect 'R6.16 choosing "no logo" drops the reference' ($null -eq (@(Entries)[0]).libraryRefs) "entry=$(@(Entries)[0] | ConvertTo-Json -Compress -Depth 5)"
    PickSelect 'tpl-logo' 1
    ClickControl 'tpl-dialog-run'
    WaitFor { [string](@(Entries)[0]).libraryRefs.logo -eq $logoId } 'logo chosen again' 20
    ClickAt 'tpl-default'
    WaitFor { (SettingsJson).signTemplateDefault -eq $e0.id } 'template set as default' 20
    ClickControl 'tpl-dialog-cancel'
    WaitFor { $null -eq (Ctrl (State) 'tpl-dialog') } 'studio closed' 20

    # 3) Ký: thư viện còn khóa thì không ký, mở khóa rồi ký có logo.
    Open-Command 'ky tai lieu' 'Ký tài liệu' 'sign-dialog'
    ClickControl 'sign-pick'
    ClickControl 'sign-password'
    Start-Sleep -Milliseconds 400
    Send 'char pw123' | Out-Null
    WaitFor { $v = (Ctrl (State) 'sign-password').value; return ([string]$v -ne '') } 'password typed' 20
    PickSelect 'sign-placement' 1
    WaitFor { $null -ne (Ctrl (State) 'sign-tpl') } 'saved templates are offered when signing' 20
    Start-Sleep -Milliseconds 300
    Expect 'R6.16 a locked library asks for its password when the template has a logo' ($null -ne (Ctrl (State) 'sign-logo-password')) 'no password field'
    ClickControl 'sign-dialog-run'
    Start-Sleep -Seconds 2
    Expect 'R6.16 signing waits for the library instead of dropping the logo' (($null -ne (Ctrl (State) 'sign-dialog')) -and ((Get-CurrentRevisionIndex) -le 0) -and ((NewPicked).Count -eq 0)) "rev=$(Get-CurrentRevisionIndex) picked=$((NewPicked) -join ',')"
    ScrollTo 'sign-logo-password'
    Type-Into 'sign-logo-password' 'matkhau123'
    ClickAt 'sign-logo-unlock'
    WaitFor { $null -eq (Ctrl (State) 'sign-logo-password') } 'library unlocked' 30
    ClickControl 'sign-dialog-run'
    WaitFor { $s = State; return ($null -eq (Ctrl $s 'sign-dialog') -and (Get-CurrentRevisionIndex) -eq 1) } 'signature applied as a revision' 90
    Send 'action saveedit' | Out-Null
    $probe = @'
import sys, re, pikepdf
d = pikepdf.open(sys.argv[1])
acro = d.Root.get("/AcroForm")
sig = [x for x in acro.Fields if x.get("/FT") == "/Sig"] if acro and "/Fields" in acro else []
streams = []
images = []
def walk(form, depth=0):
    data = form.read_bytes().decode("latin1")
    streams.append(data)
    res = form.get("/Resources")
    if res is None or depth > 4 or "/XObject" not in res: return
    for k in res.XObject.keys():
        o = res.XObject[k]
        if o.get("/Subtype") == "/Image":
            # Đếm số lần vẽ: ảnh giống hệt nhau có thể dùng chung một XObject.
            images.extend([o] * len(re.findall(re.escape(str(k)) + r"\s+Do", data)))
        elif o.get("/Subtype") == "/Form": walk(o, depth + 1)
if not sig:
    print("nosig")
else:
    f = sig[-1]
    walk(f.AP.N)
    text = "\n".join(streams)
    strokes = re.findall(r"([\d.]+) ([\d.]+) ([\d.]+) RG", text)
    red = any(float(a) > 0.7 and float(b) < 0.3 and float(c) < 0.3 for a, b, c in strokes)
    fills = re.findall(r"([\d.]+) ([\d.]+) ([\d.]+) rg", text)
    cream = any(float(a) > 0.95 and 0.93 < float(b) < 0.99 and 0.84 < float(c) < 0.92 for a, b, c in fills)
    print("sig", "image" if images else "noimage", "red-check" if red else "no-red-check", "images=%d" % len(images), "cream" if cream else "no-cream", "fields=%d" % len(sig))
'@
    try { WaitFor { try { $o = Run-Py $probe @($samplePdf); if ($o -match '^sig') { return $true }; Send 'action saveedit' | Out-Null; return $false } catch { $script:probeErr = $_.Exception.Message; return $false } } 'saved file carries a signature' 120 } catch { Write-Output "DEBUG probe: $script:probeErr"; throw }
    Start-Sleep -Seconds 1
    $o = Run-Py $probe @($samplePdf)
    Expect 'R6.16 the signed text-only box carries the logo image' ($o -match '^sig image') "probe=$o"
    Expect 'R6.16 the check mark is drawn in the chosen colour' ($o -match ' red-check ' -and $o -notmatch 'no-red-check') "probe=$o"
    try { WaitFor { (NewPicked).Count -eq 0 } 'decrypted logo removed after signing' 20 } catch {}
    Expect 'R6.16 the decrypted logo is deleted once signing has run' ((NewPicked).Count -eq 0) "left=$((NewPicked) -join ',')"

    # 4) Mẫu có cả ảnh chữ ký từ thư viện (libraryRefs.image, như Electron) và nền kem; ký lần hai.
    Open-Command 'mau chu ky' 'Mẫu chữ ký' 'tpl-dialog'
    ClickAt 'NamedInteger("tpl-row", 0)'
    WaitFor { $null -ne (Ctrl (State) 'tpl-name') } 'editor appears for the saved template' 20
    Expect 'R6.15 imageRatio is hidden while layout is text-only' ($null -eq (Ctrl (State) 'tpl-ratio')) 'ratio shown for text-only'
    ScrollTo 'tpl-libimage'
    $imgCtrl = Ctrl (State) 'tpl-libimage'
    if ($null -ne $imgCtrl -and $null -ne $imgCtrl.bounds -and [double]$imgCtrl.bounds[1] -gt 520) {
        Send "scroll 590 400 -240" | Out-Null
        Start-Sleep -Milliseconds 200
    }
    ClickControl 'tpl-libimage'
    WaitFor { $null -ne (Ctrl (State) 'tpl-libimage-opt-1') } 'image slot options appear' 20
    Expect 'R6.15 the image slot lists every library item, images before logos (as in Electron)' (($null -ne (Ctrl (State) 'tpl-libimage-opt-1')) -and ($null -ne (Ctrl (State) 'tpl-libimage-opt-2')) -and ($null -eq (Ctrl (State) 'tpl-libimage-opt-3'))) 'wrong image choices'
    ClickControl 'tpl-libimage-opt-1'
    WaitFor { $null -ne (Ctrl (State) 'tpl-ratio') } 'imageRatio choices appear for image-left' 20
    Expect 'R6.15 imageRatio choices appear for image-left' ($null -ne (Ctrl (State) 'tpl-ratio')) 'no ratio choice'
    ClickAt 'NamedInteger("tpl-valign", 0)'
    PickSelect 'tpl-padding' 2
    PickSelect 'tpl-ratio' 2
    PickSelect 'tpl-bg' 3
    ClickControl 'tpl-dialog-run'
    WaitFor { [string](@(Entries)[0]).libraryRefs.image -eq $sigId } 'template saved with the image reference' 20
    $e1 = @(Entries)[0]
    Expect 'R6.15 the template keeps both library references and moves to an image layout' (([string]$e1.libraryRefs.logo -eq $logoId) -and ($e1.template.layout -eq 'image-left') -and ($null -eq $e1.template.image)) "entry=$($e1 | ConvertTo-Json -Compress -Depth 5)"
    Expect 'R6.15 valign, padding and imageRatio were saved' (($e1.template.valign -eq 'top') -and ([double]$e1.template.padding -eq 8) -and ([double]$e1.template.imageRatio -eq 0.5)) "tpl=$($e1.template | ConvertTo-Json -Compress -Depth 5)"
    Expect 'R6.16 the cream background was saved' (($e1.template.background.color -eq '#FFF8E1') -and ([double]$e1.template.background.opacity -eq 1)) "bg=$($e1.template.background | ConvertTo-Json -Compress)"
    ClickControl 'tpl-dialog-cancel'
    WaitFor { $null -eq (Ctrl (State) 'tpl-dialog') } 'studio closed' 20

    Open-Command 'ky tai lieu' 'Ký tài liệu' 'sign-dialog'
    ClickControl 'sign-pick'
    ClickControl 'sign-password'
    Start-Sleep -Milliseconds 400
    Send 'char pw123' | Out-Null
    WaitFor { $v = (Ctrl (State) 'sign-password').value; return ([string]$v -ne '') } 'password typed' 20
    PickSelect 'sign-placement' 1
    WaitFor { $null -ne (Ctrl (State) 'sign-logo-password') } 'locked library asks for its password again' 20
    ScrollTo 'sign-logo-password'
    Type-Into 'sign-logo-password' 'matkhau123'
    ClickAt 'sign-logo-unlock'
    WaitFor { $null -eq (Ctrl (State) 'sign-logo-password') } 'library unlocked' 30
    ClickControl 'sign-dialog-run'
    WaitFor { $s = State; return ($null -eq (Ctrl $s 'sign-dialog') -and (Get-CurrentRevisionIndex) -eq 2) } 'second signature applied as a revision' 90
    Send 'action saveedit' | Out-Null
    WaitFor { try { $o = Run-Py $probe @($samplePdf); if ($o -match 'fields=2') { return $true }; Send 'action saveedit' | Out-Null; return $false } catch { return $false } } 'saved file carries the second signature' 120
    Start-Sleep -Seconds 1
    $o = Run-Py $probe @($samplePdf)
    Expect 'R6.15 the template image and the logo are both in the signed box' ($o -match 'images=2') "probe=$o"
    Expect 'R6.16 the box has the cream background' ($o -match ' cream ') "probe=$o"
    try { WaitFor { (NewPicked).Count -eq 0 } 'decrypted files removed after signing' 20 } catch {}
    Expect 'R6.15 the decrypted image and logo are deleted once signing has run' ((NewPicked).Count -eq 0) "left=$((NewPicked) -join ',')"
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
