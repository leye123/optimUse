; ============================================================================
; Rust System Optimizer - Windows x64 Installer & Uninstaller (NSIS 3 Unicode)
; ============================================================================
; Compiles with:
;   makensis.exe /INPUTCHARSET UTF8 installer\RustSystemOptimizer.nsi
; Or run:
;   powershell -ExecutionPolicy Bypass -File installer\build-installer.ps1
; ============================================================================

Unicode True
SetCompressor /SOLID lzma

!include "MUI2.nsh"
!include "x64.nsh"
!include "LogicLib.nsh"
!include "FileFunc.nsh"
!include "Sections.nsh"

; --- Product Metadata ---
!define APP_NAME "Rust System Optimizer"
!define APP_DISPLAY_ZH "Rust 系统优化工具"
!ifndef APP_VERSION
  !define APP_VERSION "0.2.1"
!endif
!define APP_PUBLISHER "leye123 & Rust System Optimizer Contributors"
!define APP_URL "https://github.com/leye123/optimUse"
!define APP_EXE "SystemOptimizer.exe"
!define SERVICE_EXE "SystemOptimizerService.exe"
!define UNINSTALL_REG_KEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\RustSystemOptimizer"
!define AUTOSTART_REG_KEY "Software\Microsoft\Windows\CurrentVersion\Run"
!define AUTOSTART_VALUE_NAME "RustSystemOptimizer"

Name "${APP_NAME} ${APP_VERSION}"
OutFile "..\target\installer\RustSystemOptimizer-${APP_VERSION}-x64-Setup.exe"
InstallDir "$PROGRAMFILES64\RustSystemOptimizer"
InstallDirRegKey HKLM "${UNINSTALL_REG_KEY}" "InstallLocation"
RequestExecutionLevel admin
ShowInstDetails show
ShowUninstDetails show

; --- Version Metadata on Setup.exe ---
VIProductVersion "${APP_VERSION}.0"
VIAddVersionKey "ProductName" "${APP_NAME}"
VIAddVersionKey "FileDescription" "${APP_NAME} Windows x64 Setup"
VIAddVersionKey "FileVersion" "${APP_VERSION}"
VIAddVersionKey "ProductVersion" "${APP_VERSION}"
VIAddVersionKey "CompanyName" "${APP_PUBLISHER}"
VIAddVersionKey "LegalCopyright" "MIT License"

; --- Modern UI 2 Configuration ---
!define MUI_ABORTWARNING
!define MUI_ICON "..\resources\icons\icon.ico"
!define MUI_UNICON "..\resources\icons\icon.ico"
!define MUI_LANGDLL_ALLLANGUAGES
!define MUI_FINISHPAGE_RUN "$INSTDIR\${APP_EXE}"
!define MUI_FINISHPAGE_RUN_TEXT "$(STR_FINISH_RUN)"

; --- Installer Pages ---
!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_COMPONENTS
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH

; --- Uninstaller Pages ---
!insertmacro MUI_UNPAGE_WELCOME
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_UNPAGE_FINISH

; --- Languages (SimpChinese default, English optional) ---
!insertmacro MUI_LANGUAGE "SimpChinese"
!insertmacro MUI_LANGUAGE "English"

; --- Localized Strings ---
LangString STR_FINISH_RUN ${LANG_SIMPCHINESE} "立即启动 Rust 系统优化工具"
LangString STR_FINISH_RUN ${LANG_ENGLISH} "Launch Rust System Optimizer"

LangString STR_SEC_CORE ${LANG_SIMPCHINESE} "主程序与文档（必选）"
LangString STR_SEC_CORE ${LANG_ENGLISH} "Core Application & Docs (Required)"

LangString STR_SEC_CORE_DESC ${LANG_SIMPCHINESE} "安装 SystemOptimizer.exe 桌面端、SystemOptimizerService.exe 后台服务二进制及使用手册。"
LangString STR_SEC_CORE_DESC ${LANG_ENGLISH} "Installs SystemOptimizer.exe desktop GUI, SystemOptimizerService.exe service binary, and documentation."

LangString STR_SEC_SERVICE ${LANG_SIMPCHINESE} "安装并启动 Windows 后台服务（推荐）"
LangString STR_SEC_SERVICE ${LANG_ENGLISH} "Install & Start Windows Background Service (Recommended)"

