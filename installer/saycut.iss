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

[InstallDelete]
; One version of the model at a time.
Type: files; Name: "{app}\saycut-270m-*.gguf"; Check: Downloaded

[Files]
Source: "..\dist\Saycut\*"; DestDir: "{app}"; Flags: recursesubdirs ignoreversion
Source: "{tmp}\{code:ModelFile}"; DestDir: "{app}"; Flags: external ignoreversion; Check: Downloaded

[Icons]
Name: "{autoprograms}\Saycut"; Filename: "{app}\saycut-app.exe"

[Run]
Filename: "{app}\saycut-app.exe"; Description: "Open Saycut"; Flags: nowait postinstall skipifsilent

[Code]
const
  Settings = 'Environment';
  { One exact version, so the files always match the checksums below. }
  Models = 'https://huggingface.co/ahmedashraaff/saycut-270m/resolve/35cb13c1d10f997e79928c30bec2c6e951e4e2fd/';

var
  Choice: TInputOptionWizardPage;
  Progress: TDownloadWizardPage;
  Fetched: Boolean;

function FileOf(Version: Integer): string;
begin
  case Version of
    1: Result := 'saycut-270m-Q8_0.gguf';
    2: Result := 'saycut-270m-F16.gguf';
  else
    Result := 'saycut-270m-Q4_K_M.gguf';
  end;
end;

function ChecksumOf(Version: Integer): string;
begin
  case Version of
    1: Result := '85155179978c1a44d4be911dbd163c2f2e30391b815e19e6dba54d4a70b283c3';
    2: Result := '5997f02dbf085a32fe9e0da5429fd98624cf2cc92aee3bdde238102ae127c7b7';
  else
    Result := 'ac871383018e045e3fb6426f181167e03773a2ff9f34af84ae835391ef223c15';
  end;
end;

function ModelFile(Param: string): string;
begin
  Result := FileOf(Choice.SelectedValueIndex);
end;

function Downloaded: Boolean;
begin
  Result := Fetched;
end;

procedure InitializeWizard;
var
  Version: Integer;
begin
  Choice := CreateInputOptionPage(wpLicense, 'Which model?', 'Saycut understands what you type with a small language model.',
    'It is downloaded once, now, from Hugging Face. After that Saycut never goes online. All three understand equally well.', True, False);
  Choice.Add('Small, 85 MB (recommended)');
  Choice.Add('Medium, 123 MB, 8-bit');
  Choice.Add('Large, 231 MB, 16-bit, the slowest');
  { For installing without questions: /MODEL=0, 1 or 2. }
  Version := StrToIntDef(ExpandConstant('{param:MODEL|0}'), 0);
  if (Version < 0) or (Version > 2) then
    Version := 0;
  Choice.SelectedValueIndex := Version;
  Progress := CreateDownloadPage('Getting the model', 'This happens once.', nil);
end;

{ Whether this exact file is already installed, so an update doesn't download it again. }
function Installed(Version: Integer): Boolean;
begin
  Result := False;
  try
    Result := FileExists(ExpandConstant('{app}\') + FileOf(Version))
      and (GetSHA256OfFile(ExpandConstant('{app}\') + FileOf(Version)) = ChecksumOf(Version));
  except
  end;
end;

{ Before anything is changed. What this returns is shown, and nothing is installed. }
function PrepareToInstall(var NeedsRestart: Boolean): string;
var
  Version: Integer;
begin
  Result := '';
  Version := Choice.SelectedValueIndex;
  if Fetched or Installed(Version) then
    exit;
  Progress.Clear;
  Progress.Add(Models + FileOf(Version), FileOf(Version), ChecksumOf(Version));
  Progress.Show;
  try
    try
      Progress.Download;
      Fetched := True;
    except
      if Progress.AbortedByUser then
        Result := 'The model was not downloaded, so nothing was installed.'
      else
        Result := 'Couldn''t download the model. Check the internet connection and try again. ' + GetExceptionMessage;
    end;
  finally
    Progress.Hide;
  end;
end;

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
