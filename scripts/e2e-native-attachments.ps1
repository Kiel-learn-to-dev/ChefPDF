#requires -Version 7.0
<#
.SYNOPSIS
  Windows E2E for schema-driven OpDialog (Revision, Output, Standalone modes) and PickerDialog
  opened via the command palette and executed against real chef-core.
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

$work = Join-Path $env:TEMP ('chef-native-opdialogs-' + [guid]::NewGuid().ToString('N'))
$dataDir = Join-Path $work 'userdata'
$outDir = Join-Path $work 'out'
$log = Join-Path $work 'app.log'
$samplePdf = Join-Path $work 'sample.pdf'
$extractedTxt = Join-Path $work 'sample.txt'
$compressedPdf = Join-Path $work 'sample-nen.pdf'
$extraTxt = Join-Path $work 'extra.txt'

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
import pikepdf, sys
pdf = pikepdf.new()
font = pdf.make_indirect(pikepdf.Dictionary(
    Type=pikepdf.Name.Font, Subtype=pikepdf.Name.Type1, BaseFont=pikepdf.Name.Helvetica
))
for label in ["Hello Page 1", "Hello Page 2"]:
    pdf.add_blank_page(page_size=(612, 792))
    pg = pdf.pages[-1]
    pg.Resources = pikepdf.Dictionary(Font=pikepdf.Dictionary(F1=font))
    pg.Contents = pdf.make_stream(f"BT /F1 24 Tf 72 700 Td ({label}) Tj ET".encode())
