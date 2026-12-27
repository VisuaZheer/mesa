; A running Windows image can be renamed even while its old file cannot be
; overwritten. Move it out of the way on the same volume and let it finish.
!macro LightRetireSeek
  Push $0
  Delete "$INSTDIR\bin\*.seek-old"
  ${If} ${FileExists} "$INSTDIR\bin\seek.exe"
    ClearErrors
    GetTempFileName $0 "$INSTDIR\bin"
    ${IfNot} ${Errors}
      Delete "$0"
      ClearErrors
      Rename "$INSTDIR\bin\seek.exe" "$0.seek-old"
      ${IfNot} ${Errors}
        Delete "$0.seek-old"
      ${EndIf}
    ${EndIf}
  ${EndIf}
  Pop $0
  ClearErrors
!macroend

; Mesa starts the installer of an update and ends. Windows can hold on to the old
; program for a moment again after that (a virus scan of a new file, for example), and
; Tauri's check then gives up with "Failed to kill Mesa". So wait until Mesa has ended
; and move its old file out of the way. A Mesa that stays open is left to that check.
!macro LightRetireMesa
  Push $0
  Push $1
  Push $2
  Delete "$INSTDIR\*.mesa-old"
  StrCpy $1 1
  ${IfThen} $UpdateMode = 1 ${|} StrCpy $1 60 ${|}
  ${DoWhile} $1 > 0
    ${IfNot} ${FileExists} "$INSTDIR\${MAINBINARYNAME}.exe"
      ${Break}
    ${EndIf}
    ClearErrors
    ; Opening it for writing fails while it runs.
    FileOpen $0 "$INSTDIR\${MAINBINARYNAME}.exe" a
    ${IfNot} ${Errors}
      FileClose $0
      GetTempFileName $2 "$INSTDIR"
      Delete "$2"
      ClearErrors
      Rename "$INSTDIR\${MAINBINARYNAME}.exe" "$2.mesa-old"
      ${IfNot} ${Errors}
        Delete "$2.mesa-old"
        ${Break}
      ${EndIf}
    ${EndIf}
    IntOp $1 $1 - 1
    ${IfThen} $1 > 0 ${|} Sleep 250 ${|}
  ${Loop}
  Pop $2
  Pop $1
  Pop $0
  ClearErrors
!macroend

!macro NSIS_HOOK_PREINSTALL
  !insertmacro LightRetireMesa
  !insertmacro LightRetireSeek
!macroend

!macro NSIS_HOOK_POSTINSTALL
  nsExec::Exec /TIMEOUT=5000 '"$INSTDIR\bin\seek.exe" -path add'
  Pop $0
  ClearErrors
!macroend

!macro NSIS_HOOK_PREUNINSTALL
  Delete "$INSTDIR\*.mesa-old"
  ${If} $UpdateMode <> 1
    nsExec::Exec /TIMEOUT=5000 '"$INSTDIR\bin\seek.exe" -path remove'
    Pop $0
    ClearErrors
  ${EndIf}
  !insertmacro LightRetireSeek
!macroend
