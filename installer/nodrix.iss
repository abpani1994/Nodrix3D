; Inno Setup script for the Nodrix Windows installer.
; Build it with installer\build.ps1, which builds the app first and passes
; the version in. Output: installer\Output\Nodrix-Setup-<version>.exe

#ifndef AppVersion
  #define AppVersion "0.1.0"
#endif
#define AppName "Nodrix"
#define AppExe "nodrix.exe"
#define Root ".."
; Never change it: Windows uses it to recognise upgrades and uninstalls.
#define AppIdGuid "{{6B1F2E0A-4C7D-4E5B-9A39-1D2C8E7F4A60}"

[Setup]
AppId={#AppIdGuid}
AppName={#AppName}
AppVersion={#AppVersion}
AppVerName={#AppName} {#AppVersion}
AppPublisher={#AppName}
DefaultDirName={autopf}\{#AppName}
DefaultGroupName={#AppName}
DisableProgramGroupPage=yes
; Installs for the current user without admin rights; the wizard offers
; "install for all users" (which asks for admin) as an option.
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0
OutputDir=Output
OutputBaseFilename={#AppName}-Setup-{#AppVersion}
SetupIconFile={#Root}\apps\nodrix-desktop\assets\nodrix.ico
UninstallDisplayIcon={app}\{#AppExe}
UninstallDisplayName={#AppName}
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern
ChangesAssociations=yes
; The "add to PATH" task edits the user's Path variable.
ChangesEnvironment=yes
CloseApplications=yes

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked
Name: "assoc"; Description: "Open .nodrix project files with {#AppName}"; GroupDescription: "File types:"
Name: "addtopath"; Description: "Add nodrix-cli to PATH (for terminals, scripts and AI agents)"; GroupDescription: "Command line:"

[Files]
Source: "{#Root}\target\release\{#AppExe}"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#Root}\target\release\nodrix-cli.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "THIRD-PARTY-LICENSES.txt"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#Root}\LICENSE-MIT"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#Root}\LICENSE-APACHE"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\{#AppName}"; Filename: "{app}\{#AppExe}"
Name: "{autodesktop}\{#AppName}"; Filename: "{app}\{#AppExe}"; Tasks: desktopicon

[Registry]
; .nodrix files open in Nodrix. HKA = per-user or machine,
; matching how it was installed; removed again on uninstall.
Root: HKA; Subkey: "Software\Classes\.nodrix"; ValueType: string; ValueName: ""; ValueData: "Nodrix.Project"; Flags: uninsdeletevalue; Tasks: assoc
Root: HKA; Subkey: "Software\Classes\.nodrix\OpenWithProgids"; ValueType: string; ValueName: "Nodrix.Project"; ValueData: ""; Flags: uninsdeletevalue; Tasks: assoc
Root: HKA; Subkey: "Software\Classes\Nodrix.Project"; ValueType: string; ValueName: ""; ValueData: "Nodrix project"; Flags: uninsdeletekey; Tasks: assoc
Root: HKA; Subkey: "Software\Classes\Nodrix.Project\DefaultIcon"; ValueType: string; ValueName: ""; ValueData: "{app}\{#AppExe},0"; Tasks: assoc
Root: HKA; Subkey: "Software\Classes\Nodrix.Project\shell\open\command"; ValueType: string; ValueName: ""; ValueData: """{app}\{#AppExe}"" ""%1"""; Tasks: assoc
Root: HKA; Subkey: "Software\Classes\Applications\{#AppExe}\SupportedTypes"; ValueType: string; ValueName: ".nodrix"; ValueData: ""; Flags: uninsdeletekey
; The user's Path gets the install folder once; the uninstaller removes it (see [Code]).
Root: HKCU; Subkey: "Environment"; ValueType: expandsz; ValueName: "Path"; ValueData: "{olddata};{app}"; Check: NeedsAddPath(ExpandConstant('{app}')); Tasks: addtopath

[Run]
Filename: "{app}\{#AppExe}"; Description: "{cm:LaunchProgram,{#AppName}}"; Flags: nowait postinstall skipifsilent

[UninstallRun]
; Disconnect Claude Code and Codex (the "MCP ON/OFF" switch), so they don't
; keep pointing at a program that is about to be removed.
Filename: "{app}\nodrix-cli.exe"; Parameters: "agents off"; Flags: runhidden waituntilterminated; RunOnceId: "AgentsOff"

[Code]
{ True when Dir is not already one of the entries of the user's Path. }
function NeedsAddPath(Dir: string): Boolean;
var
  Paths: string;
begin
  if not RegQueryStringValue(HKEY_CURRENT_USER, 'Environment', 'Path', Paths) then
  begin
    Result := True;
    exit;
  end;
  Result := Pos(';' + Uppercase(Dir) + ';', ';' + Uppercase(Paths) + ';') = 0;
end;

{ Remove Dir from the user's Path, leaving every other entry untouched. }
procedure RemovePath(Dir: string);
var
  Paths: string;
  P: Integer;
begin
  if not RegQueryStringValue(HKEY_CURRENT_USER, 'Environment', 'Path', Paths) then
    exit;
  P := Pos(';' + Uppercase(Dir) + ';', ';' + Uppercase(Paths) + ';');
  if P = 0 then
    exit;
  if P = 1 then
    Delete(Paths, 1, Length(Dir) + 1)
  else
    Delete(Paths, P - 1, Length(Dir) + 1);
  RegWriteExpandStringValue(HKEY_CURRENT_USER, 'Environment', 'Path', Paths);
end;

{ ---- Downgrade check ------------------------------------------------------
  An installer older than the installed Nodrix refuses to run, so an old
  download can't silently replace a newer version. Run it with
  /ALLOWDOWNGRADE to do it on purpose. Same or newer versions install
  normally (update or repair). }

const
  UninstallKey = 'Software\Microsoft\Windows\CurrentVersion\Uninstall\{#StringChange(AppIdGuid, "{{", "{")}_is1';

{ The version of an installed Nodrix (per-user or for all users). }
function InstalledVersion(var Version: String): Boolean;
begin
  Result := RegQueryStringValue(HKEY_CURRENT_USER, UninstallKey, 'DisplayVersion', Version)
    or RegQueryStringValue(HKEY_LOCAL_MACHINE_64, UninstallKey, 'DisplayVersion', Version)
    or RegQueryStringValue(HKEY_LOCAL_MACHINE_32, UninstallKey, 'DisplayVersion', Version);
end;

{ Take the next number off a version string such as "0.12.3-beta":
  digits up to the next dot; anything after "-" or "+" is ignored. }
function NextVersionPart(var S: String): Integer;
var
  I: Integer;
  Part: String;
begin
  I := Pos('.', S);
  if I = 0 then
  begin
    Part := S;
    S := '';
  end
  else
  begin
    Part := Copy(S, 1, I - 1);
    Delete(S, 1, I);
  end;
  I := Pos('-', Part);
  if I > 0 then Part := Copy(Part, 1, I - 1);
  I := Pos('+', Part);
  if I > 0 then Part := Copy(Part, 1, I - 1);
  Result := StrToIntDef(Trim(Part), 0);
end;

{ < 0 when A is older than B, 0 when equal, > 0 when newer. }
function CompareVersions(A, B: String): Integer;
var
  I, X, Y: Integer;
begin
  Result := 0;
  for I := 1 to 4 do
  begin
    X := NextVersionPart(A);
    Y := NextVersionPart(B);
    if X <> Y then
    begin
      Result := X - Y;
      exit;
    end;
  end;
end;

function AllowDowngrade(): Boolean;
var
  I: Integer;
begin
  Result := False;
  for I := 1 to ParamCount do
    if CompareText(ParamStr(I), '/ALLOWDOWNGRADE') = 0 then
      Result := True;
end;

function InitializeSetup(): Boolean;
var
  Installed: String;
begin
  Result := True;
  if AllowDowngrade() or not InstalledVersion(Installed) then
    exit;
  if CompareVersions(Installed, '{#AppVersion}') > 0 then
  begin
    SuppressibleMsgBox(
      '{#AppName} ' + Installed + ' is already installed, which is newer than this installer ({#AppVersion}).' + #13#10#13#10 +
      'Click OK to close this installer and keep your newer version. To go back to {#AppVersion} anyway, ' +
      'uninstall {#AppName} first (Settings > Apps), then run this installer again.',
      mbError, MB_OK, IDOK);
    Result := False;
  end;
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
begin
  if CurUninstallStep = usPostUninstall then
    RemovePath(ExpandConstant('{app}'));
end;
