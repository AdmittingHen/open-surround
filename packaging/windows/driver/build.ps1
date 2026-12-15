# SPDX-License-Identifier: AGPL-3.0-only
# Build and test-sign the "Open Surround (Advanced)" driver (Windows
# Advanced mode) from a pinned Virtual Audio Driver commit (MIT).
# Needs Visual Studio + WDK (GitHub's windows-2022 image has both).
#   build.ps1 -Out dist\driver
param([Parameter(Mandatory)][string]$Out)
$ErrorActionPreference = 'Stop'
$Commit = 'bb34fba15faf569a6ae9bdea360bc1cf4821354e'
$Here = $PSScriptRoot
$Work = Join-Path $env:RUNNER_TEMP 'vad'
if (-not $env:RUNNER_TEMP) { $Work = Join-Path $env:TEMP 'vad' }

if (Test-Path $Work) { Remove-Item -Recurse -Force $Work }
git clone --quiet https://github.com/VirtualDrivers/Virtual-Audio-Driver.git $Work
git -C $Work checkout --quiet $Commit
python "$Here\patch.py" $Work

$msbuild = & "${env:ProgramFiles(x86)}\Microsoft Visual Studio\Installer\vswhere.exe" -latest -requires Microsoft.Component.MSBuild -find 'MSBuild\**\Bin\MSBuild.exe' | Select-Object -First 1
& $msbuild "$Work\VirtualAudioDriver.sln" /m /p:Configuration=Release /p:Platform=x64 /p:SignMode=Off /v:minimal
if ($LASTEXITCODE -ne 0) { throw "driver build failed" }

New-Item -ItemType Directory -Force $Out | Out-Null
$sys = Get-ChildItem $Work -Recurse -Filter OpenSurroundAudio.sys | Select-Object -First 1
$inf = Get-ChildItem $Work -Recurse -Filter OpenSurroundAudio.inf | Select-Object -First 1
if (-not $sys -or -not $inf) { throw "build outputs not found" }
Copy-Item $sys.FullName, $inf.FullName $Out

# Test-signing certificate (new per build; the installer trusts it on the
# user's machine). Only usable with Windows test signing turned on.
$cert = New-SelfSignedCertificate -Type CodeSigningCert -Subject 'CN=Open Surround Test Signing' `
    -CertStoreLocation Cert:\CurrentUser\My -NotAfter (Get-Date).AddYears(10)
Export-Certificate -Cert $cert -FilePath "$Out\OpenSurroundTest.cer" | Out-Null

$kits = "${env:ProgramFiles(x86)}\Windows Kits\10\bin"
$signtool = Get-ChildItem $kits -Recurse -Filter signtool.exe | Where-Object FullName -match '\\x64\\' | Sort-Object FullName -Descending | Select-Object -First 1
$inf2cat = Get-ChildItem $kits -Recurse -Filter Inf2Cat.exe | Sort-Object FullName -Descending | Select-Object -First 1
& $signtool.FullName sign /fd SHA256 /sha1 $cert.Thumbprint "$Out\OpenSurroundAudio.sys"
if ($LASTEXITCODE -ne 0) { throw "signing the driver failed" }
& $inf2cat.FullName /driver:$Out /os:10_X64 /uselocaltime
if ($LASTEXITCODE -ne 0) { throw "Inf2Cat failed" }
$cat = Get-ChildItem $Out -Filter *.cat | Select-Object -First 1
& $signtool.FullName sign /fd SHA256 /sha1 $cert.Thumbprint $cat.FullName
if ($LASTEXITCODE -ne 0) { throw "signing the catalog failed" }

Copy-Item "$Here\install-driver.ps1", "$Here\uninstall-driver.ps1", "$Here\README.txt" $Out
Copy-Item "$Work\LICENSE" "$Out\LICENSE-VirtualAudioDriver.txt"
"Built from Virtual-Audio-Driver $Commit (MIT); patched by packaging/windows/driver/patch.py" | Set-Content "$Out\SOURCE.txt"
Get-ChildItem $Out
