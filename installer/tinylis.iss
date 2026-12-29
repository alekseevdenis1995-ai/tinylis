; Сборка: ISCC.exe installer\tinylis.iss после cargo build --release. Результат: dist\tinylis-setup.exe
#define Exe "..\target\release\tinylis.exe"
#define Version GetVersionNumbersString(Exe)

[Setup]
AppId={{6B0E3C5E-6C1B-4E0B-9C57-3D0C9B7C1F42}
AppName=tinylis
AppVersion={#Version}
AppVerName=tinylis
VersionInfoVersion={#Version}
DefaultDirName={autopf}\tinylis
; без прав администратора: только для текущего пользователя
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0.17763
DisableDirPage=yes
DisableProgramGroupPage=yes
DisableReadyPage=yes
ShowLanguageDialog=no
WizardStyle=modern
SetupIconFile=tinylis.ico
UninstallDisplayIcon={app}\tinylis.exe
OutputDir=..\dist
OutputBaseFilename=tinylis-setup
Compression=lzma2/max
SolidCompression=yes
CloseApplications=no

[Languages]
Name: "ru"; MessagesFile: "compiler:Languages\Russian.isl"
Name: "en"; MessagesFile: "compiler:Default.isl"

[CustomMessages]
ru.Auto=Запускать вместе с Windows
en.Auto=Start with Windows
ru.WebView=Устанавливается компонент Microsoft WebView2 для окна настроек...
en.WebView=Installing Microsoft WebView2 for the settings window...
ru.Forget=Удалить также словарь и настройки?
en.Forget=Delete the dictionary and settings too?

[Tasks]
Name: "auto"; Description: "{cm:Auto}"

[Files]
Source: "{#Exe}"; DestDir: "{app}"; Flags: ignoreversion
Source: "licenses.txt"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\tinylis"; Filename: "{app}\tinylis.exe"

[Registry]
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: string; ValueName: "tinylis"; ValueData: """{app}\tinylis.exe"""; Tasks: auto; Check: not Updating

[Run]
Filename: "{app}\tinylis.exe"; Description: "{cm:LaunchProgram,tinylis}"; Flags: nowait postinstall skipifsilent
Filename: "{app}\tinylis.exe"; Flags: nowait; Check: Updating

[UninstallDelete]
; кэш окна настроек
Type: filesandordirs; Name: "{localappdata}\tinylis"

[Code]
// Установщик запустила сама программа: вернуть её после замены и не трогать автозапуск, его могли выключить в настройках.
function Updating: Boolean;
begin
  Result := ExpandConstant('{param:update|0}') = '1';
end;

// Просит программу закрыться, чтобы она убрала значок у часов, и завершает, если не послушалась.
procedure CloseApp;
var
  Window: HWND;
  Tries, Code: Integer;
begin
  Window := FindWindowByClassName('tinylis');
  if Window <> 0 then begin
    PostMessage(Window, $0010, 0, 0);
    for Tries := 1 to 20 do
      if CheckForMutexes('tinylis') then Sleep(100);
  end;
  Exec(ExpandConstant('{sys}\taskkill.exe'), '/F /IM tinylis.exe', '', SW_HIDE, ewWaitUntilTerminated, Code);
end;

// Окно настроек работает на WebView2. В Windows 11 он есть, в Windows 10 бывает не всегда.
function HasWebView: Boolean;
var
  Key, Version: String;
begin
  Key := 'Software\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}';
  Result := (RegQueryStringValue(HKLM32, Key, 'pv', Version) or RegQueryStringValue(HKCU, Key, 'pv', Version))
    and (Version <> '') and (Version <> '0.0.0.0');
end;

procedure CurStepChanged(Step: TSetupStep);
var
  Code: Integer;
begin
  if (Step = ssPostInstall) and not HasWebView then begin
    WizardForm.StatusLabel.Caption := CustomMessage('WebView');
    try
      DownloadTemporaryFile('https://go.microsoft.com/fwlink/p/?LinkId=2124703', 'webview2.exe', '', nil);
      Exec(ExpandConstant('{tmp}\webview2.exe'), '/silent /install', '', SW_HIDE, ewWaitUntilTerminated, Code);
    except
      // без интернета диктовка всё равно работает, а про WebView2 скажет сама программа
      Log(GetExceptionMessage);
    end;
  end;
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
begin
  CloseApp;
  Result := '';
end;

procedure CurUninstallStepChanged(Step: TUninstallStep);
begin
  if Step = usUninstall then begin
    CloseApp;
    // автозапуск могли включить и в самой программе
    RegDeleteValue(HKCU, 'Software\Microsoft\Windows\CurrentVersion\Run', 'tinylis');
  end;
  if (Step = usPostUninstall) and not UninstallSilent then
    if MsgBox(CustomMessage('Forget'), mbConfirmation, MB_YESNO or MB_DEFBUTTON2) = IDYES then
      DelTree(ExpandConstant('{userappdata}\tinylis'), True, True, True);
end;