LangString STR_SEC_SERVICE_DESC ${LANG_SIMPCHINESE} "注册并启动 RustSystemOptimizerService（LocalSystem 权限 + 崩溃自动恢复），关闭窗口后规则与动态调度仍在后台持续运行。"
LangString STR_SEC_SERVICE_DESC ${LANG_ENGLISH} "Registers and starts RustSystemOptimizerService (LocalSystem with crash recovery) so rules and dynamic scheduling run continuously after closing the GUI."

LangString STR_SEC_DESKTOP ${LANG_SIMPCHINESE} "创建桌面快捷方式"
LangString STR_SEC_DESKTOP ${LANG_ENGLISH} "Create Desktop Shortcut"

LangString STR_SEC_DESKTOP_DESC ${LANG_SIMPCHINESE} "在桌面创建 Rust 系统优化工具快捷方式。"
LangString STR_SEC_DESKTOP_DESC ${LANG_ENGLISH} "Creates a Desktop shortcut for Rust System Optimizer."

LangString STR_STARTMENU_APP ${LANG_SIMPCHINESE} "Rust 系统优化工具"
LangString STR_STARTMENU_APP ${LANG_ENGLISH} "Rust System Optimizer"

LangString STR_STARTMENU_UNINST ${LANG_SIMPCHINESE} "卸载 Rust 系统优化工具"
LangString STR_STARTMENU_UNINST ${LANG_ENGLISH} "Uninstall Rust System Optimizer"

LangString STR_ERR_64BIT ${LANG_SIMPCHINESE} "此安装包仅支持 64 位 Windows 10 / 11 系统。"
LangString STR_ERR_64BIT ${LANG_ENGLISH} "This installer requires 64-bit Windows 10 or Windows 11."

LangString STR_ERR_ADMIN ${LANG_SIMPCHINESE} "请以管理员权限运行安装或卸载程序。"
LangString STR_ERR_ADMIN ${LANG_ENGLISH} "Administrator privileges are required to install or uninstall this software."

LangString STR_GUI_LOCKED ${LANG_SIMPCHINESE} "检测到 SystemOptimizer.exe 正在运行且文件被占用。$\r$\n请先右键系统托盘图标点击「退出程序」，然后点击「重试」继续。"
LangString STR_GUI_LOCKED ${LANG_ENGLISH} "SystemOptimizer.exe is currently running and locked.$\r$\nPlease right-click its system tray icon and choose 'Quit', then click Retry."

LangString STR_ASK_PURGE_DATA ${LANG_SIMPCHINESE} "是否同时删除您的规则配置、SQLite 历史统计数据库与日志文件？$\r$\n（选「否」将保留个人配置，方便日后重新安装时继续使用）"
LangString STR_ASK_PURGE_DATA ${LANG_ENGLISH} "Also remove your rules, settings, SQLite history database, and log files?$\r$\n(Select 'No' to keep your configuration for future reinstalls.)"

LangString STR_DETAIL_STOP_SVC ${LANG_SIMPCHINESE} "正在停止已存在的后台服务..."
LangString STR_DETAIL_STOP_SVC ${LANG_ENGLISH} "Stopping existing background service..."

LangString STR_DETAIL_REG_SVC ${LANG_SIMPCHINESE} "正在注册并启动 RustSystemOptimizerService 后台服务..."
LangString STR_DETAIL_REG_SVC ${LANG_ENGLISH} "Registering and starting RustSystemOptimizerService..."

LangString STR_DETAIL_UNREG_SVC ${LANG_SIMPCHINESE} "正在停止并卸载 RustSystemOptimizerService 后台服务..."
LangString STR_DETAIL_UNREG_SVC ${LANG_ENGLISH} "Stopping and unregistering RustSystemOptimizerService..."

; --- Helper: Ensure GUI executable is not locked before overwrite/delete ---
; Automatically retries up to 30 times (~7.5s) so silent in-app updates cleanly wait
; for the exiting SystemOptimizer.exe process to release its binary handle.
!macro CHECK_GUI_UNLOCKED TARGET_FILE LABEL_ID
  retry_lock_${LABEL_ID}:
  StrCpy $R9 0
  wait_unlock_${LABEL_ID}:
  ${If} ${FileExists} "${TARGET_FILE}"
    ClearErrors
    FileOpen $0 "${TARGET_FILE}" a
    ${If} ${Errors}
      IntOp $R9 $R9 + 1
      ${If} $R9 < 30
        Sleep 250
        Goto wait_unlock_${LABEL_ID}
      ${EndIf}
      IfSilent 0 ask_retry_${LABEL_ID}
        Abort
      ask_retry_${LABEL_ID}:
      MessageBox MB_RETRYCANCEL|MB_ICONEXCLAMATION "$(STR_GUI_LOCKED)" IDRETRY retry_lock_${LABEL_ID}
      Abort
    ${Else}
      FileClose $0
    ${EndIf}
  ${EndIf}
