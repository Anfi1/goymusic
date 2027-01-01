; GoyMusic Native per-user installer. Input is the exact directory produced by
; bundle.py --stage; no Electron files, profile directories, or protocol handlers
; are touched.
;
; Required defines:
;   STAGED_DIR   - staged payload directory
;   OUTPUT_FILE  - installer exe to create
;   VERSION      - numeric four-part version, for example 7.1.14.0
; PYTHON is optional and defaults to python on PATH (Python 3.13 is already a
; requirement of bundle.py).

!ifndef STAGED_DIR
  !error "STAGED_DIR must point to a bundle.py --stage directory"
!endif
!ifndef OUTPUT_FILE
  !error "OUTPUT_FILE must specify the installer output path"
!endif
!ifndef VERSION
  !error "VERSION must be a numeric four-part version"
!endif
!ifndef PYTHON
  !define PYTHON "python"
!endif

!include FileFunc.nsh

!define PRODUCT_NAME "GoyMusic Native"
!define APP_ID "com.goymusic.native"
!define AUMID "com.goymusic.native"
!define INSTALL_MARKER "com.goymusic.native.per-user.v1"
!define UNINSTALL_KEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\GoyMusicNative"
!define UNINSTALLER_FILE "goymusic-native-uninstall.exe"

Name "${PRODUCT_NAME}"
OutFile "${OUTPUT_FILE}"
Unicode true
RequestExecutionLevel user
InstallDir "$LOCALAPPDATA\Programs\GoyMusic Native"
InstallDirRegKey HKCU "${UNINSTALL_KEY}" "InstallLocation"
VIProductVersion "${VERSION}"
VIFileVersion "${VERSION}"
VIAddVersionKey "ProductName" "${PRODUCT_NAME}"
VIAddVersionKey "ProductVersion" "${VERSION}"
VIAddVersionKey "FileVersion" "${VERSION}"
VIAddVersionKey "LegalCopyright" "Copyright GoyMusic contributors"
VIAddVersionKey "FileDescription" "${PRODUCT_NAME} Installer"
SetCompressor /SOLID lzma
AllowSkipFiles off
ShowInstDetails show
ShowUninstDetails show

Page directory
Page instfiles
UninstPage uninstConfirm
UninstPage instfiles

Var PathToCheck
Var CanonicalPath
Var AncestorPath
Var ParentPath
Var PathExists
Var PathIsDirectory
Var RootExists
Var RegisteredPath
Var RegisteredAppId
Var RegisteredMarker
Var FindData
Var FindError

; Generate closed compile-time install and uninstall lists from the staged tree.
; No writable runtime manifest can redirect deletion or overwrite. Staging links
; and the uninstaller's reserved name are rejected.
!tempfile PAYLOAD_INSTALL
!tempfile PAYLOAD_UNINSTALL
; MakeNSIS has already changed cwd to this script's directory, including when
; the .nsi argument was relative. A bare helper name works for both path forms.
!execute '"${PYTHON}" "nsis_payload.py" "${STAGED_DIR}" "${PAYLOAD_INSTALL}" "${PAYLOAD_UNINSTALL}"' = 0

; NSIS generates installer and uninstaller code separately. These functions
; canonicalize the actual root, reject reparse points and unexpected Win32
; errors, and validate Native ownership without adopting a registry path.
!macro SAFETY_FUNCTIONS PREFIX
Function ${PREFIX}CanonicalizePath
  StrCmp $PathToCheck "" CanonicalizeFailed
  System::Call 'kernel32::GetFullPathNameW(w "$PathToCheck", i ${NSIS_MAX_STRLEN}, w .r0, i 0) i .r1 ?e'
  Pop $2
  IntCmp $1 0 CanonicalizeFailed
  IntCmp $1 ${NSIS_MAX_STRLEN} CanonicalizeFailed 0 CanonicalizeFailed
  StrCpy $CanonicalPath $0
  Goto CanonicalizeDone
CanonicalizeFailed:
  MessageBox MB_OK|MB_ICONSTOP "The GoyMusic Native path could not be canonicalized safely."
  Abort
CanonicalizeDone:
FunctionEnd

