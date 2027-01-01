!ifndef BUILD_UNINSTALLER
Var updateLock
Var nativeUpdate

!macro waitForRustPlayer
  Push $0
  Push $1
  Push $2
  Push $3
  ${GetParameters} $0
  ClearErrors
  ${GetOptions} $0 "--goymusic-rust-parent=" $1
  ${IfNot} ${Errors}
    IntOp $2 $1 + 0
    ${If} $2 != $1
    ${OrIf} $2 <= 0
      SetErrorLevel 1
      Abort
    ${EndIf}

    ; Дожидаемся освобождения файлов плеера до начала замены.
    System::Call 'kernel32::OpenProcess(i 0x00100000, i 0, i r2) p.r0 ?e'
    Pop $3
    ${If} $0 = 0
      ; ERROR_INVALID_PARAMETER при уже завершившемся процессе.
      ${If} $3 <> 87
        SetErrorLevel 1
        Abort
      ${EndIf}
    ${Else}
      System::Call 'kernel32::WaitForSingleObject(p r0, i 60000) i.r3'
      System::Call 'kernel32::CloseHandle(p r0)'
      ${If} $3 <> 0
        SetErrorLevel 1
        Abort
      ${EndIf}
    ${EndIf}
    StrCpy $nativeUpdate "1"
  ${EndIf}
  ClearErrors
  Pop $3
  Pop $2
  Pop $1
  Pop $0
!macroend

!macro customInit
  ${If} ${isUpdated}
    ; При повышении прав замену файлов выполняет внутренний установщик.
    ${If} $hasPerMachineInstallation != 1
    ${OrIf} ${UAC_IsAdmin}
      !insertmacro waitForRustPlayer
      ; Эксклюзивный handle, OPEN_ALWAYS и FILE_FLAG_DELETE_ON_CLOSE.
      ; Windows снимет блокировку даже при аварийном завершении установщика.
      System::Call 'kernel32::CreateFileW(w "$TEMP\${APP_ID}.update-lock", i 0x40010000, i 0, p 0, i 4, i 0x04000000, p 0) p.r0'
      StrCpy $updateLock $0
      ${If} $updateLock == -1
        SetErrorLevel 1
        Abort
      ${EndIf}
    ${EndIf}
  ${EndIf}
!macroend

!macro customInstall
  ${If} $updateLock != ""
    System::Call 'kernel32::CloseHandle(p $updateLock)'
    StrCpy $updateLock ""
  ${EndIf}
  ${If} $nativeUpdate == "1"
  ${AndIf} ${FileExists} "$INSTDIR\resources\native\goymusic-native.exe"
    StrCpy $launchLink "$INSTDIR\resources\native\goymusic-native.exe"
  ${EndIf}
!macroend
!endif
