#requires -Version 7.0
<#
.SYNOPSIS
  R6.07/R6.10 E2E: the signature library dialog: create the password-protected vault, add an image,
  check the file on disk is encrypted, rename, lock, wrong then right password, delete.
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

$work = Join-Path $env:TEMP ('chef-native-siglib-' + [guid]::NewGuid().ToString('N'))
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
cv.drawString(72, 700, "Library")
cv.showPage()
cv.save()
from PIL import Image
im = Image.new("RGBA", (300, 120), (236, 236, 226, 255))
for x in range(20, 280):
    im.putpixel((x, 60 + int(20 * ((x % 40) / 40))), (10, 20, 120, 255))
im.save(sys.argv[2])
'@
    $sigPng = Join-Path $work 'sig.png'
    [void](Run-Py $mkSample @($samplePdf, $sigPng))
    $libDir = Join-Path $dataDir 'library'
    $env:CHEF_E2E = '1'
    $env:CHEF_USER_DATA_DIR = $dataDir
    $env:CHEF_E2E_OPEN_IMAGES = $sigPng
    try {
        $proc = Start-Process -FilePath $Exe -ArgumentList ('"' + $samplePdf + '"') -PassThru -RedirectStandardError $log -WindowStyle Hidden
    } finally {
        Restore-Env 'CHEF_E2E' $oldE2E
        Restore-Env 'CHEF_USER_DATA_DIR' $oldUserData
        Remove-Item Env:CHEF_E2E_OPEN_IMAGES -ErrorAction SilentlyContinue
    }
    WaitFor {
        if (-not (Test-Path -LiteralPath $log)) { return $false }
        $text = [string](Get-Content -LiteralPath $log -Raw -ErrorAction SilentlyContinue)
        $script:pipe = [regex]::Match($text, 'chef-native-\d+').Value
        $script:token = [regex]::Match($text, 'CHEF_DEBUG_TOKEN=([0-9a-f]+)').Groups[1].Value
        return ($script:pipe -and $script:token)
    } 'debug pipe/token'
    WaitFor { $s = State; return ($null -ne $s.view -and [int]$s.view.pageCount -eq 1) } 'sample loaded'

    function Type-Into([string]$Id, [string]$Text) {
        ClickControl $Id
        Start-Sleep -Milliseconds 300
        Send 'action selectall' | Out-Null
        Start-Sleep -Milliseconds 150
        Send "char $Text" | Out-Null
        WaitFor { $v = [string](Ctrl (State) $Id).value; return ($v.Length -gt 0) } "typed into $Id" 20
        Start-Sleep -Milliseconds 200
    }
    function Index() { return (Get-Content -LiteralPath (Join-Path $libDir 'sig-index.json') -Raw | ConvertFrom-Json) }

    Open-Command 'thu vien chu ky' 'Thư viện chữ ký & con dấu' 'lib-dialog'
    Expect 'R6.10 first use asks for a new password (no vault yet)' (($null -ne (Ctrl (State) 'lib-confirm')) -and -not (Test-Path (Join-Path $libDir 'vault.json'))) 'wrong first phase'
    Type-Into 'lib-password' 'abc'
    Type-Into 'lib-confirm' 'abc'
    ClickControl 'lib-dialog-run'
    Start-Sleep -Milliseconds 800
    Expect 'R6.10 a too-short password creates no vault' (-not (Test-Path (Join-Path $libDir 'vault.json'))) 'vault created with a short password'
    Type-Into 'lib-password' 'matkhau123'
    Type-Into 'lib-confirm' 'matkhau124'
    ClickControl 'lib-dialog-run'
    Start-Sleep -Milliseconds 800
    Expect 'R6.10 mismatching confirmation creates no vault' (-not (Test-Path (Join-Path $libDir 'vault.json'))) 'vault created on mismatch'
    Type-Into 'lib-confirm' 'matkhau123'
    ClickControl 'lib-dialog-run'
    WaitFor { Test-Path (Join-Path $libDir 'vault.json') } 'vault.json written' 60
    WaitFor { $null -ne (Ctrl (State) 'lib-add') } 'open phase shows the add button' 30
    Expect 'R6.10 vault is created and the dialog moves to the open phase' ($null -ne (Ctrl (State) 'lib-add')) 'no add button'

    ClickControl 'lib-add'
    WaitFor { (Test-Path (Join-Path $libDir 'sig-index.json')) -and @((Index).items).Count -eq 1 } 'item added' 60
    $item = @((Index).items)[0]
    Expect 'R6.07 the item takes the file name and the default kind' (($item.name -eq 'sig') -and ($item.kind -eq 'signature')) "item=$($item | ConvertTo-Json -Compress)"
    $enc = Join-Path $libDir "sigimg\$($item.id).enc"
    Expect 'R6.10 the image file exists on disk' (Test-Path $enc) 'no .enc file'
    $head = [System.IO.File]::ReadAllBytes($enc)[0..5]
    Expect 'R6.10 the image on disk is encrypted (CHLIB1), not a PNG' (([System.Text.Encoding]::ASCII.GetString($head) -eq 'CHLIB1')) 'bad header'
    Expect 'R6.10 the plain PNG bytes do not appear in the file' (-not ([System.IO.File]::ReadAllBytes($enc) -join ',').Contains('137,80,78,71,13,10,26,10')) 'PNG signature found'
    Expect 'R6.07 the list shows the item as a row' ($null -ne (Ctrl (State) 'NamedInteger("lib-row", 0)')) 'no row'

    Type-Into 'lib-name' 'Ky A'
    ClickControl 'NamedInteger("lib-row", 0)'
    Start-Sleep -Milliseconds 300
    Type-Into 'lib-name' 'Ky A'
    ClickControl 'lib-rename'
    WaitFor { (@((Index).items)[0]).name -eq 'Ky A' } 'renamed in the index' 20
    Expect 'R6.07 rename is stored' ((@((Index).items)[0]).name -eq 'Ky A') 'not renamed'

    # Chữ ký gõ: lõi thật dựng ảnh PNG từ chữ rồi ảnh được niêm phong vào thư viện.
    Type-Into 'lib-typed' 'Nguyen Van An'
    ClickControl 'lib-type-run'
    WaitFor { @((Index).items).Count -eq 2 } 'typed signature added' 90
    $typedItem = @((Index).items)[1]
    Expect 'R6.07 the typed signature is stored under the typed text' (($typedItem.name -eq 'Nguyen Van An') -and ($typedItem.kind -eq 'signature')) "item=$($typedItem | ConvertTo-Json -Compress)"
    $typedEnc = Join-Path $libDir "sigimg\$($typedItem.id).enc"
    Expect 'R6.07 the typed signature image is encrypted on disk and not tiny' ((Test-Path $typedEnc) -and ((Get-Item $typedEnc).Length -gt 500) -and ([System.Text.Encoding]::ASCII.GetString([System.IO.File]::ReadAllBytes($typedEnc)[0..5]) -eq 'CHLIB1')) 'bad typed image file'
    Expect 'R6.07 no temporary typed-signature file is left behind' (@(Get-ChildItem $env:TEMP -Filter 'chef-typed-*.png' -ErrorAction SilentlyContinue).Count -eq 0) 'temp png left'

    # Tách nền và làm sạch: lõi thật xử lý ảnh của mục đang chọn, kết quả thành mục mới.
    ClickControl 'NamedInteger("lib-row", 0)'
    Start-Sleep -Milliseconds 300
    ClickControl 'lib-bg'
    WaitFor { @((Index).items).Count -eq 3 } 'background-removed item added' 90
    $bgItem = @((Index).items)[2]
    Expect 'R6.08 the result is a new item named after the source' ($bgItem.name -like 'Ky A (*)') "item=$($bgItem | ConvertTo-Json -Compress)"
    Expect 'R6.08 the original item is kept' ((@((Index).items)[0]).name -eq 'Ky A') 'original lost'
    $bgEnc = Join-Path $libDir "sigimg\$($bgItem.id).enc"
    $srcEnc = Join-Path $libDir "sigimg\$((@((Index).items)[0]).id).enc"
    Expect 'R6.08 the result is a different, encrypted image' ((Test-Path $bgEnc) -and ((Get-Item $bgEnc).Length -ne (Get-Item $srcEnc).Length) -and ([System.Text.Encoding]::ASCII.GetString([System.IO.File]::ReadAllBytes($bgEnc)[0..5]) -eq 'CHLIB1')) 'result file missing or identical'
    ClickControl 'NamedInteger("lib-row", 0)'
    Start-Sleep -Milliseconds 300
    ClickControl 'lib-clean'
    WaitFor { @((Index).items).Count -eq 4 } 'cleaned item added' 90
    Expect 'R6.09 clean-up adds another item' ((@((Index).items)[3]).name -like 'Ky A (*)') 'no cleaned item'
    Expect 'R6.08 no temporary processing files are left behind' (@(Get-ChildItem $env:TEMP -Filter 'chef-lib-*.png' -ErrorAction SilentlyContinue).Count -eq 0) 'temp png left'

    # Vẽ chữ ký bằng chuột: kéo chuột trong ô vẽ, lõi thật dựng ảnh từ nét.
    WaitFor { $c = Ctrl (State) 'lib-pad'; return ($null -ne $c -and $null -ne $c.bounds) } 'draw pad is visible' 20
    $padState = State
    $pad = Ctrl $padState 'lib-pad'
    $sc = [double]$padState.controls.scale
    $px0 = $pad.bounds[0] * $sc; $py0 = $pad.bounds[1] * $sc; $pw = $pad.bounds[2] * $sc; $ph = $pad.bounds[3] * $sc
    Expect 'R6.07 save is disabled while the pad is empty' ([bool](Ctrl (State) 'lib-pad-save').disabled) 'save enabled on an empty pad'
    Send ("pointer down {0} {1}" -f [int]($px0 + $pw * 0.1), [int]($py0 + $ph * 0.6)) | Out-Null
    foreach ($i in 1..12) {
        $fx = 0.1 + 0.07 * $i
        $fy = 0.5 + 0.25 * [math]::Sin($i)
        Send ("pointer drag {0} {1}" -f [int]($px0 + $pw * $fx), [int]($py0 + $ph * $fy)) | Out-Null
        Start-Sleep -Milliseconds 30
    }
    Send ("pointer up {0} {1}" -f [int]($px0 + $pw * 0.92), [int]($py0 + $ph * 0.5)) | Out-Null
    Start-Sleep -Milliseconds 400
    $padValue = [string](Ctrl (State) 'lib-pad').value
    Expect 'R6.07 mouse drag records one stroke with many points' ($padValue -match '^1:(\d+)$' -and [int]$Matches[1] -ge 8) "pad=$padValue"
    Send "screenshot $(Join-Path $env:TEMP 'chef-siglib-pad.bmp')" | Out-Null
    ClickControl 'lib-pad-save'
    WaitFor { @((Index).items).Count -eq 5 } 'drawn signature added' 90
    $drawn = @((Index).items)[4]
    $drawnEnc = Join-Path $libDir "sigimg\$($drawn.id).enc"
    Expect 'R6.07 the drawn signature is an encrypted image' ((Test-Path $drawnEnc) -and ((Get-Item $drawnEnc).Length -gt 300)) "item=$($drawn | ConvertTo-Json -Compress)"
    Expect 'R6.07 the pad is cleared after saving' (([string](Ctrl (State) 'lib-pad').value) -eq '0:0') 'pad not cleared'
    # R6.07 (1): a longer stroke on the emptied pad of 60 moves 16 ms apart; every move must be followed by a render of the pad
    # and each render body must fit the 16.7 ms frame budget. Presented-frame timing is not measured (D109).
    Send 'resetrendertiming' | Out-Null
    Send ("pointer down {0} {1}" -f [int]($px0 + $pw * 0.05), [int]($py0 + $ph * 0.3)) | Out-Null
    $moves = 60
    foreach ($i in 1..$moves) {
        $fx = 0.05 + 0.9 * $i / $moves
        $fy = 0.5 + 0.35 * [math]::Sin($i / 5.0)
        Send ("pointer drag {0} {1}" -f [int]($px0 + $pw * $fx), [int]($py0 + $ph * $fy)) | Out-Null
        Start-Sleep -Milliseconds 16
    }
    Send ("pointer up {0} {1}" -f [int]($px0 + $pw * 0.95), [int]($py0 + $ph * 0.5)) | Out-Null
    Start-Sleep -Milliseconds 300
    $rt = (State).renderTiming
    Write-Host "INFO pad render timing: samples=$($rt.samples) maxBodyMs=$($rt.maxBodyMs) bodyOver50ms=$($rt.bodyOver50ms)"
    Expect 'R6.07 (1) the pad is re-rendered for the pointer moves (samples follow the moves)' ([int]$rt.samples -ge ($moves * 0.7)) "samples=$($rt.samples) for $moves moves"
    Expect 'R6.07 (1) every pad render body fits the 16.7 ms frame budget (max body time)' ([double]$rt.maxBodyMs -lt 16.7) "maxBodyMs=$($rt.maxBodyMs)"
    Expect 'R6.07 no temporary drawing file is left behind' (@(Get-ChildItem $env:TEMP -Filter 'chef-drawn-*.png' -ErrorAction SilentlyContinue).Count -eq 0) 'temp png left'

    # R6.07 tiêu chí 2 và 3: chữ ký gõ có dấu tiếng Việt. Giải mã ảnh trong thư viện bằng mật khẩu kho
    # (Argon2id bọc khóa dữ liệu, AES-256-GCM) rồi kiểm PNG thật: RGBA, nền trong suốt, có nét mực.
    $decryptPng = @'
