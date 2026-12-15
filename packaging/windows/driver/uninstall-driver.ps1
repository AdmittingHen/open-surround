# SPDX-License-Identifier: AGPL-3.0-only
# Remove the Open Surround (Advanced) driver. Run as administrator.
param([string]$Helper = "$PSScriptRoot\..\opensurround-direct.exe", [switch]$DisableTestSigning)
$ErrorActionPreference = 'Continue'
& $Helper driver-uninstall
# Remove the package from the driver store.
$pkgs = pnputil /enum-drivers | Out-String
foreach ($block in ($pkgs -split "(\r?\n){2,}")) {
    if ($block -match 'opensurroundaudio\.inf' -and $block -match 'Published Name\s*:\s*(oem\d+\.inf)') {
        pnputil /delete-driver $Matches[1] /uninstall /force | Out-Host
    }
}
Get-ChildItem Cert:\LocalMachine\Root, Cert:\LocalMachine\TrustedPublisher |
    Where-Object Subject -eq 'CN=Open Surround Test Signing' | Remove-Item
if ($DisableTestSigning) { bcdedit /set testsigning off | Out-Null; Write-Host "Test signing off after the next restart." }
Write-Host "Removed."
