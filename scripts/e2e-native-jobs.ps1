#requires -Version 7.0
<#
.SYNOPSIS
  Native R3.09 E2E: JobPanel toggle, real core job tracking, live progress updates,
  job cancellation, failed job error retention until dismissed, and clear-finished behavior.
.DESCRIPTION
  Windows only. Requires chef-app.exe, pdfium.dll, and core/.venv.
  Uses CHEF_E2E=1 with isolated TEMP/CHEF_USER_DATA_DIR and drives UI via the authenticated debug pipe.
  Optional capture example: -CaptureDirectory D:\ChefPDF-visual-refs\m3-job-panel-20261129 -Theme dark
  This saves client-normalized window and jobs-panel crops for empty, 40%-running, and failed states.
#>
[CmdletBinding()]
param(
    [string]$Exe,
    [string]$CaptureDirectory,
    [ValidateSet('light', 'dark')]
    [string]$Theme = 'light'
)

$ErrorActionPreference = 'Stop'
$repo = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
if (-not $Exe) { $Exe = Join-Path $repo 'apps\native\target\debug\chef-app.exe' }
if (-not (Test-Path -LiteralPath $Exe)) { throw "chef-app.exe not found: $Exe" }

$work = Join-Path $env:TEMP ('chef-native-jobs-' + [guid]::NewGuid().ToString('N'))
$dataDir = Join-Path $work 'userdata'
$log = Join-Path $work 'app.log'
$pdf = Join-Path $work 'jobs.pdf'

$oldE2E = $env:CHEF_E2E
$oldUserData = $env:CHEF_USER_DATA_DIR
$oldSaveAs = $env:CHEF_E2E_SAVE_AS_PATH
$proc = $null
$passed = $false
$script:pipe = $null
$script:token = $null
$script:fails = 0

if ($CaptureDirectory) {
    $CaptureDirectory = [IO.Path]::GetFullPath($CaptureDirectory)
    $repoRoot = [IO.Path]::GetFullPath($repo).TrimEnd([IO.Path]::DirectorySeparatorChar)
    if ($CaptureDirectory.Equals($repoRoot, [StringComparison]::OrdinalIgnoreCase) -or
        $CaptureDirectory.StartsWith($repoRoot + [IO.Path]::DirectorySeparatorChar, [StringComparison]::OrdinalIgnoreCase)) {
        throw "CaptureDirectory must be outside the repository: $CaptureDirectory"
    }
    New-Item -ItemType Directory -Force -Path $CaptureDirectory | Out-Null
}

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

function WaitFor([scriptblock]$Predicate, [string]$What, [int]$Seconds = 45) {
    $deadline = [DateTime]::UtcNow.AddSeconds($Seconds)
    while ([DateTime]::UtcNow -lt $deadline) {
        if ($proc -and $proc.HasExited) {
            throw "chef-app exited ($($proc.ExitCode)) while waiting for $What. Log: $(Get-Content $log -Raw -ErrorAction SilentlyContinue)"
        }
        if (& $Predicate) { return }
        Start-Sleep -Milliseconds 200
    }
    throw "Timed out waiting for $What. Log: $(Get-Content $log -Raw -ErrorAction SilentlyContinue)"
}

function Click-Control([string]$Id) {
    $script:targetControl = $null
    $script:targetSnapshot = $null
    WaitFor {
        $snap = State
        $c = $snap.controls.controls | Where-Object { $_.id -eq $Id } | Select-Object -First 1
        if ($null -ne $c -and $null -ne $c.bounds) {
            $script:targetSnapshot = $snap
            $script:targetControl = $c
            return $true
        }
        return $false
    } "control bounds for $Id" 10
    $snapshot = $script:targetSnapshot
    $control = $script:targetControl
    $scale = [double]$snapshot.controls.scale
    $x = [int](($control.bounds[0] + $control.bounds[2] / 2) * $scale)
    $y = [int](($control.bounds[1] + $control.bounds[3] / 2) * $scale)
    Send "mouse move $x $y" | Out-Null
    Start-Sleep -Milliseconds 50
    Send "mouse down $x $y" | Out-Null
    Start-Sleep -Milliseconds 40
    Send "mouse up $x $y" | Out-Null
}

function Find-Job($StateObj, [string]$JobId) {
    return ($StateObj.jobs.items | Where-Object { $_.id -eq $JobId } | Select-Object -First 1)
}

