; Inno Setup 6 installer script for DPZalo (Windows x64 user-level install — zero UAC required)
; Installed into %LOCALAPPDATA%\Programs\DPZalo with portable data stored directly inside {app}\data.

#ifndef MyAppVersion
  #define MyAppVersion "1.1.4"
#endif

[Setup]
AppId={{C4B7E291-8F3A-4D62-A51E-9B0C7E4D3F82}
AppName=DPZalo
AppVersion={#MyAppVersion}
AppVerName=DPZalo {#MyAppVersion}
AppPublisher=DPZalo Internal
AppPublisherURL=https://khanhhuyen.store/dpzalo
AppSupportURL=https://khanhhuyen.store/dpzalo
AppUpdatesURL=https://khanhhuyen.store/dpzalo
DefaultDirName={autopf}\DPZalo
DefaultGroupName=DPZalo
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
OutputDir=..\..\dist
OutputBaseFilename=DPZalo-Setup-x64
SetupIconFile=..\..\assets\dpzalo.ico
UninstallDisplayIcon={app}\dpzalo.ico
UninstallDisplayName=DPZalo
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
Source: "..\..\target\release\dpzalo.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\assets\dpzalo.ico"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\assets\dpzalo.png"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\dist\dpzalo-windows-x64\portable.mode"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\dist\dpzalo-windows-x64\bin\ffmpeg.exe"; DestDir: "{app}\bin"; Flags: ignoreversion
Source: "..\..\dist\dpzalo-windows-x64\bin\ffprobe.exe"; DestDir: "{app}\bin"; Flags: ignoreversion
Source: "..\..\dist\dpzalo-windows-x64\bin\FFMPEG-LICENSE.txt"; DestDir: "{app}\bin"; Flags: ignoreversion skipifsourcedoesntexist

[Icons]
Name: "{autoprograms}\DPZalo"; Filename: "{app}\dpzalo.exe"; IconFilename: "{app}\dpzalo.ico"; AppUserModelID: "local.dpzalo.desktop"
Name: "{autodesktop}\DPZalo"; Filename: "{app}\dpzalo.exe"; IconFilename: "{app}\dpzalo.ico"; AppUserModelID: "local.dpzalo.desktop"; Tasks: desktopicon

[Registry]
Root: HKCU; Subkey: "Software\Classes\AppUserModelId\local.dpzalo.desktop"; ValueType: string; ValueName: "DisplayName"; ValueData: "DPZalo"; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\AppUserModelId\local.dpzalo.desktop"; ValueType: string; ValueName: "IconUri"; ValueData: "{app}\dpzalo.png"; Flags: uninsdeletekey

[Run]
Filename: "{app}\dpzalo.exe"; Description: "{cm:LaunchProgram,DPZalo}"; Flags: nowait postinstall skipifsilent runasoriginaluser
