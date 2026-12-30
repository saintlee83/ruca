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
!include "LogicLib.nsh"
!include "FileFunc.nsh"
Var Updating
!define CLASSES "Software\Classes"
!define RUCADOC "Ruca.NSIS.Document"
!define IDENTITY "AppUserModelId\app.ruca.desktop"
!define RUN '"$INSTDIR\ruca-desktop.exe" "%1"'
!define SHORTCUT "$SMPROGRAMS\ruca (NSIS).lnk"

Page instfiles
UninstPage uninstConfirm
UninstPage instfiles

; An approved desktop update runs this installer while the window finishes
; saving its tabs. Do not replace a program that is still running.
Function .onInit
    ${GetParameters} $0
    ClearErrors
    ${GetOptions} $0 "/RucaUpdate=" $1
    ${IfNot} ${Errors}
    ${AndIf} $1 != ""
        StrCpy $Updating "yes"
        System::Call 'kernel32::OpenProcess(i 0x00100000, i 0, i r1) p.r0'
        ${If} $0 != 0
            System::Call 'kernel32::WaitForSingleObject(p r0, i 120000) i.r1'
            System::Call 'kernel32::CloseHandle(p r0)'
            ${If} $1 != 0
                MessageBox MB_OK "Ruca is still closing. Finish closing it and try the update again." /SD IDOK
                SetErrorLevel 1
                Abort
            ${EndIf}
        ${EndIf}
        SetAutoClose true
    ${EndIf}
FunctionEnd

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
    File "THIRD-PARTY-LICENSES.txt"
    File "ruca.ico"
    WriteUninstaller "$INSTDIR\Uninstall.exe"
    CreateShortcut "${SHORTCUT}" "$INSTDIR\ruca-desktop.exe" "" "$INSTDIR\ruca.ico"
    WriteRegStr HKCU "${CLASSES}\ruca" "" "URL:Ruca"
    WriteRegStr HKCU "${CLASSES}\ruca" "URL Protocol" ""
    WriteRegStr HKCU "${CLASSES}\ruca\shell\open\command" "" '${RUN}'
    WriteRegStr HKCU "${CLASSES}\${IDENTITY}" "DisplayName" "Ruca"
    WriteRegStr HKCU "${CLASSES}\${IDENTITY}" "IconUri" "$INSTDIR\ruca.ico"
    WriteRegStr HKCU "${CLASSES}\${RUCADOC}" "" "Ruca document"
    WriteRegStr HKCU "${CLASSES}\${RUCADOC}\DefaultIcon" "" "$INSTDIR\ruca.ico"
    WriteRegStr HKCU "${CLASSES}\${RUCADOC}\shell\open\command" "" '${RUN}'
    WriteRegStr HKCU "${CLASSES}\.md\OpenWithProgids" "${RUCADOC}" ""
    WriteRegStr HKCU "${CLASSES}\.markdown\OpenWithProgids" "${RUCADOC}" ""
    WriteRegStr HKCU "${CLASSES}\.mdx\OpenWithProgids" "${RUCADOC}" ""
    WriteRegStr HKCU "${CLASSES}\.csv\OpenWithProgids" "${RUCADOC}" ""
    WriteRegStr HKCU "${CLASSES}\.tsv\OpenWithProgids" "${RUCADOC}" ""
    WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayName" "ruca (NSIS)"
    WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayVersion" "${VERSION}"
    WriteRegStr HKCU "${UNINSTALL_KEY}" "Publisher" "ruca contributors"
    WriteRegStr HKCU "${UNINSTALL_KEY}" "InstallLocation" "$INSTDIR"
    WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayIcon" "$INSTDIR\ruca.ico"
    WriteRegStr HKCU "${UNINSTALL_KEY}" "UninstallString" '"$INSTDIR\Uninstall.exe"'
    WriteRegStr HKCU "${UNINSTALL_KEY}" "QuietUninstallString" '"$INSTDIR\Uninstall.exe" /S'
    WriteRegDWORD HKCU "${UNINSTALL_KEY}" "NoModify" 1
    WriteRegDWORD HKCU "${UNINSTALL_KEY}" "NoRepair" 1
    ${If} $Updating == "yes"
        Exec '"$INSTDIR\ruca-desktop.exe"'
    ${EndIf}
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
    !insertmacro RemoveOwned "THIRD-PARTY-LICENSES.txt"
    !insertmacro RemoveOwned "ruca.ico"
    ; Another installation may since have taken over a registration.
    ReadRegStr $0 HKCU "${CLASSES}\ruca\shell\open\command" ""
    ${If} $0 == '${RUN}'
        DeleteRegValue HKCU "${CLASSES}\ruca\shell\open\command" ""
        DeleteRegValue HKCU "${CLASSES}\ruca" "URL Protocol"
        DeleteRegValue HKCU "${CLASSES}\ruca" ""
        DeleteRegKey /ifempty HKCU "${CLASSES}\ruca\shell\open\command"
        DeleteRegKey /ifempty HKCU "${CLASSES}\ruca\shell\open"
        DeleteRegKey /ifempty HKCU "${CLASSES}\ruca\shell"
        DeleteRegKey /ifempty HKCU "${CLASSES}\ruca"
    ${EndIf}
    ReadRegStr $0 HKCU "${CLASSES}\${IDENTITY}" "IconUri"
    ${If} $0 == "$INSTDIR\ruca.ico"
        DeleteRegValue HKCU "${CLASSES}\${IDENTITY}" "DisplayName"
        DeleteRegValue HKCU "${CLASSES}\${IDENTITY}" "IconUri"
        DeleteRegKey /ifempty HKCU "${CLASSES}\${IDENTITY}"
    ${EndIf}
    ReadRegStr $0 HKCU "${CLASSES}\${RUCADOC}\shell\open\command" ""
    ${If} $0 == '${RUN}'
        DeleteRegValue HKCU "${CLASSES}\.md\OpenWithProgids" "${RUCADOC}"
        DeleteRegValue HKCU "${CLASSES}\.markdown\OpenWithProgids" "${RUCADOC}"
        DeleteRegValue HKCU "${CLASSES}\.mdx\OpenWithProgids" "${RUCADOC}"
        DeleteRegValue HKCU "${CLASSES}\.csv\OpenWithProgids" "${RUCADOC}"
        DeleteRegValue HKCU "${CLASSES}\.tsv\OpenWithProgids" "${RUCADOC}"
        DeleteRegValue HKCU "${CLASSES}\${RUCADOC}\shell\open\command" ""
        DeleteRegValue HKCU "${CLASSES}\${RUCADOC}\DefaultIcon" ""
        DeleteRegValue HKCU "${CLASSES}\${RUCADOC}" ""
        DeleteRegKey /ifempty HKCU "${CLASSES}\${RUCADOC}\shell\open\command"
        DeleteRegKey /ifempty HKCU "${CLASSES}\${RUCADOC}\shell\open"
        DeleteRegKey /ifempty HKCU "${CLASSES}\${RUCADOC}\shell"
        DeleteRegKey /ifempty HKCU "${CLASSES}\${RUCADOC}\DefaultIcon"
        DeleteRegKey /ifempty HKCU "${CLASSES}\${RUCADOC}"
    ${EndIf}
    Delete "${SHORTCUT}"
    DeleteRegKey HKCU "${UNINSTALL_KEY}"
    Delete "$INSTDIR\Uninstall.exe"
    RMDir "$INSTDIR"
    Return
file_in_use:
    MessageBox MB_OK "Close running ruca programs, then run the uninstaller again." /SD IDOK
    SetErrorLevel 1
    Abort
SectionEnd
