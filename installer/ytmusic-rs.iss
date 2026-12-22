; Inno Setup 6 installer script for ytmusic-rs (Windows x86_64, per-user).
;
; Build locally or in CI with:
;   iscc installer/ytmusic-rs.iss
;   iscc /DMyAppVersion=0.2.0 installer/ytmusic-rs.iss
;   iscc /DMyAppVersion=0.2.0 /DMyAppTag=v0.2.0 /Odist installer/ytmusic-rs.iss

#define MyAppName "ytmusic-rs"
#define MyAppPublisher "mahirburaktekin"
#define MyAppURL "https://github.com/mahirburaktekin/ytmusic-rs"
#define MyAppExeName "ytmusic-rs.exe"

#ifndef MyAppVersion
  #define MyAppVersion "0.1.0"
#endif

; Strip an optional leading "v" / "V" for display version metadata.
#if Copy(MyAppVersion, 1, 1) == "v" || Copy(MyAppVersion, 1, 1) == "V"
  #define MyAppDisplayVersion Copy(MyAppVersion, 2)
#else
  #define MyAppDisplayVersion MyAppVersion
#endif

; Produce a strictly numeric X.Y.Z version for Windows PE VersionInfoVersion
; (drops any "-rc.1" / "+build" prerelease or build metadata suffix).
#define MyAppFileVersion MyAppDisplayVersion
#if Pos("-", MyAppFileVersion) > 0
  #define MyAppFileVersion Copy(MyAppFileVersion, 1, Pos("-", MyAppFileVersion) - 1)
#endif
#if Pos("+", MyAppFileVersion) > 0
  #define MyAppFileVersion Copy(MyAppFileVersion, 1, Pos("+", MyAppFileVersion) - 1)
#endif

; Release tag used in the installer output filename (defaults to "v<version>").
#ifndef MyAppTag
  #define MyAppTag "v" + MyAppDisplayVersion
#endif

[Setup]
; Stable GUID so upgrades replace existing per-user installs cleanly and
; register a single Uninstall entry in Windows Settings > Apps.
AppId={{8D4F6A2E-9C1B-4E7A-B352-6F1C9A8E4D07}}
AppName={#MyAppName}
AppVersion={#MyAppDisplayVersion}
AppVerName={#MyAppName} {#MyAppDisplayVersion}
AppPublisher={#MyAppPublisher}
AppPublisherURL={#MyAppURL}
AppSupportURL={#MyAppURL}/issues
AppUpdatesURL={#MyAppURL}/releases
VersionInfoVersion={#MyAppFileVersion}
VersionInfoProductName={#MyAppName}
VersionInfoProductVersion={#MyAppDisplayVersion}
VersionInfoDescription={#MyAppName} Setup

; Per-user install without elevation: {autopf} resolves to {localappdata}\Programs.
PrivilegesRequired=lowest
DefaultDirName={autopf}\{#MyAppName}
DefaultGroupName={#MyAppName}
DisableProgramGroupPage=yes
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible

; Output artifact & embedded installer icon.
OutputDir=..\dist
OutputBaseFilename=ytmusic-rs-setup-{#MyAppTag}-windows-x86_64
SetupIconFile=..\app\assets\icon.ico
Uninstallable=yes
CreateUninstallRegKey=yes
UninstallDisplayName={#MyAppName}
UninstallDisplayIcon={app}\{#MyAppExeName}

; Compression & modern wizard look.
Compression=lzma2/ultra64
SolidCompression=yes
WizardStyle=modern
ChangesEnvironment=no

; Cleanly close running ytmusic-rs instances during upgrades and uninstalls.
CloseApplications=force
CloseApplicationsFilter=ytmusic-rs.exe
RestartApplications=yes

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"
Name: "turkish"; MessagesFile: "compiler:Languages\Turkish.isl"
Name: "spanish"; MessagesFile: "compiler:Languages\Spanish.isl"
Name: "german"; MessagesFile: "compiler:Languages\German.isl"
Name: "french"; MessagesFile: "compiler:Languages\French.isl"
Name: "portuguese"; MessagesFile: "compiler:Languages\Portuguese.isl"
Name: "brazilianportuguese"; MessagesFile: "compiler:Languages\BrazilianPortuguese.isl"
Name: "russian"; MessagesFile: "compiler:Languages\Russian.isl"
Name: "japanese"; MessagesFile: "compiler:Languages\Japanese.isl"
Name: "italian"; MessagesFile: "compiler:Languages\Italian.isl"

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked

[Files]
Source: "..\target\release\ytmusic-rs.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\README.md"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\app\assets\icon.ico"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\{#MyAppName}"; Filename: "{app}\{#MyAppExeName}"; IconFilename: "{app}\icon.ico"
Name: "{autodesktop}\{#MyAppName}"; Filename: "{app}\{#MyAppExeName}"; IconFilename: "{app}\icon.ico"; Tasks: desktopicon

[Run]
Filename: "{app}\{#MyAppExeName}"; Description: "{cm:LaunchProgram,{#StringChange(MyAppName, '&', '&&')}}"; Flags: nowait postinstall skipifsilent

[Code]
procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
begin
  if CurUninstallStep = usPostUninstall then
  begin
    RegDeleteValue(HKEY_CURRENT_USER, 'Software\Microsoft\Windows\CurrentVersion\Run', '{#MyAppName}');
  end;
end;
