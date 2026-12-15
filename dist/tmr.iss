; TMR's installer (TODO 104), for Inno Setup 7.1. release.yml builds it on each tag, from the files it stages:
;
;   iscc /DAppVersion=0.1.0 /DStage=<folder> dist\tmr.iss
;
; <folder> holds tmr.exe, its build manifest, docs\, configs\ and sounds\. Setup installs in Program Files for all users by default
; (it asks UAC). "Install for me only" on its first page or /CURRENTUSER uses %LOCALAPPDATA%\Programs with no UAC. winget passes
; /ALLUSERS or /CURRENTUSER by the scope it picks.
;
; TMR keeps its files beside tmr.exe (src/home.rs): configs\, results\, logs\ and settings\, which holds tmr-cfg.json and window.json
; (src/settings_file.rs). Users can't write in Program Files, and TMR runs its tests unelevated, so for all users those four folders are
; made writable by users: never the exe's folder or the exe, since anyone able to replace tmr.exe could have an admin run their program.
; settings\ is a folder of its own so a save can write its temp beside the file, and put it in the file's place whole (src/atomic_file.rs).
; Run as administrator, TMR never uses those four: it makes a home of its own, %ProgramFiles%\TMR Admin (src/home/admin.rs), which
; setup neither makes nor removes. The demo configs go to examples\, which only administrators can write.
; An upgrade never overwrites a config or a setting, and an uninstall leaves what TMR and the user made.

#ifndef AppVersion
  #error Pass the version: iscc /DAppVersion=0.1.0 /DStage=<folder> dist\tmr.iss
#endif
#ifndef Stage
  #error Pass the folder of staged files: iscc /DAppVersion=0.1.0 /DStage=<folder> dist\tmr.iss
#endif
; Windows file versions take only the numeric components of a version such as 0.1.0-rc.1+build.2.
#define VersionWithoutMetadata Copy(AppVersion, 1, Pos("+", AppVersion + "+") - 1)
#define NumericVersion Copy(VersionWithoutMetadata, 1, Pos("-", VersionWithoutMetadata + "-") - 1)

