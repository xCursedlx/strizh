; Установщик программы «Стриж» — устанавливается для текущего пользователя, права администратора не нужны.
; Сборка:  makensis /INPUTCHARSET UTF8 installer/strizh.nsi   (ожидает dist/Strizh.exe)

Unicode true
SetCompressor /SOLID lzma
ManifestDPIAware true

; APP_NAME — для папок и реестра, APP_TITLE — для людей.
!define APP_NAME "Strizh"
!define APP_TITLE "Стриж"
!define APP_DISPLAY "5.1.0 Preview 1"
!define APP_VERSION "5.1.0"
!define APP_PUBLISHER "Стриж"
!define APP_EXE "Strizh.exe"
!define UNINST_KEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\${APP_NAME}"

Name "${APP_TITLE}"
OutFile "..\dist\Strizh-Setup-${APP_VERSION}-Preview1.exe"
InstallDir "$LOCALAPPDATA\Programs\${APP_NAME}"
InstallDirRegKey HKCU "Software\${APP_NAME}" "InstallDir"
RequestExecutionLevel user
BrandingText "${APP_TITLE} ${APP_DISPLAY}"

VIProductVersion "${APP_VERSION}.0"
VIAddVersionKey /LANG=1049 "ProductName" "${APP_TITLE}"
VIAddVersionKey /LANG=1049 "FileDescription" "Установщик программы ${APP_TITLE}"
VIAddVersionKey /LANG=1049 "FileVersion" "${APP_DISPLAY}"
VIAddVersionKey /LANG=1049 "ProductVersion" "${APP_DISPLAY}"
VIAddVersionKey /LANG=1049 "CompanyName" "${APP_PUBLISHER}"
VIAddVersionKey /LANG=1049 "LegalCopyright" "MIT License"

!include "MUI2.nsh"
!include "FileFunc.nsh"
!include "LogicLib.nsh"

!define MUI_ICON "..\assets\icon.ico"
!define MUI_UNICON "..\assets\icon.ico"
!define MUI_WELCOMEFINISHPAGE_BITMAP "wizard.bmp"
!define MUI_UNWELCOMEFINISHPAGE_BITMAP "wizard.bmp"
!define MUI_HEADERIMAGE
!define MUI_HEADERIMAGE_RIGHT
!define MUI_HEADERIMAGE_BITMAP "header.bmp"
!define MUI_ABORTWARNING

!define MUI_WELCOMEPAGE_TITLE "Установка программы ${APP_TITLE}"
!define MUI_WELCOMEPAGE_TEXT "Мастер установит ${APP_TITLE} ${APP_DISPLAY} — быстрый проводник для Windows 11.$\r$\n$\r$\nУстановка выполняется только для вашей учётной записи и не требует прав администратора.$\r$\n$\r$\nНажмите «Далее», чтобы продолжить."
!define MUI_FINISHPAGE_RUN "$INSTDIR\${APP_EXE}"
!define MUI_FINISHPAGE_RUN_TEXT "Запустить ${APP_TITLE}"
!define MUI_COMPONENTSPAGE_SMALLDESC

!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_COMPONENTS
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH

!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES

!insertmacro MUI_LANGUAGE "Russian"

; Закрываем запущенную копию, чтобы файл можно было заменить при обновлении.
!macro CloseApp
  ; Не завершаем процессы по имени. Открытым окнам даём закончить работу.
  ${Do}
    System::Call 'user32::FindWindowExW(p -3, p 0, w "StrizhInbox", p 0) p .r0'
    ${If} $0 = 0
      ${ExitDo}
    ${EndIf}
    ${If} ${Silent}
      SetErrorLevel 2
      Quit
    ${EndIf}
    MessageBox MB_RETRYCANCEL|MB_ICONEXCLAMATION "Стриж ещё открыт: возможно, он копирует файлы.$\r$\n$\r$\nДождитесь конца, закройте все его окна и нажмите «Повторить»." IDRETRY +2
    Quit
  ${Loop}
  ReadRegStr $1 HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "Strizh Watch"
  ${If} $1 == '"$INSTDIR\${APP_EXE}" --watch'
    System::Call 'user32::FindWindowExW(p -3, p 0, w "STATIC", w "StrizhWatchWindow") p .r0'
    ${If} $0 <> 0
      System::Call 'user32::PostMessageW(p r0, i 0x10, p 0, p 0)'
      Sleep 400
    ${EndIf}
  ${EndIf}
