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
$flowJson = Join-Path $work 'flow.json'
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
pdf.save(sys.argv[1])
'@
    [void](Run-Py $mkSample @($samplePdf))
    $sampleHash = (Get-FileHash -LiteralPath $samplePdf -Algorithm SHA256).Hash

    # Heavy noise-image PDFs for the cancel test (R5.62): compress.pdf needs a couple of seconds on each.
    $slowCount = 3
    $mkSlow = @'
import img2pdf, io, os, sys
from PIL import Image
pages = []
for _ in range(6):
    buf = io.BytesIO()
    Image.frombytes("RGB", (1500, 1100), os.urandom(1500 * 1100 * 3)).save(buf, "JPEG", quality=92)
    pages.append(buf.getvalue())
open(sys.argv[1], "wb").write(img2pdf.convert(pages))
'@
    $slowPdfs = @(1..$slowCount | ForEach-Object { Join-Path $work "slow$_.pdf" })
    [void](Run-Py $mkSlow @($slowPdfs[0]))
    foreach ($f in $slowPdfs[1..($slowCount - 1)]) { Copy-Item -LiteralPath $slowPdfs[0] -Destination $f }

    $env:CHEF_E2E = '1'
    $env:CHEF_USER_DATA_DIR = $dataDir
    $env:CHEF_E2E_SAVE_JSON = $flowJson
    $env:CHEF_E2E_OPEN_JSON = $flowJson
    $badPdf = Join-Path $work 'bad.pdf'
    [System.IO.File]::WriteAllText($badPdf, 'not a pdf')
    $env:CHEF_E2E_OPEN_PDFS = (($samplePdf, $badPdf) + $slowPdfs) -join ';'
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
    # Trình tạo quy trình (R5.61): thêm, đổi thứ tự, bớt bước; lưu; mới; mở lại giữ bước
    # -----------------------------------------------------------------------
    Open-Command 'quy trinh' 'Tạo quy trình' 'workflow-dialog'
    function AddStep([string]$Op) {
        ClickControl 'wf-op'
        Send "char $Op" | Out-Null
        ClickControl 'wf-add'
    }
    AddStep 'page.rotate'
    AddStep 'compress.pdf'
    AddStep 'doc.setMetadata'
    WaitFor { return ($null -ne (Ctrl (State) 'wf-sel-2')) } 'three steps listed'
    Send "screenshot $(Join-Path $env:TEMP 'chef-workflow-dialog.bmp')" | Out-Null
    ClickControl 'wf-down-0'
    ClickControl 'wf-del-2'
    WaitFor { return ($null -eq (Ctrl (State) 'wf-sel-2')) } 'step removed'
    function Get-StepNames() {
        return @((State).controls.controls | Where-Object { $_.id -match '^wf-sel-\d+$' } | Sort-Object { [int]($_.id -replace '\D', '') } | ForEach-Object { $_.name })
    }
    $editedNames = Get-StepNames
    Expect 'R5.61 editor lists the steps after add, reorder and delete' (($editedNames -join ',') -eq '1. compress.pdf,2. page.rotate') "got '$($editedNames -join ',')'"
    ClickControl 'wf-save'
    WaitFor { return (Test-Path -LiteralPath $flowJson) } 'workflow JSON saved'
    $ops = Run-Py 'import json,sys; w=json.load(open(sys.argv[1],encoding="utf8")); print(",".join(s["op"] for s in w["steps"]), w["version"], w["output"]["mode"])' @($flowJson)
    Expect 'R5.61 saved steps reordered and trimmed (compress first, rotate second)' ($ops -eq 'compress.pdf,page.rotate 1 suffix') "got '$ops'"
    ClickControl 'wf-new'
    WaitFor { return ($null -eq (Ctrl (State) 'wf-sel-0')) } 'new workflow is empty'
    ClickControl 'wf-open'
    WaitFor { return ($null -ne (Ctrl (State) 'wf-sel-1') -and $null -eq (Ctrl (State) 'wf-sel-2')) } 'reopened workflow shows two steps'
    $reopenedNames = Get-StepNames
    Expect 'R5.61 reopened workflow keeps exactly its two steps in order' (($reopenedNames -join ',') -eq '1. compress.pdf,2. page.rotate') "got '$($reopenedNames -join ',')'"
    Remove-Item -LiteralPath $flowJson -Force
    ClickControl 'wf-save'
    WaitFor { return (Test-Path -LiteralPath $flowJson) } 'workflow JSON saved again'
    $again = Run-Py 'import json,sys; w=json.load(open(sys.argv[1],encoding="utf8")); print(",".join(s["op"] for s in w["steps"]))' @($flowJson)
    Expect 'R5.61 save-open-save round trip keeps order' ($again -eq 'compress.pdf,page.rotate') "got '$again'"
    $compat = Run-Py @'
