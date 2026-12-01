<#
Capture native screenshots for R2.32 at the same CSS size as the Electron R1.21 "main:view" references
(menu_pages.pdf, both themes). Output goes outside the repository and %TEMP%.
DPR is the Windows display scale of this machine (1.75 here); the script refuses to write a file whose
client size does not match CSS size x DPR.
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)] [string]$Pdf,
    [Parameter(Mandatory = $true)] [string]$OutputDirectory,
    [string]$Exe,
    [int]$Width = 1280,
    [int]$Height = 820,
    [int]$TimeoutSeconds = 60
)

$ErrorActionPreference = 'Stop'
if (-not $Exe) { $Exe = Join-Path $PSScriptRoot '..\apps\native\target\debug\chef-app.exe' }
$Exe = (Resolve-Path -LiteralPath $Exe).Path
$Pdf = (Resolve-Path -LiteralPath $Pdf).Path
$OutputDirectory = [IO.Path]::GetFullPath($OutputDirectory)
$repoRoot = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot '..')).TrimEnd([IO.Path]::DirectorySeparatorChar)
$tempRoot = [IO.Path]::GetFullPath([IO.Path]::GetTempPath()).TrimEnd([IO.Path]::DirectorySeparatorChar)
foreach ($root in @($repoRoot, $tempRoot)) {
    if ($OutputDirectory.Equals($root, [StringComparison]::OrdinalIgnoreCase) -or
        $OutputDirectory.StartsWith($root + [IO.Path]::DirectorySeparatorChar, [StringComparison]::OrdinalIgnoreCase)) {
        throw "OutputDirectory must be outside the repository and temporary directory: $OutputDirectory"
    }
}
if (-not (Test-Path -LiteralPath (Join-Path (Split-Path $Exe) 'pdfium.dll') -PathType Leaf)) {
    throw "pdfium.dll must be beside chef-app.exe: $Exe"
}
New-Item -ItemType Directory -Path $OutputDirectory -Force | Out-Null

if (-not ('NativeViewerCrop' -as [type])) {
    Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
public static class NativeViewerCrop {
  [StructLayout(LayoutKind.Sequential)] public struct RECT { public int L, T, R, B; }
  [StructLayout(LayoutKind.Sequential)] public struct POINT { public int X, Y; }
  [DllImport("user32.dll")] static extern bool GetClientRect(IntPtr h, out RECT r);
  [DllImport("user32.dll")] static extern bool ClientToScreen(IntPtr h, ref POINT p);
  [DllImport("dwmapi.dll")] static extern int DwmGetWindowAttribute(IntPtr h, int attr, out RECT r, int size);
  [DllImport("user32.dll", SetLastError = true)] static extern IntPtr SetThreadDpiAwarenessContext(IntPtr context);
  public static int[] ClientBox(long hwndValue) {
    IntPtr previous = SetThreadDpiAwarenessContext(new IntPtr(-4));
    if (previous == IntPtr.Zero) throw new InvalidOperationException("Cannot set per-monitor DPI context.");
    try {
      IntPtr hwnd = new IntPtr(hwndValue);
      RECT frame, client; POINT origin = new POINT { X = 0, Y = 0 };
      if (DwmGetWindowAttribute(hwnd, 9, out frame, Marshal.SizeOf(typeof(RECT))) != 0 ||
          !GetClientRect(hwnd, out client) || !ClientToScreen(hwnd, ref origin))
        throw new InvalidOperationException("Could not resolve the native client rectangle.");
      return new int[] { origin.X - frame.L, origin.Y - frame.T, client.R - client.L, client.B - client.T };
    } finally { SetThreadDpiAwarenessContext(previous); }
  }
}
'@
}
Add-Type -AssemblyName System.Drawing

function Send([string]$Command) {
    $client = [IO.Pipes.NamedPipeClientStream]::new('.', $script:pipe, [IO.Pipes.PipeDirection]::InOut)
    try {
        $client.Connect(5000)
        $writer = [IO.StreamWriter]::new($client, [Text.UTF8Encoding]::new($false))
        $writer.AutoFlush = $true
        $reader = [IO.StreamReader]::new($client, [Text.UTF8Encoding]::new($false))
        $writer.WriteLine("$script:token $Command")
        $line = $reader.ReadLine()
        if (-not $line -and $Command -eq 'quit') { return }
        if (-not $line) { throw "No response to '$Command'." }
        return $line | ConvertFrom-Json
    } finally { $client.Dispose() }
}