if (-not ('NativeJobPanelCrop' -as [type])) {
    Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
public static class NativeJobPanelCrop {
  [StructLayout(LayoutKind.Sequential)] public struct RECT { public int L, T, R, B; }
  [StructLayout(LayoutKind.Sequential)] public struct POINT { public int X, Y; }
  [DllImport("user32.dll")] static extern bool GetClientRect(IntPtr h, out RECT r);
  [DllImport("user32.dll")] static extern bool ClientToScreen(IntPtr h, ref POINT p);
  [DllImport("dwmapi.dll")] static extern int DwmGetWindowAttribute(IntPtr h, int attr, out RECT r, int size);
  [DllImport("user32.dll", SetLastError = true)] static extern IntPtr SetThreadDpiAwarenessContext(IntPtr context);
  public static int[] ClientBox(long value) {
    IntPtr previous = SetThreadDpiAwarenessContext(new IntPtr(-4));
    if (previous == IntPtr.Zero) throw new InvalidOperationException("Cannot set per-monitor DPI context.");
    try {
      IntPtr hwnd = new IntPtr(value); RECT frame, client; POINT origin = new POINT { X = 0, Y = 0 };
      if (DwmGetWindowAttribute(hwnd, 9, out frame, Marshal.SizeOf(typeof(RECT))) != 0 ||
          !GetClientRect(hwnd, out client) || !ClientToScreen(hwnd, ref origin))
        throw new InvalidOperationException("Could not resolve native client rectangle.");
      return new int[] { origin.X - frame.L, origin.Y - frame.T, client.R, client.B };
    } finally { SetThreadDpiAwarenessContext(previous); }
  }
}
'@
}

function Capture-JobPanel([string]$Name) {
    if (-not $CaptureDirectory) { return }
    Start-Sleep -Milliseconds 350
    $snapshot = State
    $panel = $snapshot.controls.controls | Where-Object { $_.id -eq 'jobs-panel' } | Select-Object -First 1
    if ($null -eq $panel -or $null -eq $panel.bounds) { throw 'jobs-panel bounds are missing from debug state' }

    $rawPath = Join-Path $work "$Name-raw.bmp"
    $capture = Send "screenshot $rawPath" | ConvertFrom-Json
    if (-not $capture.ok -or -not (Test-Path -LiteralPath $rawPath)) { throw "Window capture failed: $($capture | ConvertTo-Json -Compress)" }
    Add-Type -AssemblyName System.Drawing
    $source = [Drawing.Bitmap]::FromFile($rawPath)
    try {
        $clientBox = [NativeJobPanelCrop]::ClientBox([long]$snapshot.hwnd)
        $scale = [double]$snapshot.scale
        $bounds = @($panel.bounds)
        $x = $clientBox[0] + [int][math]::Round([double]$bounds[0] * $scale)
        $y = $clientBox[1] + [int][math]::Round([double]$bounds[1] * $scale)
        $width = [int][math]::Round([double]$bounds[2] * $scale)
        $height = [int][math]::Round([double]$bounds[3] * $scale)
        if ($x -lt 0 -or $y -lt 0 -or $width -le 0 -or $height -le 0 -or
            $x + $width -gt $source.Width -or $y + $height -gt $source.Height) {
            throw "jobs-panel crop ${x},${y} ${width}x${height} is outside frame $($source.Width)x$($source.Height)"
        }

        $panelImage = $source.Clone([Drawing.Rectangle]::new($x, $y, $width, $height), [Drawing.Imaging.PixelFormat]::Format32bppArgb)
        try {
            $panelPath = Join-Path $CaptureDirectory "native_jobPanel_${Theme}_${Name}_panel.png"
            $panelImage.Save($panelPath, [Drawing.Imaging.ImageFormat]::Png)
            $client = $source.Clone([Drawing.Rectangle]::new($clientBox[0], $clientBox[1], $clientBox[2], $clientBox[3]), [Drawing.Imaging.PixelFormat]::Format32bppArgb)
            $normalized = [Drawing.Bitmap]::new(1280, 800)
            $graphics = [Drawing.Graphics]::FromImage($normalized)
            try {
                $graphics.InterpolationMode = [Drawing.Drawing2D.InterpolationMode]::HighQualityBicubic
                $graphics.DrawImage($client, 0, 0, 1280, 800)
                $fullPath = Join-Path $CaptureDirectory "native_jobPanel_${Theme}_${Name}_window-1280x800.png"
                $normalized.Save($fullPath, [Drawing.Imaging.ImageFormat]::Png)
            } finally { $graphics.Dispose(); $normalized.Dispose(); $client.Dispose() }
        } finally { $panelImage.Dispose() }

        Write-Output "CAPTURED theme=$Theme state=$Name dpr=$scale client=$($clientBox[2])x$($clientBox[3]) panel=${width}x${height} frame=$($source.Width)x$($source.Height)"
    } finally { $source.Dispose() }
    Remove-Item -LiteralPath $rawPath -Force
}

