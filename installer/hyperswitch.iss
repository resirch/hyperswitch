#ifndef MyAppVersion
  #define MyAppVersion "0.2.0"
#endif

[Setup]
AppId={{8A4E2F19-3C7B-4D91-9E5A-6B2F8C1D4E3A}
AppName=Hyperswitch
AppVersion={#MyAppVersion}
AppPublisher=resirch
AppPublisherURL=https://github.com/resirch/hyperswitch
AppSupportURL=https://github.com/resirch/hyperswitch/issues
AppUpdatesURL=https://github.com/resirch/hyperswitch/releases
DefaultDirName={autopf}\Hyperswitch
DefaultGroupName=Hyperswitch
DisableProgramGroupPage=yes
PrivilegesRequired=admin
OutputDir=..\dist
OutputBaseFilename=hyperswitch-setup
Compression=lzma2
SolidCompression=yes
WizardStyle=modern
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
UninstallDisplayIcon={app}\hyperswitch.exe
#ifdef MyAppIcon
SetupIconFile={#MyAppIcon}
#endif

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "autostart"; Description: "Start Hyperswitch automatically at sign-in"; GroupDescription: "Startup:"; Flags: checkedonce
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked

[Files]
Source: "..\target\release\hyperswitch.exe"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\Hyperswitch"; Filename: "{app}\hyperswitch.exe"
Name: "{autodesktop}\Hyperswitch"; Filename: "{app}\hyperswitch.exe"; Tasks: desktopicon

[Run]
Filename: "{app}\hyperswitch.exe"; Parameters: "--enable-startup"; Flags: runhidden waituntilterminated; Tasks: autostart
Filename: "{app}\hyperswitch.exe"; Parameters: "--disable-startup"; Flags: runhidden waituntilterminated; Tasks: not autostart
Filename: "{app}\hyperswitch.exe"; Description: "{cm:LaunchProgram,Hyperswitch}"; Flags: nowait postinstall skipifsilent runascurrentuser

[UninstallRun]
Filename: "schtasks.exe"; Parameters: "/Delete /TN ""Hyperswitch"" /F"; Flags: runhidden; RunOnceId: "RemoveHyperswitchStartupTask"

[Code]
procedure StopRunningApp();
var
  ResultCode: Integer;
begin
  Exec(ExpandConstant('{sys}\taskkill.exe'), '/F /IM hyperswitch.exe', '', SW_HIDE, ewWaitUntilTerminated, ResultCode);
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
begin
  StopRunningApp();
  Result := '';
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
begin
  if CurUninstallStep = usUninstall then
    StopRunningApp();
end;
