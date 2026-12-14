[Setup]
AppId=NodeLane.Island
AppName=Island
AppVersion={#Version}
AppPublisher=NodeLane
AppPublisherURL=https://island.nodelane.net/
AppUpdatesURL=https://island.nodelane.net/
VersionInfoVersion={#Version}
VersionInfoProductVersion={#Version}
VersionInfoTextVersion={#Version}
VersionInfoProductTextVersion={#Version}
AppMutex=Local\Island.SingleInstance.Mutex
MinVersion=10.0.22000
ArchitecturesAllowed=x64os and not arm64
ArchitecturesInstallIn64BitMode=x64os
PrivilegesRequired=lowest
DefaultDirName={localappdata}\Programs\NodeLane Island
DisableProgramGroupPage=yes
DisableDirPage=yes
SetupIconFile=..\crates\island\island.ico
UninstallDisplayIcon={app}\island.exe
WizardStyle=modern
Compression=lzma2
SolidCompression=yes
RestartApplications=no

[Languages]
Name: "zh"; MessagesFile: "{#Chinese}"
Name: "en"; MessagesFile: "compiler:Default.isl"

[Messages]
zh.SetupAppRunningError=请先在系统托盘退出 Island，再点击“确定”继续安装。
zh.UninstallAppRunningError=请先在系统托盘退出 Island，再点击“确定”继续卸载。

[Files]
Source: "{#Payload}\*"; DestDir: "{app}"; Flags: ignoreversion recursesubdirs

[Icons]
Name: "{autoprograms}\Island"; Filename: "{app}\island.exe"

[Run]
Filename: "{app}\island.exe"; Description: "{cm:LaunchProgram,Island}"; Flags: nowait postinstall skipifsilent

[Code]
const
  RunKey = 'Software\Microsoft\Windows\CurrentVersion\Run';

procedure CurUninstallStepChanged(Step: TUninstallStep);
var
  Command: String;
begin
  { 多个副本共用一个启动项，只移除本安装目录注册的命令。 }
  if (Step = usPostUninstall) and RegQueryStringValue(HKCU, RunKey, 'Island', Command)
    and (CompareText(Command, ExpandConstant('"{app}\island.exe"')) = 0) then
    RegDeleteValue(HKCU, RunKey, 'Island');
end;
