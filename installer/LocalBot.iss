#define MyAppName "LocalBot"
#define MyAppExeName "LocalBot.exe"
#ifndef MyAppVersion
  #define MyAppVersion "0.1.0"
#endif

[Setup]
AppId={{9C91E7B6-1D4A-4E37-9A2A-F08AB7AE1D5B}
AppName={#MyAppName}
AppVersion={#MyAppVersion}
AppPublisher=LocalBot
DefaultDirName={localappdata}\Programs\LocalBot
DefaultGroupName=LocalBot
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
OutputDir=..\dist
OutputBaseFilename=LocalBot-{#MyAppVersion}-Setup
UninstallDisplayIcon={app}\{#MyAppExeName}
Compression=lzma2
SolidCompression=yes
WizardStyle=modern
ArchitecturesInstallIn64BitMode=x64compatible

[Tasks]
Name: "desktopicon"; Description: "Create a desktop shortcut"; GroupDescription: "Additional shortcuts:"; Flags: unchecked

[Files]
Source: "..\dist\{#MyAppExeName}"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\LocalBot"; Filename: "{app}\{#MyAppExeName}"
Name: "{autodesktop}\LocalBot"; Filename: "{app}\{#MyAppExeName}"; Tasks: desktopicon

[Run]
Filename: "{app}\{#MyAppExeName}"; Description: "Launch LocalBot"; Flags: postinstall nowait skipifsilent
