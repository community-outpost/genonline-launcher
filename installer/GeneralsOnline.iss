; Generals Online launcher installer (Inno Setup 6.6 or newer).
;
; Build it with build-installer.ps1, which compiles the launcher, fetches and verifies the pinned
; VC++ x86 runtime and passes the defines below. See README.md in this folder.
;
; Per-user install without administrator rights into %LOCALAPPDATA%\Programs\GeneralsOnline.
; Only the VC++ runtime step asks Windows for permission, and only when the runtime is missing.
;
; Command-line parameters in addition to Inno Setup's own:
;   /RELAUNCH[=1]     start the launcher when a silent install finishes (the self-update)
;   /DATADIR="dir"    pass --data-dir "dir" to that relaunch (sandbox sessions only)
;   /ALLOWDOWNGRADE   allow installing over a newer version
;   /NOICONS          no Start menu shortcut (use /TASKS="" for no desktop shortcut)

; ---- Defines (build-installer.ps1 passes all of them) ----------------------------------------
#ifndef SourceDir
  #define SourceDir "..\target\release"
#endif
#define SourceExe SourceDir + "\Launcher.exe"
#ifndef AppVersion
  #define AppVersion GetVersionNumbersString(SourceExe)
#endif
#ifndef OutputDir
  #define OutputDir "..\artifacts\installer"
#endif
; The verified, pinned VC_redist.x86.exe (Get-PinnedVCRuntime.ps1 / build-installer.ps1).
#ifndef VcRedist
  #error VcRedist must name the verified VC_redist.x86.exe (run build-installer.ps1)
#endif
#ifndef VcMajor
  #error VcMajor, VcMinor and VcBuild must come from vc-redist-x86.pin.json
#endif
; Architectures of the built Launcher.exe: x64compatible for an x86_64 build, x86compatible for
; an i686 build (build-installer.ps1 reads the PE machine type).
#ifndef ArchAllowed
  #define ArchAllowed "x64compatible"
#endif
; Optional folder with app-local VC++ x64 runtime DLLs for an x86_64 Launcher.exe.
#ifndef AppLocalCrt
  #define AppLocalCrt ""
#endif

; The AppId never changes: it identifies the installation for upgrades and uninstall.
#define AppId "{D35CAFB8-03DC-40C7-8B06-7E946C2D140A}"
#define AppName "Generals Online"
#define AppExe "Launcher.exe"
#define AppUrl "https://www.playgenerals.online"