!macroend

; ============================================================================
; Section 1: Core Application & Docs (Required)
; ============================================================================
Section "$(STR_SEC_CORE)" SecCore
  SectionIn RO
  SetRegView 64
  SetShellVarContext all

  ; Use a temporary helper copy of SystemOptimizerService.exe inside $PLUGINSDIR to stop any
  ; previously running service cleanly via our native Rust SCM client before copying files.
  InitPluginsDir
  File "/oname=$PLUGINSDIR\${SERVICE_EXE}" "..\target\release\${SERVICE_EXE}"
  DetailPrint "$(STR_DETAIL_STOP_SVC)"
  nsExec::ExecToLog '"$PLUGINSDIR\${SERVICE_EXE}" stop'
  Pop $0
  Sleep 1200

  ; Verify GUI binary is not locked by an active instance.
  !insertmacro CHECK_GUI_UNLOCKED "$INSTDIR\${APP_EXE}" install

  SetOutPath "$INSTDIR"
  File "..\target\release\${APP_EXE}"
  File "..\target\release\${SERVICE_EXE}"
  File "..\resources\icons\icon.ico"
  File "..\LICENSE"

  SetOutPath "$INSTDIR\docs"
  File "..\README.md"
  File "..\CHANGELOG.md"
  File "..\docs\USER_MANUAL.md"
  File "..\docs\ARCHITECTURE.md"
  File "..\docs\WINDOWS_API.md"

  ; Migrate existing user-mode LocalAppData config into ProgramData if ProgramData config is absent.
  SetShellVarContext current
  StrCpy $1 "$LOCALAPPDATA\RustSystemOptimizer\config.json"
  SetShellVarContext all
  CreateDirectory "$APPDATA\RustSystemOptimizer"
  ${If} ${FileExists} "$1"
    ${IfNot} ${FileExists} "$APPDATA\RustSystemOptimizer\config.json"
      CopyFiles /SILENT "$1" "$APPDATA\RustSystemOptimizer\config.json"
    ${EndIf}
  ${EndIf}

  ; Create Start Menu shortcuts
  CreateDirectory "$SMPROGRAMS\${APP_NAME}"
  CreateShortCut "$SMPROGRAMS\${APP_NAME}\$(STR_STARTMENU_APP).lnk" "$INSTDIR\${APP_EXE}" "" "$INSTDIR\icon.ico" 0
  CreateShortCut "$SMPROGRAMS\${APP_NAME}\$(STR_STARTMENU_UNINST).lnk" "$INSTDIR\Uninstall.exe" "" "$INSTDIR\icon.ico" 0

  ; Generate Uninstaller
  WriteUninstaller "$INSTDIR\Uninstall.exe"

  ; Register in Windows Settings -> Apps / Control Panel -> Programs and Features
  ${GetSize} "$INSTDIR" "/S=0K" $0 $1 $2
  IntFmt $0 "0x%08X" $0

  WriteRegStr HKLM "${UNINSTALL_REG_KEY}" "DisplayName" "${APP_NAME}"
  WriteRegStr HKLM "${UNINSTALL_REG_KEY}" "DisplayVersion" "${APP_VERSION}"
  WriteRegStr HKLM "${UNINSTALL_REG_KEY}" "Publisher" "${APP_PUBLISHER}"
  WriteRegStr HKLM "${UNINSTALL_REG_KEY}" "URLInfoAbout" "${APP_URL}"
  WriteRegStr HKLM "${UNINSTALL_REG_KEY}" "InstallLocation" "$INSTDIR"
  WriteRegStr HKLM "${UNINSTALL_REG_KEY}" "DisplayIcon" "$INSTDIR\${APP_EXE},0"
  WriteRegStr HKLM "${UNINSTALL_REG_KEY}" "UninstallString" '"$INSTDIR\Uninstall.exe"'
  WriteRegStr HKLM "${UNINSTALL_REG_KEY}" "QuietUninstallString" '"$INSTDIR\Uninstall.exe" /S'
  WriteRegDWORD HKLM "${UNINSTALL_REG_KEY}" "NoModify" 1
  WriteRegDWORD HKLM "${UNINSTALL_REG_KEY}" "NoRepair" 1
  WriteRegDWORD HKLM "${UNINSTALL_REG_KEY}" "EstimatedSize" "$0"
  ; Default optional component markers (overwritten to 1 if their sections run).
  WriteRegDWORD HKLM "${UNINSTALL_REG_KEY}" "InstallService" 0
  WriteRegDWORD HKLM "${UNINSTALL_REG_KEY}" "InstallDesktopShortcut" 0

  ; If autostart was previously enabled (including from an older folder or dev target\release path),
  ; update HKCU Run so Windows launches the installed SystemOptimizer.exe co-located with the service.
  ClearErrors
  ReadRegStr $0 HKCU "${AUTOSTART_REG_KEY}" "${AUTOSTART_VALUE_NAME}"
  ${IfNot} ${Errors}
    ${If} $0 != ""
      WriteRegStr HKCU "${AUTOSTART_REG_KEY}" "${AUTOSTART_VALUE_NAME}" '"$INSTDIR\${APP_EXE}" --minimized'
    ${EndIf}
  ${EndIf}
