; ByMeVPN installer hooks: register, replace and remove the privileged
; protection service.
;
; The service is copied by the bundle into "$INSTDIR\service\". The hooks stay
; best effort on purpose: the desktop client still works without the service,
; so a service failure must not leave the user without a working app. The
; service itself is what keeps the kernel kill switch honest, and the app
; reports "Служба защиты недоступна" instead of pretending protection exists.

; The tray keeps the previous client alive after its window is closed. A
; silent update or uninstall must end that process first, otherwise the old
; executable keeps running from a directory that is being replaced.
!macro ByMeVPNStopClient
  nsExec::ExecToLog 'taskkill /F /IM ByMeVPN.exe /T'
  Pop $0
  Sleep 500
!macroend

!macro ByMeVPNRestartService
  ; Existing registration from an earlier install or upgrade is removed first,
  ; otherwise `sc create` fails with a duplicate name and the old binary keeps
  ; running from a path the uninstaller is about to delete.
  nsExec::ExecToLog '"$SYSDIR\sc.exe" stop ByMeVPNService'
  Pop $0
  Sleep 1500
  nsExec::ExecToLog '"$SYSDIR\sc.exe" delete ByMeVPNService'
  Pop $0
  Sleep 500
  ; `sc stop` only means the request was accepted: the service still has to
  ; end the engine it supervises, and a running image cannot be overwritten.
  ; Deleting the old service binary is the honest probe for "is it free yet",
  ; because a sharing violation is exactly what would break the file copy.
  ; Only the service's own file is touched; the bundle writes a new one.
  Push $1
  StrCpy $1 0
  ${Do}
    ClearErrors
    Delete "$INSTDIR\service\ByMeVPNService.exe"
    ${IfNot} ${Errors}
      ${ExitDo}
    ${EndIf}
    IntOp $1 $1 + 1
    ${If} $1 > 20
      DetailPrint "ByMeVPN: файл службы всё ещё занят (попыток: $1)."
      ${ExitDo}
    ${EndIf}
    Sleep 500
  ${Loop}
  Pop $1
!macroend

!macro NSIS_HOOK_PREINSTALL
  !insertmacro ByMeVPNStopClient
  !insertmacro ByMeVPNRestartService
!macroend

!macro NSIS_HOOK_POSTINSTALL
  ${If} ${FileExists} "$INSTDIR\service\ByMeVPNService.exe"
    nsExec::ExecToLog '"$INSTDIR\service\ByMeVPNService.exe" --install --client "$INSTDIR\ByMeVPN.exe" --engine "$INSTDIR\vendor\runtime\windows-x64"'
    Pop $0
    ${If} $0 != 0
      DetailPrint "ByMeVPN: служба защиты не установилась (код $0)."
    ${EndIf}
    nsExec::ExecToLog '"$SYSDIR\sc.exe" start ByMeVPNService'
    Pop $0
    ; Confirm the service reached the running state; the app reads this too.
    nsExec::ExecToLog '"$SYSDIR\sc.exe" query ByMeVPNService'
    Pop $0
  ${Else}
    DetailPrint "ByMeVPN: файл службы защиты отсутствует в установочном наборе."
  ${EndIf}
!macroend

!macro NSIS_HOOK_PREUNINSTALL
  ; End the tray client before removing files; otherwise Windows keeps the old
  ; image running after the user believes the app is gone.
  !insertmacro ByMeVPNStopClient
  ; Remove our own kernel filters before deleting the service, so an uninstall
  ; never leaves the machine without internet.
  ${If} ${FileExists} "$INSTDIR\service\ByMeVPNService.exe"
    nsExec::ExecToLog '"$INSTDIR\service\ByMeVPNService.exe" --uninstall'
    Pop $0
  ${Else}
    nsExec::ExecToLog '"$SYSDIR\sc.exe" stop ByMeVPNService'
    Pop $0
    Sleep 1000
    nsExec::ExecToLog '"$SYSDIR\sc.exe" delete ByMeVPNService'
    Pop $0
  ${EndIf}
!macroend

!macro NSIS_HOOK_POSTUNINSTALL
  ; The uninstaller deleted "$INSTDIR"; make sure no registration survived.
  nsExec::ExecToLog '"$SYSDIR\sc.exe" query ByMeVPNService'
  Pop $0
  ${If} $0 == 0
    nsExec::ExecToLog '"$SYSDIR\sc.exe" delete ByMeVPNService'
    Pop $0
  ${EndIf}
!macroend
