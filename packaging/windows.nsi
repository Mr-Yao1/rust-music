Unicode true
RequestExecutionLevel user
ManifestDPIAware true
SetCompressor /SOLID lzma
!include "MUI2.nsh"
!include "nsDialogs.nsh"
!include "LogicLib.nsh"
!include "x64.nsh"
!include "FileFunc.nsh"
!include "Win\COM.nsh"

!macro LinkTarget file
 StrCpy $0 ""
 !insertmacro ComHlpr_CreateInProcInstance ${CLSID_ShellLink} ${IID_IShellLink} r1 ""
 ${If} $1 P<> 0
  ${IUnknown::QueryInterface} $1 '("${IID_IPersistFile}",.r2)'
  ${If} $2 P<> 0
   ${IPersistFile::Load} $2 '("${file}",0).r3'
   ${If} $3 == 0
    ${IShellLink::GetPath} $1 '(.r0,${NSIS_MAX_STRLEN},0,0)'
   ${EndIf}
   ${IUnknown::Release} $2 ""
  ${EndIf}
  ${IUnknown::Release} $1 ""
 ${EndIf}
!macroend

!ifndef VERSION
 !error "Pass /DVERSION=x.y.z"
!endif
!define APP "Rust Music"
!define UNKEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\RustMusic"
!define MUI_ICON "..\assets\R.ico"
!define MUI_UNICON "..\assets\R.ico"
!define MUI_ABORTWARNING
Name "Rust Music ${VERSION}"
OutFile "${DIST}\Rust-Music-v${VERSION}-windows-x64-setup.exe"
InstallDir "$LOCALAPPDATA\Programs\Rust Music"
InstallDirRegKey HKCU "${UNKEY}" "InstallLocation"
VIProductVersion "${VERSION}.0"
VIAddVersionKey "ProductName" "Rust Music"
VIAddVersionKey "FileDescription" "Rust Music 安装程序"
VIAddVersionKey "LegalCopyright" "Copyright 2026 Mr-Yao1"
VIAddVersionKey "FileVersion" "${VERSION}"
Var LinkCheck
Var ImportCheck
Var OldData
Var SourceField
Var WantLink
Var WantImport
Var Previous
Var LinkPath
Var MenuPath
!define MUI_DIRECTORYPAGE_TEXT_TOP "选择安装位置。点击“浏览”选择其他磁盘，或直接输入目录，例如 D:\Apps\Rust Music。请选择当前用户可写的文件夹。"
!define MUI_PAGE_CUSTOMFUNCTION_LEAVE CheckFolder
!insertmacro MUI_PAGE_DIRECTORY
Page custom Options SaveOptions
!insertmacro MUI_PAGE_INSTFILES
!define MUI_FINISHPAGE_RUN "$INSTDIR\rust-music.exe"
!define MUI_FINISHPAGE_RUN_TEXT "启动 Rust Music"
!insertmacro MUI_PAGE_FINISH
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_UNPAGE_FINISH
!insertmacro MUI_LANGUAGE "SimpChinese"

Function .onInit
 ${IfNot} ${RunningX64}
  MessageBox MB_ICONSTOP "Rust Music 需要 64 位 Windows。" /SD IDOK
  Abort
 ${EndIf}
 SetShellVarContext current
 StrCpy $LinkPath "$DESKTOP\Rust Music.lnk"
 StrCpy $MenuPath "$SMPROGRAMS\Rust Music.lnk"
 StrCpy $WantLink 0
 StrCpy $WantImport 0
 ReadRegStr $Previous HKCU "${UNKEY}" "InstallLocation"
 ${If} $Previous != ""
  StrCpy $OldData "$Previous\data"
  ReadRegDWORD $WantLink HKCU "${UNKEY}" "DesktopShortcut"
 ${Else}
  StrCpy $OldData "$EXEDIR\data"
  ${If} ${FileExists} "$EXEDIR\rust-music.exe"
  ${AndIf} ${FileExists} "$EXEDIR\..\..\data\state.json"
   GetFullPathName $OldData "$EXEDIR\..\..\data"
  ${EndIf}
 ${EndIf}
 ${If} ${FileExists} "$OldData\state.json"
  StrCpy $WantImport 1
 ${EndIf}
FunctionEnd

Function CheckFolder
 ${GetRoot} "$INSTDIR" $0
 ${If} "$INSTDIR" == "$0"
 ${OrIf} "$INSTDIR" == "$0\"
  StrCpy $INSTDIR "$0\Rust Music"
 ${EndIf}
 ClearErrors
 CreateDirectory "$INSTDIR"
 GetTempFileName $0 "$INSTDIR"
 IfErrors noWrite
 Delete "$0"
 Return
 noWrite:
 MessageBox MB_ICONEXCLAMATION "这个位置无法写入，请选择其他文件夹。"
 Abort
