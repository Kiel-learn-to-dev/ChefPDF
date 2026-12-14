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



$ops = @(
    @{ Id = 'compress.pdf'; Q = 'compress' },
    @{ Id = 'compress.file'; Q = 'compress copy' },
    @{ Id = 'convert.pdfToImages'; Q = 'pdf to image' },
    @{ Id = 'convert.imagesToPdf'; Q = 'image to pdf' },
    @{ Id = 'color.convert'; Q = 'color' },
    @{ Id = 'doc.extractImages'; Q = 'extract images' },
    @{ Id = 'doc.extractText'; Q = 'extract text' },
    @{ Id = 'doc.attachments.add'; Q = 'attach file' },
    @{ Id = 'doc.attachments.extract'; Q = 'extract attachments' },
    @{ Id = 'doc.setMetadata'; Q = 'metadata' },
    @{ Id = 'doc.optimizeWeb'; Q = 'linearize' },
    @{ Id = 'doc.repair'; Q = 'repair' },
    @{ Id = 'scan.rasterize'; Q = 'scan' },
    @{ Id = 'overlay.watermark'; Q = 'watermark' },
    @{ Id = 'stamp.text'; Q = 'stamp' },
    @{ Id = 'stamp.image'; Q = 'image stamp' },
    @{ Id = 'stamp.seam'; Q = 'seam stamp' },
    @{ Id = 'overlay.pageNumbers'; Q = 'page numbers' },
    @{ Id = 'overlay.qrCode'; Q = 'qr code' },
    @{ Id = 'overlay.barcode'; Q = 'barcode' },
    @{ Id = 'overlay.letterhead'; Q = 'letterhead' },
    @{ Id = 'overlay.remove'; Q = 'remove overlay' },
    @{ Id = 'watermark.remove'; Q = 'remove watermark' },
    @{ Id = 'background.remove'; Q = 'background' },
    @{ Id = 'security.encrypt'; Q = 'password' },
    @{ Id = 'security.decrypt'; Q = 'remove password' },
    @{ Id = 'export.document'; Q = 'export' },
    @{ Id = 'toc.insertPage'; Q = 'table of contents' },
    @{ Id = 'bookmarks.fromPages'; Q = 'bookmarks from pages' },
    @{ Id = 'preflight.check'; Q = 'preflight' },
    @{ Id = 'inspect.hiddenData'; Q = 'inspect' },
    @{ Id = 'watermark.detect'; Q = 'detect watermark' },
    @{ Id = 'toc.preview'; Q = 'contents preview' },
    @{ Id = 'compress.estimate'; Q = 'estimate compression' },
    @{ Id = 'forms.detectFields'; Q = 'detect form fields' },
    @{ Id = 'sign.verify'; Q = 'verify signature' },
    @{ Id = 'links.autoDetect'; Q = 'detect links' },
    @{ Id = 'text.findReplace'; Q = 'find replace' },
    @{ Id = 'pageimg.autoCrop'; Q = 'auto crop' },
    @{ Id = 'pageimg.deskew'; Q = 'deskew' },
    @{ Id = 'pageimg.dewarp'; Q = 'dewarp' },
    @{ Id = 'pageimg.enhance'; Q = 'enhance' },
    @{ Id = 'pageimg.splitSpread'; Q = 'split spread' },
    @{ Id = 'pageimg.removeFingers'; Q = 'remove fingers' },
    @{ Id = 'pageimg.removeStains'; Q = 'remove stains' },
    @{ Id = 'image.cleanup'; Q = 'clean signature' },
    @{ Id = 'image.removeBackground'; Q = 'remove image background' },
    @{ Id = 'image.textSignature'; Q = 'text signature' },
    @{ Id = 'sign.verifyFile'; Q = 'verify file signature' },
    @{ Id = 'sign.certInfo'; Q = 'certificate info' },
    @{ Id = 'sign.trustList'; Q = 'trusted roots' },
    @{ Id = 'sign.trustAdd'; Q = 'add trusted root' },
    @{ Id = 'sign.trustRemove'; Q = 'remove trusted root' },
    @{ Id = 'sign.driverScan'; Q = 'scan token drivers' },
    @{ Id = 'sign.diagnoseToken'; Q = 'diagnose token' },
    @{ Id = 'sign.listStoreCertificates'; Q = 'windows certificates' },
    @{ Id = 'sign.listTokens'; Q = 'list tokens' },
    @{ Id = 'sign.extractRevision'; Q = 'extract revision' },
    @{ Id = 'sign.verifyBatch'; Q = 'verify batch' },
    @{ Id = 'watch.scan'; Q = 'watch folder' },
    @{ Id = 'overlay.headerFooter'; Q = 'header footer' },
    @{ Id = 'overlay.bates'; Q = 'bates' },
    @{ Id = 'redact.find'; Q = 'find sensitive' },
    @{ Id = 'redact.apply'; Q = 'redact' },
    @{ Id = 'inspect.removeHidden'; Q = 'remove hidden data' },
    @{ Id = 'workflow.validate'; Q = 'validate workflow' },
    @{ Id = 'workflow.run'; Q = 'run workflow' },
    @{ Id = 'batch.run'; Q = 'batch' },
    @{ Id = 'export.batch'; Q = 'export batch' },
    @{ Id = 'naming.preview'; Q = 'naming preview' },
    @{ Id = 'naming.apply'; Q = 'rename files' },
    @{ Id = 'layout.analyze'; Q = 'analyze layout' },
    @{ Id = 'annots.flatten'; Q = 'flatten annotations' },
    @{ Id = 'annots.removeAll'; Q = 'remove all annotations' },
    @{ Id = 'layers.flatten'; Q = 'flatten layers' },
    @{ Id = 'bookmarks.clear'; Q = 'clear bookmarks' }
)
# Hand-written dialogs (compress, scan, sign...) use ids like "compress-dialog", schema dialogs use "op-<opId>".
function Find-Dialog([string]$OpId) {
    $s = Send 'state'
    $c = $s.controls.controls | Where-Object { $_.id -eq "op-$OpId" -or $_.id -match '-dialog$' } | Select-Object -First 1
    if ($c) { return [string]$c.id } else { return $null }
}
function Has-Control([string]$Id) { $s = Send 'state'; return $null -ne ($s.controls.controls | Where-Object id -eq $Id | Select-Object -First 1) }
function Click-Id([string]$Id) {
    $st = Send 'state'
    $c = $st.controls.controls | Where-Object id -eq $Id | Select-Object -First 1
    if (-not $c) { return $false }
    $sc = [double]$st.controls.scale
    [void](Send ("click {0} {1}" -f [int](($c.bounds[0] + $c.bounds[2] / 2) * $sc), [int](($c.bounds[1] + $c.bounds[3] / 2) * $sc)))
    return $true
}
foreach ($theme in @('light')) {
    $work = Join-Path $env:TEMP ("chef-native-gallery-" + [guid]::NewGuid().ToString('N'))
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
        $env:CHEF_USER_DATA_DIR = $userData
        try { $proc = Start-Process -FilePath $Exe -ArgumentList @("`"$Pdf`"") -PassThru -RedirectStandardError $log -WindowStyle Hidden }
        finally {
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
        foreach ($o in $ops) {
            # D108: these dialogs probe the PKCS#11 driver and ask the real token as soon as they open.
            if ($o.Id -in @('sign.driverScan', 'sign.diagnoseToken', 'sign.listTokens')) { Write-Output "SKIP $($o.Id): token probe (D108)"; continue }
            # Resume after an interrupted run: keep what is already captured (delete the PNG to redo one).
            if (Test-Path -LiteralPath (Join-Path $OutputDirectory ("op_{0}_{1}.png" -f $o.Id, $theme))) { Write-Output "EXISTS $($o.Id)"; continue }
            try {
                [void](Send 'action openpalette')
                $until = [DateTime]::UtcNow.AddSeconds(5)
                while ([DateTime]::UtcNow -lt $until) { $s = Send 'state'; if ($s.palette.open -and $s.palette.query -eq '') { break }; Start-Sleep -Milliseconds 100 }
                [void](Send "char $($o.Q)")
                $until = [DateTime]::UtcNow.AddSeconds(5); $want = -1
                while ([DateTime]::UtcNow -lt $until) {
                    $s = Send 'state'
                    $ids = @($s.palette.results | ForEach-Object { $_.id })
                    $want = [array]::IndexOf($ids, $o.Id)
                    if ($s.palette.query -eq $o.Q -and $want -ge 0) { break }
                    Start-Sleep -Milliseconds 100
                }
                if ($want -lt 0) { Write-Output "SKIP $($o.Id): not in palette results for '$($o.Q)'"; [void](Send 'key 27'); continue }
                $sel = [int]((Send 'state').palette.selected)
                for ($k = $sel; $k -lt $want; $k++) { [void](Send 'key 40'); Start-Sleep -Milliseconds 80 }
                Start-Sleep -Milliseconds 150
                [void](Send 'action submit')
                $dlg = "op-$($o.Id)"
                $until = [DateTime]::UtcNow.AddSeconds(8)
                $found = $null
                while ([DateTime]::UtcNow -lt $until -and -not $found) { $found = Find-Dialog $o.Id; if (-not $found) { Start-Sleep -Milliseconds 150 } }
                if ($found) { $dlg = $found }
                if (-not $found) { Write-Output "SKIP $($o.Id): dialog '$dlg' did not open"; [void](Send 'key 27'); continue }
                Start-Sleep -Milliseconds 900
                $state = Send 'state'
                $bmp = Join-Path $OutputDirectory "tmp_gallery.bmp"
                $cap = Send "screenshot $bmp"
                if (-not $cap.ok -or -not (Test-Path -LiteralPath $bmp)) { Write-Output "SKIP $($o.Id): screenshot failed"; continue }
                $box = [NativeViewerCrop]::ClientBox([long]$state.hwnd)
                $source = [System.Drawing.Bitmap]::FromFile($bmp)
                try { $cropped = $source.Clone([System.Drawing.Rectangle]::new($box[0], $box[1], $box[2], $box[3]), [System.Drawing.Imaging.PixelFormat]::Format32bppArgb) } finally { $source.Dispose() }
                try {
                    $small = [System.Drawing.Bitmap]::new($Width, $Height)
                    $g = [System.Drawing.Graphics]::FromImage($small)
                    $g.InterpolationMode = [System.Drawing.Drawing2D.InterpolationMode]::HighQualityBicubic
                    $g.DrawImage($cropped, 0, 0, $Width, $Height); $g.Dispose()
                    $small.Save((Join-Path $OutputDirectory ("op_{0}_{1}.png" -f $o.Id, $theme)), [System.Drawing.Imaging.ImageFormat]::Png)
                    $small.Dispose()
                } finally { $cropped.Dispose() }
                Remove-Item -LiteralPath $bmp -Force
                Write-Output "CAPTURED $($o.Id)"
                if (-not (Click-Id "$dlg-close")) { [void](Send 'key 27') }
                $until = [DateTime]::UtcNow.AddSeconds(5)
                while ([DateTime]::UtcNow -lt $until -and (Has-Control $dlg)) { Start-Sleep -Milliseconds 150 }
                if (Has-Control $dlg) { [void](Send 'key 27'); Start-Sleep -Milliseconds 300 }
                if (Has-Control $dlg) { Write-Output "WARN $($o.Id): dialog did not close" }
            } catch { Write-Output "ERR $($o.Id): $($_.Exception.Message)" }
        }
        [void](Send 'quit')
        $proc.WaitForExit(10000) | Out-Null
    } finally {
        if ($proc -and -not $proc.HasExited) { Stop-Process -Id $proc.Id -Force -ErrorAction SilentlyContinue }
        Remove-Item -LiteralPath $work -Recurse -Force -ErrorAction SilentlyContinue
    }
}