import sys, json
sys.path.insert(0, sys.argv[2])
from chef_core.workflow.model import from_json, validate_workflow, parse_workflow
text = open(sys.argv[1], encoding="utf8").read()
flow = from_json(text)
report = validate_workflow(flow)
print(json.dumps({"id": flow.id, "version": flow.version, "ops": [s.op for s in flow.steps], "steps": len(report.steps), "mode": flow.output.mode, "errors": [i.message for i in report.errors]}, ensure_ascii=False))
'@ @($flowJson, (Join-Path $repo 'core'))
    $compatObj = $compat | ConvertFrom-Json
    Expect 'R5.61 saved file parses with the core workflow model (Electron format)' ((@($compatObj.ops) -join ',') -eq 'compress.pdf,page.rotate' -and [int]$compatObj.version -eq 1 -and [int]$compatObj.steps -eq 2 -and $compatObj.mode -eq 'suffix') $compat
    ClickControl 'wf-validate'
    WaitFor { $j = @((State).jobs.items | Where-Object opId -eq 'workflow.validate'); return ($j.Count -gt 0 -and $j[0].status -eq 'finished') } 'workflow.validate finished' 60
    $valJob = @((State).jobs.items | Where-Object opId -eq 'workflow.validate')
    Expect 'R5.61 validate ran the real core op (job finished without error)' ($valJob.Count -eq 1 -and $valJob[0].status -eq 'finished' -and -not $valJob[0].error) ($valJob | ConvertTo-Json -Compress)

    # R5.62: batch run; the bad file fails, the good one still finishes.
    [void](Run-Py 'import json,sys; json.dump({"id":"wf-batch","name":"Batch","version":1,"steps":[{"op":"page.rotate","params":{"pages":[0],"angle":90}}],"inputs":{"accept":["pdf"]},"output":{"mode":"suffix","suffix":"_da-xu-ly"}}, open(sys.argv[1],"w",encoding="utf8"))' @($flowJson))
    ClickControl 'wf-open'
    WaitFor { return ($null -ne (Ctrl (State) 'wf-sel-0') -and $null -eq (Ctrl (State) 'wf-sel-1')) } 'single-step batch workflow loaded'
    ClickControl 'wf-files'
    $allRows = 2 + $slowCount
    WaitFor { return ($null -ne (Ctrl (State) "wf-file-del-$($allRows - 1)")) } 'all picked files listed'
    Expect 'R5.62 file list shows every picked file' ($null -eq (Ctrl (State) "wf-file-del-$allRows")) "rows beyond $allRows"
    # Keep only the good sample and the corrupt file for the first batch.
    for ($i = $allRows - 1; $i -ge 2; $i--) { ClickControl "wf-file-del-$i" }
    WaitFor { $s = State; return ($null -ne (Ctrl $s 'wf-file-del-1') -and $null -eq (Ctrl $s 'wf-file-del-2')) } 'two files listed'
    ClickControl 'workflow-dialog-run'
    WaitFor { $j = @((State).jobs.items | Where-Object opId -eq 'workflow.run'); return ($j.Count -gt 0 -and $j[0].status -eq 'finished') } 'workflow.run finished' 30
    $batchOut = Join-Path $work 'sample_da-xu-ly.pdf'
    $badOut = Join-Path $work 'bad_da-xu-ly.pdf'
    Expect 'R5.62 good file processed despite the bad one' (Test-Path -LiteralPath $batchOut) "missing $batchOut"
    Expect 'R5.62 corrupt file produced no output' (-not (Test-Path -LiteralPath $badOut)) "unexpected $badOut"
    if (Test-Path -LiteralPath $batchOut) {
        $rot = Run-Py 'import pikepdf,sys; p=pikepdf.Pdf.open(sys.argv[1]); print(len(p.pages), int(p.pages[0].get("/Rotate", 0)), int(p.pages[1].get("/Rotate", 0)))' @($batchOut)
        Expect 'R5.62 good file output is the real rotated result (2 pages, page 1 at 90)' ($rot -eq '2 90 0') "got '$rot'"
    }
    $runJob = @((State).jobs.items | Where-Object opId -eq 'workflow.run')
    $snap = State
    $dlgBox = (Ctrl $snap 'workflow-dialog').bounds
    $badDel = Ctrl $snap 'wf-file-del-1'
    Expect 'R5.62 remove button of the failed row stays inside the dialog' ($null -ne $badDel -and $null -ne $dlgBox -and ($badDel.bounds[0] + $badDel.bounds[2]) -le ($dlgBox[0] + $dlgBox[2])) "del-1 bounds=$($badDel.bounds -join ',') dialog=$($dlgBox -join ',')"
    $rows = @(0, 1 | ForEach-Object { [string](Ctrl $snap "wf-file-$_").value })
    $goodRow = @($rows | Where-Object { $_ -like 'sample*' })
    $badRow = @($rows | Where-Object { $_ -like 'bad*' })
    Expect 'R5.62 the good file is reported as done, by name' ($goodRow.Count -eq 1 -and $goodRow[0] -like 'sample.pdf — Hoàn tất*') "rows=$($rows -join ' | ')"
    Expect 'R5.62 the corrupt file is reported as failed, by name' ($badRow.Count -eq 1 -and $badRow[0] -like 'bad.pdf — Lỗi:*') "rows=$($rows -join ' | ')"
    Expect 'R5.62 the summary counts one done and one failed' ([string](Ctrl $snap 'wf-summary').value -eq '1 hoàn tất · 1 lỗi · 0 bỏ qua') "summary=$((Ctrl $snap 'wf-summary').value)"
    Expect 'R5.62 run job finished without error and all work counted' ($runJob.Count -gt 0 -and $runJob[0].status -eq 'finished' -and -not $runJob[0].error -and [int]$runJob[0].done -eq [int]$runJob[0].total) ($runJob | ConvertTo-Json -Compress)

    # R5.62 criterion 3: cancel in the middle of a batch. Heavy files + compress.pdf; stop after the first output.
    [void](Run-Py 'import json,sys; json.dump({"id":"wf-slow","name":"Slow","version":1,"steps":[{"op":"compress.pdf","params":{}}],"inputs":{"accept":["pdf"]},"output":{"mode":"suffix","suffix":"_chay-cham"}}, open(sys.argv[1],"w",encoding="utf8"))' @($flowJson))
    ClickControl 'wf-open'
    WaitFor { $s = State; return ($null -ne (Ctrl $s 'wf-sel-0') -and $null -eq (Ctrl $s 'wf-sel-1')) } 'slow workflow loaded'
    # Remove the first row first: that clears the per-file report, whose long error text would otherwise
    # push the failed row's remove button outside the dialog.
    ClickControl 'wf-file-del-0'
    ClickControl 'wf-file-del-0'
    WaitFor { return ($null -eq (Ctrl (State) 'wf-file-del-0')) } 'file list emptied'
    ClickControl 'wf-files'
    WaitFor { return ($null -ne (Ctrl (State) "wf-file-del-$($allRows - 1)")) } 'all picked files listed again'
    ClickControl 'wf-file-del-1'
    ClickControl 'wf-file-del-0'
    WaitFor { $s = State; return ($null -ne (Ctrl $s "wf-file-del-$($slowCount - 1)") -and $null -eq (Ctrl $s "wf-file-del-$slowCount")) } 'only the heavy files remain'
    $slowOuts = { @(Get-ChildItem -LiteralPath $work -Filter 'slow*_chay-cham.pdf' -ErrorAction SilentlyContinue) }
    $runsBefore = @((State).jobs.items | Where-Object opId -eq 'workflow.run').Count
    ClickControl 'workflow-dialog-run'
    WaitFor { return (& $slowOuts).Count -ge 1 } 'first heavy file processed' 60
    $stillRunning = @((State).jobs.items | Where-Object { $_.opId -eq 'workflow.run' -and $_.status -eq 'running' }).Count
    Expect 'R5.62 batch is still running after the first heavy file (cancel is mid-batch)' ($stillRunning -eq 1) "running jobs: $stillRunning, outputs: $((& $slowOuts).Count)"
    ClickControl 'workflow-dialog-stop' 5
    WaitFor { $j = @((State).jobs.items | Where-Object opId -eq 'workflow.run'); return ($j.Count -eq $runsBefore + 1 -and ($j | Where-Object status -eq 'running').Count -eq 0) } 'cancelled run job settled' 60
    $runJobs = @((State).jobs.items | Where-Object opId -eq 'workflow.run')
    $cancelled = @($runJobs | Where-Object status -eq 'cancelled')
    Expect 'R5.62 stop cancels the running batch job' ($cancelled.Count -eq 1) ($runJobs | ConvertTo-Json -Compress)
    Start-Sleep -Milliseconds 1500
    $outsAfter = (& $slowOuts).Count
    Expect 'R5.62 files after the cancel got no output (batch stopped mid-way)' ($outsAfter -ge 1 -and $outsAfter -lt $slowCount) "outputs: $outsAfter of $slowCount"
    Expect 'R5.62 dialog is idle again after the cancel (run enabled)' ($null -ne (Ctrl (State) 'workflow-dialog-run') -and -not (Ctrl (State) 'workflow-dialog-run').disabled) 'run button disabled or missing'

    # R5.67: every sample workflow comes from the core and loads into the editor unchanged (id, step operations, params).
    $sampleCount = [int](Run-Py 'import sys; sys.path.insert(0, "core"); from chef_core.workflow.samples import load_samples; print(len(load_samples()))' @())
    Expect 'R5.67 the core ships five sample workflows' ($sampleCount -eq 5) "count=$sampleCount"
    for ($k = 0; $k -lt $sampleCount; $k++) {
        ClickControl 'wf-samples'
        ClickControl "wf-sample-$k"
        WaitFor { return ($null -ne (Ctrl (State) 'wf-sel-0')) } "sample $k loaded into the editor"
        Remove-Item -LiteralPath $flowJson -Force -ErrorAction SilentlyContinue
        ClickControl 'wf-save'
        WaitFor { return (Test-Path -LiteralPath $flowJson) } "sample $k workflow JSON saved"
        $sampleOps = Run-Py 'import json,sys; w=json.load(open(sys.argv[1],encoding="utf8")); print(w["id"]+"|"+",".join(s["op"] for s in w["steps"]))' @($flowJson)
        $coreOps = Run-Py ('import sys; sys.path.insert(0, "core"); from chef_core.workflow.samples import load_samples; f=load_samples()[' + $k + ']; print(f.id+"|"+",".join(s.op for s in f.steps))') @()
        Expect "R5.67 sample $k ($coreOps) matches the core sample" ($sampleOps -eq $coreOps) "got '$sampleOps' expected '$coreOps'"
    }
}
catch {
    Write-Output "ERROR: $($_.Exception.Message)"
    Write-Output "STACK: $($_.ScriptStackTrace)"
    if ($proc) {
        Write-Output "PROC exited=$($proc.HasExited)"
        try { Write-Output ("JOBS: " + ((State).jobs | ConvertTo-Json -Compress -Depth 5)) } catch {}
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
