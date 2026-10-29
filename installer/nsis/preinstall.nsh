; Extra NSIS logic included through `nsis.preinstall-section` in Cargo.toml, so it runs before the
; files are installed:
;   1. DowngradeGuard: a Setup older than the installed version stops (silent and passive runs
;      too, where cargo-packager's own downgrade check does not run).
;   2. VcRuntimeX86: the pinned Microsoft Visual C++ x86 runtime for the GAME (Launcher.exe is
;      x86_64 with a static CRT and needs no runtime). The launcher install always continues,
;      whatever happens in this step.
;
; Compile-time inputs (installer/package.ps1 sets them after verifying the pin):
;   GO_VC_REDIST_X86    full path of the verified VC_redist.x86.exe (embedded, extracted only if needed)
;   GO_VC_REDIST_MAJOR / _MINOR / _BLD   the pin's file version parts (14.51.36247 -> 14, 51, 36247)
; Test hooks (installer/test/): GO_VC_KEY overrides the registry key, GO_VC_VERB the ShellExecute
; verb ("runas" in production so that Windows asks for administrator permission once).

!ifndef GO_VC_KEY
  !define GO_VC_KEY "SOFTWARE\Microsoft\VisualStudio\14.0\VC\Runtimes\X86"
!endif
!ifndef GO_VC_VERB
  !define GO_VC_VERB "runas"
!endif
!define VC_PIN_MAJOR "$%GO_VC_REDIST_MAJOR%"
!define VC_PIN_MINOR "$%GO_VC_REDIST_MINOR%"
!define VC_PIN_BLD "$%GO_VC_REDIST_BLD%"

Var InstalledVersion

LangString Downgrade ${LANG_ENGLISH} "A newer version of Generals Online ($InstalledVersion) is already installed. This Setup (${VERSION}) will not replace it. Uninstall the installed version first if you really want the older one."
LangString Downgrade ${LANG_GERMAN} "Eine neuere Version von Generals Online ($InstalledVersion) ist bereits installiert. Dieses Setup (${VERSION}) ersetzt sie nicht. Deinstalliere die installierte Version zuerst, wenn du die ältere wirklich möchtest."

; Refuses to replace a newer installation (the Setup's `allow-downgrades = false`). In the graphical
; wizard the user may choose "Uninstall before installing" on the reinstall page, which removes the
; registration, so nothing is left to compare here.
Section "DowngradeGuard"
!if "${ALLOWDOWNGRADES}" == "false"
  ReadRegStr $InstalledVersion SHCTX "${UNINSTKEY}" "DisplayVersion"
  ${If} $InstalledVersion != ""
    nsis_tauri_utils::SemverCompare "${VERSION}" "$InstalledVersion"
    Pop $0
    ${If} $0 = -1
      DetailPrint "$(Downgrade)"
      ${If} $PassiveMode != 1
        MessageBox MB_OK|MB_ICONSTOP "$(Downgrade)" /SD IDOK
      ${EndIf}
      SetErrorLevel 1
      Abort
    ${EndIf}
  ${EndIf}
!endif
SectionEnd

Var VcPresent
Var VcExit
; present | installed | restart | declined | failed -- the outcome, for logs and tests.
Var VcOutcome

LangString VcInstalling ${LANG_ENGLISH} "Installing the Microsoft Visual C++ runtime (Windows asks for permission)..."
LangString VcInstalling ${LANG_GERMAN} "Microsoft Visual C++ Runtime wird installiert (Windows fragt nach der Berechtigung)..."
LangString VcNeeded ${LANG_ENGLISH} "Generals Online needs the Microsoft Visual C++ runtime (x86) for the game. Setup will now install it; Windows asks for administrator permission for this step only."
LangString VcNeeded ${LANG_GERMAN} "Generals Online benötigt für das Spiel die Microsoft Visual C++ Runtime (x86). Setup installiert sie jetzt; Windows fragt nur für diesen Schritt nach Administratorrechten."
LangString VcRestart ${LANG_ENGLISH} "The Microsoft Visual C++ runtime was installed. Restart Windows before you play."
LangString VcRestart ${LANG_GERMAN} "Die Microsoft Visual C++ Runtime wurde installiert. Starte Windows neu, bevor du spielst."
LangString VcDeclined ${LANG_ENGLISH} "The Microsoft Visual C++ runtime was not installed. The launcher is installed, but the game needs this runtime: run Setup again and allow the permission prompt."
LangString VcDeclined ${LANG_GERMAN} "Die Microsoft Visual C++ Runtime wurde nicht installiert. Der Launcher ist installiert, aber das Spiel benötigt diese Runtime: Starte Setup erneut und erlaube die Berechtigungsabfrage."
LangString VcFailed ${LANG_ENGLISH} "The Microsoft Visual C++ runtime setup failed (code $VcExit). The launcher is installed, but the game needs this runtime."
LangString VcFailed ${LANG_GERMAN} "Die Installation der Microsoft Visual C++ Runtime ist fehlgeschlagen (Code $VcExit). Der Launcher ist installiert, aber das Spiel benötigt diese Runtime."

; Logs a message and shows it in a message box (not in silent or passive mode, where it is implied).
!macro VcNote KEY ICON
  DetailPrint "$(${KEY})"
  ${If} $PassiveMode != 1
    MessageBox MB_OK|${ICON} "$(${KEY})" /SD IDOK
  ${EndIf}
!macroend

; Sets $VcPresent to 1 when Installed=1 and Major.Minor.Bld >= the pin in the current registry view.
!macro VcCheckView
  ClearErrors
  ReadRegDWORD $1 HKLM "${GO_VC_KEY}" "Installed"
  ${IfNot} ${Errors}
  ${AndIf} $1 = 1
    ReadRegDWORD $2 HKLM "${GO_VC_KEY}" "Major"
    ReadRegDWORD $3 HKLM "${GO_VC_KEY}" "Minor"
    ReadRegDWORD $4 HKLM "${GO_VC_KEY}" "Bld"
    ${IfNot} ${Errors}
      ${If} $2 > ${VC_PIN_MAJOR}
        StrCpy $VcPresent 1
      ${ElseIf} $2 = ${VC_PIN_MAJOR}
        ${If} $3 > ${VC_PIN_MINOR}
          StrCpy $VcPresent 1
        ${ElseIf} $3 = ${VC_PIN_MINOR}
          ${If} $4 >= ${VC_PIN_BLD}
            StrCpy $VcPresent 1
          ${EndIf}
        ${EndIf}
      ${EndIf}
    ${EndIf}
  ${EndIf}
!macroend

Section "VcRuntimeX86"
  StrCpy $VcPresent 0
  StrCpy $VcOutcome "present"
  StrCpy $VcExit 0

  ; The x86 runtime registers in the 32-bit view; the 64-bit view is checked too. A newer runtime
  ; counts as present, so it is never downgraded.
  SetRegView 32
  !insertmacro VcCheckView
  ${If} $VcPresent = 0
  ${AndIf} ${RunningX64}
    SetRegView 64
    !insertmacro VcCheckView
  ${EndIf}
  ; Back to the view the template selected for this installer's architecture.
  !if "${ARCH}" == "x86"
    SetRegView 32
  !else
    ${If} ${RunningX64}
      SetRegView 64
    ${EndIf}
  !endif

  ${If} $VcPresent = 1
    DetailPrint "VC++ x86 runtime present (>= ${VC_PIN_MAJOR}.${VC_PIN_MINOR}.${VC_PIN_BLD}); skipping it."
    Goto vc_done
  ${EndIf}

  DetailPrint "VC++ x86 runtime missing or older than ${VC_PIN_MAJOR}.${VC_PIN_MINOR}.${VC_PIN_BLD}; installing it."
  !insertmacro VcNote VcNeeded MB_ICONINFORMATION
  InitPluginsDir
  File "/oname=$PLUGINSDIR\VC_redist.x86.exe" "$%GO_VC_REDIST_X86%"

  ; VC_redist.x86.exe is a Burn bundle (manifest: asInvoker) that elevates itself. Starting it
  ; through ShellExecuteEx with the "runas" verb makes the single permission prompt deterministic
  ; and lets us read its exit code (NSIS's ExecShellWait cannot).
  ; SHELLEXECUTEINFOW (32-bit layout, 60 bytes): cbSize, fMask (NOCLOSEPROCESS|NOASYNC), hwnd,
  ; lpVerb, lpFile, lpParameters, lpDirectory, nShow (SW_HIDE), six unused fields, hProcess.
  DetailPrint "$(VcInstalling)"
  System::Call '*(i 60, i 0x140, i 0, w "${GO_VC_VERB}", w "$PLUGINSDIR\VC_redist.x86.exe", w "/install /quiet /norestart", i 0, i 0, i 0, i 0, i 0, i 0, i 0, i 0, i 0) i .r1'
  System::Call 'shell32::ShellExecuteExW(i r1) i .r2 ?e'
  Pop $3
  ${If} $2 = 0
    ; Not started. 1223 = the permission prompt was declined.
    StrCpy $VcExit $3
    DetailPrint "VC++ runtime setup was not started (error $VcExit)."
    ${If} $VcExit = 1223
      StrCpy $VcOutcome "declined"
      !insertmacro VcNote VcDeclined MB_ICONEXCLAMATION
    ${Else}
      StrCpy $VcOutcome "failed"
      !insertmacro VcNote VcFailed MB_ICONEXCLAMATION
    ${EndIf}
    System::Free $1
    Goto vc_done
  ${EndIf}

  System::Call '*$1(i,i,i,i,i,i,i,i,i,i,i,i,i,i,i .r4)'
  System::Free $1
  ; Wait for the runtime setup in short slices so that the window stays responsive.
  vc_wait:
    System::Call 'kernel32::WaitForSingleObject(i r4, i 200) i .r5'
    ${If} $5 = 258 ; WAIT_TIMEOUT
      Goto vc_wait
    ${EndIf}
  System::Call 'kernel32::GetExitCodeProcess(i r4, *i .r6)'
  System::Call 'kernel32::CloseHandle(i r4)'
  StrCpy $VcExit $6
  DetailPrint "VC++ runtime setup exit code $VcExit."

  ${If} $VcExit = 0
  ${OrIf} $VcExit = 1638 ; installed, or a newer version is already present
    StrCpy $VcOutcome "installed"
  ${ElseIf} $VcExit = 3010
  ${OrIf} $VcExit = 1641
    StrCpy $VcOutcome "restart"
    !insertmacro VcNote VcRestart MB_ICONINFORMATION
  ${ElseIf} $VcExit = 1602
  ${OrIf} $VcExit = 1223
    StrCpy $VcOutcome "declined"
    !insertmacro VcNote VcDeclined MB_ICONEXCLAMATION
  ${Else}
    StrCpy $VcOutcome "failed"
    !insertmacro VcNote VcFailed MB_ICONEXCLAMATION
  ${EndIf}
  vc_done:
SectionEnd
