#requires -Version 7.0
<#
.SYNOPSIS
  Dong goi ban phat hanh Windows cua Chef PDF (R9.04/R9.05): thu muc portable + zip.
.DESCRIPTION
  1. Dong goi loi Python bang PyInstaller (uv neu co, khong thi core/.venv + PyInstaller cai vao -PyInstDir).
  2. cargo build --release -p chef-app.
  3. Ghep ChefPDF.exe, pdfium.dll, core/, NOTICE vao <Out>\ChefPDF-<version>\ va nen thanh zip.
  Khong ky ma, khong tu cai dat (CLAUDE.md).
#>
[CmdletBinding()]
param(
    [string]$Out = (Join-Path $env:USERPROFILE 'ChefPDF-release'),
    [string]$PyInstDir = (Join-Path $env:TEMP 'chef-pyinst'),
    [switch]$SkipCore,
    [switch]$SkipBuild
)
$ErrorActionPreference = 'Stop'
$repo = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
$native = Join-Path $repo 'apps\native'
$coreDist = Join-Path $repo 'packaging\dist\chef-core'

if (-not $SkipCore) {
    if (Get-Command uv -ErrorAction SilentlyContinue) {
        node (Join-Path $repo 'packaging\build-core.mjs'); if ($LASTEXITCODE) { throw 'build-core that bai' }
    } else {
        $py = Join-Path $repo 'core\.venv\Scripts\python.exe'
        if (-not (Test-Path $py)) { throw 'Can uv hoac core\.venv' }
        & $py -m pip install --quiet --target $PyInstDir 'pyinstaller==6.22.3'
        $env:PYTHONPATH = $PyInstDir
        Push-Location $repo
        try {
            & $py -m PyInstaller --noconfirm --clean --onedir --console --name chef-core `
                --distpath packaging/dist --workpath packaging/build/work --specpath packaging/build `
                --paths core --collect-submodules chef_core --exclude-module mypy --exclude-module pytest `
                --exclude-module ruff --collect-data chef_core --copy-metadata chef-core packaging/core-entry.py
            if ($LASTEXITCODE) { throw 'PyInstaller that bai' }
        } finally { Pop-Location; Remove-Item Env:PYTHONPATH -ErrorAction SilentlyContinue }
    }
}
if (-not $SkipBuild) {
    Push-Location $native
    try { cargo build --release -p chef-app; if ($LASTEXITCODE) { throw 'cargo build that bai' } } finally { Pop-Location }
}
$version = (Select-String -Path (Join-Path $native 'Cargo.toml') -Pattern '^version = "([^"]+)"' | Select-Object -First 1).Matches[0].Groups[1].Value
$dir = Join-Path $Out "ChefPDF-$version"
if (Test-Path $dir) { Remove-Item -Recurse -Force $dir }
New-Item -ItemType Directory -Force $dir | Out-Null
Copy-Item (Join-Path $native 'target\release\chef-app.exe') (Join-Path $dir 'ChefPDF.exe')
Copy-Item (Join-Path $native 'target\release\pdfium.dll') $dir
Copy-Item $coreDist (Join-Path $dir 'core') -Recurse
Copy-Item (Join-Path $repo 'NOTICE') $dir
$zip = Join-Path $Out "ChefPDF-$version-portable.zip"
Compress-Archive -Path $dir -DestinationPath $zip -CompressionLevel Optimal -Force
"{0}`n{1} ({2:N0} MB)" -f $dir, $zip, ((Get-Item $zip).Length / 1MB)
