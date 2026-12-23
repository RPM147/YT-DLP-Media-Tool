; Keeps "Start with Windows" when the app is updated.
;
; Setup offers to remove the installed version first, and that uninstaller deletes the startup
; entry. The entry is read before the first page and written again after the files are in place.

!ifndef AUTOSTART_KEY
  !define AUTOSTART_KEY "Software\Microsoft\Windows\CurrentVersion\Run"
!endif

Var HadAutostart

!define MUI_CUSTOMFUNCTION_GUIINIT RememberAutostart

; This file is included before PRODUCTNAME is defined. The function therefore sits in a hook that
; the template expands later, outside of any section.
!macro NSIS_HOOK_PREFINISHPAGE
  Function RememberAutostart
    ReadRegStr $HadAutostart HKCU "${AUTOSTART_KEY}" "${PRODUCTNAME}"
  FunctionEnd
!macroend

!macro NSIS_HOOK_POSTINSTALL
  ${If} $HadAutostart != ""
    ; The same command as in `src/lib.rs`, with the folder that was chosen this time.
    WriteRegStr HKCU "${AUTOSTART_KEY}" "${PRODUCTNAME}" '"$INSTDIR\${MAINBINARYNAME}.exe" --hidden'
  ${EndIf}
!macroend