SectionEnd

; ============================================================================
; Section 2: Install & Start Windows Background Service (Recommended)
; ============================================================================
Section "$(STR_SEC_SERVICE)" SecService
  SetRegView 64
  WriteRegDWORD HKLM "${UNINSTALL_REG_KEY}" "InstallService" 1
  DetailPrint "$(STR_DETAIL_REG_SVC)"
  ; Remove any stale SCM registration pointing to an old path (e.g. target\release), then install fresh.
  nsExec::ExecToLog '"$INSTDIR\${SERVICE_EXE}" uninstall'
  Pop $0
  Sleep 800
  nsExec::ExecToLog '"$INSTDIR\${SERVICE_EXE}" install --account local-system'
  Pop $0
  nsExec::ExecToLog '"$INSTDIR\${SERVICE_EXE}" start'
  Pop $0
SectionEnd

; ============================================================================
; Section 3: Desktop Shortcut
; ============================================================================
Section "$(STR_SEC_DESKTOP)" SecDesktop
  SetRegView 64
  WriteRegDWORD HKLM "${UNINSTALL_REG_KEY}" "InstallDesktopShortcut" 1
  SetShellVarContext all
  CreateShortCut "$DESKTOP\$(STR_STARTMENU_APP).lnk" "$INSTDIR\${APP_EXE}" "" "$INSTDIR\icon.ico" 0
SectionEnd

; --- Component Descriptions ---
!insertmacro MUI_FUNCTION_DESCRIPTION_BEGIN
  !insertmacro MUI_DESCRIPTION_TEXT ${SecCore} "$(STR_SEC_CORE_DESC)"
  !insertmacro MUI_DESCRIPTION_TEXT ${SecService} "$(STR_SEC_SERVICE_DESC)"
  !insertmacro MUI_DESCRIPTION_TEXT ${SecDesktop} "$(STR_SEC_DESKTOP_DESC)"
!insertmacro MUI_FUNCTION_DESCRIPTION_END

; ============================================================================
; Installer Init & Silent Post-Install Relaunch (placed after Section IDs)
; ============================================================================
Function .onInit
  SetRegView 64
  ${IfNot} ${RunningX64}
    IfSilent +2 0
    MessageBox MB_OK|MB_ICONSTOP "$(STR_ERR_64BIT)"
    Abort
  ${EndIf}

  UserInfo::GetAccountType
  Pop $0
  ${If} $0 != "admin"
    IfSilent +2 0
    MessageBox MB_OK|MB_ICONSTOP "$(STR_ERR_ADMIN)"
    Abort
  ${EndIf}

  ; NSIS InstallDirRegKey runs in 32-bit registry view before SetRegView 64, so explicitly
  ; load the previously registered 64-bit InstallLocation unless caller overrode /D=<dir>.
  ${If} $INSTDIR == "$PROGRAMFILES64\RustSystemOptimizer"
    ReadRegStr $0 HKLM "${UNINSTALL_REG_KEY}" "InstallLocation"
    ${If} $0 != ""
      StrCpy $INSTDIR $0
    ${EndIf}
  ${EndIf}

  ; During silent in-place upgrades, honor the user's previous optional component selections
  ; when explicitly recorded in the 64-bit uninstall registry key.
  IfSilent 0 skip_silent_section_restore
    ClearErrors
    ReadRegDWORD $0 HKLM "${UNINSTALL_REG_KEY}" "InstallService"
    ${IfNot} ${Errors}
      ${If} $0 == 0
        !insertmacro UnselectSection ${SecService}
      ${EndIf}
    ${EndIf}
    ClearErrors
    ReadRegDWORD $0 HKLM "${UNINSTALL_REG_KEY}" "InstallDesktopShortcut"
    ${IfNot} ${Errors}
      ${If} $0 == 0
        !insertmacro UnselectSection ${SecDesktop}
      ${EndIf}
    ${EndIf}
  skip_silent_section_restore:

  ; Allow user to pick SimpChinese / English interactively (skipped in silent /S mode).
  !insertmacro MUI_LANGDLL_DISPLAY
