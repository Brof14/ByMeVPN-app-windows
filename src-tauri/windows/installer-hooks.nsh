; ByMeVPN installer hooks: register, replace and remove the privileged
; protection service.
;
; The service is copied by the bundle into "$INSTDIR\service\". The hooks stay
; best effort on purpose: the desktop client still works without the service,
; so a service failure must not leave the user without a working app. The
; service itself is what keeps the kernel kill switch honest, and the app
; reports "Служба защиты недоступна" instead of pretending protection exists.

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
!macroend

!macro NSIS_HOOK_PREINSTALL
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
