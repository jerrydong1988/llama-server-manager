!define LSM_HOOKS_DIR "${__FILEDIR__}"
Var LsmHostSlot
!macro LsmInstallTool
  InitPluginsDir
  File /oname=$PLUGINSDIR\lsm-handoff.exe "${LSM_HOOKS_DIR}\..\gen\live-upgrade\${ARCH}\lsm-handoff.exe"
!macroend

!macro NSIS_HOOK_PREINSTALL
  !insertmacro LsmInstallTool
  nsExec::ExecToStack '"$PLUGINSDIR\lsm-handoff.exe" prepare "$INSTDIR"'
  Pop $0
  Pop $LsmHostSlot
  ${If} $0 != 0
    Abort "Could not prepare the live runtime for upgrade."
  ${EndIf}
!macroend

!macro NSIS_HOOK_POSTINSTALL
  CreateDirectory "$INSTDIR\runtime-hosts\$LsmHostSlot"
  System::Call 'kernel32::CopyFileW(w "$INSTDIR\${MAINBINARYNAME}.exe", w "$INSTDIR\runtime-hosts\$LsmHostSlot\lsm-runtime-host.exe", i 0)i.r0'
  ${If} $0 == 0
    nsExec::Exec '"$PLUGINSDIR\lsm-handoff.exe" cancel "$INSTDIR"'
    Pop $0
    Abort "Could not stage the runtime host."
  ${EndIf}
  nsExec::Exec '"$PLUGINSDIR\lsm-handoff.exe" commit "$INSTDIR"'
  Pop $0
!macroend

!macro NSIS_HOOK_PREUNINSTALL
  !insertmacro LsmInstallTool
  ${If} $UpdateMode = 1
    nsExec::Exec '"$PLUGINSDIR\lsm-handoff.exe" prepare "$INSTDIR"'
    Pop $0
  ${EndIf}
!macroend

!macro NSIS_HOOK_POSTUNINSTALL
  ${If} $UpdateMode <> 1
    nsExec::ExecToStack '"$PLUGINSDIR\lsm-handoff.exe" slots "$INSTDIR"'
    Pop $0
    Pop $1
    ${If} $0 == 0
    ${AndIf} $1 != ""
      ${un.WordFind} "$1" "|" "#" $2
      ${For} $3 1 $2
        ${un.WordFind} "$1" "|" "+$3" $4
        Delete "$INSTDIR\runtime-hosts\$4\lsm-runtime-host.exe"
        RMDir "$INSTDIR\runtime-hosts\$4"
      ${Next}
    ${EndIf}
    RMDir "$INSTDIR\runtime-hosts"
  ${EndIf}
!macroend
