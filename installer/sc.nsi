; sc NSIS Base Installer Script
; Matches ScheduleMe / Global Antigravity Base App Standards

Unicode true
ManifestDPIAware true
ManifestDPIAwareness PerMonitorV2
SetCompress off

!define PRODUCT_NAME "sc"
!define PRODUCT_VERSION "0.0.1"
!define PRODUCT_PUBLISHER "Gaurav Patil"
!define PRODUCT_WEB_SITE "https://gauravpatil.site"
!define UNINSTALL_REG_KEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\sc"

; --- File Properties -> Details (Windows VERSIONINFO) ---
VIProductVersion "${PRODUCT_VERSION}.0"
VIFileVersion "${PRODUCT_VERSION}.0"
VIAddVersionKey /LANG=1033 "ProductName" "sc"
VIAddVersionKey /LANG=1033 "CompanyName" "Gaurav Patil"
VIAddVersionKey /LANG=1033 "LegalCopyright" "Copyright (c) 2026 Gaurav Patil (https://gauravpatil.site)"
VIAddVersionKey /LANG=1033 "FileDescription" "sc - Fast, Lightweight Screenshot Capture Setup"
VIAddVersionKey /LANG=1033 "FileVersion" "${PRODUCT_VERSION}"
VIAddVersionKey /LANG=1033 "ProductVersion" "${PRODUCT_VERSION}"
VIAddVersionKey /LANG=1033 "OriginalFilename" "scsetup.exe"

Name "${PRODUCT_NAME} v${PRODUCT_VERSION}"
OutFile "C:\GITHUB\all-base-app\scsetup.exe"
InstallDir "$LOCALAPPDATA\Programs\sc"
InstallDirRegKey HKCU "Software\sc" "InstallDir"
RequestExecutionLevel user
BrandingText " "
ShowInstDetails nevershow
ShowUninstDetails nevershow

!include "MUI2.nsh"
!include "nsDialogs.nsh"
!include "LogicLib.nsh"

; --- Visual Theme & Icons ---
!define MUI_ICON "icon.ico"
!define MUI_UNICON "uninstall.ico"
!define MUI_HEADERIMAGE
!define MUI_HEADERIMAGE_BITMAP "nsis-header.bmp"
!define MUI_HEADERIMAGE_RIGHT
!define MUI_HEADERIMAGE_BITMAP_STRETCH AspectFitHeight
!define MUI_BGCOLOR "FFFFFF"
!define MUI_ABORTWARNING

; --- Screen 1: End User Agreement ---
!define MUI_PAGE_HEADER_TEXT "License Agreement"
!define MUI_PAGE_HEADER_SUBTEXT "Please review the terms before installing sc."
!define MUI_LICENSEPAGE_TEXT_TOP "Please review the license terms before installing sc."
!define MUI_LICENSEPAGE_CHECKBOX
!define MUI_LICENSEPAGE_CHECKBOX_TEXT "I accept the agreement"
!insertmacro MUI_PAGE_LICENSE "AGREEMENT.txt"

; --- Screen 2: Preferences (Custom Symmetric nsDialogs) ---
Var Dialog
Var CheckboxAutoStart
Var CheckboxDesktop
Var AutoStart
Var CreateDesktopShortcut

Page custom PageOptionsCreate PageOptionsLeave

; --- Screen 3: Install Progress ---
!define MUI_PAGE_HEADER_TEXT "Installing sc"
!define MUI_PAGE_HEADER_SUBTEXT "Copying sc files and configuring your preferences..."
!define MUI_INSTFILESPAGE_FINISHHEADER_TEXT "sc Installed"
!define MUI_INSTFILESPAGE_FINISHHEADER_SUBTEXT "sc v${PRODUCT_VERSION} is installed cleanly."
!insertmacro MUI_PAGE_INSTFILES

