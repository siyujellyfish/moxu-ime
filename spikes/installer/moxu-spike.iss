; Disposable package feasibility only. Do not distribute or register as an IME.
#ifndef SpikeVersion
  #define SpikeVersion "0.0.1"
#endif
[Setup]
AppId=MoXu-Phase2-Installer-Spike-49BE66C8
AppName=MoXu Phase 2 packaging spike
AppVersion={#SpikeVersion}
AppPublisher=MoXu
DefaultDirName={localappdata}\Programs\MoXu-Phase2-Spike
DisableDirPage=no
DisableProgramGroupPage=yes
UsePreviousAppDir=yes
PrivilegesRequired=lowest
ArchitecturesAllowed=x64os
ArchitecturesInstallIn64BitMode=x64os
MinVersion=10.0.22000
OutputDir=out
OutputBaseFilename=moxu-spike-{#SpikeVersion}
Compression=lzma2
SolidCompression=yes
Uninstallable=yes
UninstallDisplayName=MoXu Phase 2 packaging spike
CloseApplications=no
RestartApplications=no
DisableWelcomePage=yes
SetupLogging=yes
[Files]
Source: "payload\moxu_tsf.dll"; DestDir: "{app}\versions\{#SpikeVersion}"; Flags: ignoreversion
Source: "payload\release-marker.txt"; DestDir: "{app}\versions\{#SpikeVersion}"; Flags: ignoreversion
Source: "payload\version.txt"; DestDir: "{app}\versions\{#SpikeVersion}"; Flags: ignoreversion
Source: "payload\default.toml"; DestDir: "{app}\data"; DestName: "settings.toml"; Flags: onlyifdoesntexist uninsneveruninstall
[UninstallDelete]
Type: files; Name: "{app}\active-version.txt"
Type: files; Name: "{app}\active-version.pending"
[Code]
function MoveFileExW(ExistingFileName, NewFileName: String; Flags: Cardinal): Boolean;
  external 'MoveFileExW@kernel32.dll stdcall';

function PrepareToInstall(var NeedsRestart: Boolean): String;
var
  Active: AnsiString;
begin
  Result := '';
  if FileExists(ExpandConstant('{app}\active-version.txt')) then begin
    if not LoadStringFromFile(ExpandConstant('{app}\active-version.txt'), Active) then begin
      Result := 'Cannot read existing active version.';
      exit;
    end;
    { Never modify the currently active version in place in this experiment. }
    if Trim(String(Active)) = '{#SpikeVersion}' then
      Result := 'Refusing to overwrite the active version.';
  end;
end;

procedure CurStepChanged(CurStep: TSetupStep);
var
  Pending, ActivePath, VersionPath: String;
  Marker: AnsiString;
begin
  if CurStep <> ssPostInstall then exit;
  VersionPath := ExpandConstant('{app}\versions\{#SpikeVersion}');
  if not FileExists(VersionPath + '\moxu_tsf.dll') then
    RaiseException('Staged DLL missing.');
  if not LoadStringFromFile(VersionPath + '\version.txt', Marker) then
    RaiseException('Staged version missing.');
  if Trim(String(Marker)) <> '{#SpikeVersion}' then
    RaiseException('Staged version mismatch.');
  if not LoadStringFromFile(VersionPath + '\release-marker.txt', Marker) then
    RaiseException('Staged marker missing.');
  if Trim(String(Marker)) <> 'marker-{#SpikeVersion}' then
    RaiseException('Staged marker mismatch.');
  Pending := ExpandConstant('{app}\active-version.pending');
  ActivePath := ExpandConstant('{app}\active-version.txt');
  if not SaveStringToFile(Pending, '{#SpikeVersion}', False) then
    RaiseException('Cannot write pending version.');
  { Same-volume replace; old pointer remains if the replacement fails.
    This is a prototype pointer only, not live TSF registration. }
  if not MoveFileExW(Pending, ActivePath, $00000001 or $00000008) then
    RaiseException('Cannot switch active version.');
end;