try {
    New-Item -ItemType Directory -Force -Path $work | Out-Null
    $fixture = @'
import pikepdf, sys
p = pikepdf.Pdf.new()
p.add_blank_page(page_size=(612, 792))
p.save(sys.argv[1])
'@
    Push-Location (Join-Path $repo 'core')
    try {
        & uv run --no-project python -c $fixture $pdf
        if ($LASTEXITCODE -ne 0) { throw 'fixture generation failed' }
    } finally {
        Pop-Location
    }

    if ($CaptureDirectory) {
        $settings = @{ version = 1; language = 'vi'; theme = $Theme; defaultSaveDir = $work; recentFiles = @() }
        New-Item -ItemType Directory -Force -Path $dataDir | Out-Null
        [IO.File]::WriteAllText((Join-Path $dataDir 'settings.json'), ($settings | ConvertTo-Json -Depth 5), [Text.UTF8Encoding]::new($false))
    }

    $env:CHEF_E2E = '1'
    $env:CHEF_USER_DATA_DIR = $dataDir
    $env:CHEF_E2E_SAVE_AS_PATH = $null
    try {
        $proc = Start-Process -FilePath $Exe -ArgumentList ('"' + $pdf + '"') -PassThru -RedirectStandardError $log -WindowStyle Hidden
    } finally {
        Restore-Env 'CHEF_E2E' $oldE2E
        Restore-Env 'CHEF_USER_DATA_DIR' $oldUserData
        Restore-Env 'CHEF_E2E_SAVE_AS_PATH' $oldSaveAs
    }

    WaitFor {
        if (-not (Test-Path -LiteralPath $log)) { return $false }
        $text = [string](Get-Content -LiteralPath $log -Raw -ErrorAction SilentlyContinue)
        $script:pipe = [regex]::Match($text, 'chef-native-\d+').Value
        $script:token = [regex]::Match($text, 'CHEF_DEBUG_TOKEN=([0-9a-f]+)').Groups[1].Value
        if (-not $script:pipe -or -not $script:token) { return $false }
        try { return $null -ne (State).view } catch { return $false }
    } 'viewer ready' 60

    if ($CaptureDirectory) {
        Send 'resize 1280 800' | Out-Null
        Start-Sleep -Milliseconds 500
    }

    # 1. Real core operation tracks and completes via RPC event fan-out (Viewer focused)
    Send 'action rotatepage' | Out-Null
    WaitFor {
        $s = State
        $rot = $s.jobs.items | Where-Object { $_.opId -eq 'page.rotate' } | Select-Object -First 1
        ($null -ne $rot) -and ($rot.status -eq 'finished')
    } 'real page.rotate job tracked and finished'
    $rotJob = (State).jobs.items | Where-Object { $_.opId -eq 'page.rotate' } | Select-Object -First 1
    Expect 'real core op finished in JobStore' ($rotJob.status -eq 'finished' -and [double]$rotJob.progress -eq 1.0) 'rotatepage job did not finish cleanly'

    # 2. Open jobs panel via jobs-toggle
    Click-Control 'jobs-toggle'
    WaitFor {
        $s = State
        $s.jobs.open -eq $true -and ($null -ne ($s.controls.controls | Where-Object { $_.id -eq 'jobs-panel' }))
    } 'jobs panel opens'
    Expect 'jobs-toggle opens jobs-panel' ((State).jobs.open -eq $true) 'jobs.open was false'

    if ($CaptureDirectory) {
        Click-Control 'jobs-clear-finished'
        WaitFor { (State).jobs.items.Count -eq 0 } 'empty jobs panel'
        Capture-JobPanel 'empty'
    }

    # 3. Live progress updates and cancellation via job-cancel-<id>
    Send 'jobtrack test-job-run page.duplicate Nhân đôi trang' | Out-Null
    WaitFor {
        $s = State
        $j = Find-Job $s 'test-job-run'
        ($null -ne $j) -and ($j.status -eq 'running') -and ($s.jobs.runningCount -eq 1)
    } 'running job tracked in JobStore'

    Send 'jobnotify job.progress {"jobId":"test-job-run","done":2,"total":5,"message":"Đang xử lý 2/5"}' | Out-Null
    WaitFor {
        $s = State
        $j = Find-Job $s 'test-job-run'
        ($null -ne $j) -and ([int]$j.done -eq 2) -and ([int]$j.total -eq 5) -and ($j.message -eq 'Đang xử lý 2/5')
    } 'job.progress updates done/total/message'
    $progJob = Find-Job (State) 'test-job-run'
    Expect 'job.progress updates progress fraction' ([math]::Abs([double]$progJob.progress - 0.4) -lt 0.01) ("got progress=$($progJob.progress)")
    Capture-JobPanel 'running-40pct'

    Click-Control 'job-cancel-test-job-run'
    WaitFor {
        $s = State
        $j = Find-Job $s 'test-job-run'
        ($null -ne $j) -and ($j.status -eq 'cancelled') -and ($s.jobs.runningCount -eq 0)
    } 'cancelling running job sets status to cancelled'
    Expect 'job-cancel marks job cancelled' ((Find-Job (State) 'test-job-run').status -eq 'cancelled') 'job not cancelled'

    # 4. Failed job retains error until user dismisses or clears finished
    Send 'jobtrack test-job-fail pdf.merge Ghép tài liệu' | Out-Null
    WaitFor { $null -ne (Find-Job (State) 'test-job-fail') } 'failed-test job tracked'
    Send 'jobnotify job.failed {"jobId":"test-job-fail","error":{"code":"E_IO","message":"Lỗi đọc tệp nguồn"}}' | Out-Null
    WaitFor {
        $j = Find-Job (State) 'test-job-fail'
        ($null -ne $j) -and ($j.status -eq 'failed') -and ($j.error -eq 'Lỗi đọc tệp nguồn')
    } 'job.failed records error message'
    Start-Sleep -Milliseconds 400
    $retained = Find-Job (State) 'test-job-fail'
    Expect 'failed job retains error until dismissed' ($null -ne $retained -and $retained.error -eq 'Lỗi đọc tệp nguồn') 'error was not retained'
    Capture-JobPanel 'failed'

    Click-Control 'job-dismiss-test-job-fail'
    WaitFor { $null -eq (Find-Job (State) 'test-job-fail') } 'job-dismiss removes failed job'
    Expect 'job-dismiss removes failed entry while keeping others' ($null -eq (Find-Job (State) 'test-job-fail') -and (State).jobs.items.Count -ge 1) 'unexpected job list after dismiss'

    # 5. Clear finished and close panel
    Click-Control 'jobs-clear-finished'
    WaitFor { (State).jobs.items.Count -eq 0 } 'clear-finished clears finished/cancelled jobs'
    Expect 'jobs-clear-finished clears completed entries' ((State).jobs.items.Count -eq 0) 'items still present'

    Click-Control 'jobs-panel-close'
    WaitFor { (State).jobs.open -eq $false } 'jobs panel closes'
    Expect 'jobs-panel-close closes panel' ((State).jobs.open -eq $false) 'jobs.open stayed true'

    Send 'quit' | Out-Null
    if (-not $proc.WaitForExit(5000)) { throw 'chef-app did not exit cleanly after quit' }

    if ($script:fails -gt 0) { throw "R3.09 jobs E2E failed with $($script:fails) failure(s)" }
    $passed = $true
} finally {
    Restore-Env 'CHEF_E2E' $oldE2E
    Restore-Env 'CHEF_USER_DATA_DIR' $oldUserData
    Restore-Env 'CHEF_E2E_SAVE_AS_PATH' $oldSaveAs
    if ($proc -and -not $proc.HasExited) {
        Stop-Process -Id $proc.Id -Force -ErrorAction SilentlyContinue
        $proc.WaitForExit(5000) | Out-Null
    }
    if ($passed) {
        Remove-Item -LiteralPath $work -Recurse -Force -ErrorAction SilentlyContinue
    } else {
        Write-Warning "E2E artifacts retained for diagnosis: $work"
    }
}

Write-Output "FAILS: $($script:fails)"
if ($script:fails -gt 0) { exit 1 }
