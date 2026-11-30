; Windows installer for auto-resume (Inno Setup 6). Saved as UTF-8 with a byte-order mark (it
; contains Chinese text). CI builds it from the release folder:
;
;   iscc /DAppVersion=0.1.0 /DSourceDir=<release folder> /DOutputDir=<out> /DIconFile=installer.ico installer.iss
;
; installer.ico (the app icon rising out of a box) is the setup program's own icon; the
; installed app and its Apps-list entry keep the app's icon.
;
; Per-user install, no admin rights: %LOCALAPPDATA%\Programs\auto-resume, a Start menu
; entry, an optional desktop shortcut and an uninstaller. Schedules and settings in
; %LOCALAPPDATA%\auto-resume are kept on uninstall.

#ifndef AppVersion
  #error AppVersion must be defined (/DAppVersion=...)
#endif
#ifndef SourceDir
  #error SourceDir must be defined (/DSourceDir=...)
#endif
#ifndef OutputDir
  #define OutputDir "."
#endif

#define AppName "auto-resume"
#define AppExe "auto-resume-desktop.exe"
#define AppUrl "https://github.com/Rigel-Prometheus/auto-resume-for-codex"

[Setup]
; Fixed for this product forever: upgrades and the uninstaller find earlier installs by it.
AppId={{76C79FD0-CD6F-40D4-90A3-EC20CF7C9AA7}
AppName={#AppName}
AppVersion={#AppVersion}
AppVerName={#AppName} {#AppVersion}
AppPublisher=auto-resume contributors
AppPublisherURL={#AppUrl}
AppSupportURL={#AppUrl}/issues
AppUpdatesURL={#AppUrl}/releases
DefaultDirName={autopf}\{#AppName}
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
LicenseFile={#SourceDir}\LICENSE.txt
OutputDir={#OutputDir}
OutputBaseFilename={#AppName}-v{#AppVersion}-windows-x64-setup
#ifdef IconFile
SetupIconFile={#IconFile}
#endif
UninstallDisplayIcon={app}\{#AppExe}
UninstallDisplayName={#AppName}
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern
; The app holds this mutex while running: setup and uninstall ask to close it first.
AppMutex=auto-resume-desktop
CloseApplications=yes

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"
#if FileExists(CompilerPath + "Languages\ChineseSimplified.isl")
Name: "chinesesimplified"; MessagesFile: "compiler:Languages\ChineseSimplified.isl"
#endif

[CustomMessages]
english.DeleteUserData=Also delete your schedules and settings?%n%n%1%n%nChoose No to keep them for a later reinstall.
#if FileExists(CompilerPath + "Languages\ChineseSimplified.isl")
chinesesimplified.DeleteUserData=是否同时删除你的计划和设置？%n%n%1%n%n选择“否”可以保留它们，以便日后重新安装时继续使用。
#endif

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked

[Files]
Source: "{#SourceDir}\*"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\{#AppName}"; Filename: "{app}\{#AppExe}"
Name: "{autodesktop}\{#AppName}"; Filename: "{app}\{#AppExe}"; Tasks: desktopicon

[Registry]
; The app's own "Open at login" value (it creates it only if the user ticks it): removed on uninstall.
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: none; ValueName: "auto-resume"; Flags: uninsdeletevalue dontcreatekey

[Run]
Filename: "{app}\{#AppExe}"; Description: "{cm:LaunchProgram,{#AppName}}"; Flags: nowait postinstall skipifsilent
; The app's own "Install" update runs this setup silently with /autoresumeupdate=1:
; start the new version afterwards (the line above is skipped in silent mode).
Filename: "{app}\{#AppExe}"; Flags: nowait; Check: IsAutoResumeUpdate

[UninstallDelete]
; The embedded browser's (WebView2) cache: no user data, always removed.
Type: filesandordirs; Name: "{localappdata}\io.github.rigel-prometheus.auto-resume"

[Code]
function IsAutoResumeUpdate: Boolean;
begin
  Result := ExpandConstant('{param:autoresumeupdate|0}') = '1';
end;

// Schedules, settings and the log (%LOCALAPPDATA%\auto-resume): deleted only when the
// user says so, after the program is removed. A silent uninstall keeps them;
// upgrades don't uninstall at all.
procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var
  Data: String;
begin
  if (CurUninstallStep = usPostUninstall) and not UninstallSilent then
  begin
    Data := ExpandConstant('{localappdata}\auto-resume');
    if DirExists(Data) and
       (MsgBox(FmtMessage(CustomMessage('DeleteUserData'), [Data]), mbConfirmation, MB_YESNO or MB_DEFBUTTON2) = IDYES) then
      DelTree(Data, True, True, True);
  end;
end;
