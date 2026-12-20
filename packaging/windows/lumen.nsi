; Lumen Windows 安装程序（NSIS 3 / Unicode）。
;
; 由 release.yml 在 windows-latest 上调用，参数示例：
;   makensis /DVERSION=0.2.1 /DEXE=dist/lumen.exe \
;            /DOUTFILE=dist/lumen-windows-x64-setup-v0.2.1.exe \
;            /DICON=docs/brand/lumen-app-icon.ico packaging/windows/lumen.nsi
;
; 设计取舍：
; - 安装目录可选（MUI 目录页），默认 Program Files；
; - 开始菜单 + 桌面快捷方式、卸载器、卸载注册表项；
; - 文件关联只写 OpenWithProgids（出现在「打开方式」里），不抢系统默认程序；
; - 安装包本身**不再 UPX**：UPX 过的 NSIS 自解压头容易被杀软误报，且收益很小。

Unicode true
SetCompressor /SOLID lzma
SetCompressorDictSize 32
RequestExecutionLevel admin
BrandingText "Lumen"

; 安装器与卸载器都按「所有用户」处理（$PROGRAMFILES64 / 公共桌面）。
Function .onInit
  SetShellVarContext all
FunctionEnd

Function un.onInit
  SetShellVarContext all
FunctionEnd

!include "MUI2.nsh"
!include "LogicLib.nsh"
!include "FileFunc.nsh"

!ifndef VERSION
  !define VERSION "0.0.0"
!endif
!ifndef EXE
  !define EXE "..\..\target\release\lumen.exe"
!endif
!ifndef OUTFILE
  !define OUTFILE "lumen-windows-x64-setup.exe"
!endif
!ifndef ICON
  !define ICON "..\..\docs\brand\lumen-app-icon.ico"
!endif

!define APP_NAME "Lumen"
!define APP_EXE "lumen.exe"
!define UNINST_KEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\Lumen"
!define APP_KEY "Software\Lumen"

Name "${APP_NAME}"
OutFile "${OUTFILE}"
InstallDir "$PROGRAMFILES64\Lumen"
InstallDirRegKey HKLM "${APP_KEY}" "InstallDir"

VIProductVersion "${VERSION}.0"
VIAddVersionKey "ProductName" "${APP_NAME}"
VIAddVersionKey "FileDescription" "Lumen 安装程序"
VIAddVersionKey "FileVersion" "${VERSION}"
VIAddVersionKey "ProductVersion" "${VERSION}"
VIAddVersionKey "LegalCopyright" "Lumen Team"

!define MUI_ICON "${ICON}"
!define MUI_UNICON "${ICON}"
!define MUI_ABORTWARNING
!define MUI_FINISHPAGE_RUN "$INSTDIR\${APP_EXE}"
!define MUI_FINISHPAGE_RUN_TEXT "立即运行 Lumen"

!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_COMPONENTS
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES

!insertmacro MUI_LANGUAGE "SimpChinese"
!insertmacro MUI_LANGUAGE "English"

; 每类扩展名注册一个 ProgID，只写进 OpenWithProgids：
; 用户在「打开方式」里能看到 Lumen，但系统默认程序保持不变。
!macro RegisterAssociation EXT PROGID DESC
  WriteRegStr HKLM "Software\Classes\${PROGID}" "" "${DESC}"
  WriteRegStr HKLM "Software\Classes\${PROGID}\DefaultIcon" "" "$INSTDIR\${APP_EXE},0"
  WriteRegStr HKLM "Software\Classes\${PROGID}\shell\open\command" "" '"$INSTDIR\${APP_EXE}" "%1"'
  WriteRegStr HKLM "Software\Classes\${EXT}\OpenWithProgids" "${PROGID}" ""
!macroend

!macro UnregisterAssociation EXT PROGID
  DeleteRegValue HKLM "Software\Classes\${EXT}\OpenWithProgids" "${PROGID}"
  DeleteRegKey HKLM "Software\Classes\${PROGID}"
!macroend