; --- Screen 4: Finish & Launch sc UI ---
!define MUI_FINISHPAGE_TITLE "sc v${PRODUCT_VERSION} Installed"
!define MUI_FINISHPAGE_TEXT "sc is ready. Click Finish to open sc, or press Ctrl + Shift + G anytime to capture your screen."
!define MUI_FINISHPAGE_RUN "$INSTDIR\sc.exe"
!define MUI_FINISHPAGE_RUN_PARAMETERS "--show"
!define MUI_FINISHPAGE_RUN_TEXT "Open sc now (continues in system tray when closed)"
!insertmacro MUI_PAGE_FINISH

; --- Uninstaller Pages ---
!define MUI_UNCONFIRMPAGE_TEXT_TOP "This will cleanly remove sc and its shortcuts from your PC."
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES

!insertmacro MUI_LANGUAGE "English"

Function .onInit
    System::Call 'kernel32::CreateMutex(p 0, i 0, t "Local\SC_Installer_Mutex") p .r0 ?e'
    Pop $1
    ${If} $1 == 183
        Abort
    ${EndIf}
    StrCpy $AutoStart 1
    StrCpy $CreateDesktopShortcut 1
FunctionEnd

Function PageOptionsCreate
    !insertmacro MUI_HEADER_TEXT "Installation Preferences" "Choose how sc integrates with your Windows desktop."

    nsDialogs::Create 1018
    Pop $Dialog
    ${If} $Dialog == error
        Abort
    ${EndIf}

    ${NSD_CreateLabel} 0u 6u 300u 14u "Configure your startup and shortcut preferences:"
    Pop $0

    ${NSD_CreateCheckbox} 8u 28u 280u 14u "Start sc automatically in system tray when Windows boots"
    Pop $CheckboxAutoStart
    ${If} $AutoStart == 1
        ${NSD_Check} $CheckboxAutoStart
    ${EndIf}

    ${NSD_CreateCheckbox} 8u 48u 280u 14u "Create a Desktop shortcut for sc"
    Pop $CheckboxDesktop
    ${If} $CreateDesktopShortcut == 1
        ${NSD_Check} $CheckboxDesktop
    ${EndIf}

    ${NSD_CreateLabel} 8u 78u 280u 12u "Installation Summary"
    Pop $0
    CreateFont $1 "Segoe UI" 9 700
    SendMessage $0 ${WM_SETFONT} $1 0

    ${NSD_CreateHLine} 8u 93u 284u 1u ""
    Pop $0

    ${NSD_CreateLabel} 8u 100u 284u 12u "Location: $INSTDIR"
    Pop $0

    ${NSD_CreateLabel} 8u 115u 284u 12u "Files: sc.exe, README.txt, uninstall.exe + license/"
    Pop $0

    ${NSD_CreateLabel} 8u 130u 284u 12u "Mode: Current User (No admin required, silent in-process OTA)"
    Pop $0

    nsDialogs::Show
FunctionEnd

Function PageOptionsLeave
    ${NSD_GetState} $CheckboxAutoStart $AutoStart
    ${NSD_GetState} $CheckboxDesktop $CreateDesktopShortcut
FunctionEnd

