; SPDX-License-Identifier: AGPL-3.0-only
; Open Surround installer for Windows 10/11 (plan 18). Build with:
;   makensis /DVERSION=0.1.0 /DSRC=path\to\staging /DOUT=path\to\Open-Surround-0.1.0-Windows-Setup.exe installer.nsi
; Unsigned: SmartScreen may warn ("More info" → "Run anyway").

Unicode true
!include "MUI2.nsh"
!include "x64.nsh"

!ifndef VERSION
  !define VERSION "0.0.0"
!endif
!define APP "Open Surround"
!define EXE "open-surround.exe"
!define UNINST_KEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\OpenSurround"

Name "${APP} ${VERSION}"
OutFile "${OUT}"
InstallDir "$PROGRAMFILES64\${APP}"
InstallDirRegKey HKLM "Software\OpenSurround" "InstallDir"
RequestExecutionLevel admin
SetCompressor /SOLID lzma
BrandingText "${APP} ${VERSION} — free software, no warranty"

VIProductVersion "${VERSION}.0"
VIAddVersionKey "ProductName" "${APP}"
VIAddVersionKey "FileDescription" "${APP} installer"
VIAddVersionKey "FileVersion" "${VERSION}"
VIAddVersionKey "LegalCopyright" "GNU AGPL v3.0"

!define MUI_ICON "open-surround.ico"
!define MUI_UNICON "open-surround.ico"
!define MUI_ABORTWARNING
!define MUI_WELCOMEPAGE_TEXT "Spatial (Atmos-like) sound for headphones and speakers.$\r$\n$\r$\nOpen Surround works with a virtual audio cable that apps play into. If you don't have one yet, the app shows how to set up VB-Audio Virtual Cable (free) on its Device screen.$\r$\n$\r$\nOpen Surround is not Dolby Atmos and does not decode Dolby or DTS bitstreams."
!define MUI_FINISHPAGE_RUN "$INSTDIR\${EXE}"
!define MUI_FINISHPAGE_RUN_TEXT "Open ${APP} now"
!define MUI_FINISHPAGE_LINK "Get VB-Audio Virtual Cable (free)"
!define MUI_FINISHPAGE_LINK_LOCATION "https://vb-audio.com/Cable/"

!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_LICENSE "${SRC}\LICENSE.txt"
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "English"

Function .onInit
  ${IfNot} ${RunningX64}
    MessageBox MB_ICONSTOP "Open Surround needs 64-bit Windows 10 or 11."
    Abort
  ${EndIf}
  SetRegView 64
FunctionEnd

Section "Install"
  ; Close a running copy so files can be replaced.
  nsExec::Exec 'taskkill /IM ${EXE} /F'
  SetOutPath "$INSTDIR"
  File "${SRC}\${EXE}"
  File "${SRC}\opensurround-direct.exe"
  File "${SRC}\opensurround_apo.dll"
  SetOutPath "$INSTDIR\driver"
  File /r "${SRC}\driver\*.*"
  SetOutPath "$INSTDIR"
  File "${SRC}\LICENSE.txt"
  File "${SRC}\THIRD_PARTY_NOTICES.md"
  File "${SRC}\README.txt"
  File "${SRC}\open-surround.ico"
  WriteUninstaller "$INSTDIR\Uninstall.exe"

  CreateDirectory "$SMPROGRAMS\${APP}"
  CreateShortcut "$SMPROGRAMS\${APP}\${APP}.lnk" "$INSTDIR\${EXE}" "" "$INSTDIR\open-surround.ico"
  CreateShortcut "$SMPROGRAMS\${APP}\Uninstall ${APP}.lnk" "$INSTDIR\Uninstall.exe"

  WriteRegStr HKLM "Software\OpenSurround" "InstallDir" "$INSTDIR"
  WriteRegStr HKLM "${UNINST_KEY}" "DisplayName" "${APP}"
  WriteRegStr HKLM "${UNINST_KEY}" "DisplayVersion" "${VERSION}"
  WriteRegStr HKLM "${UNINST_KEY}" "Publisher" "Open Surround project"
  WriteRegStr HKLM "${UNINST_KEY}" "DisplayIcon" "$INSTDIR\open-surround.ico"
  WriteRegStr HKLM "${UNINST_KEY}" "UninstallString" '"$INSTDIR\Uninstall.exe"'
  WriteRegStr HKLM "${UNINST_KEY}" "QuietUninstallString" '"$INSTDIR\Uninstall.exe" /S'
  WriteRegStr HKLM "${UNINST_KEY}" "URLInfoAbout" "https://github.com/AdmittingHen/open-surround"
  WriteRegDWORD HKLM "${UNINST_KEY}" "NoModify" 1
  WriteRegDWORD HKLM "${UNINST_KEY}" "NoRepair" 1
SectionEnd

Section "Uninstall"
  SetRegView 64
  nsExec::Exec 'taskkill /IM ${EXE} /F'
  ; Direct mode: give every device its own effects back, then unregister.
  nsExec::Exec '"$INSTDIR\opensurround-direct.exe" detach-all'
  nsExec::Exec '"$INSTDIR\opensurround-direct.exe" unregister'
  ; Advanced mode: remove the driver if it was installed.
  nsExec::Exec '"$INSTDIR\opensurround-direct.exe" driver-uninstall'
  ; Start-at-login entry the app adds for the current user.
  DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "Open Surround"
  Delete "$INSTDIR\${EXE}"
  Delete "$INSTDIR\opensurround-direct.exe"
  Delete "$INSTDIR\opensurround_apo.dll"
  RMDir /r "$INSTDIR\driver"
  Delete "$INSTDIR\LICENSE.txt"
  Delete "$INSTDIR\THIRD_PARTY_NOTICES.md"
  Delete "$INSTDIR\README.txt"
  Delete "$INSTDIR\open-surround.ico"
  Delete "$INSTDIR\Uninstall.exe"
  RMDir "$INSTDIR"
  Delete "$SMPROGRAMS\${APP}\${APP}.lnk"
  Delete "$SMPROGRAMS\${APP}\Uninstall ${APP}.lnk"
  RMDir "$SMPROGRAMS\${APP}"
  DeleteRegKey HKLM "${UNINST_KEY}"
  DeleteRegKey HKLM "Software\OpenSurround"
SectionEnd