pdf.attachments['note.txt'] = pikepdf.AttachedFileSpec(pdf, b'attached text', mime_type='text/plain')
pdf.save(sys.argv[1])
'@
    [void](Run-Py $mkSample @($samplePdf))
    $sampleHash = (Get-FileHash -LiteralPath $samplePdf -Algorithm SHA256).Hash

    $env:CHEF_E2E = '1'
    $env:CHEF_USER_DATA_DIR = $dataDir
    [System.IO.File]::WriteAllText($extraTxt, 'extra payload', [System.Text.UTF8Encoding]::new($false))
    $env:CHEF_E2E_OPEN_PDFS = $extraTxt
    try {
        $proc = Start-Process -FilePath $Exe -ArgumentList ('"' + $samplePdf + '"') -PassThru -RedirectStandardError $log -WindowStyle Hidden
    } finally {
        Restore-Env 'CHEF_E2E' $oldE2E
        Restore-Env 'CHEF_USER_DATA_DIR' $oldUserData
        Remove-Item Env:CHEF_E2E_OPEN_PDFS -ErrorAction SilentlyContinue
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

    # -----------------------------------------------------------------------
    # File đính kèm (R5.19): liệt kê, chọn, gỡ qua revision, kiểm bằng pikepdf, hoàn tác
    # -----------------------------------------------------------------------
    Open-Command 'go file dinh kem' 'Gỡ file đính kèm' 'picker-attachments'
    WaitFor { return ($null -ne (Ctrl (State) 'picker-all')) } 'attachment list loaded' 60
    $rowSnap = State
    $pickerRows = @($rowSnap.controls.controls | Where-Object { $_.id -like 'NamedInteger("picker-row"*' })
    Expect 'R5.19 attachment list shows exactly the embedded file by name' ($pickerRows.Count -eq 1 -and [string]$pickerRows[0].name -like '*note.txt*') "rows: $((@($pickerRows | ForEach-Object { $_.id + '=' + $_.name })) -join ' | ')"
    ClickControl 'picker-all'
    ClickControl 'picker-attachments-run'
    WaitFor {
        $s = State
        $undo = Ctrl $s 'viewer-undo'
        return ($null -eq (Ctrl $s 'picker-attachments') -and (Get-CurrentRevisionIndex) -gt -1 -and $null -ne $undo -and (-not $undo.disabled))
    } 'attachment removed as a revision' 90
    Expect 'R5.19 removal created a revision' ((Get-CurrentRevisionIndex) -eq 1) "got rev $((Get-CurrentRevisionIndex))"
    $probe = 'import pikepdf,sys,glob,os
files=sorted(glob.glob(sys.argv[1]+"/**/*.pdf",recursive=True),key=os.path.getmtime)
with pikepdf.open(files[-1]) as p: print(len(p.attachments))'
    Expect 'R5.19 revision has no attachments (pikepdf)' ((Run-Py $probe @((Join-Path $dataDir 'sessions'))) -eq '0') 'attachment still present'
    Expect 'R5.19 source file untouched' ((Run-Py 'import pikepdf,sys
with pikepdf.open(sys.argv[1]) as p: print(len(p.attachments))' @($samplePdf)) -eq '1') 'source changed'
    Send 'action undoedit' | Out-Null
    WaitFor { return ((Get-CurrentRevisionIndex) -eq 0) } 'removal undone'

    # -----------------------------------------------------------------------
    # Thêm file đính kèm (R5.19 tiêu chí 3): thêm, lưu, mở lại bằng pikepdf thấy cả hai file
    # -----------------------------------------------------------------------
    Open-Command 'them file dinh kem' 'Thêm file đính kèm' 'op-doc.attachments.add'
    ClickControl 'NamedInteger("op-browse", 0)'
    ClickControl 'op-doc.attachments.add-run'
    WaitFor {
        $s = State
        $undo = Ctrl $s 'viewer-undo'
        return ($null -eq (Ctrl $s 'op-doc.attachments.add') -and (Get-CurrentRevisionIndex) -eq 1 -and $null -ne $undo -and (-not $undo.disabled))
    } 'attachment added as a revision' 90
    Expect 'R5.19 adding a file created a revision' ((Get-CurrentRevisionIndex) -eq 1) "got rev $((Get-CurrentRevisionIndex))"
    WaitFor { $sv = Ctrl (State) 'viewer-save'; $null -ne $sv -and -not $sv.disabled } 'save enabled after the add'
    ClickControl 'viewer-save'
    WaitFor { ((State).tabs | Where-Object active | Select-Object -First 1).dirty -eq $false } 'document saved' 60
    $listed = Run-Py @'
import pikepdf, sys, json
with pikepdf.open(sys.argv[1]) as p:
    print(json.dumps({"pages": len(p.pages), "files": {str(n): bytes(p.attachments[n].get_file().read_bytes()).decode() for n in p.attachments}}, sort_keys=True))
'@ @($samplePdf)
    $listedObj = $listed | ConvertFrom-Json
    Expect 'R5.19 saved file reopens (pikepdf) and lists the old and the added attachment with their bytes' ((@($listedObj.files.PSObject.Properties.Name | Sort-Object) -join ',') -eq 'extra.txt,note.txt' -and $listedObj.files.'extra.txt' -eq 'extra payload' -and $listedObj.files.'note.txt' -eq 'attached text' -and [int]$listedObj.pages -eq 2) $listed

    # -----------------------------------------------------------------------
    # Lưu file đính kèm ra thư mục (R5.19 tiêu chí 2): không ghi đè file đã có
    # -----------------------------------------------------------------------
    [System.IO.File]::WriteAllText((Join-Path $outDir 'note.txt'), 'SENTINEL', [System.Text.UTF8Encoding]::new($false))
    Open-Command 'luu file dinh kem' 'Lưu file đính kèm' 'op-doc.attachments.extract'
    $folderField = Ctrl (State) 'schema-DocAttachmentsExtractParams-outputDir'
    Expect 'R5.19 extract dialog proposes the output folder' ($null -ne $folderField -and [string]$folderField.value -eq $outDir) "value='$($folderField.value)' expected '$outDir'"
    ClickControl 'op-doc.attachments.extract-run'
    WaitFor { $null -ne (Ctrl (State) 'op-doc.attachments.extract-result') } 'attachments extracted' 60
    Expect 'R5.19 existing file with the same name was not overwritten' ((Get-Content -LiteralPath (Join-Path $outDir 'note.txt') -Raw) -eq 'SENTINEL') 'note.txt overwritten'
    $copy = Join-Path $outDir 'note (1).txt'
    Expect 'R5.19 extracted copy got a free name and the right bytes' ((Test-Path -LiteralPath $copy) -and (Get-Content -LiteralPath $copy -Raw) -eq 'attached text') "missing or wrong $copy"
    $freshExtra = Join-Path $outDir 'extra.txt'
    Expect 'R5.19 attachment without a name clash is saved under its own name' ((Test-Path -LiteralPath $freshExtra) -and (Get-Content -LiteralPath $freshExtra -Raw) -eq 'extra payload') "missing or wrong $freshExtra"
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