import sys, json, io
from cryptography.hazmat.primitives.kdf.argon2 import Argon2id
from cryptography.hazmat.primitives.ciphers.aead import AESGCM
from PIL import Image
lib, item_id, password = sys.argv[1], sys.argv[2], sys.argv[3]
v = json.load(open(lib + '/vault.json', encoding='utf-8'))
k = v['kdf']
kek = Argon2id(salt=bytes.fromhex(k['salt']), length=32, iterations=k['iterations'], lanes=k['lanes'], memory_cost=k['memKib']).derive(password.encode())
def unseal(magic, key, sealed):
    assert sealed[:6] == magic, 'bad magic'
    iv, tag, ct = sealed[6:18], sealed[18:34], sealed[34:]
    return AESGCM(key).decrypt(iv, ct + tag, None)
data_key = unseal(b'CHVLT1', kek, bytes.fromhex(v['wrapped']))
png = unseal(b'CHLIB1', data_key, open(lib + '/sigimg/' + item_id + '.enc', 'rb').read())
assert png[:8] == b'\x89PNG\r\n\x1a\n', 'not a PNG'
im = Image.open(io.BytesIO(png))
a = im.convert('RGBA').getchannel('A')
w, h = im.size
hist = a.histogram()
transparent = hist[0] / (w * h)
ink = sum(hist[128:])
bbox = a.point(lambda x: 255 if x > 40 else 0).getbbox()
bh = (bbox[3] - bbox[1]) if bbox else 0
print('%s %d %d %.3f %d %d' % (im.mode, w, h, transparent, ink, bh))
'@
    function Read-LibPng([string]$Id) {
        $o = (Run-Py $decryptPng @($libDir, $Id, 'matkhau123')) -split '\s+'
        return @{ mode = $o[0]; w = [int]$o[1]; h = [int]$o[2]; transparent = [double]::Parse($o[3], [cultureinfo]::InvariantCulture); ink = [int]$o[4]; boxH = [int]$o[5] }
    }
    $asciiPng = Read-LibPng $typedItem.id
    Expect 'R6.07 typed signature (ASCII) decrypts to a PNG with a transparent background' (($asciiPng.mode -eq 'RGBA') -and $asciiPng.transparent -gt 0.5 -and $asciiPng.ink -gt 100) "png=$($asciiPng | ConvertTo-Json -Compress)"
    $drawnPng = Read-LibPng $drawn.id
    Expect 'R6.07 drawn signature decrypts to a transparent PNG with ink' (($drawnPng.mode -eq 'RGBA') -and $drawnPng.transparent -gt 0.5 -and $drawnPng.ink -gt 50) "png=$($drawnPng | ConvertTo-Json -Compress)"

    $viText = 'Nguyễn Văn Ân'
    Type-Into 'lib-typed' $viText
    ClickControl 'lib-type-run'
    WaitFor { @((Index).items).Count -eq 6 } 'Vietnamese typed signature added' 90
    $viItem = @((Index).items)[5]
    Expect 'R6.07 the Vietnamese typed signature keeps its diacritics in the name' (($viItem.name -ceq $viText) -and ($viItem.kind -eq 'signature')) "item=$($viItem | ConvertTo-Json -Compress)"
    $viPng = Read-LibPng $viItem.id
    Expect 'R6.07 Vietnamese signature decrypts to a transparent RGBA PNG with ink' (($viPng.mode -eq 'RGBA') -and $viPng.transparent -gt 0.5 -and $viPng.ink -gt 100) "png=$($viPng | ConvertTo-Json -Compress)"
    Expect 'R6.07 diacritics add ink above the letters (taller than the unaccented text)' ($viPng.boxH -gt $asciiPng.boxH) "vi=$($viPng.boxH) px, ascii=$($asciiPng.boxH) px"
    Expect 'R6.07 no temporary typed-signature file is left behind after the Vietnamese one' (@(Get-ChildItem $env:TEMP -Filter 'chef-typed-*.png' -ErrorAction SilentlyContinue).Count -eq 0) 'temp png left'

    ClickControl 'lib-lock'
    WaitFor { $null -ne (Ctrl (State) 'lib-password') } 'locked: password field back' 20
    Expect 'R6.10 locking hides the list' ($null -eq (Ctrl (State) 'NamedInteger("lib-row", 0)')) 'rows still visible'
    Type-Into 'lib-password' 'sai-mat-khau'
    ClickControl 'lib-dialog-run'
    Start-Sleep -Seconds 2
    Expect 'R6.10 a wrong password does not open the library' ($null -eq (Ctrl (State) 'lib-add')) 'opened with a wrong password'
    Type-Into 'lib-password' 'matkhau123'
    ClickControl 'lib-dialog-run'
    WaitFor { $null -ne (Ctrl (State) 'lib-add') } 'unlocked with the right password' 30
    Expect 'R6.10 the right password restores the list' ($null -ne (Ctrl (State) 'NamedInteger("lib-row", 0)')) 'no rows after unlock'

    Send "screenshot $(Join-Path $env:TEMP 'chef-siglib.bmp')" | Out-Null
    foreach ($n in 1..6) {
        ClickControl 'NamedInteger("lib-row", 0)'
        Start-Sleep -Milliseconds 300
        ClickControl 'lib-delete'
        WaitFor { @((Index).items).Count -eq (6 - $n) } "deleted item $n" 20
    }
    Expect 'R6.07 delete removes the image file' (-not (Test-Path $enc)) 'enc file left behind'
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
