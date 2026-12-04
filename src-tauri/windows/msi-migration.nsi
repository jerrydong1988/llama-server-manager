; Delivery adapter for MSI clients whose cached uninstall action needs an
; elevated Windows Installer client. The only install input is the embedded MSI.
Unicode true
RequestExecutionLevel admin
SilentInstall silent
AutoCloseWindow true
CRCCheck force
Name "LlamaServerManager MSI Upgrade"
OutFile "${OUTPUT_PATH}"
VIProductVersion "${PACKAGE_VERSION}.0"
VIAddVersionKey "ProductName" "LlamaServerManager MSI Upgrade"
VIAddVersionKey "FileDescription" "LlamaServerManager MSI Upgrade"
VIAddVersionKey "FileVersion" "${PACKAGE_VERSION}"
VIAddVersionKey "LegalCopyright" "LlamaServerManager contributors"
!include "LogicLib.nsh"
!include "FileFunc.nsh"
!addplugindir "${TAURI_PLUGIN_DIR}"

Var OwnedStage
Var InstallResult

Function CleanStage
  ${If} $OwnedStage != ""
    SetOutPath "$SYSDIR"
    Delete "$OwnedStage\${MSI_MEDIA_NAME}"
    ClearErrors
    RMDir "$OwnedStage"
    ${IfNot} ${Errors}
      StrCpy $OwnedStage ""
    ${EndIf}
  ${EndIf}
FunctionEnd

Function .onGUIEnd
  Call CleanStage
FunctionEnd

Section
  SetOutPath "$SYSDIR"
  StrCpy $InstallResult 1603
  System::Call 'ole32::CoCreateGuid(g .r0) i.r1'
  ${If} $1 != 0
    Goto failed
  ${EndIf}
  StrCpy $4 "$PROGRAMFILES64\LsmMsiStage-$0"
  ; Create a new directory atomically with an administrator/SYSTEM-only DACL.
  ; Never stage an elevated MSI in caller-controlled TEMP or reuse a directory.
  System::Call 'advapi32::ConvertStringSecurityDescriptorToSecurityDescriptorW(w "D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)", i 1, *p .r0, p 0) i.r1'
  ${If} $1 == 0
    Goto failed
  ${EndIf}
  !if ${NSIS_PTR_SIZE} == 4
    System::Call '*(i 12, p r0, i 0) p.r2'
  !else
    System::Call '*(i 24, i 0, p r0, i 0, i 0) p.r2'
  !endif
  ${If} $2 == 0
    System::Call 'kernel32::LocalFree(p r0)'
    Goto failed
  ${EndIf}
  System::Call 'kernel32::CreateDirectoryW(w r4, p r2) i.r3'
  System::Free $2
  System::Call 'kernel32::LocalFree(p r0)'
  ${If} $3 == 0
    Goto failed
  ${EndIf}
  StrCpy $OwnedStage $4
  ClearErrors
  SetOutPath "$OwnedStage"
  IfErrors failed
  ClearErrors
  ; Windows Installer remembers this name in its source list for later repairs.
  File "/oname=${MSI_MEDIA_NAME}" "${MSI_SOURCE}"
  IfErrors failed
  ; No caller arguments or install properties cross the elevation boundary.
  ClearErrors
  ${GetOptions} $CMDLINE "/S" $0
  ${If} ${Errors}
    System::Call 'msi::MsiSetInternalUI(i 99, p 0) i' ; basic progress
  ${Else}
    System::Call 'msi::MsiSetInternalUI(i 2, p 0) i' ; unattended
  ${EndIf}
  System::Call 'msi::MsiInstallProductW(w "$OwnedStage\${MSI_MEDIA_NAME}", w "REBOOT=ReallySuppress") i.r0'
  StrCpy $InstallResult $0
  Call CleanStage
  ${If} $InstallResult != 0
  ${AndIf} $InstallResult != 3010
    Goto failed
  ${EndIf}
  ; Tauri's /R and /ARGS are exclusively for relaunching the desktop as its user.
  ClearErrors
  ${GetOptions} $CMDLINE "/R" $0
  IfErrors done
  StrCpy $2 ${NSIS_MAX_STRLEN}
  System::Call 'msi::MsiGetComponentPathW(w "${PRODUCT_CODE}", w "${DESKTOP_COMPONENT}", w .r1, *i r2r2) i.r0'
  ${If} $0 != 3
    Goto reopen
  ${EndIf}
  ${GetFileVersion} "$1" $2
  ${If} $2 != "${PACKAGE_VERSION}.0"
    Goto reopen
  ${EndIf}
  ClearErrors
  ${GetOptions} $CMDLINE "/ARGS" $2
  ${If} ${Errors}
    StrCpy $2 ""
  ${EndIf}
  nsis_tauri_utils::RunAsUser "$1" "$2"
  Goto done

  reopen:
  ClearErrors
  ${GetOptions} $CMDLINE "/S" $0
  IfErrors 0 done
  System::Call 'kernel32::GetUserDefaultUILanguage() i.r0'
  IntOp $0 $0 & 0x3ff
  ${If} $0 == 4
    MessageBox MB_OK|MB_ICONINFORMATION "Windows Installer 已完成。请从开始菜单打开新版管理器。如果 Windows 要求重启，请先重启。"
  ${Else}
    MessageBox MB_OK|MB_ICONINFORMATION "Windows Installer finished. Open the new manager from the Start menu. If Windows requested a restart, restart first."
  ${EndIf}
  Goto done

  failed:
  Call CleanStage
  ClearErrors
  ${GetOptions} $CMDLINE "/S" $0
  IfErrors 0 done
  System::Call 'kernel32::GetUserDefaultUILanguage() i.r0'
  IntOp $0 $0 & 0x3ff
  ${If} $0 == 4
    MessageBox MB_OK|MB_ICONSTOP "Windows Installer 未能完成 LlamaServerManager 升级（$InstallResult）。请查看 Windows 应用程序日志中的 MsiInstaller 记录。"
  ${Else}
    MessageBox MB_OK|MB_ICONSTOP "Windows Installer could not complete the LlamaServerManager upgrade ($InstallResult). See MsiInstaller in the Windows Application event log."
  ${EndIf}
  done:
  SetErrorLevel $InstallResult
SectionEnd
