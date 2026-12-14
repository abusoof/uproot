; A program that removes leftovers must not leave any itself.
!macro NSIS_HOOK_POSTUNINSTALL
  ${If} $UpdateMode <> 1
    ; The installer notes its folder and language here, and Tauri only clears
    ; them together with the application data.
    DeleteRegKey HKLM "${MANUPRODUCTKEY}"
    DeleteRegKey /ifempty HKLM "${MANUKEY}"
    DeleteRegKey HKCU "${MANUPRODUCTKEY}"
    DeleteRegKey /ifempty HKCU "${MANUKEY}"

    ; Settings and backups go only when the user ticks "Delete the application
    ; data": the backups may still be needed to undo a removal.
    ${If} $DeleteAppDataCheckboxState = 1
      SetShellVarContext all
      RMDir /r "$APPDATA\Uproot"
    ${EndIf}
  ${EndIf}
!macroend