[Setup]
AppId={{#AppId}
AppName={#AppName}
AppVersion={#AppVersion}
AppVerName={#AppName} {#AppVersion}
AppPublisher=Generals Online
AppPublisherURL={#AppUrl}
AppSupportURL={#AppUrl}
AppUpdatesURL={#AppUrl}
AppCopyright=Generals Online
VersionInfoVersion={#AppVersion}
VersionInfoProductName={#AppName}
VersionInfoDescription={#AppName} Setup
DefaultDirName={localappdata}\Programs\GeneralsOnline
DisableDirPage=yes
DisableProgramGroupPage=yes
DisableReadyPage=no
DisableWelcomePage=yes
PrivilegesRequired=lowest
ArchitecturesAllowed={#ArchAllowed}
#if ArchAllowed == "x64compatible"
ArchitecturesInstallIn64BitMode=x64compatible
#endif
MinVersion=10.0
WizardStyle=modern dark
SetupIconFile=generals-online.ico
UninstallDisplayIcon={app}\{#AppExe}
UninstallDisplayName={#AppName}
CloseApplications=force
RestartApplications=no
OutputDir={#OutputDir}
OutputBaseFilename=GeneralsOnlineSetup-{#AppVersion}
Compression=lzma2/max
SolidCompression=yes
ShowLanguageDialog=auto
SetupLogging=yes

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"
Name: "german"; MessagesFile: "compiler:Languages\German.isl"

[CustomMessages]
english.VcInstalling=Installing the Microsoft Visual C++ runtime (Windows asks for permission)...
german.VcInstalling=Microsoft Visual C++ Runtime wird installiert (Windows fragt nach der Berechtigung)...
english.VcNeeded=Generals Online needs the Microsoft Visual C++ runtime (x86) for the game. Setup will now install it; Windows asks for administrator permission for this step only.
german.VcNeeded=Generals Online benötigt für das Spiel die Microsoft Visual C++ Runtime (x86). Setup installiert sie jetzt; Windows fragt nur für diesen Schritt nach Administratorrechten.
english.VcRestart=The Microsoft Visual C++ runtime was installed. Restart Windows before you play.
german.VcRestart=Die Microsoft Visual C++ Runtime wurde installiert. Starte Windows neu, bevor du spielst.
english.VcDeclined=The Microsoft Visual C++ runtime was not installed. The launcher is installed, but the game needs this runtime: run Setup again and allow the permission prompt.
german.VcDeclined=Die Microsoft Visual C++ Runtime wurde nicht installiert. Der Launcher ist installiert, aber das Spiel benötigt diese Runtime: Starte Setup erneut und erlaube die Berechtigungsabfrage.
english.VcFailed=The Microsoft Visual C++ runtime setup failed (code %1). The launcher is installed, but the game needs this runtime.
german.VcFailed=Die Installation der Microsoft Visual C++ Runtime ist fehlgeschlagen (Code %1). Der Launcher ist installiert, aber das Spiel benötigt diese Runtime.
english.Downgrade=A newer version of Generals Online (%1) is already installed. Setup %2 will not replace it.
german.Downgrade=Eine neuere Version von Generals Online (%1) ist bereits installiert. Setup %2 ersetzt sie nicht.
english.RemoveData=Also remove the launcher's logs and caches (%1)?%n%nYour game folder, settings and replays in Documents are never removed.
german.RemoveData=Auch die Protokolle und Zwischenspeicher des Launchers entfernen (%1)?%n%nDein Spielordner, deine Einstellungen und Wiederholungen in Dokumente werden nie entfernt.

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"

[Files]
Source: "{#SourceExe}"; DestDir: "{app}"; DestName: "{#AppExe}"; Flags: ignoreversion
#if AppLocalCrt != ""
Source: "{#AppLocalCrt}\*.dll"; DestDir: "{app}"; Flags: ignoreversion
#endif
; Extracted into {tmp} by the [Code] below only when the runtime is missing.
Source: "{#VcRedist}"; DestDir: "{tmp}"; Flags: dontcopy

[Icons]
Name: "{autoprograms}\{#AppName}"; Filename: "{app}\{#AppExe}"; Check: not NoIconsRequested
Name: "{autodesktop}\{#AppName}"; Filename: "{app}\{#AppExe}"; Tasks: desktopicon

[Run]
Filename: "{app}\{#AppExe}"; Description: "{cm:LaunchProgram,{#AppName}}"; Flags: nowait postinstall skipifsilent
; The self-update: a silent upgrade restarts the launcher (with the same --data-dir sandbox).
Filename: "{app}\{#AppExe}"; Parameters: "{code:RelaunchParameters}"; Flags: nowait; Check: RelaunchRequested

[UninstallDelete]
Type: dirifempty; Name: "{app}"

[Code]
const
  VcKey = 'SOFTWARE\Microsoft\VisualStudio\14.0\VC\Runtimes\X86';
  VcMajor = {#VcMajor};
  VcMinor = {#VcMinor};
  VcBuild = {#VcBuild};
  UninstallKey = 'Software\Microsoft\Windows\CurrentVersion\Uninstall\{#AppId}_is1';
  INVALID_FILE_ATTRIBUTES = $FFFFFFFF;

function GetFileAttributes(lpFileName: String): Cardinal;
  external 'GetFileAttributesW@kernel32.dll stdcall';

// True for /NAME, /NAME=1 or /NAME=true (case-insensitive).
function SwitchGiven(const Name: String): Boolean;
var
  I: Integer;
  Arg: String;
begin
  Result := False;
  for I := 1 to ParamCount do
  begin
    Arg := Lowercase(ParamStr(I));
    if (Arg = '/' + Lowercase(Name)) or (Arg = '/' + Lowercase(Name) + '=1')
      or (Arg = '/' + Lowercase(Name) + '=true') then
    begin
      Result := True;
      Exit;
    end;
  end;
end;

function NoIconsRequested: Boolean;
begin
  Result := SwitchGiven('NOICONS');
end;

function RelaunchRequested: Boolean;
begin
  Result := WizardSilent and SwitchGiven('RELAUNCH');
end;

function RelaunchParameters(Param: String): String;
var
  DataDir: String;
begin
  Result := '';
  DataDir := ExpandConstant('{param:DATADIR|}');
  if (DataDir <> '') and (Pos('"', DataDir) = 0) then
    Result := '--data-dir "' + DataDir + '"';
end;

// Installed=1 and Major.Minor.Bld >= the pin in one registry view.
function VcRuntimeIn(RootKey: Integer): Boolean;
var
  Installed, Major, Minor, Bld: Cardinal;
begin
  Result := False;
  if not RegQueryDWordValue(RootKey, VcKey, 'Installed', Installed) or (Installed <> 1) then
    Exit;
  if not RegQueryDWordValue(RootKey, VcKey, 'Major', Major)
    or not RegQueryDWordValue(RootKey, VcKey, 'Minor', Minor)
    or not RegQueryDWordValue(RootKey, VcKey, 'Bld', Bld) then
    Exit;
  Result := (Major > VcMajor)
    or ((Major = VcMajor) and ((Minor > VcMinor) or ((Minor = VcMinor) and (Bld >= VcBuild))));
end;

// The x86 runtime registers in the 32-bit view; the 64-bit view is checked too. A newer runtime
// counts as present, so it is never downgraded.
function VcRuntimePresent: Boolean;
begin
  Result := VcRuntimeIn(HKLM32);
  if not Result and IsWin64 then
    Result := VcRuntimeIn(HKLM64);
end;

procedure InstallVcRuntime;
var
  ResultCode: Integer;
  Started: Boolean;
begin
  if VcRuntimePresent then
  begin
    Log('VC++ x86 runtime present (>= {#VcMajor}.{#VcMinor}.{#VcBuild}); skipping it.');
    Exit;
  end;
  Log('VC++ x86 runtime missing or older than {#VcMajor}.{#VcMinor}.{#VcBuild}; installing it.');
  if not WizardSilent then
    SuppressibleMsgBox(CustomMessage('VcNeeded'), mbInformation, MB_OK, IDOK);
  WizardForm.StatusLabel.Caption := CustomMessage('VcInstalling');
  ExtractTemporaryFile('VC_redist.x86.exe');
  Started := ShellExec('runas', ExpandConstant('{tmp}\VC_redist.x86.exe'),
    '/install /quiet /norestart', '', SW_HIDE, ewWaitUntilTerminated, ResultCode);
  if not Started then
  begin
    // ShellExec reports why it could not start: 1223 = the permission prompt was declined.
    Log(Format('VC++ runtime setup was not started (error %d).', [ResultCode]));
    if ResultCode = 1223 then
      SuppressibleMsgBox(CustomMessage('VcDeclined'), mbError, MB_OK, IDOK)
    else
      SuppressibleMsgBox(FmtMessage(CustomMessage('VcFailed'), [IntToStr(ResultCode)]), mbError, MB_OK, IDOK);
    Exit;
  end;
  Log(Format('VC++ runtime setup exit code %d.', [ResultCode]));
  case ResultCode of
    0, 1638: ; { installed, or a newer version is already present }
    3010, 1641: SuppressibleMsgBox(CustomMessage('VcRestart'), mbInformation, MB_OK, IDOK);
    1602, 1223: SuppressibleMsgBox(CustomMessage('VcDeclined'), mbError, MB_OK, IDOK);
  else
    SuppressibleMsgBox(FmtMessage(CustomMessage('VcFailed'), [IntToStr(ResultCode)]), mbError, MB_OK, IDOK);
  end;
end;

// Refuses to replace a newer installed version unless /ALLOWDOWNGRADE is given.
function InitializeSetup: Boolean;
var
  Installed: String;
  InstalledVersion, ThisVersion: Int64;
begin
  Result := True;
  if not RegQueryStringValue(HKCU, UninstallKey, 'DisplayVersion', Installed) then
    Exit;
  if not StrToVersion(Installed, InstalledVersion) or not StrToVersion('{#AppVersion}', ThisVersion) then
    Exit;
  if (ComparePackedVersion(InstalledVersion, ThisVersion) > 0) and not SwitchGiven('ALLOWDOWNGRADE') then
  begin
    Log(Format('Installed version %s is newer than %s; refusing the downgrade.', [Installed, '{#AppVersion}']));
    SuppressibleMsgBox(FmtMessage(CustomMessage('Downgrade'), [Installed, '{#AppVersion}']), mbError, MB_OK, IDOK);
    Result := False;
  end;
end;

procedure CurStepChanged(CurStep: TSetupStep);
begin
  if CurStep = ssInstall then
    InstallVcRuntime;
end;

// Uninstall removes only {app}. The launcher's own cache and logs are removed only when the user
// answers Yes (default No; a silent uninstall keeps them). The game folder and Documents are never
// touched.
procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var
  DataDir: String;
  Attributes: Cardinal;
begin
  if CurUninstallStep <> usPostUninstall then
    Exit;
  DataDir := ExpandConstant('{localappdata}\GeneralsOnline');
  Attributes := GetFileAttributes(DataDir);
  if (Attributes = INVALID_FILE_ATTRIBUTES) or ((Attributes and FILE_ATTRIBUTE_REPARSE_POINT) <> 0) then
    Exit;
  if SuppressibleMsgBox(FmtMessage(CustomMessage('RemoveData'), [DataDir]),
    mbConfirmation, MB_YESNO or MB_DEFBUTTON2, IDNO) = IDYES then
  begin
    Log('Removing ' + DataDir);
    DelTree(DataDir, True, True, True);
  end;
end;
