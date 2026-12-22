Unicode true

!ifndef VERSION
  !define VERSION "2.1.4"
!endif
!ifndef BINARY
  !define BINARY "..\..\target\release\finkas.exe"
!endif
!ifndef ICON
  !define ICON "..\..\crates\finkas-app\assets\finkas.ico"
!endif
!ifndef OUTFILE
  !define OUTFILE "..\..\target\release\Finkas_${VERSION}_x64-setup.exe"
!endif

!define APP_NAME "Finkas"
!define APP_ID "id.finkas.app"
!define PUBLISHER "Finkas"
!define UNINSTALL_KEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\${APP_ID}"
!define START_MENU_DIR "$SMPROGRAMS\${APP_NAME}"

Name "${APP_NAME} ${VERSION}"
OutFile "${OUTFILE}"
InstallDir "$LOCALAPPDATA\${APP_NAME}"
InstallDirRegKey HKCU "${UNINSTALL_KEY}" "InstallLocation"
RequestExecutionLevel user
SetCompressor /SOLID lzma
ShowInstDetails show
ShowUnInstDetails show

!include "MUI2.nsh"
!include "FileFunc.nsh"

!define MUI_ICON "${ICON}"
!define MUI_UNICON "${ICON}"
!define MUI_ABORTWARNING
!define MUI_FINISHPAGE_RUN "$INSTDIR\finkas.exe"
!define MUI_FINISHPAGE_RUN_TEXT "Launch ${APP_NAME}"

!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_COMPONENTS
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH

!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES

!insertmacro MUI_LANGUAGE "English"

Section "${APP_NAME} (Required)" SecMain
  SectionIn RO
  SetOutPath "$INSTDIR"

  ; Install main Pure Rust + Slint executable
  File /oname=finkas.exe "${BINARY}"

  ; Write uninstaller
  WriteUninstaller "$INSTDIR\uninstall.exe"

  ; Remove legacy flat Start Menu shortcut from older installs
  Delete "$SMPROGRAMS\${APP_NAME}.lnk"

  ; Create Start Menu folder and shortcuts
  CreateDirectory "${START_MENU_DIR}"
  CreateShortCut "${START_MENU_DIR}\${APP_NAME}.lnk" "$INSTDIR\finkas.exe" "" "$INSTDIR\finkas.exe" 0
  CreateShortCut "${START_MENU_DIR}\Uninstall ${APP_NAME}.lnk" "$INSTDIR\uninstall.exe" "" "$INSTDIR\uninstall.exe" 0

  ; Estimate installed size in KB
  ${GetSize} "$INSTDIR" "/S=0K" $0 $1 $2
  IntFmt $0 "0x%08X" $0

  ; Register Add/Remove Programs metadata under HKCU (per-user)
  WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayName" "${APP_NAME}"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayVersion" "${VERSION}"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "Publisher" "${PUBLISHER}"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayIcon" "$INSTDIR\finkas.exe,0"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "InstallLocation" "$INSTDIR"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "UninstallString" "$\"$INSTDIR\uninstall.exe$\""
  WriteRegStr HKCU "${UNINSTALL_KEY}" "QuietUninstallString" "$\"$INSTDIR\uninstall.exe$\" /S"
  WriteRegDWORD HKCU "${UNINSTALL_KEY}" "NoModify" 1
  WriteRegDWORD HKCU "${UNINSTALL_KEY}" "NoRepair" 1
  WriteRegDWORD HKCU "${UNINSTALL_KEY}" "EstimatedSize" "$0"
SectionEnd

Section "Desktop Shortcut" SecDesktop
  CreateShortCut "$DESKTOP\${APP_NAME}.lnk" "$INSTDIR\finkas.exe" "" "$INSTDIR\finkas.exe" 0
SectionEnd

!insertmacro MUI_FUNCTION_DESCRIPTION_BEGIN
  !insertmacro MUI_DESCRIPTION_TEXT ${SecMain} "Install ${APP_NAME} v${VERSION} and Start Menu shortcuts."
  !insertmacro MUI_DESCRIPTION_TEXT ${SecDesktop} "Create a shortcut on your Desktop."
!insertmacro MUI_FUNCTION_DESCRIPTION_END

Section "Uninstall"
  ; Remove application binary and uninstaller
  Delete "$INSTDIR\finkas.exe"
  Delete "$INSTDIR\uninstall.exe"
  RMDir "$INSTDIR"

  ; Remove shortcuts
  Delete "$SMPROGRAMS\${APP_NAME}.lnk"
  Delete "${START_MENU_DIR}\${APP_NAME}.lnk"
  Delete "${START_MENU_DIR}\Uninstall ${APP_NAME}.lnk"
  RMDir "${START_MENU_DIR}"
  Delete "$DESKTOP\${APP_NAME}.lnk"

  ; Remove Add/Remove Programs registration
  DeleteRegKey HKCU "${UNINSTALL_KEY}"

  ; Prompt before deleting local app data (default: No, preserve user data)
  IfSilent skip_data_removal
  IfFileExists "$LOCALAPPDATA\${APP_ID}\*.*" 0 skip_data_removal
    MessageBox MB_YESNO|MB_ICONQUESTION|MB_DEFBUTTON2 \
      "Remove local Finkas data (%LOCALAPPDATA%\id.finkas.app)?$\r$\n$\r$\nThis includes preferences, offline queue, and backup configuration. Choose No to keep your data." \
      IDNO skip_data_removal
    RMDir /r "$LOCALAPPDATA\${APP_ID}"
  skip_data_removal:
SectionEnd
