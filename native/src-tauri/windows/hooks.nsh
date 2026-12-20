!macro NSIS_HOOK_POSTINSTALL
  Delete "$SMPROGRAMS\Finkas.lnk"
  CreateDirectory "$SMPROGRAMS\Finkas"
  CreateShortcut "$SMPROGRAMS\Finkas\Uninstall Finkas.lnk" "$INSTDIR\uninstall.exe"
!macroend

!macro NSIS_HOOK_POSTUNINSTALL
  Delete "$SMPROGRAMS\Finkas\Uninstall Finkas.lnk"
  RMDir "$SMPROGRAMS\Finkas"
!macroend