Section "Lumen 主程序（必需）" SEC_MAIN
  SectionIn RO
  SetOutPath "$INSTDIR"
  File "${EXE}"
  WriteUninstaller "$INSTDIR\uninstall.exe"

  WriteRegStr HKLM "${APP_KEY}" "InstallDir" "$INSTDIR"
  WriteRegStr HKLM "${UNINST_KEY}" "DisplayName" "${APP_NAME}"
  WriteRegStr HKLM "${UNINST_KEY}" "DisplayVersion" "${VERSION}"
  WriteRegStr HKLM "${UNINST_KEY}" "Publisher" "Lumen Team"
  WriteRegStr HKLM "${UNINST_KEY}" "DisplayIcon" "$INSTDIR\${APP_EXE}"
  WriteRegStr HKLM "${UNINST_KEY}" "InstallLocation" "$INSTDIR"
  WriteRegStr HKLM "${UNINST_KEY}" "UninstallString" '"$INSTDIR\uninstall.exe"'
  WriteRegStr HKLM "${UNINST_KEY}" "QuietUninstallString" '"$INSTDIR\uninstall.exe" /S'
  WriteRegDWORD HKLM "${UNINST_KEY}" "NoModify" 1
  WriteRegDWORD HKLM "${UNINST_KEY}" "NoRepair" 1

  ${GetSize} "$INSTDIR" "/S=0K" $0 $1 $2
  IntFmt $0 "0x%08X" $0
  WriteRegDWORD HKLM "${UNINST_KEY}" "EstimatedSize" "$0"
SectionEnd

Section "开始菜单与桌面快捷方式" SEC_SHORTCUTS
  CreateDirectory "$SMPROGRAMS\Lumen"
  CreateShortCut "$SMPROGRAMS\Lumen\Lumen.lnk" "$INSTDIR\${APP_EXE}" "" "$INSTDIR\${APP_EXE}" 0
  CreateShortCut "$SMPROGRAMS\Lumen\卸载 Lumen.lnk" "$INSTDIR\uninstall.exe"
  CreateShortCut "$DESKTOP\Lumen.lnk" "$INSTDIR\${APP_EXE}" "" "$INSTDIR\${APP_EXE}" 0
SectionEnd

Section /o "文件关联（可选，只加入“打开方式”，不改默认程序）" SEC_ASSOCIATIONS
  !insertmacro RegisterAssociation ".zip" "Lumen.zip" "ZIP 压缩包"
  !insertmacro RegisterAssociation ".7z" "Lumen.7z" "7Z 压缩包"
  !insertmacro RegisterAssociation ".tar" "Lumen.tar" "TAR 归档"
  !insertmacro RegisterAssociation ".gz" "Lumen.gz" "GZip 压缩文件"
  !insertmacro RegisterAssociation ".tgz" "Lumen.tgz" "TAR.GZ 压缩包"
  !insertmacro RegisterAssociation ".bz2" "Lumen.bz2" "BZip2 压缩文件"
  !insertmacro RegisterAssociation ".xz" "Lumen.xz" "XZ 压缩文件"
  !insertmacro RegisterAssociation ".zst" "Lumen.zst" "Zstandard 压缩文件"
SectionEnd

!insertmacro MUI_FUNCTION_DESCRIPTION_BEGIN
  !insertmacro MUI_DESCRIPTION_TEXT ${SEC_MAIN} "Lumen 主程序与卸载器。"
  !insertmacro MUI_DESCRIPTION_TEXT ${SEC_SHORTCUTS} "在开始菜单和桌面创建 Lumen 快捷方式。"
  !insertmacro MUI_DESCRIPTION_TEXT ${SEC_ASSOCIATIONS} "把 Lumen 加入 .zip/.7z/.tar 等文件的“打开方式”，不修改系统默认程序。"
!insertmacro MUI_FUNCTION_DESCRIPTION_END

Section "Uninstall"
  Delete "$INSTDIR\${APP_EXE}"
  Delete "$INSTDIR\uninstall.exe"
  RMDir "$INSTDIR"

  Delete "$DESKTOP\Lumen.lnk"
  Delete "$SMPROGRAMS\Lumen\Lumen.lnk"
  Delete "$SMPROGRAMS\Lumen\卸载 Lumen.lnk"
  RMDir "$SMPROGRAMS\Lumen"

  !insertmacro UnregisterAssociation ".zip" "Lumen.zip"
  !insertmacro UnregisterAssociation ".7z" "Lumen.7z"
  !insertmacro UnregisterAssociation ".tar" "Lumen.tar"
  !insertmacro UnregisterAssociation ".gz" "Lumen.gz"
  !insertmacro UnregisterAssociation ".tgz" "Lumen.tgz"
  !insertmacro UnregisterAssociation ".bz2" "Lumen.bz2"
  !insertmacro UnregisterAssociation ".xz" "Lumen.xz"
  !insertmacro UnregisterAssociation ".zst" "Lumen.zst"

  DeleteRegKey HKLM "${UNINST_KEY}"
  DeleteRegKey HKLM "${APP_KEY}"
SectionEnd