Section "Main" SEC01
    ; Silently stop any running sc instance without blocking dialogs
    nsExec::ExecToStack 'taskkill /F /IM sc.exe /T'
    Pop $0
    Pop $1
    Sleep 300

    ; Clean any stale OTA remnants or previous OTA version marker on base install/re-install
    Delete "$INSTDIR\sc.exe.old"
    Delete "$INSTDIR\sc.exe.tmp"
    Delete "$INSTDIR\sc.exe.bad"
    DeleteRegValue HKCU "Software\sc" "LastOtaVersion"

    ; 3 Naked Files Standard in $INSTDIR
    SetOutPath "$INSTDIR"
    File "..\target\release\sc.exe"
    File "README.txt"

    ; Dedicated license/ subdirectory
    SetOutPath "$INSTDIR\license"
    File "license\01_LICENSE.txt"
    File "license\02_TERMS_OF_SERVICE.txt"
    File "license\03_SECURITY_AND_INTEGRITY.txt"
    File "license\04_ANTI_TAMPERING_AND_HARDWARE_BAN_NOTICE.txt"
    File "license\05_PRIVACY_GUARANTEE.txt"

    SetOutPath "$INSTDIR"
    WriteUninstaller "$INSTDIR\uninstall.exe"

    ; Start Menu Shortcuts (passing --show opens UI or raises existing tray instance)
    CreateDirectory "$SMPROGRAMS\sc"
    CreateShortcut "$SMPROGRAMS\sc\sc.lnk" "$INSTDIR\sc.exe" "--show" "$INSTDIR\sc.exe" 0
    CreateShortcut "$SMPROGRAMS\sc\Uninstall sc.lnk" "$INSTDIR\uninstall.exe" "" "$INSTDIR\uninstall.exe" 0

    ; Optional Desktop Shortcut (also cleans existing shortcut if unchecked on re-install)
    ${If} $CreateDesktopShortcut == ${BST_CHECKED}
        CreateShortcut "$DESKTOP\sc.lnk" "$INSTDIR\sc.exe" "--show" "$INSTDIR\sc.exe" 0
    ${Else}
        Delete "$DESKTOP\sc.lnk"
    ${EndIf}

    ; Optional Auto-Start Registry
    ${If} $AutoStart == ${BST_CHECKED}
        WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "sc" '"$INSTDIR\sc.exe" --tray'
    ${Else}
        DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "sc"
    ${EndIf}

    ; Add/Remove Programs & App State
    WriteRegStr HKCU "${UNINSTALL_REG_KEY}" "DisplayName" "${PRODUCT_NAME}"
    WriteRegStr HKCU "${UNINSTALL_REG_KEY}" "DisplayVersion" "${PRODUCT_VERSION}"
    WriteRegStr HKCU "${UNINSTALL_REG_KEY}" "Publisher" "${PRODUCT_PUBLISHER}"
    WriteRegStr HKCU "${UNINSTALL_REG_KEY}" "URLInfoAbout" "${PRODUCT_WEB_SITE}"
    WriteRegStr HKCU "${UNINSTALL_REG_KEY}" "DisplayIcon" "$INSTDIR\sc.exe,0"
    WriteRegStr HKCU "${UNINSTALL_REG_KEY}" "UninstallString" '"$INSTDIR\uninstall.exe"'
    WriteRegStr HKCU "${UNINSTALL_REG_KEY}" "InstallLocation" "$INSTDIR"
    WriteRegDWORD HKCU "${UNINSTALL_REG_KEY}" "NoModify" 1
    WriteRegDWORD HKCU "${UNINSTALL_REG_KEY}" "NoRepair" 1

    WriteRegStr HKCU "Software\sc" "InstallDir" "$INSTDIR"
    WriteRegStr HKCU "Software\sc" "Version" "${PRODUCT_VERSION}"
SectionEnd

Function un.onInit
    ; Zero blocking MessageBox, zero browser redirects
    nsExec::ExecToStack 'taskkill /F /IM sc.exe /T'
    Pop $0
    Pop $1
    Sleep 300
FunctionEnd

Section "Uninstall"
    SetAutoClose true
    nsExec::ExecToStack 'taskkill /F /IM sc.exe /T'
    Pop $0
    Pop $1
    Sleep 200

    Delete "$INSTDIR\sc.exe"
    Delete "$INSTDIR\sc.exe.old"
    Delete "$INSTDIR\sc.exe.tmp"
    Delete "$INSTDIR\sc.exe.bad"
    Delete "$INSTDIR\README.txt"
    Delete "$INSTDIR\uninstall.exe"
    RMDir /r "$INSTDIR\license"
    RMDir "$INSTDIR"

    Delete "$DESKTOP\sc.lnk"
    RMDir /r "$SMPROGRAMS\sc"

    DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "sc"
    DeleteRegKey HKCU "${UNINSTALL_REG_KEY}"
    DeleteRegKey HKCU "Software\sc"
SectionEnd
