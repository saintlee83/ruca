Target amd64-unicode
RequestExecutionLevel user
Name "ruca"
OutFile "ruca-setup.exe"
InstallDir "$LOCALAPPDATA\Programs\ruca (NSIS)"
Icon "ruca.ico"
UninstallIcon "ruca.ico"
SetCompressor /SOLID zlib
SetDateSave off
VIProductVersion "${NUMERIC_VERSION}"
VIAddVersionKey /LANG=1033 "ProductName" "ruca"
VIAddVersionKey /LANG=1033 "ProductVersion" "${VERSION}"
VIAddVersionKey /LANG=1033 "FileVersion" "${VERSION}"
VIAddVersionKey /LANG=1033 "FileDescription" "ruca per-user installer"
VIAddVersionKey /LANG=1033 "LegalCopyright" "Copyright (c) 2026 Lovecast Inc."
!define UNINSTALL_KEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\rucaUserNSIS"
!define SHORTCUT "$SMPROGRAMS\ruca (NSIS).lnk"
!define PROGID "ruca.nsis.document"

; Only adds ruca to "Open with". The default program of a type is never written.
!macro ForEachType action
    !insertmacro ${action} ".md"
    !insertmacro ${action} ".markdown"
    !insertmacro ${action} ".mdx"
    !insertmacro ${action} ".csv"
    !insertmacro ${action} ".tsv"
    ; Explorer keeps the old list until it is told: SHCNE_ASSOCCHANGED.
    System::Call "shell32::SHChangeNotify(i 0x08000000, i 0, p 0, p 0)"
!macroend
!macro OfferType ext
    WriteRegStr HKCU "Software\Classes\${ext}\OpenWithProgids" "${PROGID}" ""
!macroend
!macro WithdrawType ext
    DeleteRegValue HKCU "Software\Classes\${ext}\OpenWithProgids" "${PROGID}"
!macroend

Page instfiles
UninstPage uninstConfirm
UninstPage instfiles

Section "Install"
    SetShellVarContext current
    SetOutPath "$INSTDIR"
    File "bin/ruca.exe"
    File "bin/ruca-desktop.exe"
    File "bin/ruca-host.exe"
    File "bin/ruca-remote.exe"
    File "bin/ruca-session.exe"
    File "bin/ruca-update.exe"
    File "bin/WebView2Loader.dll"
    File "WebView2-LICENSE.txt"
    File "LICENSE"
    File "Geist-OFL.txt"
    File "JetBrainsMono-OFL.txt"
    File "SymbolsNerdFontMono-OFL.txt"
    File "FONT-NOTICES.txt"
    File "ruca.ico"
    WriteUninstaller "$INSTDIR\Uninstall.exe"
    CreateShortcut "${SHORTCUT}" "$INSTDIR\ruca-desktop.exe" "" "$INSTDIR\ruca.ico"
    WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayName" "ruca (NSIS)"
    WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayVersion" "${VERSION}"
    WriteRegStr HKCU "${UNINSTALL_KEY}" "Publisher" "ruca contributors"
    WriteRegStr HKCU "${UNINSTALL_KEY}" "InstallLocation" "$INSTDIR"
    WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayIcon" "$INSTDIR\ruca.ico"
    WriteRegStr HKCU "${UNINSTALL_KEY}" "UninstallString" '"$INSTDIR\Uninstall.exe"'
    WriteRegStr HKCU "${UNINSTALL_KEY}" "QuietUninstallString" '"$INSTDIR\Uninstall.exe" /S'
    WriteRegDWORD HKCU "${UNINSTALL_KEY}" "NoModify" 1
    WriteRegDWORD HKCU "${UNINSTALL_KEY}" "NoRepair" 1
    WriteRegStr HKCU "Software\Classes\${PROGID}" "" "ruca document"
    WriteRegStr HKCU "Software\Classes\${PROGID}\DefaultIcon" "" "$INSTDIR\ruca.ico"
    WriteRegStr HKCU "Software\Classes\${PROGID}\shell\open\command" "" '"$INSTDIR\ruca-desktop.exe" "%1"'
    !insertmacro ForEachType OfferType
SectionEnd

Function un.onInit
    ReadRegStr $0 HKCU "${UNINSTALL_KEY}" "InstallLocation"
    StrCmp "$0" "$INSTDIR" confirmed
    MessageBox MB_OK "Run the uninstaller from the registered ruca installation." /SD IDOK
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
    !insertmacro RemoveOwned "ruca.exe"
    !insertmacro RemoveOwned "ruca-desktop.exe"
    !insertmacro RemoveOwned "ruca-host.exe"
    !insertmacro RemoveOwned "ruca-remote.exe"
    !insertmacro RemoveOwned "ruca-session.exe"
    !insertmacro RemoveOwned "ruca-update.exe"
    !insertmacro RemoveOwned "WebView2Loader.dll"
    !insertmacro RemoveOwned "WebView2-LICENSE.txt"
    !insertmacro RemoveOwned "LICENSE"
    !insertmacro RemoveOwned "Geist-OFL.txt"
    !insertmacro RemoveOwned "JetBrainsMono-OFL.txt"
    !insertmacro RemoveOwned "SymbolsNerdFontMono-OFL.txt"
    !insertmacro RemoveOwned "FONT-NOTICES.txt"
    !insertmacro RemoveOwned "ruca.ico"
    Delete "${SHORTCUT}"
    !insertmacro ForEachType WithdrawType
    DeleteRegKey HKCU "Software\Classes\${PROGID}"
    DeleteRegKey HKCU "${UNINSTALL_KEY}"
    Delete "$INSTDIR\Uninstall.exe"
    RMDir "$INSTDIR"
    Return
file_in_use:
    MessageBox MB_OK "Close running ruca programs, then run the uninstaller again." /SD IDOK
    SetErrorLevel 1
    Abort
SectionEnd