!macroend

; Архивы: Стриж появляется в списке «Открыть с помощью», программу по умолчанию не меняем.
!macro EachArchive What
  !insertmacro ${What} ".zip"
  !insertmacro ${What} ".rar"
  !insertmacro ${What} ".7z"
  !insertmacro ${What} ".tar"
  !insertmacro ${What} ".gz"
  !insertmacro ${What} ".tgz"
  !insertmacro ${What} ".bz2"
  !insertmacro ${What} ".xz"
  !insertmacro ${What} ".zst"
!macroend
!macro AddArchive Ext
  WriteRegStr HKCU "Software\Classes\${Ext}\OpenWithProgids" "${APP_NAME}.Archive" ""
!macroend
!macro DropArchive Ext
  DeleteRegValue HKCU "Software\Classes\${Ext}\OpenWithProgids" "${APP_NAME}.Archive"
!macroend

Section "!${APP_TITLE} (обязательно)" SecMain
  SectionIn RO
  ; Программа раньше называлась Kometa: запоминаем, что было включено, и убираем прежнюю. Её настройки остаются.
  StrCpy $R7 ""
  ReadRegStr $R0 HKCU "Software\Kometa" "InstallDir"
  ${If} $R0 != ""
    ReadRegStr $0 HKCU "Software\Classes\Directory\shell" ""
    ${If} $0 == "Kometa"
      StrCpy $R7 "$R7 default"
    ${EndIf}
    ReadRegStr $0 HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "Kometa Watch"
    ${If} $0 != ""
      StrCpy $R7 "$R7 watch"
    ${EndIf}
    ${If} ${FileExists} "$R0\Uninstall.exe"
      ExecWait '"$R0\Uninstall.exe" /S _?=$R0'
      Delete "$R0\Uninstall.exe"
      RMDir "$R0"
    ${EndIf}
  ${EndIf}
  !insertmacro CloseApp
  SetOutPath "$INSTDIR"
  File "..\dist\${APP_EXE}"
  File "..\LICENSE.txt"
  File "..\LICENSE-UnRAR.txt"
  File "..\assets\THIRD-PARTY.txt"
  WriteUninstaller "$INSTDIR\Uninstall.exe"

  CreateShortcut "$SMPROGRAMS\${APP_TITLE}.lnk" "$INSTDIR\${APP_EXE}" "" "$INSTDIR\${APP_EXE}" 0

  WriteRegStr HKCU "Software\${APP_NAME}" "InstallDir" "$INSTDIR"
  WriteRegStr HKCU "${UNINST_KEY}" "DisplayName" "${APP_TITLE}"
  WriteRegStr HKCU "${UNINST_KEY}" "DisplayVersion" "${APP_DISPLAY}"
  WriteRegStr HKCU "${UNINST_KEY}" "Publisher" "${APP_PUBLISHER}"
  WriteRegStr HKCU "${UNINST_KEY}" "DisplayIcon" "$INSTDIR\${APP_EXE},0"
  WriteRegStr HKCU "${UNINST_KEY}" "InstallLocation" "$INSTDIR"
  WriteRegStr HKCU "${UNINST_KEY}" "UninstallString" '"$INSTDIR\Uninstall.exe"'
  WriteRegStr HKCU "${UNINST_KEY}" "QuietUninstallString" '"$INSTDIR\Uninstall.exe" /S'
  WriteRegDWORD HKCU "${UNINST_KEY}" "NoModify" 1
  WriteRegDWORD HKCU "${UNINST_KEY}" "NoRepair" 1
  ReadRegStr $0 HKCU "Software\Classes\${APP_NAME}.Archive\shell\open\command" ""
  ${If} $0 == ""
  ${OrIf} $0 == '"$INSTDIR\${APP_EXE}" "%1"'
    WriteRegStr HKCU "Software\Classes\${APP_NAME}.Archive" "" "Архив"
    WriteRegStr HKCU "Software\Classes\${APP_NAME}.Archive\shell\open" "FriendlyAppName" "${APP_TITLE}"
    WriteRegStr HKCU "Software\Classes\${APP_NAME}.Archive\shell\open\command" "" '"$INSTDIR\${APP_EXE}" "%1"'
    !insertmacro EachArchive AddArchive
  ${EndIf}
  System::Call 'shell32::SHChangeNotify(i 0x08000000, i 0, p 0, p 0)'

  ; Помощник закрылся на время обновления — запускаем снова, если он был включён.
  ReadRegStr $0 HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "Strizh Watch"
  StrCmp $0 '"$INSTDIR\${APP_EXE}" --watch' 0 +2
    Exec '"$INSTDIR\${APP_EXE}" --watch'

  ${If} $R7 != ""
    ExecWait '"$INSTDIR\${APP_EXE}" --adopt$R7'
  ${EndIf}

  ${GetSize} "$INSTDIR" "/S=0K" $0 $1 $2
  IntFmt $0 "0x%08X" $0
  WriteRegDWORD HKCU "${UNINST_KEY}" "EstimatedSize" "$0"
