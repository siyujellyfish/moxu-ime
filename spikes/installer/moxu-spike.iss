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
Source: "payload\moxu_tsf.dll"; DestDir: "{app}"; Flags: ignoreversion
Source: "payload\release-marker.txt"; DestDir: "{app}"; Flags: ignoreversion
Source: "payload\version.txt"; DestDir: "{app}"; Flags: ignoreversion
Source: "payload\default.toml"; DestDir: "{app}\data"; DestName: "settings.toml"; Flags: onlyifdoesntexist uninsneveruninstall
; Intentionally no [Run], [Registry] or [UninstallDelete] section.
