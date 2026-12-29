; NoCrate installer for Windows (NSIS 3).
;
;   cargo build --release
;   makensis -DVERSION=x.y.z installer/nocrate.nsi
;
; Optional: -DBIN=<folder with the programs> -DOUT=<setup file to write>
;
; Installs for the current user, so it needs no administrator rights.
; Silent use: setup.exe /S [/NOPATH] [/D=C:\folder]

Unicode true
ManifestDPIAware true
RequestExecutionLevel user
SetCompressor /SOLID lzma

!ifndef VERSION
  !error "Pass the version, for example -DVERSION=0.1.1"
!endif
!define ROOT "${__FILEDIR__}/.."
!ifndef BIN
  !define BIN "${ROOT}/target/release"
!endif
!ifndef OUT
  !define OUT "${ROOT}/target/nocrate-v${VERSION}-windows-x86_64-setup.exe"
!endif

!include MUI2.nsh
!include FileFunc.nsh
!include LogicLib.nsh
!include WinMessages.nsh
!include x64.nsh

!define UNINSTALL_KEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\NoCrate"

Name "NoCrate"
OutFile "${OUT}"
InstallDir "$LOCALAPPDATA\Programs\NoCrate"
InstallDirRegKey HKCU "${UNINSTALL_KEY}" "InstallLocation"
BrandingText "NoCrate ${VERSION}"

VIProductVersion "${VERSION}.0"
VIAddVersionKey "ProductName" "NoCrate"
VIAddVersionKey "ProductVersion" "${VERSION}"
VIAddVersionKey "FileVersion" "${VERSION}"
VIAddVersionKey "FileDescription" "NoCrate Setup"
VIAddVersionKey "LegalCopyright" "GPL-3.0-or-later"

!define MUI_ABORTWARNING
!define MUI_FINISHPAGE_RUN "$INSTDIR\nogui.exe"
!define MUI_FINISHPAGE_RUN_TEXT "Open NoCrate"
!define MUI_FINISHPAGE_RUN_NOTCHECKED

!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_LICENSE "${ROOT}/LICENSE"
!insertmacro MUI_PAGE_COMPONENTS
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "English"

; Windows locks a running program's file against writing.
!macro IfInUse FILE LABEL
  ${If} ${FileExists} "$INSTDIR\${FILE}"
    ClearErrors
    FileOpen $0 "$INSTDIR\${FILE}" a
    ${If} ${Errors}
      Goto ${LABEL}
    ${EndIf}
    FileClose $0
  ${EndIf}
!macroend

; Makes sure no installed program is running. The user is asked first, because
; stopping the background service unmounts open vaults. Silent runs give up.
!macro CloseNoCrate UN
Function ${UN}CloseNoCrate
  windows:
    !insertmacro IfInUse "nogui.exe" windows_open
    !insertmacro IfInUse "notui.exe" windows_open
    !insertmacro IfInUse "nocli.exe" windows_open
    Goto service
  windows_open:
    MessageBox MB_RETRYCANCEL|MB_ICONEXCLAMATION \
      "NoCrate is open. Close its windows, then choose Retry." /SD IDCANCEL IDRETRY windows
    Goto give_up

  service:
    !insertmacro IfInUse "nodaemon.exe" service_running
    Return
  service_running:
    MessageBox MB_OKCANCEL|MB_ICONEXCLAMATION \
      "NoCrate is running in the background.$\r$\n$\r$\nContinuing locks and unmounts all open vaults. Save and close any files you have open in them first." \
      /SD IDCANCEL IDOK stop_service
    Goto give_up
  stop_service:
    nsExec::Exec '"$INSTDIR\nocli.exe" stop-daemon'
    Pop $0
    Sleep 1000
    Goto windows

  give_up:
    SetErrorLevel 2
    Abort "NoCrate is still running. Nothing was changed."
FunctionEnd
!macroend
!insertmacro CloseNoCrate ""
!insertmacro CloseNoCrate "un."

; Edits the user's PATH in PowerShell: NSIS strings are too short for long PATHs.
!macro EditPath ACTION
  InitPluginsDir
  File "/oname=$PLUGINSDIR\path.ps1" "${__FILEDIR__}/path.ps1"
  nsExec::ExecToLog '"$SYSDIR\WindowsPowerShell\v1.0\powershell.exe" -NoProfile -ExecutionPolicy Bypass -File "$PLUGINSDIR\path.ps1" ${ACTION} "$INSTDIR"'
  Pop $0
  ${If} $0 == 0
    SendMessage ${HWND_BROADCAST} ${WM_SETTINGCHANGE} 0 "STR:Environment" /TIMEOUT=3000
  ${Else}
    DetailPrint "Could not update PATH."
  ${EndIf}
