; Installs for the current person only, so it never asks for an administrator.
#ifndef Version
  #error Run scripts/package.ps1, which passes the version
#endif

[Setup]
AppId={{6F0B5C1B-0E0C-4C55-9C35-5B0D7A1E8B27}
AppName=Saycut
AppVersion={#Version}
AppPublisher=Saycut
DefaultDirName={localappdata}\Programs\Saycut
DisableProgramGroupPage=yes
DisableDirPage=yes
DisableReadyPage=yes
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0
ChangesEnvironment=yes
Compression=lzma2/ultra64
SolidCompression=yes
SetupIconFile=..\assets\saycut.ico
UninstallDisplayIcon={app}\saycut-app.exe
LicenseFile=..\licenses\Gemma-NOTICE.txt
WizardStyle=modern
OutputDir=..\dist
OutputBaseFilename=Saycut-{#Version}-setup

[Files]
Source: "..\dist\Saycut\*"; DestDir: "{app}"; Flags: recursesubdirs ignoreversion

[Icons]
Name: "{autoprograms}\Saycut"; Filename: "{app}\saycut-app.exe"

[Run]
Filename: "{app}\saycut-app.exe"; Description: "Open Saycut"; Flags: nowait postinstall skipifsilent

[Code]
const
  Settings = 'Environment';

{ The person's own PATH, as stored: anything like %USERPROFILE% in it stays that way. }
function Folders: string;
begin
  if not RegQueryStringValue(HKCU, Settings, 'Path', Result) then
    Result := '';
end;

function Has(const Path: string): Boolean;
begin
  Result := Pos(';' + Uppercase(ExpandConstant('{app}')) + ';', ';' + Uppercase(Path) + ';') > 0;
end;

procedure CurStepChanged(CurStep: TSetupStep);
var
  Path: string;
begin
  if CurStep <> ssPostInstall then
    exit;
  Path := Folders;
  if Has(Path) then
    exit;
  if (Path <> '') and (Path[Length(Path)] <> ';') then
    Path := Path + ';';
  RegWriteExpandStringValue(HKCU, Settings, 'Path', Path + ExpandConstant('{app}'));
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var
  Path: string;
  At: Integer;
begin
  if CurUninstallStep <> usPostUninstall then
    exit;
  Path := Folders;
  if not Has(Path) then
    exit;
  At := Pos(';' + Uppercase(ExpandConstant('{app}')) + ';', ';' + Uppercase(Path) + ';');
  Delete(Path, At, Length(ExpandConstant('{app}')) + 1);
  if (Path <> '') and (At > Length(Path)) and (Path[Length(Path)] = ';') then
    Delete(Path, Length(Path), 1);
  RegWriteExpandStringValue(HKCU, Settings, 'Path', Path);
end;
