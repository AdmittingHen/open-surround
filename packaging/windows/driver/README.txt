Open Surround (Advanced) driver — Windows Advanced mode

A 12-channel (7.1.4) virtual playback device for Open Surround, built from
Virtual Audio Driver (MIT) with changes in packaging/windows/driver/patch.py.

It is test-signed, not signed by Microsoft. Windows only loads it with:
  - Secure Boot turned off (firmware settings), and
  - test signing turned on (the installer does this; needs a restart).
Test signing shows a "Test Mode" watermark and some anti-cheat software
refuses to run while it's on. Standard mode (a virtual cable) avoids all of
this; use Advanced mode only if you need 7.1.4 input.

Install: in Open Surround → Device → Advanced → Open Surround driver, click
Install driver (or run install-driver.ps1 as administrator).
Remove: uninstall-driver.ps1 as administrator (add -DisableTestSigning to
turn test signing back off). Uninstalling Open Surround also removes it.
