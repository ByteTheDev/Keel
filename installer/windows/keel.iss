; Keel setup. Built by build.ps1, which passes Version and Stage (the tree to install).
#ifndef Version
  #error run build.ps1
#endif

[Setup]
AppId={{6C1B7C0B-6E0B-4C52-9B43-2B8E5D0B7F4E}
AppName=Keel
AppVersion={#Version}
AppVerName=Keel {#Version}
AppPublisher=The Keel project
AppPublisherURL=https://github.com/ByteTheDev/Keel
AppSupportURL=https://github.com/ByteTheDev/Keel/issues
DefaultDirName={autopf}\Keel
DisableProgramGroupPage=yes
DisableDirPage=no
LicenseFile={#Stage}\LICENSE.txt
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
ChangesEnvironment=yes
Compression=lzma2/ultra64
SolidCompression=yes
WizardStyle=modern
SetupIconFile=keel.ico
UninstallDisplayIcon={app}\keel.ico
OutputBaseFilename=keel-windows-x64-setup

[Tasks]
Name: path; Description: "Add keel to PATH (new terminals can run ""keel"")"

[InstallDelete]
; an upgrade replaces the toolchain instead of mixing two versions
Type: filesandordirs; Name: "{app}\toolchain"

[Files]
Source: "{#Stage}\*"; DestDir: "{app}"; Flags: recursesubdirs createallsubdirs ignoreversion
Source: "keel.ico"; DestDir: "{app}"; Flags: ignoreversion

[Code]
const
  EnvKey = 'Environment';

function BinDir: String;
begin
  Result := ExpandConstant('{app}\bin');
end;

{ The user's PATH without any entry for BinDir. }
function PathWithout(Path, Dir: String): String;
var
  P: Integer;
  Item: String;
begin
  Result := '';
  while Path <> '' do begin
    P := Pos(';', Path);
    if P = 0 then P := Length(Path) + 1;
    Item := Copy(Path, 1, P - 1);
    Delete(Path, 1, P);
    if (Item <> '') and (CompareText(RemoveBackslashUnlessRoot(Item), Dir) <> 0) then begin
      if Result <> '' then Result := Result + ';';
      Result := Result + Item;
    end;
  end;
end;

procedure SetPath(Add: Boolean);
var
  Old, New: String;
begin
  if not RegQueryStringValue(HKCU, EnvKey, 'Path', Old) then begin
    { never overwrite a PATH that exists but could not be read }
    if RegValueExists(HKCU, EnvKey, 'Path') then exit;
    Old := '';
  end;
  New := PathWithout(Old, BinDir);
  if Add then begin
    if New <> '' then New := New + ';';
    New := New + BinDir;
  end else if CompareText(New, PathWithout(Old, '')) = 0 then
    exit; { not on PATH: leave it untouched }
  if New <> Old then
    RegWriteExpandStringValue(HKCU, EnvKey, 'Path', New);
end;

procedure CurStepChanged(Step: TSetupStep);
begin
  if (Step = ssPostInstall) and WizardIsTaskSelected('path') then SetPath(True);
end;

procedure CurUninstallStepChanged(Step: TUninstallStep);
begin
  if Step = usUninstall then SetPath(False);
end;