FunctionEnd

Function Options
 !insertmacro MUI_HEADER_TEXT "安装选项" "按需选择快捷方式和旧版数据。"
 nsDialogs::Create 1018
 Pop $0
 ${If} $0 == error
  Abort
 ${EndIf}
 ${NSD_CreateCheckbox} 0 4u 100% 15u "创建桌面快捷方式"
 Pop $LinkCheck
 ${NSD_SetState} $LinkCheck $WantLink
 ${NSD_CreateLabel} 0 24u 100% 18u "安装后也可以从 Windows 开始菜单打开 Rust Music。"
 Pop $0
 ${NSD_CreateCheckbox} 0 54u 100% 15u "导入旧版歌单、收藏、播放记录和设置"
 Pop $ImportCheck
 ${NSD_CreateText} 0 76u 78% 14u "$OldData"
 Pop $SourceField
 ${NSD_CreateBrowseButton} 80% 75u 20% 16u "浏览…"
 Pop $0
 ${NSD_OnClick} $0 BrowseData
 ${If} ${FileExists} "$INSTDIR\data\state.json"
  StrCpy $WantImport 0
  EnableWindow $ImportCheck 0
  EnableWindow $SourceField 0
  EnableWindow $0 0
  ${NSD_CreateLabel} 0 97u 100% 32u "这个目录已有用户数据，将自动保留，不会被覆盖。"
 ${Else}
  ${NSD_CreateLabel} 0 97u 100% 38u "请选择包含 state.json 的旧版 data 文件夹。仅复制此文件（含已保存的登录信息），保留原文件及原缓存。"
 ${EndIf}
 Pop $0
 ${NSD_SetState} $ImportCheck $WantImport
 nsDialogs::Show
FunctionEnd

Function BrowseData
 Pop $0
 nsDialogs::SelectFolderDialog "选择旧版 data 文件夹" "$OldData"
 Pop $0
 ${If} $0 != error
  StrCpy $OldData "$0"
  ${NSD_SetText} $SourceField "$0"
  ${NSD_Check} $ImportCheck
 ${EndIf}
FunctionEnd

Function SaveOptions
 ${NSD_GetState} $LinkCheck $WantLink
 ${NSD_GetState} $ImportCheck $WantImport
 ${NSD_GetText} $SourceField $OldData
 ${If} $WantImport == 1
 ${AndIfNot} ${FileExists} "$OldData\state.json"
  MessageBox MB_ICONEXCLAMATION "未找到 state.json，请重新选择旧版 data 文件夹或取消勾选。"
  Abort
 ${EndIf}
FunctionEnd

