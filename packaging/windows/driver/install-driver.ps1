# SPDX-License-Identifier: AGPL-3.0-only
# Install the Open Surround (Advanced) 12-channel driver. Run as administrator.
# Windows only loads it with test signing on (and Secure Boot off).
param([string]$Helper = "$PSScriptRoot\..\opensurround-direct.exe")
$ErrorActionPreference = 'Stop'

$admin = ([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
if (-not $admin) { Write-Error "Run this as administrator."; exit 1 }

$secureBoot = $false
try { $secureBoot = Confirm-SecureBootUEFI } catch { }
if ($secureBoot) {
    Write-Host "Secure Boot is on. Test-signed drivers can't load until it is turned off in your PC's firmware settings."
    exit 3
}

$testSigning = (bcdedit /enum '{current}') -match 'testsigning\s+Yes'
if (-not $testSigning) {
    Write-Host "Turning on Windows test signing (shows a 'Test Mode' watermark)."
    bcdedit /set testsigning on | Out-Null
    Write-Host "Restart the PC, then run this installer again."
    exit 2
}

# Trust the certificate this driver build was signed with.
$cer = Join-Path $PSScriptRoot 'OpenSurroundTest.cer'
Import-Certificate -FilePath $cer -CertStoreLocation Cert:\LocalMachine\Root | Out-Null
Import-Certificate -FilePath $cer -CertStoreLocation Cert:\LocalMachine\TrustedPublisher | Out-Null

$inf = Join-Path $PSScriptRoot 'OpenSurroundAudio.inf'
pnputil /add-driver $inf | Out-Host
& $Helper driver-install $inf
if ($LASTEXITCODE -ne 0) { Write-Error "Driver install failed."; exit 1 }
Write-Host "Installed. In Sound settings, make 'Open Surround (Advanced)' the default device and set it to 7.1 (or use its 12-channel default format)."
exit 0