SectionEnd

Section "Ярлык на рабочем столе" SecDesktop
  CreateShortcut "$DESKTOP\${APP_TITLE}.lnk" "$INSTDIR\${APP_EXE}" "" "$INSTDIR\${APP_EXE}" 0
SectionEnd

Section "Пункт «Открыть в Стриже» в контекстном меню папок" SecContext
  ; Папка
  ReadRegStr $0 HKCU "Software\Classes\Directory\shell\${APP_NAME}\command" ""
  ${If} $0 == ""
  WriteRegStr HKCU "Software\Classes\Directory\shell\${APP_NAME}" "" "Открыть в Стриже"
  WriteRegStr HKCU "Software\Classes\Directory\shell\${APP_NAME}" "Icon" "$INSTDIR\${APP_EXE},0"
  WriteRegStr HKCU "Software\Classes\Directory\shell\${APP_NAME}\command" "" '"$INSTDIR\${APP_EXE}" "%V"'
  ${EndIf}
  ; Пустое место внутри папки
  ReadRegStr $0 HKCU "Software\Classes\Directory\Background\shell\${APP_NAME}\command" ""
  ${If} $0 == ""
  WriteRegStr HKCU "Software\Classes\Directory\Background\shell\${APP_NAME}" "" "Открыть в Стриже"
  WriteRegStr HKCU "Software\Classes\Directory\Background\shell\${APP_NAME}" "Icon" "$INSTDIR\${APP_EXE},0"
  WriteRegStr HKCU "Software\Classes\Directory\Background\shell\${APP_NAME}\command" "" '"$INSTDIR\${APP_EXE}" "%V"'
  ${EndIf}
  ; Диск
  ReadRegStr $0 HKCU "Software\Classes\Drive\shell\${APP_NAME}\command" ""
  ${If} $0 == ""
  WriteRegStr HKCU "Software\Classes\Drive\shell\${APP_NAME}" "" "Открыть в Стриже"
  WriteRegStr HKCU "Software\Classes\Drive\shell\${APP_NAME}" "Icon" "$INSTDIR\${APP_EXE},0"
  WriteRegStr HKCU "Software\Classes\Drive\shell\${APP_NAME}\command" "" '"$INSTDIR\${APP_EXE}" "%V"'
  ${EndIf}
SectionEnd

; Последний шаг обновления из самой программы: открываем её снова.
Section "-Restart"
  ${GetParameters} $0
  ClearErrors
  ${GetOptions} $0 "/UPDATE" $1
  ${IfNot} ${Errors}
    Exec '"$INSTDIR\${APP_EXE}"'
  ${EndIf}
SectionEnd