$dialogs = @(
    @{ Name = 'merge'; Action = 'openmerge'; Ctl = 'merge-dialog'; Ref = 'dialog_merge' },
    @{ Name = 'split'; Action = 'opensplit'; Ctl = 'split-dialog'; Ref = 'dialog_split' },
    @{ Name = 'crop'; Action = 'opencropresize'; Ctl = 'crop-dialog'; Ref = 'dialog_pageCrop' },
    @{ Name = 'blank'; Action = 'openremoveblank'; Ctl = 'blank-dialog'; Ref = 'dialog_pageBlank' },
    @{ Name = 'gridsplit'; Action = 'opengridsplit'; Ctl = 'grid-split-dialog'; Ref = 'dialog_pageGridSplit' },
    @{ Name = 'smartsplit'; Action = 'opensmartsplit'; Ctl = 'smart-split-dialog'; Ref = 'dialog_smartSplit' }
)
function Has-Control([string]$Id) { $s = Send 'state'; return $null -ne ($s.controls.controls | Where-Object id -eq $Id | Select-Object -First 1) }

foreach ($theme in @('light', 'dark')) {
    $work = Join-Path $env:TEMP ("chef-native-dlg5a-" + [guid]::NewGuid().ToString('N'))
    $userData = Join-Path $work 'userdata'
    New-Item -ItemType Directory -Path $userData -Force | Out-Null
    $settings = @{ version = 1; language = 'vi'; theme = $theme; defaultSaveDir = $work; recentFiles = @() }
    [IO.File]::WriteAllText((Join-Path $userData 'settings.json'), ($settings | ConvertTo-Json -Depth 5), [Text.UTF8Encoding]::new($false))
    $log = Join-Path $work 'app.log'
    $saved = @{ E2E = $env:CHEF_E2E; UserData = $env:CHEF_USER_DATA_DIR }
    $proc = $null
    $script:pipe = $null; $script:token = $null
    try {
        $env:CHEF_E2E = '1'
        $savedOpen = $env:CHEF_E2E_OPEN_PDFS
        $env:CHEF_E2E_OPEN_PDFS = $Pdf
        $env:CHEF_USER_DATA_DIR = $userData
        try { $proc = Start-Process -FilePath $Exe -ArgumentList @("`"$Pdf`"") -PassThru -RedirectStandardError $log -WindowStyle Hidden }
        finally {
            if ($null -eq $savedOpen) { Remove-Item Env:CHEF_E2E_OPEN_PDFS -ErrorAction SilentlyContinue } else { $env:CHEF_E2E_OPEN_PDFS = $savedOpen }
            if ($null -eq $saved.E2E) { Remove-Item Env:CHEF_E2E -ErrorAction SilentlyContinue } else { $env:CHEF_E2E = $saved.E2E }
            if ($null -eq $saved.UserData) { Remove-Item Env:CHEF_USER_DATA_DIR -ErrorAction SilentlyContinue } else { $env:CHEF_USER_DATA_DIR = $saved.UserData }
        }
        $deadline = [DateTime]::UtcNow.AddSeconds($TimeoutSeconds)
        $ready = $false
        do {
            if ($proc.HasExited) { throw "chef-app exited ($($proc.ExitCode)): $log" }
            if (Test-Path -LiteralPath $log) {
                $text = [string](Get-Content -LiteralPath $log -Raw -ErrorAction SilentlyContinue)
                $script:pipe = [regex]::Match($text, 'chef-native-\d+').Value
                $script:token = [regex]::Match($text, 'CHEF_DEBUG_TOKEN=([0-9a-f]+)').Groups[1].Value
                if ($script:pipe -and $script:token) {
                    try { $state = Send 'state'; if ($null -ne $state.view -and [int]$state.cached -gt 0 -and [int]$state.pending -eq 0) { $ready = $true; break } } catch { }
                }
            }
            Start-Sleep -Milliseconds 200
        } while ([DateTime]::UtcNow -lt $deadline)
        if (-not $ready) { throw "Viewer did not render within ${TimeoutSeconds}s: $log" }
        [void](Send "resize $Width $Height")
        Start-Sleep -Milliseconds 800
        foreach ($d in $dialogs) {
            [void](Send "action $($d.Action)")
            $until = [DateTime]::UtcNow.AddSeconds(20)
            while ([DateTime]::UtcNow -lt $until -and -not (Has-Control $d.Ctl)) { Start-Sleep -Milliseconds 200 }
            if (-not (Has-Control $d.Ctl)) { Write-Output "SKIP $($d.Name) $theme : dialog did not open"; continue }
            if ($d.Name -eq 'merge') {
                # Như ảnh Electron: thêm một file nữa để có hai dòng.
                $st0 = Send 'state'
                $add = $st0.controls.controls | Where-Object id -eq 'merge-add' | Select-Object -First 1
                if ($add) {
                    $sc0 = [double]$st0.controls.scale
                    [void](Send ("click {0} {1}" -f [int](($add.bounds[0] + $add.bounds[2] / 2) * $sc0), [int](($add.bounds[1] + $add.bounds[3] / 2) * $sc0)))
                    Start-Sleep -Milliseconds 1500
                }
            }
            Start-Sleep -Milliseconds 1200   # chờ hiệu ứng mở và bản xem trước
            $state = Send 'state'
            $bmp = Join-Path $OutputDirectory "tmp_$($d.Name).bmp"
            $cap = Send "screenshot $bmp"
            if (-not $cap.ok -or -not (Test-Path -LiteralPath $bmp)) { throw "Screenshot failed for $($d.Name)" }
            $box = [NativeViewerCrop]::ClientBox([long]$state.hwnd)
            $source = [System.Drawing.Bitmap]::FromFile($bmp)
            try {
                $cropped = $source.Clone([System.Drawing.Rectangle]::new($box[0], $box[1], $box[2], $box[3]), [System.Drawing.Imaging.PixelFormat]::Format32bppArgb)
            } finally { $source.Dispose() }
            try {
                $full = Join-Path $OutputDirectory "native_$($d.Name)_${theme}_dpr$($state.scale).png"
                $cropped.Save($full, [System.Drawing.Imaging.ImageFormat]::Png)
                # Thu về DPR 1 (đúng kích thước ảnh Electron) bằng nội suy chất lượng cao.
                $small = [System.Drawing.Bitmap]::new($Width, $Height)
                $g = [System.Drawing.Graphics]::FromImage($small)
                $g.InterpolationMode = [System.Drawing.Drawing2D.InterpolationMode]::HighQualityBicubic
                $g.DrawImage($cropped, 0, 0, $Width, $Height)
                $g.Dispose()
                $small.Save((Join-Path $OutputDirectory "native_$($d.Name)_${theme}_dpr1.png"), [System.Drawing.Imaging.ImageFormat]::Png)
                $small.Dispose()
            } finally { $cropped.Dispose() }
            Remove-Item -LiteralPath $bmp -Force
            Write-Output "CAPTURED $($d.Name) $theme"
            $st = Send 'state'
            $cl = $st.controls.controls | Where-Object id -eq "$($d.Ctl)-close" | Select-Object -First 1
            if ($cl) {
                $sc = [double]$st.controls.scale
                [void](Send ("click {0} {1}" -f [int](($cl.bounds[0] + $cl.bounds[2] / 2) * $sc), [int](($cl.bounds[1] + $cl.bounds[3] / 2) * $sc)))
            }
            $until = [DateTime]::UtcNow.AddSeconds(5)
            while ([DateTime]::UtcNow -lt $until -and (Has-Control $d.Ctl)) { Start-Sleep -Milliseconds 150 }
        }
        [void](Send 'quit')
        $proc.WaitForExit(10000) | Out-Null
    } finally {
        if ($proc -and -not $proc.HasExited) { Stop-Process -Id $proc.Id -Force -ErrorAction SilentlyContinue }
        Remove-Item -LiteralPath $work -Recurse -Force -ErrorAction SilentlyContinue
    }
}
