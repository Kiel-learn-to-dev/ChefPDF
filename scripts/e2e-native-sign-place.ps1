#requires -Version 7.0
<#
.SYNOPSIS
  R6.17 E2E: the signature box dragged on the page (page and position checked against the pixels of the page), and the
  fixed bottom-right placement keeping the same margins on pages of different sizes. Signs with a generated .pfx only.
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

$work = Join-Path $env:TEMP ('chef-native-signplace-' + [guid]::NewGuid().ToString('N'))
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

function Page-Rect([int]$SkipBelowRow = 0) {
    for ($try = 0; $try -lt 6; $try++) {
        $r = Page-Rect-Once $SkipBelowRow
        if (($r[2] - $r[0]) -gt 200 -and ($r[3] - $r[1]) -gt 100) { return $r }
        Start-Sleep -Milliseconds 500
    }
    throw "could not find the page in the screenshot ($($r -join ','))"
}
function Page-Rect-Once([int]$SkipBelowRow = 0) {
    # The white page in a screenshot of the viewer (physical px): x0 y0 x1 y1.
    $shot = Join-Path $work 'page.bmp'
    Send "screenshot $shot" | Out-Null
    $scale = [double](State).controls.scale
    $r = Run-Py 'import sys, numpy as np; from PIL import Image; im=np.array(Image.open(sys.argv[1]).convert("RGB")).astype(int); s=float(sys.argv[2]); x0=int(215*s); y0=max(int(84*s), int(sys.argv[3])); y1=im.shape[0]-int(30*s); reg=im[y0:y1, x0:]; white=(reg.min(axis=2)>=254)
def longest(idx):
    if len(idx)==0: return (0,0)
    best=(0,0); start=idx[0]; prev=idx[0]
    for i in idx[1:]:
        if i!=prev+1:
            if prev-start>best[1]-best[0]: best=(start,prev)
            start=i
        prev=i
    if prev-start>best[1]-best[0]: best=(start,prev)
    return best
cols=np.where(white.sum(axis=0)>150)[0]; cx=longest(cols)
sub=white[:, cx[0]:cx[1]+1]; rows=np.where(sub.mean(axis=1)>0.5)[0]; ry=longest(rows)
print(x0+cx[0], y0+ry[0], x0+cx[1], y0+ry[1])' @($shot, [string]$scale, [string]$SkipBelowRow)
    return ($r -split ' ' | ForEach-Object { [double]$_ })
}
function Page-Computed([double[]]$Page1, [double]$Scroll1, [double[]]$Sizes, [int]$Index) {
    # Rect (physical px) of page $Index from the detected page 1, the zoom and the scroll offset: pages are stacked
    # with a 12 px gap and centred. $Sizes = displayed page sizes in pt, flat (w0,h0,w1,h1,...).
    $scale = [double](State).controls.scale
    $v = (State).view
    $k = ($Page1[2] - $Page1[0] + 1) / $Sizes[0]
    $top = $Page1[1] + $Scroll1 * $scale
    for ($i = 0; $i -lt $Index; $i++) { $top += $Sizes[2 * $i + 1] * $k + 12 * $scale }
    $top -= [double]$v.scrollY * $scale
    $cx = ($Page1[0] + $Page1[2]) / 2
    $w = $Sizes[2 * $Index] * $k; $h = $Sizes[2 * $Index + 1] * $k
    return @(($cx - $w / 2), $top, ($cx + $w / 2 - 1), ($top + $h - 1))
}
function Drag-On-Page([double[]]$Page, [double]$Fx1, [double]$Fy1, [double]$Fx2, [double]$Fy2) {
    $w = $Page[2] - $Page[0] + 1; $h = $Page[3] - $Page[1] + 1
    $x1 = [int]($Page[0] + $Fx1 * $w); $y1 = [int]($Page[1] + $Fy1 * $h)
    $x2 = [int]($Page[0] + $Fx2 * $w); $y2 = [int]($Page[1] + $Fy2 * $h)
    Send "pointer down $x1 $y1" | Out-Null
    Start-Sleep -Milliseconds 100
    Send "pointer drag $([int](($x1 + $x2) / 2)) $([int](($y1 + $y2) / 2))" | Out-Null
    Start-Sleep -Milliseconds 100
    Send "pointer drag $x2 $y2" | Out-Null
    Start-Sleep -Milliseconds 100
    Send "pointer up $x2 $y2" | Out-Null
    Start-Sleep -Milliseconds 400
}
function Fill-And-Sign([int]$ExpectedRevision) {
    ClickControl 'sign-pick'
    ClickControl 'sign-password'
    Start-Sleep -Milliseconds 400
    Send 'char pw123' | Out-Null
    WaitFor { $v = (Ctrl (State) 'sign-password').value; return ([string]$v -ne '') } 'password typed' 20
    ClickControl 'sign-dialog-run'
    WaitFor { $s = State; return ($null -eq (Ctrl $s 'sign-dialog') -and (Get-CurrentRevisionIndex) -eq $ExpectedRevision) } "signature applied as revision $ExpectedRevision" 90
}
function Choose-Placement([int]$Option) {
    ClickControl 'sign-placement'
    ClickControl "sign-placement-opt-$Option"
    Start-Sleep -Milliseconds 200
}

