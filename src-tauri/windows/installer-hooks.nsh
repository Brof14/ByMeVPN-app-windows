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

!macro ByMeVPNStopService
  ; The service is only stopped here, never unregistered: `--install` in
  ; POSTINSTALL re-registers it against the same path. Deleting the
  ; registration first used to leave Windows with a service that was "marked
  ; for deletion" while the new files were copied, so the re-registration could
  ; fail and the app started without any protection service.
  nsExec::ExecToLog '"$SYSDIR\sc.exe" stop ByMeVPNService'
  Pop $0
  Sleep 1500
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
    ${If} $1 > 40
      DetailPrint "ByMeVPN: файл службы всё ещё занят (попыток: $1)."
      ${ExitDo}
    ${EndIf}
    Sleep 500
  ${Loop}
  Pop $1
!macroend

!macro NSIS_HOOK_PREINSTALL
  !insertmacro ByMeVPNStopClient
  !insertmacro ByMeVPNStopService
!macroend

!macro NSIS_HOOK_POSTINSTALL
  ${If} ${FileExists} "$INSTDIR\service\ByMeVPNService.exe"
    ; Registering can still be refused for a moment (the previous instance is
    ; finishing its shutdown, or Windows is recreating the service), so the
    ; same command the app uses for a repair is retried instead of leaving the
    ; installation without a service after an otherwise successful update.
    Push $1
    StrCpy $1 0
    ${Do}
      nsExec::ExecToLog '"$INSTDIR\service\ByMeVPNService.exe" --install --client "$INSTDIR\ByMeVPN.exe" --engine "$INSTDIR\vendor\runtime\windows-x64"'
      Pop $0
      ${If} $0 == 0
        ${ExitDo}
      ${EndIf}
      IntOp $1 $1 + 1
      ${If} $1 >= 4
        DetailPrint "ByMeVPN: служба защиты не установилась (код $0)."
        ${ExitDo}
      ${EndIf}
      Sleep 2000
    ${Loop}
    Pop $1
    ; Starting is retried for the same reason: a service that is still
    ; stopping reports "already stopping" rather than starting.
    Push $1
    StrCpy $1 0
    ${Do}
      nsExec::ExecToLog '"$SYSDIR\sc.exe" start ByMeVPNService'
      Pop $0
      ${If} $0 == 0
        ${ExitDo}
      ${EndIf}
      IntOp $1 $1 + 1
      ${If} $1 >= 3
        ${ExitDo}
      ${EndIf}
      Sleep 1500
    ${Loop}
    Pop $1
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
