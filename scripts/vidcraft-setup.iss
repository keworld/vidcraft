; VidCraft Windows installer (Inno Setup 6)
; Build:
;   1. cargo build --release
;   2. copy libmpv-2.dll next to target\release\vidcraft.exe
;   3. put ffmpeg.exe, ffprobe.exe, LICENSE.txt and NOTICE.txt in vendor\ffmpeg\
;      (from an FFmpeg Windows build; keep its license/notice with the GPL binaries)
;   4. ISCC.exe /O"dist" /F"vidcraft-setup" scripts\vidcraft-setup.iss
;
; VidCraft resolves ffmpeg/ffprobe from <app>\ffmpeg\ first, then next to the
; executable, then PATH, so the bundled copy needs no PATH entry.

#define AppName "VidCraft"
#define AppVersion "0.11.1"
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
; Only libmpv-2.dll: vidcraft.exe imports it. Do not ship mpv-2.dll.
Source: "..\target\release\libmpv-2.dll"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\assets\icons\vidcraft.ico"; DestDir: "{app}"; Flags: ignoreversion
; FFmpeg + its license/notice, installed next to the app so no PATH entry is
; needed. The GPL build must ship with its license/notice.
Source: "..\vendor\ffmpeg\ffmpeg.exe"; DestDir: "{app}\ffmpeg"; Flags: ignoreversion
Source: "..\vendor\ffmpeg\ffprobe.exe"; DestDir: "{app}\ffmpeg"; Flags: ignoreversion
Source: "..\vendor\ffmpeg\LICENSE.txt"; DestDir: "{app}\ffmpeg"; Flags: ignoreversion
Source: "..\vendor\ffmpeg\NOTICE.txt"; DestDir: "{app}\ffmpeg"; Flags: ignoreversion

[Icons]
Name: "{group}\{#AppName}"; Filename: "{app}\{#AppExeName}"; IconFilename: "{app}\vidcraft.ico"
Name: "{group}\Uninstall {#AppName}"; Filename: "{uninstallexe}"
Name: "{autodesktop}\{#AppName}"; Filename: "{app}\{#AppExeName}"; Tasks: desktopicon; IconFilename: "{app}\vidcraft.ico"

[Run]
Filename: "{app}\{#AppExeName}"; Description: "{cm:LaunchProgram,{#StringChange(AppName, '&', '&&')}}"; Flags: nowait postinstall skipifsilent