[Setup]
; The same for every release: how Windows knows a new one is an upgrade of the one installed
AppId={{A1BC7167-67F4-461D-BE00-B57FBAF0B53C}
AppName=TMR (Test Memory R)
AppVersion={#AppVersion}
AppVerName=TMR (Test Memory R) {#AppVersion}
AppPublisher=Jarrod Petz
AppPublisherURL=https://github.com/jlpetz/Test-Memory-R
AppSupportURL=https://github.com/jlpetz/Test-Memory-R/issues
AppUpdatesURL=https://github.com/jlpetz/Test-Memory-R/releases
DefaultDirName={autopf}\TMR
DisableProgramGroupPage=yes
PrivilegesRequired=admin
PrivilegesRequiredOverridesAllowed=dialog commandline
; A 64-bit setup program (Inno Setup 7), as tmr.exe is: no WOW64 needed, which Server Core can be without. It installs and runs on
; x64compatible Windows only, in 64-bit mode (Program Files, the registry's 64-bit view): what SetupArchitecture=x64 sets as their
; defaults
SetupArchitecture=x64
; The console runs from Server 2022 (build 20348); the window needs build 22000 (crates/tmr-app/build.rs)
MinVersion=10.0.20348
ChangesEnvironment=yes
UninstallDisplayIcon={app}\tmr.exe
UninstallDisplayName=TMR (Test Memory R) {#AppVersion}
OutputBaseFilename=tmr-{#AppVersion}-setup
; The release compiler exports its x64 uninstaller stub for external signing, then consumes the signed file on the second pass.
#ifdef UninstallerTemplates
SignedUninstaller=yes
SignedUninstallerDir={#UninstallerTemplates}
#endif
SetupIconFile=..\crates\tmr-app\tmr.ico
VersionInfoVersion={#NumericVersion}
VersionInfoProductName=TMR (Test Memory R)
VersionInfoDescription=TMR (Test Memory R) setup
WizardStyle=modern
Compression=lzma2/max
SolidCompression=yes

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "addtopath"; Description: "Put tmr on the PATH, to run it from a console"
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked

[Dirs]
Name: "{app}\configs"; Permissions: users-modify; Flags: uninsneveruninstall; Check: NewSharedDir('configs')
Name: "{app}\configs"; Flags: uninsneveruninstall; Check: not IsAdminInstallMode
Name: "{app}\results"; Permissions: users-modify; Flags: uninsneveruninstall; Check: NewSharedDir('results')
Name: "{app}\results"; Flags: uninsneveruninstall; Check: not IsAdminInstallMode
Name: "{app}\logs"; Permissions: users-modify; Flags: uninsneveruninstall; Check: NewSharedDir('logs')
Name: "{app}\logs"; Flags: uninsneveruninstall; Check: not IsAdminInstallMode
Name: "{app}\settings"; Permissions: users-modify; Flags: uninsneveruninstall; Check: NewSharedDir('settings')
Name: "{app}\settings"; Flags: uninsneveruninstall; Check: not IsAdminInstallMode

[Files]
Source: "{#Stage}\tmr.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#Stage}\tmr.build.json"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#Stage}\docs\*"; DestDir: "{app}\docs"; Flags: ignoreversion recursesubdirs
Source: "{#Stage}\sounds\*"; DestDir: "{app}\sounds"; Flags: ignoreversion
; Ship the examples separately. An elevated upgrade must not write through an ordinary user's configs directory.
Source: "{#Stage}\configs\*"; DestDir: "{app}\examples"; Flags: ignoreversion
; Settings are created on first use. The ordinary launch imports earlier settings with the user's permissions.

[Icons]
; A double-click opens TMR's window (crates/tmr-app/src/launch.rs)
Name: "{autoprograms}\TMR"; Filename: "{app}\tmr.exe"; WorkingDir: "{app}"; Comment: "Test memory with TMR"
; The guide as GitHub shows it, for this version (a .md file may have no program to open it); docs\ has the file too
Name: "{autoprograms}\TMR guide"; Filename: "https://github.com/jlpetz/Test-Memory-R/blob/v{#AppVersion}/dist/docs/guide.md"
Name: "{autodesktop}\TMR"; Filename: "{app}\tmr.exe"; WorkingDir: "{app}"; Tasks: desktopicon

[Run]
Filename: "{app}\tmr.exe"; Description: "Open TMR"; Flags: nowait postinstall skipifsilent unchecked runasoriginaluser

[Messages]
FinishedLabel=TMR is installed. Ordinary runs keep their files beside tmr.exe. Administrator runs use a separate protected folder.%n%nThe window needs Windows App Runtime 2 (x64, version 2.6.4 or later). If the runtime is missing or too old, TMR offers to open Microsoft's download page. The console runs without it.

[Code]
const
  SystemEnvironment = 'SYSTEM\CurrentControlSet\Control\Session Manager\Environment';
  UserEnvironment = 'Environment';
  StartupRunKey = 'Software\Microsoft\Windows\CurrentVersion\Run';
  VCRedistKey = 'SOFTWARE\Microsoft\VisualStudio\14.0\VC\Runtimes\x64';

{ Grant ordinary users access only when creating shared data folders. Preserve per-user and existing folder permissions. }
function NewSharedDir(Name: String): Boolean;
begin
  Result := IsAdminInstallMode and not DirExists(ExpandConstant('{app}\') + Name);
end;

{ The PATH this install changes: the machine's for all users, the user's for one }
function EnvironmentRoot: Integer;
begin
  if IsAdminInstallMode then Result := HKEY_LOCAL_MACHINE else Result := HKEY_CURRENT_USER;
end;

function EnvironmentKey: String;
begin
  if IsAdminInstallMode then Result := SystemEnvironment else Result := UserEnvironment;
end;

{ Where Dir is among Path's entries, whatever their case: 0 when it isn't }
function PathEntry(Path, Dir: String): Integer;
begin
  Result := Pos(';' + Uppercase(Dir) + ';', ';' + Uppercase(Path) + ';');
end;

procedure AddToPath(Dir: String);
var
  Path: String;
begin
  if not RegQueryStringValue(EnvironmentRoot, EnvironmentKey, 'Path', Path) then Path := '';
  if PathEntry(Path, Dir) > 0 then exit;
  if (Path <> '') and (Copy(Path, Length(Path), 1) <> ';') then Path := Path + ';';
  RegWriteExpandStringValue(EnvironmentRoot, EnvironmentKey, 'Path', Path + Dir);
end;

procedure RemoveFromPath(Dir: String);
var
  Path: String;
  At: Integer;
begin
  if not RegQueryStringValue(EnvironmentRoot, EnvironmentKey, 'Path', Path) then exit;
  At := PathEntry(Path, Dir);
  if At = 0 then exit;
  Path := ';' + Path + ';';
  Delete(Path, At, Length(Dir) + 1);
  RegWriteExpandStringValue(EnvironmentRoot, EnvironmentKey, 'Path', Copy(Path, 2, Length(Path) - 2));
end;

{ TMR doesn't bundle the Visual C++ runtime (each PC keeps its one copy current), and won't start without it. winget installs it as a
  dependency, so a silent install doesn't ask. }
function InitializeSetup: Boolean;
var
  Installed: Cardinal;
begin
  Result := True;
  if WizardSilent then exit;
  if RegQueryDWordValue(HKEY_LOCAL_MACHINE, VCRedistKey, 'Installed', Installed) and (Installed = 1) then exit;
  Result := MsgBox('TMR needs the Microsoft Visual C++ Redistributable (x64), which this PC doesn''t have. TMR doesn''t bundle it, '
    + 'so that Windows keeps one copy up to date.' + #13#10#13#10
    + 'Get it from https://aka.ms/vs/17/release/vc_redist.x64.exe, or with:' + #13#10
    + 'winget install Microsoft.VCRedist.2015+.x64' + #13#10#13#10
    + 'Install TMR anyway?', mbConfirmation, MB_YESNO) = IDYES;
end;

procedure CurStepChanged(CurStep: TSetupStep);
begin
  if (CurStep = ssPostInstall) and WizardIsTaskSelected('addtopath') then AddToPath(ExpandConstant('{app}'));
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var
  Command: String;
begin
  if CurUninstallStep <> usPostUninstall then exit;
  RemoveFromPath(ExpandConstant('{app}'));
  if RegQueryStringValue(HKEY_CURRENT_USER, StartupRunKey, 'TMR', Command)
    and (CompareText(Command, '"' + ExpandConstant('{app}\tmr.exe') + '" --gui') = 0) then
    RegDeleteValue(HKEY_CURRENT_USER, StartupRunKey, 'TMR');
end;
