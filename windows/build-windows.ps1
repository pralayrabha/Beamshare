# Builds a single portable Windows executable (beamdrop.exe)
param(
    [string]$Target = "x86_64-pc-windows-msvc"
)

$ErrorActionPreference = "Stop"

Write-Host "Building BeamDrop for Windows ($Target)..." -ForegroundColor Cyan
rustup target add $Target | Out-Null
cargo build --release --bin beamdrop --target $Target

$OutDir = Join-Path $PSScriptRoot "dist"
New-Item -ItemType Directory -Force -Path $OutDir | Out-Null
$Src = Join-Path (Split-Path $PSScriptRoot -Parent) "target\$Target\release\beamdrop.exe"
$Dst = Join-Path $OutDir "beamdrop.exe"
Copy-Item -Force $Src $Dst

Write-Host "Ready: $Dst" -ForegroundColor Green
Write-Host "Optional: run .\windows\firewall-allow.ps1 as Administrator if mobile hotspot connections are blocked."
