; Inno Setup 6 Script for Rust System Optimizer (Windows x64)
; Build release binaries first:
;   cd frontend && npm run build
;   cd .. && cargo build --release --workspace
; Then compile with: iscc installer\SystemOptimizer.iss

#define MyAppName "Rust System Optimizer"
#define MyAppVersion "0.2.1"
#define MyAppPublisher "leye123 & Rust System Optimizer Contributors"
#define MyAppExeName "SystemOptimizer.exe"
#define MyServiceExeName "SystemOptimizerService.exe"

[Setup]
AppId={{8E94A2B7-6B2F-4F81-9E5A-47F2A7B9C104}
AppName={#MyAppName}
AppVersion={#MyAppVersion}
AppPublisher={#MyAppPublisher}
DefaultDirName={autopf}\RustSystemOptimizer
DefaultGroupName={#MyAppName}
DisableProgramGroupPage=yes
OutputDir=..\target\installer
OutputBaseFilename=RustSystemOptimizer-Setup-{#MyAppVersion}-x64
SetupIconFile=..\resources\icons\icon.ico
Compression=lzma2
SolidCompression=yes
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
PrivilegesRequired=admin
WizardStyle=modern

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked
Name: "installservice"; Description: "Install and start background Windows Service (recommended for continuous rules)"; GroupDescription: "Background Service:"

[Files]
Source: "..\target\release\{#MyAppExeName}"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\target\release\{#MyServiceExeName}"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\LICENSE"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\README.md"; DestDir: "{app}\docs"; Flags: ignoreversion
Source: "..\docs\USER_MANUAL.md"; DestDir: "{app}\docs"; Flags: ignoreversion

[Icons]
Name: "{group}\{#MyAppName}"; Filename: "{app}\{#MyAppExeName}"
Name: "{autodesktop}\{#MyAppName}"; Filename: "{app}\{#MyAppExeName}"; Tasks: desktopicon

[Run]
Filename: "{app}\{#MyServiceExeName}"; Parameters: "install --account local-system"; Flags: runhidden waituntilterminated; Tasks: installservice
Filename: "{app}\{#MyServiceExeName}"; Parameters: "start"; Flags: runhidden waituntilterminated; Tasks: installservice
Filename: "{app}\{#MyAppExeName}"; Description: "{cm:LaunchProgram,{#StringChange(MyAppName, '&', '&&')}}"; Flags: nowait postinstall skipifsilent

[UninstallRun]
Filename: "{app}\{#MyServiceExeName}"; Parameters: "uninstall"; Flags: runhidden waituntilterminated; RunOnceId: "UninstallRsoService"