FunctionEnd

; Automatically relaunch the updated desktop GUI after silent in-app updates (/S /RELAUNCH).
; Drops back to the interactive desktop user token via `--deelevate-relaunch` unless the caller
; was already elevated (`/KEEP_ELEVATED`).
Function .onInstSuccess
  IfSilent 0 done_relaunch
    ${GetParameters} $R0
    ClearErrors
    ${GetOptions} $R0 "/RELAUNCH" $R1
    IfErrors done_relaunch
    ClearErrors
    ${GetOptions} $R0 "/KEEP_ELEVATED" $R2
    IfErrors relaunch_deelevated
      Exec '"$INSTDIR\${APP_EXE}" --wait-prev'
      Goto done_relaunch
    relaunch_deelevated:
      Exec '"$INSTDIR\${APP_EXE}" --deelevate-relaunch --wait-prev'
  done_relaunch:
FunctionEnd

; ============================================================================
; Uninstaller Init & Section
; ============================================================================
Function un.onInit
  SetRegView 64
  UserInfo::GetAccountType
  Pop $0
  ${If} $0 != "admin"
    MessageBox MB_OK|MB_ICONSTOP "$(STR_ERR_ADMIN)"
    Abort
  ${EndIf}
  !insertmacro MUI_UNGETLANGUAGE
FunctionEnd

Section "Uninstall"
  SetRegView 64
  SetShellVarContext all

  ; 1. Stop and unregister Windows background service cleanly via native Rust SCM helper.
  ${If} ${FileExists} "$INSTDIR\${SERVICE_EXE}"
    DetailPrint "$(STR_DETAIL_UNREG_SVC)"
    nsExec::ExecToLog '"$INSTDIR\${SERVICE_EXE}" uninstall'
    Pop $0
    Sleep 1200
  ${EndIf}

  ; 2. Ensure GUI executable is closed before removing files.
  !insertmacro CHECK_GUI_UNLOCKED "$INSTDIR\${APP_EXE}" uninstall

  ; 3. Remove installed program files and docs.
  Delete "$INSTDIR\${APP_EXE}"
  Delete "$INSTDIR\${SERVICE_EXE}"
  Delete "$INSTDIR\icon.ico"
  Delete "$INSTDIR\LICENSE"
  Delete "$INSTDIR\Uninstall.exe"
  RMDir /r "$INSTDIR\docs"
  RMDir "$INSTDIR"

  ; 4. Remove Start Menu and Desktop shortcuts.
  Delete "$DESKTOP\Rust 系统优化工具.lnk"
  Delete "$DESKTOP\Rust System Optimizer.lnk"
  RMDir /r "$SMPROGRAMS\${APP_NAME}"

  ; 5. Remove HKCU autostart key and HKLM uninstall entry.
  DeleteRegValue HKCU "${AUTOSTART_REG_KEY}" "${AUTOSTART_VALUE_NAME}"
  DeleteRegKey HKLM "${UNINSTALL_REG_KEY}"

  ; 6. Optionally purge user configuration, SQLite DB, and logs (interactive prompt).
  IfSilent skip_purge
  MessageBox MB_YESNO|MB_ICONQUESTION|MB_DEFBUTTON2 "$(STR_ASK_PURGE_DATA)" IDNO skip_purge
    ; All-users ProgramData directory
    SetShellVarContext all
    RMDir /r "$APPDATA\RustSystemOptimizer"
    ; Current-user LocalAppData directory
    SetShellVarContext current
    RMDir /r "$LOCALAPPDATA\RustSystemOptimizer"
  skip_purge:
SectionEnd