Section "Rust Music"
 SetOutPath "$INSTDIR"
 SetOverwrite on
 File "${DIST}\rust-music.exe"
 SetOutPath "$INSTDIR\RustMusicDocs"
 File "..\LICENSE"
 File "..\README.md"
 File "${DIST}\THIRD-PARTY-NOTICES.txt"
 SetOutPath "$INSTDIR"
 ${If} $WantImport == 1
 ${AndIfNot} ${FileExists} "$INSTDIR\data\state.json"
  CreateDirectory "$INSTDIR\data"
  ClearErrors
  CopyFiles /SILENT "$OldData\state.json" "$INSTDIR\data"
  IfErrors 0 +2
  MessageBox MB_ICONEXCLAMATION "未能导入旧数据。原文件仍在，可退出播放器后重新安装导入。" /SD IDOK
 ${EndIf}
 WriteRegStr HKCU "Software\Classes\Applications\rust-music.exe" "FriendlyAppName" "Rust Music"
 WriteRegStr HKCU "Software\Classes\Applications\rust-music.exe\shell\open\command" "" '$\"$INSTDIR\rust-music.exe$\" $\"%1$\"'
 WriteRegStr HKCU "Software\Classes\RustMusic.Audio" "" "Rust Music 音频"
 WriteRegStr HKCU "Software\Classes\RustMusic.Audio\DefaultIcon" "" '"$INSTDIR\rust-music.exe",0'
 WriteRegStr HKCU "Software\Classes\RustMusic.Audio\shell\open\command" "" '$\"$INSTDIR\rust-music.exe$\" $\"%1$\"'
 WriteRegStr HKCU "Software\Classes\Applications\rust-music.exe\SupportedTypes" ".mp3" ""
 WriteRegStr HKCU "Software\Classes\.mp3\OpenWithProgids" "RustMusic.Audio" ""
 WriteRegStr HKCU "Software\Classes\Applications\rust-music.exe\SupportedTypes" ".flac" ""
 WriteRegStr HKCU "Software\Classes\.flac\OpenWithProgids" "RustMusic.Audio" ""
 WriteRegStr HKCU "Software\Classes\Applications\rust-music.exe\SupportedTypes" ".ogg" ""
 WriteRegStr HKCU "Software\Classes\.ogg\OpenWithProgids" "RustMusic.Audio" ""
 WriteRegStr HKCU "Software\Classes\Applications\rust-music.exe\SupportedTypes" ".wav" ""
 WriteRegStr HKCU "Software\Classes\.wav\OpenWithProgids" "RustMusic.Audio" ""
 WriteRegStr HKCU "Software\Classes\Applications\rust-music.exe\SupportedTypes" ".m4a" ""
 WriteRegStr HKCU "Software\Classes\.m4a\OpenWithProgids" "RustMusic.Audio" ""
 System::Call 'shell32::SHChangeNotify(i 0x08000000, i 0, p 0, p 0)'
 WriteUninstaller "$INSTDIR\Uninstall-RustMusic.exe"
 WriteRegStr HKCU "${UNKEY}" "DisplayName" "Rust Music"
 WriteRegStr HKCU "${UNKEY}" "Publisher" "Mr-Yao1"
 WriteRegStr HKCU "${UNKEY}" "InstallLocation" "$INSTDIR"
 WriteRegStr HKCU "${UNKEY}" "DisplayIcon" "$INSTDIR\rust-music.exe,0"
 WriteRegStr HKCU "${UNKEY}" "UninstallString" '$\"$INSTDIR\Uninstall-RustMusic.exe$\"'
 WriteRegDWORD HKCU "${UNKEY}" "NoModify" 1
 WriteRegDWORD HKCU "${UNKEY}" "NoRepair" 1
 WriteRegDWORD HKCU "${UNKEY}" "DesktopShortcut" $WantLink
 CreateShortcut "$MenuPath" "$INSTDIR\rust-music.exe"
 ${If} $WantLink == 1
  CreateShortcut "$LinkPath" "$INSTDIR\rust-music.exe"
 ${ElseIf} $Previous == $INSTDIR
  !insertmacro LinkTarget "$LinkPath"
  ${If} $0 == "$INSTDIR\rust-music.exe"
   Delete "$LinkPath"
  ${EndIf}
 ${EndIf}
SectionEnd

Section "Uninstall"
 SetShellVarContext current
 ReadRegStr $0 HKCU "${UNKEY}" "InstallLocation"
 ${If} $0 == "$INSTDIR"
  DeleteRegKey HKCU "Software\Classes\Applications\rust-music.exe"
  DeleteRegKey HKCU "Software\Classes\RustMusic.Audio"
  DeleteRegValue HKCU "Software\Classes\.mp3\OpenWithProgids" "RustMusic.Audio"
  DeleteRegValue HKCU "Software\Classes\.flac\OpenWithProgids" "RustMusic.Audio"
  DeleteRegValue HKCU "Software\Classes\.ogg\OpenWithProgids" "RustMusic.Audio"
  DeleteRegValue HKCU "Software\Classes\.wav\OpenWithProgids" "RustMusic.Audio"
  DeleteRegValue HKCU "Software\Classes\.m4a\OpenWithProgids" "RustMusic.Audio"
  System::Call 'shell32::SHChangeNotify(i 0x08000000, i 0, p 0, p 0)'
  DeleteRegKey HKCU "${UNKEY}"
 ${EndIf}
 ReadRegStr $0 HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "Rust Music"
 ${If} $0 == '$\"$INSTDIR\rust-music.exe$\"'
  DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "Rust Music"
 ${EndIf}
 !insertmacro LinkTarget "$DESKTOP\Rust Music.lnk"
 ${If} $0 == "$INSTDIR\rust-music.exe"
  Delete "$DESKTOP\Rust Music.lnk"
 ${EndIf}
 !insertmacro LinkTarget "$SMPROGRAMS\Rust Music.lnk"
 ${If} $0 == "$INSTDIR\rust-music.exe"
  Delete "$SMPROGRAMS\Rust Music.lnk"
 ${EndIf}
 Delete "$INSTDIR\rust-music.exe"
 Delete "$INSTDIR\Uninstall-RustMusic.exe"
 Delete "$INSTDIR\RustMusicDocs\README.md"
 Delete "$INSTDIR\RustMusicDocs\THIRD-PARTY-NOTICES.txt"
 Delete "$INSTDIR\RustMusicDocs\LICENSE"
 RMDir "$INSTDIR\RustMusicDocs"
 RMDir "$INSTDIR"
SectionEnd
