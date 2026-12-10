!include "MUI2.nsh"

!ifdef ICON_PATH
  !define MUI_ICON "${ICON_PATH}"
  !define MUI_UNICON "${ICON_PATH}"
!endif

Name "GitRust ${VERSION}"
OutFile "${OUT_FILE}"
InstallDir "$LOCALAPPDATA\GitRust"
RequestExecutionLevel user
Unicode true

!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "English"
!insertmacro MUI_LANGUAGE "Turkish"

Section "Install"
  SetOutPath "$INSTDIR"
  File "/oname=gitrust.exe" "${BINARY_PATH}"
  CreateDirectory "$SMPROGRAMS\GitRust"
  CreateShortcut "$SMPROGRAMS\GitRust\GitRust.lnk" "$INSTDIR\gitrust.exe"
  WriteUninstaller "$INSTDIR\Uninstall.exe"
SectionEnd

Section "Uninstall"
  Delete "$INSTDIR\gitrust.exe"
  Delete "$INSTDIR\Uninstall.exe"
  Delete "$SMPROGRAMS\GitRust\GitRust.lnk"
  RMDir "$SMPROGRAMS\GitRust"
  RMDir "$INSTDIR"
SectionEnd
