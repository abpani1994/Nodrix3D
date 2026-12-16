# Nodrix developer helper (Windows, GNU toolchain).
#
#   .\nodrix.ps1 run        # build + launch the desktop app (release)
#   .\nodrix.ps1 dev        # build + launch (fast debug build)
#   .\nodrix.ps1 test       # run all tests
#   .\nodrix.ps1 bench      # headless geometry benchmarks (add -Large for 5M)
#   .\nodrix.ps1 build      # release build only
#
# The x86_64-pc-windows-gnu Rust toolchain needs MinGW's dlltool + as on
# PATH to link the Windows API crates. This script adds them for this session.

param([string]$Command = "run", [switch]$Large)

$mingw = Get-ChildItem "$env:LOCALAPPDATA\Microsoft\WinGet\Packages" -Directory -Filter "BrechtSanders.WinLibs*" -ErrorAction SilentlyContinue |
    ForEach-Object { Join-Path $_.FullName "mingw64\bin" } | Where-Object { Test-Path (Join-Path $_ "as.exe") } | Select-Object -First 1
if (-not $mingw) {
    Write-Host "MinGW (as.exe/dlltool.exe) not found. Install it with:" -ForegroundColor Yellow
    Write-Host "  winget install BrechtSanders.WinLibs.POSIX.UCRT --scope user"
    Write-Host "or switch to the MSVC toolchain (rustup default stable-msvc + Visual Studio Build Tools)."
    exit 1
}
$env:PATH = "$env:USERPROFILE\.cargo\bin;$mingw;$env:PATH"
Set-Location $PSScriptRoot

switch ($Command) {
    "run"   { cargo run --release -p nodrix-desktop }
    "dev"   { cargo run -p nodrix-desktop }
    "build" { cargo build --release -p nodrix-desktop -p nodrix-cli; Write-Host "Binaries: target\release\nodrix.exe, target\release\nodrix-cli.exe" }
    "test"  { cargo test --workspace }
    "installer" { & "$PSScriptRoot\installer\build.ps1" }
    "bench" { if ($Large) { cargo run --release -p nodrix-bench -- --large } else { cargo run --release -p nodrix-bench } }
    default { Write-Host "Unknown command '$Command'. Use run | dev | build | test | bench | installer." }
}
