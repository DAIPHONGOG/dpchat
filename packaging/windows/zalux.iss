; Inno Setup 6 installer script for Zalux (Windows x64 user-level install — zero UAC required)
; Installed into %LOCALAPPDATA%\Programs\Zalux so the built-in Rust auto-updater can swap binaries
; seamlessly without Administrator elevation prompts.

#ifndef MyAppVersion
  #define MyAppVersion "1.0.0"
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
SetupIconFile=..\..\assets\zalux.ico
UninstallDisplayIcon={app}\dpzalo.exe
UninstallDisplayName=DPZalo
Compression=lzma2/ultra64
SolidCompression=yes
WizardStyle=modern
CloseApplications=yes

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"

[Files]
Source: "..\..\target\release\dpzalo.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\assets\zalux.ico"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\assets\zalux.png"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\dist\dpzalo-windows-x64\bin\ffmpeg.exe"; DestDir: "{app}\bin"; Flags: ignoreversion
Source: "..\..\dist\dpzalo-windows-x64\bin\ffprobe.exe"; DestDir: "{app}\bin"; Flags: ignoreversion
Source: "..\..\dist\dpzalo-windows-x64\bin\FFMPEG-LICENSE.txt"; DestDir: "{app}\bin"; Flags: ignoreversion skipifsourcedoesntexist

[Icons]
Name: "{autoprograms}\DPZalo"; Filename: "{app}\dpzalo.exe"; IconFilename: "{app}\zalux.ico"; AppUserModelID: "local.dpzalo.desktop"
Name: "{autodesktop}\DPZalo"; Filename: "{app}\dpzalo.exe"; IconFilename: "{app}\zalux.ico"; AppUserModelID: "local.dpzalo.desktop"; Tasks: desktopicon

[Registry]
Root: HKCU; Subkey: "Software\Classes\AppUserModelId\local.dpzalo.desktop"; ValueType: string; ValueName: "DisplayName"; ValueData: "DPZalo"; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\AppUserModelId\local.dpzalo.desktop"; ValueType: string; ValueName: "IconUri"; ValueData: "{app}\zalux.png"; Flags: uninsdeletekey

[Run]
Filename: "{app}\dpzalo.exe"; Description: "{cm:LaunchProgram,DPZalo}"; Flags: nowait postinstall skipifsilent runasoriginaluser
