; Iris's installer for Windows, made with Inno Setup out of the folder that
; `byard bundle crates/iris --layout dir` writes, with the programs Iris looks
; for beside itself in it.
;
;   iscc /DVersion=0.2.0 /DFolder=C:\path\iris /O<folder> /F<name> ci\iris.iss
;
; It installs for whoever runs it, so it asks for no administrator.

[Setup]
AppId=dev.byard.iris
AppName=Iris
AppVersion={#Version}
AppPublisher=Byard
AppPublisherURL=https://byard.dev
DefaultDirName={autopf}\Iris
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
SetupIconFile=..\crates\iris\assets\icon.ico
UninstallDisplayIcon={app}\icon.ico
WizardStyle=modern
ShowLanguageDialog=auto
Compression=lzma2
SolidCompression=yes

[Languages]
Name: en; MessagesFile: "compiler:Default.isl"
Name: es; MessagesFile: "compiler:Languages\Spanish.isl"

[Files]
Source: "{#Folder}\*"; DestDir: "{app}"; Flags: ignoreversion recursesubdirs createallsubdirs
Source: "..\crates\iris\assets\icon.ico"; DestDir: "{app}"; Flags: ignoreversion

[InstallDelete]
; The views of the version before, some of which this one may not have.
Type: filesandordirs; Name: "{app}\project"

[Icons]
Name: "{autoprograms}\Iris"; Filename: "{app}\iris.exe"; IconFilename: "{app}\icon.ico"
Name: "{autodesktop}\Iris"; Filename: "{app}\iris.exe"; IconFilename: "{app}\icon.ico"; Tasks: desktop

[Tasks]
Name: desktop; Description: "{cm:CreateDesktopIcon}"; Flags: unchecked

[Run]
Filename: "{app}\iris.exe"; Description: "{cm:LaunchProgram,Iris}"; Flags: nowait postinstall skipifsilent