try {
    New-Item -ItemType Directory -Force -Path $work, $dataDir, $outDir | Out-Null
    $settingsJson = (@{ theme = 'light'; language = 'vi'; defaultSaveDir = $outDir; recentFiles = @(); prefs = @{} } | ConvertTo-Json -Depth 4)
    [System.IO.File]::WriteAllText((Join-Path $dataDir 'settings.json'), $settingsJson, [System.Text.UTF8Encoding]::new($false))

    $mkSample = @'
import sys
from reportlab.pdfgen import canvas
cv = canvas.Canvas(sys.argv[1], pagesize=(612, 792))
cv.setFont("Helvetica", 12)
cv.drawString(72, 700, "Page one 612 x 792")
cv.showPage()
cv.setPageSize((400, 600))
cv.setFont("Helvetica", 12)
cv.drawString(40, 540, "Page two 400 x 600")
cv.showPage()
cv.setPageSize((400, 600))
cv.setFont("Helvetica", 12)
cv.drawString(40, 540, "Page three rotated 90")
cv.showPage()
cv.save()
import pikepdf
d = pikepdf.open(sys.argv[1], allow_overwriting_input=True)
d.pages[2].Rotate = 90
d.save(sys.argv[1])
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
    $env:CHEF_E2E_OPEN_PFX = (@($pfxPath, $pfxPath, $pfxPath, $pfxPath) -join '|')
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
    WaitFor { $s = State; return ($null -ne $s.view -and [int]$s.view.pageCount -eq 3) } 'sample loaded'

    # ---- 1. A box dragged on page 1 ----
    Send 'action zoomfitpage' | Out-Null
    Start-Sleep -Milliseconds 700
    $pg1 = Page-Rect
    Write-Host "INFO page 1 on screen (px): $($pg1 -join ',')"
    Open-Command 'ky tai lieu' 'Ký tài liệu' 'sign-dialog'
    Choose-Placement 4
    Expect 'R6.17 (1) with no box placed the dialog says so' ($null -ne (Ctrl (State) 'sign-drag-box')) 'no drag button'
    ClickControl 'sign-drag-box'
    WaitFor { $null -eq (Ctrl (State) 'sign-dialog') } 'sign dialog closes for placing' 20
    Expect 'R6.17 (1) the viewer tells the user to drag a box' ([string](State).message -like '*Kéo một khung*') "message=$((State).message)"
    Drag-On-Page $pg1 0.20 0.30 0.60 0.40
    WaitFor { $null -ne (Ctrl (State) 'sign-dialog') } 'sign dialog reopens after the drag' 20
    Fill-And-Sign 1

    # ---- 2. A box dragged on page 2 (another page size) ----
    Send 'action nextpage' | Out-Null
    Start-Sleep -Milliseconds 900
    Write-Host "INFO view after next page: $((State).view | ConvertTo-Json -Compress)"
    $pg2 = Page-Computed $pg1 0 @(612, 792, 400, 600, 600, 400) 1
    Write-Host "INFO page 2 on screen (px): $($pg2 -join ',')"
    Open-Command 'ky tai lieu' 'Ký tài liệu' 'sign-dialog'
    Choose-Placement 4
    ClickControl 'sign-drag-box'
    WaitFor { $null -eq (Ctrl (State) 'sign-dialog') } 'sign dialog closes for placing again' 20
    Drag-On-Page $pg2 0.10 0.10 0.50 0.20
    WaitFor { $null -ne (Ctrl (State) 'sign-dialog') } 'sign dialog reopens after the second drag' 20
    Fill-And-Sign 2

    # ---- 3. Fixed bottom-right placement on both pages ----
    ClickControl 'thumbnail-2'
    Start-Sleep -Milliseconds 600
    Open-Command 'ky tai lieu' 'Ký tài liệu' 'sign-dialog'
    Choose-Placement 1
    Fill-And-Sign 3
    ClickControl 'thumbnail-1'
    Start-Sleep -Milliseconds 600
    Open-Command 'ky tai lieu' 'Ký tài liệu' 'sign-dialog'
    Choose-Placement 1
    Fill-And-Sign 4

    # ---- 4. A box dragged on a page with /Rotate 90 (displayed 600 x 400) ----
    ClickControl 'thumbnail-3'
    Start-Sleep -Milliseconds 900
    $v = (State).view
    Write-Host "INFO view on page 3: $($v | ConvertTo-Json -Compress)"
    $pg3 = Page-Computed $pg1 0 @(612, 792, 400, 600, 600, 400) 2
    Write-Host "INFO page 3 on screen (px): $($pg3 -join ',')"
    Open-Command 'ky tai lieu' 'Ký tài liệu' 'sign-dialog'
    Choose-Placement 4
    ClickControl 'sign-drag-box'
    WaitFor { $null -eq (Ctrl (State) 'sign-dialog') } 'sign dialog closes for placing on the rotated page' 20
    Drag-On-Page $pg3 0.20 0.30 0.60 0.40
    WaitFor { $null -ne (Ctrl (State) 'sign-dialog') } 'sign dialog reopens after the rotated-page drag' 20
    Fill-And-Sign 5

    # Fixed bottom-right on the rotated page (the dialog sends the displayed frame, the core converts it).
    Open-Command 'ky tai lieu' 'Ký tài liệu' 'sign-dialog'
    Choose-Placement 1
    Fill-And-Sign 6

    Send 'action saveedit' | Out-Null
    $probe = 'import pikepdf,sys,json; d=pikepdf.open(sys.argv[1]); out=[]
for f in d.Root.AcroForm.Fields:
    if f.get("/FT")=="/Sig":
        pg=[i for i,p in enumerate(d.pages) if p.objgen==f.P.objgen][0] if "/P" in f else -1
        out.append({"page":pg,"rect":[round(float(v),1) for v in f.Rect]})
print(json.dumps(out))'
    WaitFor { try { $o = Run-Py $probe @($samplePdf); return (@($o | ConvertFrom-Json).Count -ge 6) } catch { return $false } } 'saved file carries six signatures' 90
    $sigs = @((Run-Py $probe @($samplePdf)) | ConvertFrom-Json)
    Write-Host "INFO signatures: $($sigs | ConvertTo-Json -Compress -Depth 4)"
    function Near([double]$a, [double]$b, [double]$tol) { return ([math]::Abs($a - $b) -le $tol) }
    $s1 = $sigs[0]; $s2 = $sigs[1]
    # Expected PDF rect (bottom-left origin) from the dragged fractions of the page.
    $e1 = @((0.20 * 612), ((1 - 0.40) * 792), (0.60 * 612), ((1 - 0.30) * 792))
    $e2 = @((0.10 * 400), ((1 - 0.20) * 600), (0.50 * 400), ((1 - 0.10) * 600))
    Expect 'R6.17 (1) the first box is on page 1 at the dragged position (within 6 pt)' (($s1.page -eq 0) -and (Near $s1.rect[0] $e1[0] 6) -and (Near $s1.rect[1] $e1[1] 6) -and (Near $s1.rect[2] $e1[2] 6) -and (Near $s1.rect[3] $e1[3] 6)) "got page $($s1.page) rect $($s1.rect -join ',') expected $($e1 -join ',')"
    Expect 'R6.17 (1) the second box is on page 2 at the dragged position (within 6 pt)' (($s2.page -eq 1) -and (Near $s2.rect[0] $e2[0] 6) -and (Near $s2.rect[1] $e2[1] 6) -and (Near $s2.rect[2] $e2[2] 6) -and (Near $s2.rect[3] $e2[3] 6)) "got page $($s2.page) rect $($s2.rect -join ',') expected $($e2 -join ',')"
    $r = $sigs[4]
    # Displayed 600 x 400, rotated 90 clockwise: display x runs along user y, display y (from the top) along user x.
    $e3 = @((0.30 * 400), (0.20 * 600), (0.40 * 400), (0.60 * 600))  # user x = displayed y from top; user y = displayed x
    Expect 'R6.17 (1) the box dragged on a /Rotate 90 page lands at the dragged position in page space (within 6 pt)' (($r.page -eq 2) -and (Near $r.rect[0] $e3[0] 6) -and (Near $r.rect[1] $e3[1] 6) -and (Near $r.rect[2] $e3[2] 6) -and (Near $r.rect[3] $e3[3] 6)) "got page $($r.page) rect $($r.rect -join ',') expected $($e3 -join ',')"
    $f = $sigs[5]
    # /Rotate 90 (clockwise), displayed 600 x 400: displayed y from the top is user x, displayed x is user y.
    # Displayed bottom margin 36 -> user x2 = 400 - 36; displayed right margin 36 -> user y2 = 600 - 36.
    Expect 'R6.17 (3) fixed bottom-right on a /Rotate 90 page sits at the displayed bottom-right corner (36 pt margins)' (($f.page -eq 2) -and (Near $f.rect[2] 364 1) -and (Near $f.rect[3] 564 1)) "got page $($f.page) rect $($f.rect -join ',')"
    $c = $sigs[2]; $d = $sigs[3]
    Expect 'R6.17 (3) fixed bottom-right: the third signature went to page 2 (the current page), the fourth to page 1' (($c.page -eq 1) -and ($d.page -eq 0)) "pages $($c.page),$($d.page)"
    $cRight = 400 - $c.rect[2]; $dRight = 612 - $d.rect[2]
    Expect 'R6.17 (3) fixed bottom-right: 36 pt margin from the right and bottom edge on both page sizes' ((Near $cRight 36 1) -and (Near $dRight 36 1) -and (Near $c.rect[1] 36 1) -and (Near $d.rect[1] 36 1)) "page2 right $cRight bottom $($c.rect[1]); page1 right $dRight bottom $($d.rect[1])"
    Expect 'R6.17 (3) fixed bottom-right keeps the box size on both pages' ((Near ($c.rect[2] - $c.rect[0]) ($d.rect[2] - $d.rect[0]) 1) -and (Near ($c.rect[3] - $c.rect[1]) ($d.rect[3] - $d.rect[1]) 1)) "sizes $($c.rect -join ',') vs $($d.rect -join ',')"
    Send 'quit' | Out-Null
    [void]$proc.WaitForExit(5000)
}
catch {
    Write-Output "ERROR: $($_.Exception.Message)"
    Write-Output "STACK: $($_.ScriptStackTrace)"
    if ($proc) {
        Write-Output "PROC exited=$($proc.HasExited)"
        if (-not $proc.HasExited -and $script:pipe -and $script:token) {
            try { $dbg = State; Write-Output ("CONTROLS: " + ((@($dbg.controls.controls | ForEach-Object { $_.id })) -join ', ')) } catch {}
        }
    }
    if (Test-Path -LiteralPath $log) { Write-Output "=== APP LOG ==="; Get-Content -LiteralPath $log -Raw -ErrorAction SilentlyContinue | Write-Output }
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