!macroend

Section "NoCrate (required)" SecMain
  SectionIn RO
  Call CloseNoCrate

  SetOutPath "$INSTDIR"
  File "${BIN}/nogui.exe"
  File "${BIN}/notui.exe"
  File "${BIN}/nocli.exe"
  File "${BIN}/nodaemon.exe"
  File "${ROOT}/README.txt"
  File "${ROOT}/LICENSE"
  WriteUninstaller "$INSTDIR\uninstall.exe"

  WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayName" "NoCrate"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayVersion" "${VERSION}"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayIcon" "$INSTDIR\nogui.exe"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "Publisher" "RenCupDev"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "URLInfoAbout" "https://github.com/RenCupDotDev/NoCrate"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "InstallLocation" "$INSTDIR"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "UninstallString" '"$INSTDIR\uninstall.exe"'
  WriteRegStr HKCU "${UNINSTALL_KEY}" "QuietUninstallString" '"$INSTDIR\uninstall.exe" /S'
  WriteRegDWORD HKCU "${UNINSTALL_KEY}" "NoModify" 1
  WriteRegDWORD HKCU "${UNINSTALL_KEY}" "NoRepair" 1
  SectionGetSize ${SecMain} $0
  WriteRegDWORD HKCU "${UNINSTALL_KEY}" "EstimatedSize" $0
SectionEnd

Section "Start menu shortcuts" SecMenu
  ; Shortcuts start in the documents folder, so new vaults are not created
  ; next to the programs.
  SetOutPath "$DOCUMENTS"
  CreateDirectory "$SMPROGRAMS\NoCrate"
  CreateShortcut "$SMPROGRAMS\NoCrate\NoCrate.lnk" "$INSTDIR\nogui.exe"
  CreateShortcut "$SMPROGRAMS\NoCrate\NoCrate (terminal).lnk" "$INSTDIR\notui.exe"
SectionEnd

Section "Add nocli to PATH" SecPath
  !insertmacro EditPath "add"
SectionEnd

Section "-WinFsp check"
  SetRegView 32
  ReadRegStr $0 HKLM "SOFTWARE\WinFsp" "InstallDir"
  SetRegView lastused
  ${If} $0 == ""
    DetailPrint "WinFsp is not installed; NoCrate needs it to mount vaults."
    MessageBox MB_YESNO|MB_ICONINFORMATION \
      "NoCrate is installed, but it needs WinFsp to mount vaults, and WinFsp was not found.$\r$\n$\r$\nOpen the WinFsp download page now?" \
      /SD IDNO IDNO no_winfsp
    ExecShell "open" "https://winfsp.dev/rel/"
    no_winfsp:
  ${EndIf}
SectionEnd

!insertmacro MUI_FUNCTION_DESCRIPTION_BEGIN
  !insertmacro MUI_DESCRIPTION_TEXT ${SecMain} "The desktop app, terminal app, command line and background service."
  !insertmacro MUI_DESCRIPTION_TEXT ${SecMenu} "Shortcuts for the desktop and terminal apps."
  !insertmacro MUI_DESCRIPTION_TEXT ${SecPath} "Lets you run nocli from any new terminal window."
!insertmacro MUI_FUNCTION_DESCRIPTION_END

Function .onInit
  ${IfNot} ${RunningX64}
    MessageBox MB_OK|MB_ICONSTOP "NoCrate needs 64-bit Windows." /SD IDOK
    SetErrorLevel 2
    Quit
  ${EndIf}
  ${GetParameters} $0
  ClearErrors
  ${GetOptions} $0 "/NOPATH" $1
  ${IfNot} ${Errors}
    !insertmacro UnselectSection ${SecPath}
  ${EndIf}
FunctionEnd

; Removes only what the installer added. Vaults are never touched, even if they
; were saved in the program folder.
Section "Uninstall"
  Call un.CloseNoCrate
  !insertmacro EditPath "remove"

  Delete "$SMPROGRAMS\NoCrate\NoCrate.lnk"
  Delete "$SMPROGRAMS\NoCrate\NoCrate (terminal).lnk"
  RMDir "$SMPROGRAMS\NoCrate"

  Delete "$INSTDIR\nogui.exe"
  Delete "$INSTDIR\notui.exe"
  Delete "$INSTDIR\nocli.exe"
  Delete "$INSTDIR\nodaemon.exe"
  Delete "$INSTDIR\README.txt"
  Delete "$INSTDIR\LICENSE"
  Delete "$INSTDIR\uninstall.exe"
  SetOutPath "$TEMP"
  RMDir "$INSTDIR"
  DeleteRegKey HKCU "${UNINSTALL_KEY}"
SectionEnd
