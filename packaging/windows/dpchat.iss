; Inno Setup 6 installer script for DPChat (Windows x64 user-level install — zero UAC required)
; Installed into %LOCALAPPDATA%\Programs\DPChat with portable data stored directly inside {app}\data.

#ifndef MyAppVersion
  #define MyAppVersion "1.1.4"
#endif

[Setup]
AppId={{8D4E2B71-6A9C-4E35-B812-3F9A5C7E2D41}
AppName=DPChat
AppVersion={#MyAppVersion}
AppVerName=DPChat {#MyAppVersion}
AppPublisher=DPChat Internal
AppPublisherURL=https://khanhhuyen.store/dpchat
AppSupportURL=https://khanhhuyen.store/dpchat
AppUpdatesURL=https://khanhhuyen.store/dpchat
DefaultDirName={autopf}\DPChat
DefaultGroupName=DPChat
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
OutputDir=..\..\dist
OutputBaseFilename=DPChat-Setup-x64
SetupIconFile=..\..\assets\dpchat.ico
UninstallDisplayIcon={app}\dpchat.ico
UninstallDisplayName=DPChat
Compression=lzma2/fast
LZMAUseSeparateProcess=yes
LZMANumBlockThreads=6
SolidCompression=yes
WizardStyle=modern
CloseApplications=yes

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"

[Dirs]
Name: "{app}\data"

[Files]
Source: "..\..\target\release\dpchat.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\assets\dpchat.ico"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\assets\dpchat.png"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\dist\dpchat-windows-x64\portable.mode"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\dist\dpchat-windows-x64\bin\ffmpeg.exe"; DestDir: "{app}\bin"; Flags: ignoreversion
Source: "..\..\dist\dpchat-windows-x64\bin\ffprobe.exe"; DestDir: "{app}\bin"; Flags: ignoreversion
Source: "..\..\dist\dpchat-windows-x64\bin\FFMPEG-LICENSE.txt"; DestDir: "{app}\bin"; Flags: ignoreversion skipifsourcedoesntexist

[Icons]
Name: "{autoprograms}\DPChat"; Filename: "{app}\dpchat.exe"; IconFilename: "{app}\dpchat.ico"; AppUserModelID: "local.dpchat.desktop"
Name: "{autodesktop}\DPChat"; Filename: "{app}\dpchat.exe"; IconFilename: "{app}\dpchat.ico"; AppUserModelID: "local.dpchat.desktop"; Tasks: desktopicon

[Registry]
Root: HKCU; Subkey: "Software\Classes\AppUserModelId\local.dpchat.desktop"; ValueType: string; ValueName: "DisplayName"; ValueData: "DPChat"; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\AppUserModelId\local.dpchat.desktop"; ValueType: string; ValueName: "IconUri"; ValueData: "{app}\dpchat.png"; Flags: uninsdeletekey

[Run]
Filename: "{app}\dpchat.exe"; Description: "{cm:LaunchProgram,DPChat}"; Flags: nowait postinstall skipifsilent runasoriginaluser

[Code]
procedure CurStepChanged(CurStep: TSetupStep);
var
  OldDataDir, NewDataDir, Params: String;
  ResultCode: Integer;
begin
  if CurStep = ssPostInstall then
  begin
    { Ke thua du lieu cu tu DPZalo (neu may dang nang cap tu DPZalo sang DPChat) }
    OldDataDir := ExpandConstant('{localappdata}\Programs\DPZalo\data');
    NewDataDir := ExpandConstant('{app}\data');
    if DirExists(OldDataDir) and (not FileExists(NewDataDir + '\shell-settings.json')) then
    begin
      Params := '/c robocopy "' + OldDataDir + '" "' + NewDataDir + '" /E /COPY:DAT /R:1 /W:1';
      Exec(ExpandConstant('{cmd}'), Params, '', SW_HIDE, ewWaitUntilTerminated, ResultCode);
    end;
    { Don khoa tu khoi dong cu cua DPZalo de tranh chay trung 2 ban }
    RegDeleteValue(HKCU, 'Software\Microsoft\Windows\CurrentVersion\Run', 'DPZalo');
  end;
end;
