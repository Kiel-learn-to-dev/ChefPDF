#requires -Version 7.0
<#
.SYNOPSIS
  Peak memory of a native E2E script: runs the script and samples chef-app.exe plus every descendant
  process (chef-core and its Python) every 200 ms. Reports the peak private working set in MB.
.DESCRIPTION
  Native side only. The Electron figure for the same scenario has to come from the Electron build.
  Usage: pwsh -File scripts/measure-native-ram.ps1 -Script scripts/e2e-native-sign-flow.ps1
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Script,
    # Optional wrapper that runs the script with its own notification sounds muted (takes the script path as its argument).
    [string]$Wrapper = ''
)

$ErrorActionPreference = 'Stop'
$repo = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
$path = if ([IO.Path]::IsPathRooted($Script)) { $Script } else { Join-Path $repo $Script }
if (-not (Test-Path -LiteralPath $path)) { throw "script not found: $path" }

$launch = if ($Wrapper) { @('-NoProfile', '-File', $Wrapper, $path) } else { @('-NoProfile', '-File', $path) }
$runner = Start-Process pwsh -ArgumentList $launch -WindowStyle Hidden -PassThru
$peakTotal = 0.0; $peakApp = 0.0; $peakCore = 0.0; $samples = 0
while (-not $runner.HasExited) {
    $all = @(Get-CimInstance Win32_Process -Property ProcessId, ParentProcessId, Name, WorkingSetSize -ErrorAction SilentlyContinue)
    $apps = @($all | Where-Object { $_.Name -eq 'chef-app.exe' })
    if ($apps.Count -gt 0) {
        $ids = [System.Collections.Generic.HashSet[uint32]]::new()
        $queue = [System.Collections.Generic.Queue[uint32]]::new()
        foreach ($a in $apps) { [void]$ids.Add($a.ProcessId); $queue.Enqueue($a.ProcessId) }
        while ($queue.Count -gt 0) {
            $cur = $queue.Dequeue()
            foreach ($c in $all | Where-Object { $_.ParentProcessId -eq $cur }) {
                if ($ids.Add($c.ProcessId)) { $queue.Enqueue($c.ProcessId) }
            }
        }
        $app = ($apps | Measure-Object WorkingSetSize -Sum).Sum / 1MB
        $core = ($all | Where-Object { $ids.Contains($_.ProcessId) -and $_.Name -ne 'chef-app.exe' } | Measure-Object WorkingSetSize -Sum).Sum / 1MB
        $total = $app + $core
        if ($total -gt $peakTotal) { $peakTotal = $total }
        if ($app -gt $peakApp) { $peakApp = $app }
        if ($core -gt $peakCore) { $peakCore = $core }
        $samples++
    }
    Start-Sleep -Milliseconds 200
}
Write-Output ("RAM {0}: peak total {1:N0} MB (chef-app {2:N0} MB, chef-core and children {3:N0} MB), {4} samples, script exit {5}" -f (Split-Path $path -Leaf), $peakTotal, $peakApp, $peakCore, $samples, $runner.ExitCode)
