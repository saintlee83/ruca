Target amd64-unicode
RequestExecutionLevel user
Name "Orca Rust"
OutFile "OrcaRustInstall.exe"
InstallDir "$LOCALAPPDATA\Programs\Orca Rust (NSIS)"
Icon "orca.ico"
UninstallIcon "orca.ico"
SetCompressor /SOLID zlib
SetDateSave off
VIProductVersion "${NUMERIC_VERSION}"
VIAddVersionKey /LANG=1033 "ProductName" "Orca Rust"
VIAddVersionKey /LANG=1033 "ProductVersion" "${VERSION}"
VIAddVersionKey /LANG=1033 "FileVersion" "${VERSION}"
VIAddVersionKey /LANG=1033 "FileDescription" "Orca Rust per-user installer"
VIAddVersionKey /LANG=1033 "LegalCopyright" "Orca Rust contributors"
!define UNINSTALL_KEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\OrcaRustUserNSIS"
!define SHORTCUT "$SMPROGRAMS\Orca Rust (NSIS).lnk"

Page instfiles
UninstPage uninstConfirm
UninstPage instfiles

Section "Install"
    SetShellVarContext current
    SetOutPath "$INSTDIR"
    File "bin/orca.exe"
    File "bin/orca-desktop.exe"
    File "bin/orca-host.exe"
    File "bin/orca-remote.exe"
    File "bin/orca-session.exe"
    File "bin/orca-update.exe"
    File "bin/WebView2Loader.dll"
    File "WebView2-LICENSE.txt"
    File "LICENSE"
    File "Geist-OFL.txt"
    File "orca.ico"
    WriteUninstaller "$INSTDIR\Uninstall.exe"
    CreateShortcut "${SHORTCUT}" "$INSTDIR\orca-desktop.exe" "" "$INSTDIR\orca.ico"
    WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayName" "Orca Rust (NSIS)"
    WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayVersion" "${VERSION}"
    WriteRegStr HKCU "${UNINSTALL_KEY}" "Publisher" "Orca Rust contributors"
    WriteRegStr HKCU "${UNINSTALL_KEY}" "InstallLocation" "$INSTDIR"
    WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayIcon" "$INSTDIR\orca.ico"
    WriteRegStr HKCU "${UNINSTALL_KEY}" "UninstallString" '"$INSTDIR\Uninstall.exe"'
    WriteRegStr HKCU "${UNINSTALL_KEY}" "QuietUninstallString" '"$INSTDIR\Uninstall.exe" /S'
    WriteRegDWORD HKCU "${UNINSTALL_KEY}" "NoModify" 1
    WriteRegDWORD HKCU "${UNINSTALL_KEY}" "NoRepair" 1
SectionEnd

Function un.onInit
    ReadRegStr $0 HKCU "${UNINSTALL_KEY}" "InstallLocation"
    StrCmp "$0" "$INSTDIR" confirmed
    MessageBox MB_OK "Run the uninstaller from the registered Orca Rust installation." /SD IDOK
    SetErrorLevel 1
    Abort
confirmed:
FunctionEnd

!macro RemoveOwned file
    IfFileExists "$INSTDIR\${file}" 0 +4
    ClearErrors
    Delete "$INSTDIR\${file}"
    IfErrors file_in_use
!macroend

Section "Uninstall"
    SetShellVarContext current
    !insertmacro RemoveOwned "orca.exe"
    !insertmacro RemoveOwned "orca-desktop.exe"
    !insertmacro RemoveOwned "orca-host.exe"
    !insertmacro RemoveOwned "orca-remote.exe"
    !insertmacro RemoveOwned "orca-session.exe"
    !insertmacro RemoveOwned "orca-update.exe"
    !insertmacro RemoveOwned "WebView2Loader.dll"
    !insertmacro RemoveOwned "WebView2-LICENSE.txt"
    !insertmacro RemoveOwned "LICENSE"
    !insertmacro RemoveOwned "Geist-OFL.txt"
    !insertmacro RemoveOwned "orca.ico"
    Delete "${SHORTCUT}"
    DeleteRegKey HKCU "${UNINSTALL_KEY}"
    Delete "$INSTDIR\Uninstall.exe"
    RMDir "$INSTDIR"
    Return
file_in_use:
    MessageBox MB_OK "Close running Orca programs, then run the uninstaller again." /SD IDOK
    SetErrorLevel 1
    Abort
SectionEnd