; При обновлении не возвращаем ярлык и пункт меню, если человек их убрал.
Function .onInit
  ReadRegStr $0 HKCU "Software\${APP_NAME}" "InstallDir"
  ${If} $0 != ""
    ${IfNot} ${FileExists} "$DESKTOP\${APP_TITLE}.lnk"
      SectionSetFlags ${SecDesktop} 0
    ${EndIf}
    ReadRegStr $0 HKCU "Software\Classes\Directory\Background\shell\${APP_NAME}" ""
    ${If} $0 == ""
      SectionSetFlags ${SecContext} 0
    ${EndIf}
  ${EndIf}
FunctionEnd

!insertmacro MUI_FUNCTION_DESCRIPTION_BEGIN
  !insertmacro MUI_DESCRIPTION_TEXT ${SecMain} "Сама программа и ярлык в меню «Пуск»."
  !insertmacro MUI_DESCRIPTION_TEXT ${SecDesktop} "Значок программы на рабочем столе."
  !insertmacro MUI_DESCRIPTION_TEXT ${SecContext} "Пункт «Открыть в Стриже» при правом клике по папке (в Windows 11 — в разделе «Показать дополнительные параметры»)."
!insertmacro MUI_FUNCTION_DESCRIPTION_END

Section "Uninstall"
  !insertmacro CloseApp
  ClearErrors
  ExecWait '"$INSTDIR\${APP_EXE}" --restore-shell-bindings' $0
  ${If} ${Errors}
  ${OrIf} $0 != 0
    IfSilent +2
    MessageBox MB_ICONSTOP "Не удалось восстановить привязки Windows. Стриж оставлен на диске."
    SetErrorLevel 3
    Quit
  ${EndIf}
  ReadRegStr $0 HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "Strizh Watch"
  ${If} $0 == '"$INSTDIR\${APP_EXE}" --watch'
    DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "Strizh Watch"
  ${EndIf}
  Delete "$INSTDIR\${APP_EXE}"
  Delete "$INSTDIR\LICENSE.txt"
  Delete "$INSTDIR\LICENSE-UnRAR.txt"
  Delete "$INSTDIR\THIRD-PARTY.txt"
  Delete "$INSTDIR\Uninstall.exe"
  RMDir "$INSTDIR"
  Delete "$SMPROGRAMS\${APP_TITLE}.lnk"
  Delete "$DESKTOP\${APP_TITLE}.lnk"
  ReadRegStr $0 HKCU "Software\Classes\${APP_NAME}.Archive\shell\open\command" ""
  ${If} $0 == '"$INSTDIR\${APP_EXE}" "%1"'
    !insertmacro EachArchive DropArchive
    DeleteRegValue HKCU "Software\Classes\${APP_NAME}.Archive\shell\open\command" ""
    DeleteRegKey /ifempty HKCU "Software\Classes\${APP_NAME}.Archive\shell\open\command"
    ReadRegStr $0 HKCU "Software\Classes\${APP_NAME}.Archive\shell\open" "FriendlyAppName"
    ${If} $0 == "${APP_TITLE}"
      DeleteRegValue HKCU "Software\Classes\${APP_NAME}.Archive\shell\open" "FriendlyAppName"
    ${EndIf}
    DeleteRegKey /ifempty HKCU "Software\Classes\${APP_NAME}.Archive\shell\open"
    DeleteRegKey /ifempty HKCU "Software\Classes\${APP_NAME}.Archive\shell"
    ReadRegStr $0 HKCU "Software\Classes\${APP_NAME}.Archive" ""
    ${If} $0 == "Архив"
      DeleteRegValue HKCU "Software\Classes\${APP_NAME}.Archive" ""
    ${EndIf}
    DeleteRegKey /ifempty HKCU "Software\Classes\${APP_NAME}.Archive"
  ${EndIf}
  DeleteRegKey HKCU "${UNINST_KEY}"
  DeleteRegValue HKCU "Software\${APP_NAME}" "InstallDir"
  DeleteRegKey /ifempty HKCU "Software\${APP_NAME}"
  System::Call 'shell32::SHChangeNotify(i 0x08000000, i 0, p 0, p 0)'
  ; Настройки пользователя (вкладки, закреплённые папки) оставляем — как принято у программ Windows.
SectionEnd