Function ${PREFIX}RejectNoReparsePoint
  StrCpy $PathExists 0
  StrCpy $PathIsDirectory 0
  System::Call 'kernel32::GetFileAttributesW(w "$PathToCheck") i .r0 ?e'
  Pop $1
  StrCmp $0 "error" AttributeFailed
  IntCmp $0 -1 AttributeMissing
  StrCpy $PathExists 1
  IntOp $2 $0 & 0x10
  IntCmp $2 0 AttributeNotDirectory
  StrCpy $PathIsDirectory 1
AttributeNotDirectory:
  IntOp $2 $0 & 0x400
  IntCmp $2 0 AttributeDone
  Goto AttributeFailed
AttributeMissing:
  IntCmp $1 2 AttributeDone
  IntCmp $1 3 AttributeDone
AttributeFailed:
  MessageBox MB_OK|MB_ICONSTOP "The GoyMusic Native path contains a link or junction, or its attributes could not be read safely."
  Abort
AttributeDone:
FunctionEnd

Function ${PREFIX}ValidateRoot
  StrCpy $PathToCheck $INSTDIR
  Call ${PREFIX}CanonicalizePath
  StrCpy $INSTDIR $CanonicalPath
  StrCpy $AncestorPath $CanonicalPath
  StrCpy $PathToCheck $AncestorPath
  Call ${PREFIX}RejectNoReparsePoint
  StrCpy $RootExists $PathExists
  StrCmp $PathExists 0 RootAncestorLoop
  StrCmp $PathIsDirectory 1 RootAncestorLoop
  MessageBox MB_OK|MB_ICONSTOP "The GoyMusic Native installation root is not a directory."
  Abort
RootAncestorLoop:
  ${GetParent} "$AncestorPath" $ParentPath
  StrCmp $ParentPath "" RootAncestorsDone
  StrCmp $ParentPath $AncestorPath RootAncestorsDone
  StrCpy $AncestorPath $ParentPath
  StrCpy $PathToCheck $AncestorPath
  Call ${PREFIX}RejectNoReparsePoint
  Goto RootAncestorLoop
RootAncestorsDone:
FunctionEnd

Function ${PREFIX}ValidateRegisteredNative
  Call ${PREFIX}ValidateRoot
  ClearErrors
  ReadRegStr $RegisteredPath HKCU "${UNINSTALL_KEY}" "InstallLocation"
  IfErrors RegisteredNativeInvalid
  ClearErrors
  ReadRegStr $RegisteredAppId HKCU "${UNINSTALL_KEY}" "AppId"
  IfErrors RegisteredNativeInvalid
  ClearErrors
  ReadRegStr $RegisteredMarker HKCU "${UNINSTALL_KEY}" "InstallMarker"
  IfErrors RegisteredNativeInvalid
  StrCpy $PathToCheck $RegisteredPath
  Call ${PREFIX}CanonicalizePath
  StrCmp $CanonicalPath $INSTDIR 0 RegisteredNativeInvalid
  StrCmp $RegisteredAppId "${APP_ID}" 0 RegisteredNativeInvalid
  StrCmp $RegisteredMarker "${INSTALL_MARKER}" 0 RegisteredNativeInvalid
  IfFileExists "$INSTDIR\goymusic-native.exe" 0 RegisteredNativeInvalid
  IfFileExists "$INSTDIR\${UNINSTALLER_FILE}" RegisteredNativeValid
RegisteredNativeInvalid:
  MessageBox MB_OK|MB_ICONSTOP "The actual directory does not exactly match the registered GoyMusic Native installation and its ownership marker."
  Abort
RegisteredNativeValid:
FunctionEnd
!macroend

!insertmacro SAFETY_FUNCTIONS ""
!insertmacro SAFETY_FUNCTIONS "un."

Function RequireEmptyRoot
  StrCmp $RootExists 0 EmptyRootDone
  System::Alloc 592
  Pop $FindData
  System::Call 'kernel32::FindFirstFileW(w "$INSTDIR\*", p $FindData) p .r0 ?e'
  Pop $FindError
  IntCmp $0 -1 EmptyRootNoEntries
  IntCmp $0 0 EmptyRootQueryFailed
  System::Call 'kernel32::FindClose(p $0)'
  System::Free $FindData
  MessageBox MB_OK|MB_ICONSTOP "The first GoyMusic Native installation requires a missing or empty directory."
  Abort
