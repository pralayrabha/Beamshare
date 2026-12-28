# Opens BeamDrop local hotspot/LAN ports on the Windows Private network profile only.
# Run in PowerShell as Administrator.

$ErrorActionPreference = "Stop"

Write-Host "Adding BeamDrop Windows Firewall rules (Private profile only)..." -ForegroundColor Cyan

New-NetFirewallRule -DisplayName "BeamDrop Discovery (UDP 45890)" `
    -Direction Inbound -Protocol UDP -LocalPort 45890 -Profile Private -Action Allow -ErrorAction SilentlyContinue | Out-Null

New-NetFirewallRule -DisplayName "BeamDrop Web UI & Transfers (TCP 45891)" `
    -Direction Inbound -Protocol TCP -LocalPort 45891 -Profile Private -Action Allow -ErrorAction SilentlyContinue | Out-Null

New-NetFirewallRule -DisplayName "BeamDrop Encrypted Peer (TCP 45892)" `
    -Direction Inbound -Protocol TCP -LocalPort 45892 -Profile Private -Action Allow -ErrorAction SilentlyContinue | Out-Null

Write-Host "Done! Phones connected to your Windows Mobile Hotspot or shared Wi-Fi can now reach BeamDrop." -ForegroundColor Green
