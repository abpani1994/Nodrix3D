# Builds the Nodrix Windows installer.
#
#   .\installer\build.ps1
#
# Steps: release build -> third-party license notices -> Inno Setup.
# Needs: Rust + MinGW (as for a normal build), Python, and Inno Setup 6
# (winget install JRSoftware.InnoSetup).
# Output: installer\Output\Nodrix-Setup-<version>.exe

# Native tools (cargo, ISCC) write progress to stderr; Windows PowerShell 5.1
# would turn that into errors under "Stop". Failures are caught through
# $LASTEXITCODE after each step instead.
$ErrorActionPreference = "Continue"
$root = Split-Path -Parent $PSScriptRoot
Set-Location $root

# Version comes from Cargo.toml ([workspace.package] version).
$version = (Select-String -Path Cargo.toml -Pattern '^version\s*=\s*"([^"]+)"' | Select-Object -First 1).Matches[0].Groups[1].Value
Write-Host "Building Nodrix $version"

cargo build --release -p nodrix-desktop -p nodrix-cli
if ($LASTEXITCODE -ne 0) { throw "cargo build failed" }

python installer\licenses.py installer\THIRD-PARTY-LICENSES.txt
if ($LASTEXITCODE -ne 0) { throw "license notice generation failed" }

$iscc = @(
    (Get-Command iscc.exe -ErrorAction SilentlyContinue).Source,
    "$env:LOCALAPPDATA\Programs\Inno Setup 6\ISCC.exe",
    "${env:ProgramFiles(x86)}\Inno Setup 6\ISCC.exe",
    "$env:ProgramFiles\Inno Setup 6\ISCC.exe"
) | Where-Object { $_ -and (Test-Path $_) } | Select-Object -First 1
if (-not $iscc) { throw "Inno Setup 6 not found. Install it with: winget install JRSoftware.InnoSetup" }

& $iscc "/DAppVersion=$version" installer\nodrix.iss
if ($LASTEXITCODE -ne 0) { throw "Inno Setup failed" }
Get-ChildItem installer\Output\*.exe | ForEach-Object { Write-Host "Installer: $($_.FullName) ($([math]::Round($_.Length / 1MB, 1)) MB)" }