EmptyRootNoEntries:
  IntCmp $FindError 2 EmptyRootConfirmed
  IntCmp $FindError 18 EmptyRootConfirmed
EmptyRootQueryFailed:
  System::Free $FindData
  MessageBox MB_OK|MB_ICONSTOP "The selected directory could not be checked safely. Installation was stopped."
  Abort
EmptyRootConfirmed:
  System::Free $FindData
EmptyRootDone:
FunctionEnd

Function ValidateFirstNativeInstall
  ; An orphan Native marker is not a first install and must fail closed.
  ClearErrors
  ReadRegStr $RegisteredAppId HKCU "${UNINSTALL_KEY}" "AppId"
  IfErrors FirstNativeNoAppId
  Goto FirstNativeInvalid
FirstNativeNoAppId:
  ClearErrors
  ReadRegStr $RegisteredMarker HKCU "${UNINSTALL_KEY}" "InstallMarker"
  IfErrors FirstNativeUnregistered
  Goto FirstNativeInvalid
FirstNativeUnregistered:
  Call ValidateRoot
  Call RequireEmptyRoot
  Goto FirstNativeDone
FirstNativeInvalid:
  MessageBox MB_OK|MB_ICONSTOP "The Native registration is incomplete. The selected directory was not changed."
  Abort
FirstNativeDone:
FunctionEnd

Section "GoyMusic Native" SEC_MAIN
  ClearErrors
  ReadRegStr $RegisteredPath HKCU "${UNINSTALL_KEY}" "InstallLocation"
  IfErrors FirstNativeInstall
  Call ValidateRegisteredNative
  Goto NativeRootValidated
FirstNativeInstall:
  Call ValidateFirstNativeInstall
NativeRootValidated:
  SetOverwrite on
  SetOutPath "$INSTDIR"

  ; File and directory operations below come only from the closed staged list.
  ; Unlisted files, including profiles and other applications, are preserved.
!include /CHARSET=UTF8 "${PAYLOAD_INSTALL}"

  SetOutPath "$INSTDIR"
  StrCpy $PathToCheck "$INSTDIR\${UNINSTALLER_FILE}"
  Call RejectNoReparsePoint
  ClearErrors
  WriteUninstaller "$INSTDIR\${UNINSTALLER_FILE}"
  IfErrors InstallFailed

  WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayName" "${PRODUCT_NAME}"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayVersion" "${VERSION}"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "Publisher" "GoyMusic"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayIcon" "$INSTDIR\goymusic-native.exe,0"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "InstallLocation" "$INSTDIR"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "UninstallString" '"$INSTDIR\${UNINSTALLER_FILE}"'
  WriteRegStr HKCU "${UNINSTALL_KEY}" "QuietUninstallString" '"$INSTDIR\${UNINSTALLER_FILE}" /S'
  WriteRegStr HKCU "${UNINSTALL_KEY}" "AppId" "${APP_ID}"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "InstallMarker" "${INSTALL_MARKER}"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "AppUserModelId" "${AUMID}"
  WriteRegDWORD HKCU "${UNINSTALL_KEY}" "NoModify" 1
  WriteRegDWORD HKCU "${UNINSTALL_KEY}" "NoRepair" 1
  Goto InstallDone

InstallFailed:
  MessageBox MB_OK|MB_ICONSTOP "Could not create the GoyMusic Native uninstaller. The installation was not completed."
  Abort
InstallDone:
SectionEnd

Section "Uninstall"
  ; $INSTDIR remains the launched uninstaller's directory; the registry is used
  ; only to prove registration and exact path ownership, never to choose a root.
  Call un.ValidateRegisteredNative

  ; The generated include first rejects every junction, then deletes only the
  ; closed payload list. RMDir is nonrecursive, so foreign content stays in place.
!include /CHARSET=UTF8 "${PAYLOAD_UNINSTALL}"
  DeleteRegKey HKCU "${UNINSTALL_KEY}"
  Delete "$INSTDIR\${UNINSTALLER_FILE}"
  RMDir "$INSTDIR"
SectionEnd

!delfile "${PAYLOAD_INSTALL}"
!delfile "${PAYLOAD_UNINSTALL}"
!undef PAYLOAD_INSTALL
!undef PAYLOAD_UNINSTALL
