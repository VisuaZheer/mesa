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

!macro NSIS_HOOK_PREINSTALL
  !insertmacro LightRetireSeek
!macroend

!macro NSIS_HOOK_POSTINSTALL
  nsExec::Exec /TIMEOUT=5000 '"$INSTDIR\bin\seek.exe" -path add'
  Pop $0
  ClearErrors
!macroend

!macro NSIS_HOOK_PREUNINSTALL
  ${If} $UpdateMode <> 1
    nsExec::Exec /TIMEOUT=5000 '"$INSTDIR\bin\seek.exe" -path remove'
    Pop $0
    ClearErrors
  ${EndIf}
  !insertmacro LightRetireSeek
!macroend
