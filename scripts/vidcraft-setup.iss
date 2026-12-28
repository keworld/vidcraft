; VidCraft Windows installer (Inno Setup 6)
; Build:
;   1. cargo build --release
;   2. copy libmpv-2.dll next to target\release\vidcraft.exe
;   3. ISCC.exe scripts\vidcraft-setup.iss

#define AppName "VidCraft"
#define AppVersion "0.10.0"
#define AppPublisher "VidCraft"
#define AppExeName "vidcraft.exe"

[Setup]
AppId={{A7D8B6E2-5F4C-4D1A-9C3B-8E2F1A0D7C55}}
AppName={#AppName}
AppVersion={#AppVersion}
AppPublisher={#AppPublisher}
DefaultDirName={autopf}\{#AppName}
DefaultGroupName={#AppName}
DisableProgramGroupPage=yes
; Output
OutputDir=..\dist
OutputBaseFilename=vidcraft-setup
Compression=lzma2
SolidCompression=yes
; UI
WizardStyle=modern
ArchitecturesInstallIn64BitMode=x64compatible
UninstallDisplayIcon={app}\vidcraft.ico
SetupIconFile=..\assets\icons\vidcraft.ico
; Privileges
PrivilegesRequired=admin

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked

[Files]
Source: "..\target\release\vidcraft.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\target\release\libmpv-2.dll"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\assets\icons\vidcraft.ico"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{group}\{#AppName}"; Filename: "{app}\{#AppExeName}"; IconFilename: "{app}\vidcraft.ico"
Name: "{group}\Uninstall {#AppName}"; Filename: "{uninstallexe}"
Name: "{autodesktop}\{#AppName}"; Filename: "{app}\{#AppExeName}"; Tasks: desktopicon; IconFilename: "{app}\vidcraft.ico"

[Run]
Filename: "{app}\{#AppExeName}"; Description: "{cm:LaunchProgram,{#StringChange(AppName, '&', '&&')}}"; Flags: nowait postinstall skipifsilent
