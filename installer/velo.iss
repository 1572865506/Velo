; Velo 安装脚本（Inno Setup 6）
; 编译：ISCC.exe installer\velo.iss

[Setup]
AppId={{B7F3C2A1-5E6D-4C8B-9A71-2F0D4E6C8B13}
AppName=Velo
AppVersion=0.1.6
AppVerName=Velo 0.1.6
AppPublisher=Velo
DefaultDirName={localappdata}\Programs\Velo
DefaultGroupName=Velo
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
OutputDir=dist
OutputBaseFilename=Velo-Setup-0.1.6
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern
ChangesAssociations=yes
CloseApplications=yes
SetupLogging=yes
UninstallDisplayIcon={app}\Velo.exe
VersionInfoVersion=0.1.6.0
VersionInfoDescription=Velo Installer
VersionInfoProductName=Velo
SetupIconFile=..\assets\velo.ico

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "Create a desktop shortcut"; GroupDescription: "Additional shortcuts:"
Name: "fileassoc"; Description: "Associate all supported image, RAW, PSD/PSB, SVG, vector, AI, EPS and PDF files with Velo (with Explorer thumbnails)"; GroupDescription: "System integration:"

[Files]
Source: "..\target\release\velo.exe"; DestDir: "{app}"; DestName: "Velo.exe"; Flags: ignoreversion
Source: "..\target\release\VeloThumb.dll"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\Velo"; Filename: "{app}\Velo.exe"
Name: "{autodesktop}\Velo"; Filename: "{app}\Velo.exe"; Tasks: desktopicon

[Run]
Filename: "{app}\Velo.exe"; Description: "Launch Velo"; Flags: nowait postinstall skipifsilent
; 软件内自动更新走静默安装：安装完成后自动启动新版
Filename: "{app}\Velo.exe"; Flags: nowait; Check: WizardSilent
Filename: "{sys}\ie4uinit.exe"; Parameters: "-show"; Flags: runhidden waituntilterminated; Tasks: fileassoc

[Registry]
Root: HKCU; Subkey: "Software\Classes\Velo.Image"; ValueType: string; ValueName: ""; ValueData: "Velo Image"; Flags: uninsdeletekey; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\Velo.Image\DefaultIcon"; ValueType: string; ValueName: ""; ValueData: "{app}\Velo.exe,0"; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\Velo.Image\shell\open\command"; ValueType: string; ValueName: ""; ValueData: """{app}\Velo.exe"" ""%1"""; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\Velo.Image\Application"; ValueType: string; ValueName: "ApplicationName"; ValueData: "Velo"; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\Velo.Raw"; ValueType: string; ValueName: ""; ValueData: "Velo RAW Image"; Flags: uninsdeletekey; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\Velo.Raw\DefaultIcon"; ValueType: string; ValueName: ""; ValueData: "{app}\Velo.exe,0"; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\Velo.Raw\shell\open\command"; ValueType: string; ValueName: ""; ValueData: """{app}\Velo.exe"" ""%1"""; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\Velo.Raw\Application"; ValueType: string; ValueName: "ApplicationName"; ValueData: "Velo"; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\Velo.PDF"; ValueType: string; ValueName: ""; ValueData: "Velo PDF Document"; Flags: uninsdeletekey; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\Velo.PDF\DefaultIcon"; ValueType: string; ValueName: ""; ValueData: "{app}\Velo.exe,0"; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\Velo.PDF\shell\open\command"; ValueType: string; ValueName: ""; ValueData: """{app}\Velo.exe"" ""%1"""; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\Velo.PDF\Application"; ValueType: string; ValueName: "ApplicationName"; ValueData: "Velo"; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\Velo.AI"; ValueType: string; ValueName: ""; ValueData: "Velo AI Artwork"; Flags: uninsdeletekey; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\Velo.AI\DefaultIcon"; ValueType: string; ValueName: ""; ValueData: "{app}\Velo.exe,0"; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\Velo.AI\shell\open\command"; ValueType: string; ValueName: ""; ValueData: """{app}\Velo.exe"" ""%1"""; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\Velo.AI\Application"; ValueType: string; ValueName: "ApplicationName"; ValueData: "Velo"; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\Velo.EPS"; ValueType: string; ValueName: ""; ValueData: "Velo EPS Document"; Flags: uninsdeletekey; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\Velo.EPS\DefaultIcon"; ValueType: string; ValueName: ""; ValueData: "{app}\Velo.exe,0"; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\Velo.EPS\shell\open\command"; ValueType: string; ValueName: ""; ValueData: """{app}\Velo.exe"" ""%1"""; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\Velo.EPS\Application"; ValueType: string; ValueName: "ApplicationName"; ValueData: "Velo"; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\Applications\Velo.exe"; ValueType: string; ValueName: "FriendlyAppName"; ValueData: "Velo"; Flags: uninsdeletekey; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\Applications\Velo.exe\DefaultIcon"; ValueType: string; ValueName: ""; ValueData: "{app}\Velo.exe,0"; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\Applications\Velo.exe\shell\open\command"; ValueType: string; ValueName: ""; ValueData: """{app}\Velo.exe"" ""%1"""; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\CLSID\{{A7D3B5F0-9C6E-4E3D-8A65-1F2C3D4E5F60}"; ValueType: string; ValueName: ""; ValueData: "Velo Thumbnail Provider"; Flags: uninsdeletekey; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\CLSID\{{A7D3B5F0-9C6E-4E3D-8A65-1F2C3D4E5F60}\InprocServer32"; ValueType: string; ValueName: ""; ValueData: "{app}\VeloThumb.dll"; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\CLSID\{{A7D3B5F0-9C6E-4E3D-8A65-1F2C3D4E5F60}\InprocServer32"; ValueType: string; ValueName: "ThreadingModel"; ValueData: "Apartment"; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\Velo.Image\ShellEx\{{e357fccd-a995-4576-b01f-234630154e96}"; ValueType: string; ValueName: ""; ValueData: "{{A7D3B5F0-9C6E-4E3D-8A65-1F2C3D4E5F60}"; Flags: uninsdeletekey; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\Velo.Raw\ShellEx\{{e357fccd-a995-4576-b01f-234630154e96}"; ValueType: string; ValueName: ""; ValueData: "{{A7D3B5F0-9C6E-4E3D-8A65-1F2C3D4E5F60}"; Flags: uninsdeletekey; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\Velo.PDF\ShellEx\{{e357fccd-a995-4576-b01f-234630154e96}"; ValueType: string; ValueName: ""; ValueData: "{{A7D3B5F0-9C6E-4E3D-8A65-1F2C3D4E5F60}"; Flags: uninsdeletekey; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\Velo.AI\ShellEx\{{e357fccd-a995-4576-b01f-234630154e96}"; ValueType: string; ValueName: ""; ValueData: "{{A7D3B5F0-9C6E-4E3D-8A65-1F2C3D4E5F60}"; Flags: uninsdeletekey; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\Velo.EPS\ShellEx\{{e357fccd-a995-4576-b01f-234630154e96}"; ValueType: string; ValueName: ""; ValueData: "{{A7D3B5F0-9C6E-4E3D-8A65-1F2C3D4E5F60}"; Flags: uninsdeletekey; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.png"; ValueType: string; ValueName: ""; ValueData: "Velo.Image"; Flags: uninsdeletevalue; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.png\OpenWithProgids"; ValueType: none; ValueName: "Velo.Image"; ValueData: ""; Flags: uninsdeletevalue; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\Applications\Velo.exe\SupportedTypes"; ValueType: string; ValueName: ".png"; ValueData: ""; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.png\ShellEx\{{e357fccd-a995-4576-b01f-234630154e96}"; ValueType: string; ValueName: ""; ValueData: "{{A7D3B5F0-9C6E-4E3D-8A65-1F2C3D4E5F60}"; Flags: uninsdeletekey; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.jpg"; ValueType: string; ValueName: ""; ValueData: "Velo.Image"; Flags: uninsdeletevalue; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.jpg\OpenWithProgids"; ValueType: none; ValueName: "Velo.Image"; ValueData: ""; Flags: uninsdeletevalue; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\Applications\Velo.exe\SupportedTypes"; ValueType: string; ValueName: ".jpg"; ValueData: ""; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.jpg\ShellEx\{{e357fccd-a995-4576-b01f-234630154e96}"; ValueType: string; ValueName: ""; ValueData: "{{A7D3B5F0-9C6E-4E3D-8A65-1F2C3D4E5F60}"; Flags: uninsdeletekey; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.jpeg"; ValueType: string; ValueName: ""; ValueData: "Velo.Image"; Flags: uninsdeletevalue; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.jpeg\OpenWithProgids"; ValueType: none; ValueName: "Velo.Image"; ValueData: ""; Flags: uninsdeletevalue; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\Applications\Velo.exe\SupportedTypes"; ValueType: string; ValueName: ".jpeg"; ValueData: ""; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.jpeg\ShellEx\{{e357fccd-a995-4576-b01f-234630154e96}"; ValueType: string; ValueName: ""; ValueData: "{{A7D3B5F0-9C6E-4E3D-8A65-1F2C3D4E5F60}"; Flags: uninsdeletekey; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.jpe"; ValueType: string; ValueName: ""; ValueData: "Velo.Image"; Flags: uninsdeletevalue; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.jpe\OpenWithProgids"; ValueType: none; ValueName: "Velo.Image"; ValueData: ""; Flags: uninsdeletevalue; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\Applications\Velo.exe\SupportedTypes"; ValueType: string; ValueName: ".jpe"; ValueData: ""; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.jpe\ShellEx\{{e357fccd-a995-4576-b01f-234630154e96}"; ValueType: string; ValueName: ""; ValueData: "{{A7D3B5F0-9C6E-4E3D-8A65-1F2C3D4E5F60}"; Flags: uninsdeletekey; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.jfif"; ValueType: string; ValueName: ""; ValueData: "Velo.Image"; Flags: uninsdeletevalue; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.jfif\OpenWithProgids"; ValueType: none; ValueName: "Velo.Image"; ValueData: ""; Flags: uninsdeletevalue; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\Applications\Velo.exe\SupportedTypes"; ValueType: string; ValueName: ".jfif"; ValueData: ""; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.jfif\ShellEx\{{e357fccd-a995-4576-b01f-234630154e96}"; ValueType: string; ValueName: ""; ValueData: "{{A7D3B5F0-9C6E-4E3D-8A65-1F2C3D4E5F60}"; Flags: uninsdeletekey; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.webp"; ValueType: string; ValueName: ""; ValueData: "Velo.Image"; Flags: uninsdeletevalue; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.webp\OpenWithProgids"; ValueType: none; ValueName: "Velo.Image"; ValueData: ""; Flags: uninsdeletevalue; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\Applications\Velo.exe\SupportedTypes"; ValueType: string; ValueName: ".webp"; ValueData: ""; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.webp\ShellEx\{{e357fccd-a995-4576-b01f-234630154e96}"; ValueType: string; ValueName: ""; ValueData: "{{A7D3B5F0-9C6E-4E3D-8A65-1F2C3D4E5F60}"; Flags: uninsdeletekey; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.gif"; ValueType: string; ValueName: ""; ValueData: "Velo.Image"; Flags: uninsdeletevalue; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.gif\OpenWithProgids"; ValueType: none; ValueName: "Velo.Image"; ValueData: ""; Flags: uninsdeletevalue; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\Applications\Velo.exe\SupportedTypes"; ValueType: string; ValueName: ".gif"; ValueData: ""; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.gif\ShellEx\{{e357fccd-a995-4576-b01f-234630154e96}"; ValueType: string; ValueName: ""; ValueData: "{{A7D3B5F0-9C6E-4E3D-8A65-1F2C3D4E5F60}"; Flags: uninsdeletekey; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.bmp"; ValueType: string; ValueName: ""; ValueData: "Velo.Image"; Flags: uninsdeletevalue; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.bmp\OpenWithProgids"; ValueType: none; ValueName: "Velo.Image"; ValueData: ""; Flags: uninsdeletevalue; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\Applications\Velo.exe\SupportedTypes"; ValueType: string; ValueName: ".bmp"; ValueData: ""; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.bmp\ShellEx\{{e357fccd-a995-4576-b01f-234630154e96}"; ValueType: string; ValueName: ""; ValueData: "{{A7D3B5F0-9C6E-4E3D-8A65-1F2C3D4E5F60}"; Flags: uninsdeletekey; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.ico"; ValueType: string; ValueName: ""; ValueData: "Velo.Image"; Flags: uninsdeletevalue; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.ico\OpenWithProgids"; ValueType: none; ValueName: "Velo.Image"; ValueData: ""; Flags: uninsdeletevalue; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\Applications\Velo.exe\SupportedTypes"; ValueType: string; ValueName: ".ico"; ValueData: ""; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.ico\ShellEx\{{e357fccd-a995-4576-b01f-234630154e96}"; ValueType: string; ValueName: ""; ValueData: "{{A7D3B5F0-9C6E-4E3D-8A65-1F2C3D4E5F60}"; Flags: uninsdeletekey; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.tif"; ValueType: string; ValueName: ""; ValueData: "Velo.Image"; Flags: uninsdeletevalue; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.tif\OpenWithProgids"; ValueType: none; ValueName: "Velo.Image"; ValueData: ""; Flags: uninsdeletevalue; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\Applications\Velo.exe\SupportedTypes"; ValueType: string; ValueName: ".tif"; ValueData: ""; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.tif\ShellEx\{{e357fccd-a995-4576-b01f-234630154e96}"; ValueType: string; ValueName: ""; ValueData: "{{A7D3B5F0-9C6E-4E3D-8A65-1F2C3D4E5F60}"; Flags: uninsdeletekey; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.tiff"; ValueType: string; ValueName: ""; ValueData: "Velo.Image"; Flags: uninsdeletevalue; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.tiff\OpenWithProgids"; ValueType: none; ValueName: "Velo.Image"; ValueData: ""; Flags: uninsdeletevalue; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\Applications\Velo.exe\SupportedTypes"; ValueType: string; ValueName: ".tiff"; ValueData: ""; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.tiff\ShellEx\{{e357fccd-a995-4576-b01f-234630154e96}"; ValueType: string; ValueName: ""; ValueData: "{{A7D3B5F0-9C6E-4E3D-8A65-1F2C3D4E5F60}"; Flags: uninsdeletekey; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.tga"; ValueType: string; ValueName: ""; ValueData: "Velo.Image"; Flags: uninsdeletevalue; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.tga\OpenWithProgids"; ValueType: none; ValueName: "Velo.Image"; ValueData: ""; Flags: uninsdeletevalue; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\Applications\Velo.exe\SupportedTypes"; ValueType: string; ValueName: ".tga"; ValueData: ""; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.tga\ShellEx\{{e357fccd-a995-4576-b01f-234630154e96}"; ValueType: string; ValueName: ""; ValueData: "{{A7D3B5F0-9C6E-4E3D-8A65-1F2C3D4E5F60}"; Flags: uninsdeletekey; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.pnm"; ValueType: string; ValueName: ""; ValueData: "Velo.Image"; Flags: uninsdeletevalue; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.pnm\OpenWithProgids"; ValueType: none; ValueName: "Velo.Image"; ValueData: ""; Flags: uninsdeletevalue; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\Applications\Velo.exe\SupportedTypes"; ValueType: string; ValueName: ".pnm"; ValueData: ""; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.pnm\ShellEx\{{e357fccd-a995-4576-b01f-234630154e96}"; ValueType: string; ValueName: ""; ValueData: "{{A7D3B5F0-9C6E-4E3D-8A65-1F2C3D4E5F60}"; Flags: uninsdeletekey; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.ppm"; ValueType: string; ValueName: ""; ValueData: "Velo.Image"; Flags: uninsdeletevalue; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.ppm\OpenWithProgids"; ValueType: none; ValueName: "Velo.Image"; ValueData: ""; Flags: uninsdeletevalue; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\Applications\Velo.exe\SupportedTypes"; ValueType: string; ValueName: ".ppm"; ValueData: ""; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.ppm\ShellEx\{{e357fccd-a995-4576-b01f-234630154e96}"; ValueType: string; ValueName: ""; ValueData: "{{A7D3B5F0-9C6E-4E3D-8A65-1F2C3D4E5F60}"; Flags: uninsdeletekey; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.pgm"; ValueType: string; ValueName: ""; ValueData: "Velo.Image"; Flags: uninsdeletevalue; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.pgm\OpenWithProgids"; ValueType: none; ValueName: "Velo.Image"; ValueData: ""; Flags: uninsdeletevalue; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\Applications\Velo.exe\SupportedTypes"; ValueType: string; ValueName: ".pgm"; ValueData: ""; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.pgm\ShellEx\{{e357fccd-a995-4576-b01f-234630154e96}"; ValueType: string; ValueName: ""; ValueData: "{{A7D3B5F0-9C6E-4E3D-8A65-1F2C3D4E5F60}"; Flags: uninsdeletekey; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.pbm"; ValueType: string; ValueName: ""; ValueData: "Velo.Image"; Flags: uninsdeletevalue; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.pbm\OpenWithProgids"; ValueType: none; ValueName: "Velo.Image"; ValueData: ""; Flags: uninsdeletevalue; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\Applications\Velo.exe\SupportedTypes"; ValueType: string; ValueName: ".pbm"; ValueData: ""; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.pbm\ShellEx\{{e357fccd-a995-4576-b01f-234630154e96}"; ValueType: string; ValueName: ""; ValueData: "{{A7D3B5F0-9C6E-4E3D-8A65-1F2C3D4E5F60}"; Flags: uninsdeletekey; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.qoi"; ValueType: string; ValueName: ""; ValueData: "Velo.Image"; Flags: uninsdeletevalue; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.qoi\OpenWithProgids"; ValueType: none; ValueName: "Velo.Image"; ValueData: ""; Flags: uninsdeletevalue; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\Applications\Velo.exe\SupportedTypes"; ValueType: string; ValueName: ".qoi"; ValueData: ""; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.qoi\ShellEx\{{e357fccd-a995-4576-b01f-234630154e96}"; ValueType: string; ValueName: ""; ValueData: "{{A7D3B5F0-9C6E-4E3D-8A65-1F2C3D4E5F60}"; Flags: uninsdeletekey; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.dds"; ValueType: string; ValueName: ""; ValueData: "Velo.Image"; Flags: uninsdeletevalue; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.dds\OpenWithProgids"; ValueType: none; ValueName: "Velo.Image"; ValueData: ""; Flags: uninsdeletevalue; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\Applications\Velo.exe\SupportedTypes"; ValueType: string; ValueName: ".dds"; ValueData: ""; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.dds\ShellEx\{{e357fccd-a995-4576-b01f-234630154e96}"; ValueType: string; ValueName: ""; ValueData: "{{A7D3B5F0-9C6E-4E3D-8A65-1F2C3D4E5F60}"; Flags: uninsdeletekey; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.hdr"; ValueType: string; ValueName: ""; ValueData: "Velo.Image"; Flags: uninsdeletevalue; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.hdr\OpenWithProgids"; ValueType: none; ValueName: "Velo.Image"; ValueData: ""; Flags: uninsdeletevalue; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\Applications\Velo.exe\SupportedTypes"; ValueType: string; ValueName: ".hdr"; ValueData: ""; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.hdr\ShellEx\{{e357fccd-a995-4576-b01f-234630154e96}"; ValueType: string; ValueName: ""; ValueData: "{{A7D3B5F0-9C6E-4E3D-8A65-1F2C3D4E5F60}"; Flags: uninsdeletekey; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.exr"; ValueType: string; ValueName: ""; ValueData: "Velo.Image"; Flags: uninsdeletevalue; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.exr\OpenWithProgids"; ValueType: none; ValueName: "Velo.Image"; ValueData: ""; Flags: uninsdeletevalue; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\Applications\Velo.exe\SupportedTypes"; ValueType: string; ValueName: ".exr"; ValueData: ""; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.exr\ShellEx\{{e357fccd-a995-4576-b01f-234630154e96}"; ValueType: string; ValueName: ""; ValueData: "{{A7D3B5F0-9C6E-4E3D-8A65-1F2C3D4E5F60}"; Flags: uninsdeletekey; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.ff"; ValueType: string; ValueName: ""; ValueData: "Velo.Image"; Flags: uninsdeletevalue; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.ff\OpenWithProgids"; ValueType: none; ValueName: "Velo.Image"; ValueData: ""; Flags: uninsdeletevalue; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\Applications\Velo.exe\SupportedTypes"; ValueType: string; ValueName: ".ff"; ValueData: ""; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.ff\ShellEx\{{e357fccd-a995-4576-b01f-234630154e96}"; ValueType: string; ValueName: ""; ValueData: "{{A7D3B5F0-9C6E-4E3D-8A65-1F2C3D4E5F60}"; Flags: uninsdeletekey; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.svg"; ValueType: string; ValueName: ""; ValueData: "Velo.Image"; Flags: uninsdeletevalue; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.svg\OpenWithProgids"; ValueType: none; ValueName: "Velo.Image"; ValueData: ""; Flags: uninsdeletevalue; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\Applications\Velo.exe\SupportedTypes"; ValueType: string; ValueName: ".svg"; ValueData: ""; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.svg\ShellEx\{{e357fccd-a995-4576-b01f-234630154e96}"; ValueType: string; ValueName: ""; ValueData: "{{A7D3B5F0-9C6E-4E3D-8A65-1F2C3D4E5F60}"; Flags: uninsdeletekey; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.svgz"; ValueType: string; ValueName: ""; ValueData: "Velo.Image"; Flags: uninsdeletevalue; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.svgz\OpenWithProgids"; ValueType: none; ValueName: "Velo.Image"; ValueData: ""; Flags: uninsdeletevalue; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\Applications\Velo.exe\SupportedTypes"; ValueType: string; ValueName: ".svgz"; ValueData: ""; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.svgz\ShellEx\{{e357fccd-a995-4576-b01f-234630154e96}"; ValueType: string; ValueName: ""; ValueData: "{{A7D3B5F0-9C6E-4E3D-8A65-1F2C3D4E5F60}"; Flags: uninsdeletekey; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.emf"; ValueType: string; ValueName: ""; ValueData: "Velo.Image"; Flags: uninsdeletevalue; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.emf\OpenWithProgids"; ValueType: none; ValueName: "Velo.Image"; ValueData: ""; Flags: uninsdeletevalue; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\Applications\Velo.exe\SupportedTypes"; ValueType: string; ValueName: ".emf"; ValueData: ""; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.emf\ShellEx\{{e357fccd-a995-4576-b01f-234630154e96}"; ValueType: string; ValueName: ""; ValueData: "{{A7D3B5F0-9C6E-4E3D-8A65-1F2C3D4E5F60}"; Flags: uninsdeletekey; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.heic"; ValueType: string; ValueName: ""; ValueData: "Velo.Image"; Flags: uninsdeletevalue; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.heic\OpenWithProgids"; ValueType: none; ValueName: "Velo.Image"; ValueData: ""; Flags: uninsdeletevalue; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\Applications\Velo.exe\SupportedTypes"; ValueType: string; ValueName: ".heic"; ValueData: ""; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.heic\ShellEx\{{e357fccd-a995-4576-b01f-234630154e96}"; ValueType: string; ValueName: ""; ValueData: "{{A7D3B5F0-9C6E-4E3D-8A65-1F2C3D4E5F60}"; Flags: uninsdeletekey; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.heif"; ValueType: string; ValueName: ""; ValueData: "Velo.Image"; Flags: uninsdeletevalue; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.heif\OpenWithProgids"; ValueType: none; ValueName: "Velo.Image"; ValueData: ""; Flags: uninsdeletevalue; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\Applications\Velo.exe\SupportedTypes"; ValueType: string; ValueName: ".heif"; ValueData: ""; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.heif\ShellEx\{{e357fccd-a995-4576-b01f-234630154e96}"; ValueType: string; ValueName: ""; ValueData: "{{A7D3B5F0-9C6E-4E3D-8A65-1F2C3D4E5F60}"; Flags: uninsdeletekey; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.avif"; ValueType: string; ValueName: ""; ValueData: "Velo.Image"; Flags: uninsdeletevalue; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.avif\OpenWithProgids"; ValueType: none; ValueName: "Velo.Image"; ValueData: ""; Flags: uninsdeletevalue; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\Applications\Velo.exe\SupportedTypes"; ValueType: string; ValueName: ".avif"; ValueData: ""; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.avif\ShellEx\{{e357fccd-a995-4576-b01f-234630154e96}"; ValueType: string; ValueName: ""; ValueData: "{{A7D3B5F0-9C6E-4E3D-8A65-1F2C3D4E5F60}"; Flags: uninsdeletekey; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.avifs"; ValueType: string; ValueName: ""; ValueData: "Velo.Image"; Flags: uninsdeletevalue; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.avifs\OpenWithProgids"; ValueType: none; ValueName: "Velo.Image"; ValueData: ""; Flags: uninsdeletevalue; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\Applications\Velo.exe\SupportedTypes"; ValueType: string; ValueName: ".avifs"; ValueData: ""; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.avifs\ShellEx\{{e357fccd-a995-4576-b01f-234630154e96}"; ValueType: string; ValueName: ""; ValueData: "{{A7D3B5F0-9C6E-4E3D-8A65-1F2C3D4E5F60}"; Flags: uninsdeletekey; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.jxl"; ValueType: string; ValueName: ""; ValueData: "Velo.Image"; Flags: uninsdeletevalue; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.jxl\OpenWithProgids"; ValueType: none; ValueName: "Velo.Image"; ValueData: ""; Flags: uninsdeletevalue; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\Applications\Velo.exe\SupportedTypes"; ValueType: string; ValueName: ".jxl"; ValueData: ""; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.jxl\ShellEx\{{e357fccd-a995-4576-b01f-234630154e96}"; ValueType: string; ValueName: ""; ValueData: "{{A7D3B5F0-9C6E-4E3D-8A65-1F2C3D4E5F60}"; Flags: uninsdeletekey; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.psd"; ValueType: string; ValueName: ""; ValueData: "Velo.Image"; Flags: uninsdeletevalue; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.psd\OpenWithProgids"; ValueType: none; ValueName: "Velo.Image"; ValueData: ""; Flags: uninsdeletevalue; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\Applications\Velo.exe\SupportedTypes"; ValueType: string; ValueName: ".psd"; ValueData: ""; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.psd\ShellEx\{{e357fccd-a995-4576-b01f-234630154e96}"; ValueType: string; ValueName: ""; ValueData: "{{A7D3B5F0-9C6E-4E3D-8A65-1F2C3D4E5F60}"; Flags: uninsdeletekey; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.psb"; ValueType: string; ValueName: ""; ValueData: "Velo.Image"; Flags: uninsdeletevalue; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.psb\OpenWithProgids"; ValueType: none; ValueName: "Velo.Image"; ValueData: ""; Flags: uninsdeletevalue; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\Applications\Velo.exe\SupportedTypes"; ValueType: string; ValueName: ".psb"; ValueData: ""; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.psb\ShellEx\{{e357fccd-a995-4576-b01f-234630154e96}"; ValueType: string; ValueName: ""; ValueData: "{{A7D3B5F0-9C6E-4E3D-8A65-1F2C3D4E5F60}"; Flags: uninsdeletekey; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.dng"; ValueType: string; ValueName: ""; ValueData: "Velo.Raw"; Flags: uninsdeletevalue; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.dng\OpenWithProgids"; ValueType: none; ValueName: "Velo.Raw"; ValueData: ""; Flags: uninsdeletevalue; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\Applications\Velo.exe\SupportedTypes"; ValueType: string; ValueName: ".dng"; ValueData: ""; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.dng\ShellEx\{{e357fccd-a995-4576-b01f-234630154e96}"; ValueType: string; ValueName: ""; ValueData: "{{A7D3B5F0-9C6E-4E3D-8A65-1F2C3D4E5F60}"; Flags: uninsdeletekey; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.cr2"; ValueType: string; ValueName: ""; ValueData: "Velo.Raw"; Flags: uninsdeletevalue; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.cr2\OpenWithProgids"; ValueType: none; ValueName: "Velo.Raw"; ValueData: ""; Flags: uninsdeletevalue; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\Applications\Velo.exe\SupportedTypes"; ValueType: string; ValueName: ".cr2"; ValueData: ""; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.cr2\ShellEx\{{e357fccd-a995-4576-b01f-234630154e96}"; ValueType: string; ValueName: ""; ValueData: "{{A7D3B5F0-9C6E-4E3D-8A65-1F2C3D4E5F60}"; Flags: uninsdeletekey; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.cr3"; ValueType: string; ValueName: ""; ValueData: "Velo.Raw"; Flags: uninsdeletevalue; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.cr3\OpenWithProgids"; ValueType: none; ValueName: "Velo.Raw"; ValueData: ""; Flags: uninsdeletevalue; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\Applications\Velo.exe\SupportedTypes"; ValueType: string; ValueName: ".cr3"; ValueData: ""; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.cr3\ShellEx\{{e357fccd-a995-4576-b01f-234630154e96}"; ValueType: string; ValueName: ""; ValueData: "{{A7D3B5F0-9C6E-4E3D-8A65-1F2C3D4E5F60}"; Flags: uninsdeletekey; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.crw"; ValueType: string; ValueName: ""; ValueData: "Velo.Raw"; Flags: uninsdeletevalue; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.crw\OpenWithProgids"; ValueType: none; ValueName: "Velo.Raw"; ValueData: ""; Flags: uninsdeletevalue; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\Applications\Velo.exe\SupportedTypes"; ValueType: string; ValueName: ".crw"; ValueData: ""; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.crw\ShellEx\{{e357fccd-a995-4576-b01f-234630154e96}"; ValueType: string; ValueName: ""; ValueData: "{{A7D3B5F0-9C6E-4E3D-8A65-1F2C3D4E5F60}"; Flags: uninsdeletekey; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.nef"; ValueType: string; ValueName: ""; ValueData: "Velo.Raw"; Flags: uninsdeletevalue; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.nef\OpenWithProgids"; ValueType: none; ValueName: "Velo.Raw"; ValueData: ""; Flags: uninsdeletevalue; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\Applications\Velo.exe\SupportedTypes"; ValueType: string; ValueName: ".nef"; ValueData: ""; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.nef\ShellEx\{{e357fccd-a995-4576-b01f-234630154e96}"; ValueType: string; ValueName: ""; ValueData: "{{A7D3B5F0-9C6E-4E3D-8A65-1F2C3D4E5F60}"; Flags: uninsdeletekey; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.nrw"; ValueType: string; ValueName: ""; ValueData: "Velo.Raw"; Flags: uninsdeletevalue; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.nrw\OpenWithProgids"; ValueType: none; ValueName: "Velo.Raw"; ValueData: ""; Flags: uninsdeletevalue; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\Applications\Velo.exe\SupportedTypes"; ValueType: string; ValueName: ".nrw"; ValueData: ""; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.nrw\ShellEx\{{e357fccd-a995-4576-b01f-234630154e96}"; ValueType: string; ValueName: ""; ValueData: "{{A7D3B5F0-9C6E-4E3D-8A65-1F2C3D4E5F60}"; Flags: uninsdeletekey; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.arw"; ValueType: string; ValueName: ""; ValueData: "Velo.Raw"; Flags: uninsdeletevalue; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.arw\OpenWithProgids"; ValueType: none; ValueName: "Velo.Raw"; ValueData: ""; Flags: uninsdeletevalue; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\Applications\Velo.exe\SupportedTypes"; ValueType: string; ValueName: ".arw"; ValueData: ""; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.arw\ShellEx\{{e357fccd-a995-4576-b01f-234630154e96}"; ValueType: string; ValueName: ""; ValueData: "{{A7D3B5F0-9C6E-4E3D-8A65-1F2C3D4E5F60}"; Flags: uninsdeletekey; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.srf"; ValueType: string; ValueName: ""; ValueData: "Velo.Raw"; Flags: uninsdeletevalue; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.srf\OpenWithProgids"; ValueType: none; ValueName: "Velo.Raw"; ValueData: ""; Flags: uninsdeletevalue; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\Applications\Velo.exe\SupportedTypes"; ValueType: string; ValueName: ".srf"; ValueData: ""; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.srf\ShellEx\{{e357fccd-a995-4576-b01f-234630154e96}"; ValueType: string; ValueName: ""; ValueData: "{{A7D3B5F0-9C6E-4E3D-8A65-1F2C3D4E5F60}"; Flags: uninsdeletekey; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.sr2"; ValueType: string; ValueName: ""; ValueData: "Velo.Raw"; Flags: uninsdeletevalue; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.sr2\OpenWithProgids"; ValueType: none; ValueName: "Velo.Raw"; ValueData: ""; Flags: uninsdeletevalue; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\Applications\Velo.exe\SupportedTypes"; ValueType: string; ValueName: ".sr2"; ValueData: ""; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.sr2\ShellEx\{{e357fccd-a995-4576-b01f-234630154e96}"; ValueType: string; ValueName: ""; ValueData: "{{A7D3B5F0-9C6E-4E3D-8A65-1F2C3D4E5F60}"; Flags: uninsdeletekey; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.raf"; ValueType: string; ValueName: ""; ValueData: "Velo.Raw"; Flags: uninsdeletevalue; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.raf\OpenWithProgids"; ValueType: none; ValueName: "Velo.Raw"; ValueData: ""; Flags: uninsdeletevalue; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\Applications\Velo.exe\SupportedTypes"; ValueType: string; ValueName: ".raf"; ValueData: ""; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.raf\ShellEx\{{e357fccd-a995-4576-b01f-234630154e96}"; ValueType: string; ValueName: ""; ValueData: "{{A7D3B5F0-9C6E-4E3D-8A65-1F2C3D4E5F60}"; Flags: uninsdeletekey; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.rw2"; ValueType: string; ValueName: ""; ValueData: "Velo.Raw"; Flags: uninsdeletevalue; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.rw2\OpenWithProgids"; ValueType: none; ValueName: "Velo.Raw"; ValueData: ""; Flags: uninsdeletevalue; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\Applications\Velo.exe\SupportedTypes"; ValueType: string; ValueName: ".rw2"; ValueData: ""; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.rw2\ShellEx\{{e357fccd-a995-4576-b01f-234630154e96}"; ValueType: string; ValueName: ""; ValueData: "{{A7D3B5F0-9C6E-4E3D-8A65-1F2C3D4E5F60}"; Flags: uninsdeletekey; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.orf"; ValueType: string; ValueName: ""; ValueData: "Velo.Raw"; Flags: uninsdeletevalue; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.orf\OpenWithProgids"; ValueType: none; ValueName: "Velo.Raw"; ValueData: ""; Flags: uninsdeletevalue; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\Applications\Velo.exe\SupportedTypes"; ValueType: string; ValueName: ".orf"; ValueData: ""; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.orf\ShellEx\{{e357fccd-a995-4576-b01f-234630154e96}"; ValueType: string; ValueName: ""; ValueData: "{{A7D3B5F0-9C6E-4E3D-8A65-1F2C3D4E5F60}"; Flags: uninsdeletekey; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.pef"; ValueType: string; ValueName: ""; ValueData: "Velo.Raw"; Flags: uninsdeletevalue; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.pef\OpenWithProgids"; ValueType: none; ValueName: "Velo.Raw"; ValueData: ""; Flags: uninsdeletevalue; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\Applications\Velo.exe\SupportedTypes"; ValueType: string; ValueName: ".pef"; ValueData: ""; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.pef\ShellEx\{{e357fccd-a995-4576-b01f-234630154e96}"; ValueType: string; ValueName: ""; ValueData: "{{A7D3B5F0-9C6E-4E3D-8A65-1F2C3D4E5F60}"; Flags: uninsdeletekey; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.srw"; ValueType: string; ValueName: ""; ValueData: "Velo.Raw"; Flags: uninsdeletevalue; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.srw\OpenWithProgids"; ValueType: none; ValueName: "Velo.Raw"; ValueData: ""; Flags: uninsdeletevalue; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\Applications\Velo.exe\SupportedTypes"; ValueType: string; ValueName: ".srw"; ValueData: ""; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.srw\ShellEx\{{e357fccd-a995-4576-b01f-234630154e96}"; ValueType: string; ValueName: ""; ValueData: "{{A7D3B5F0-9C6E-4E3D-8A65-1F2C3D4E5F60}"; Flags: uninsdeletekey; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.3fr"; ValueType: string; ValueName: ""; ValueData: "Velo.Raw"; Flags: uninsdeletevalue; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.3fr\OpenWithProgids"; ValueType: none; ValueName: "Velo.Raw"; ValueData: ""; Flags: uninsdeletevalue; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\Applications\Velo.exe\SupportedTypes"; ValueType: string; ValueName: ".3fr"; ValueData: ""; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.3fr\ShellEx\{{e357fccd-a995-4576-b01f-234630154e96}"; ValueType: string; ValueName: ""; ValueData: "{{A7D3B5F0-9C6E-4E3D-8A65-1F2C3D4E5F60}"; Flags: uninsdeletekey; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.erf"; ValueType: string; ValueName: ""; ValueData: "Velo.Raw"; Flags: uninsdeletevalue; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.erf\OpenWithProgids"; ValueType: none; ValueName: "Velo.Raw"; ValueData: ""; Flags: uninsdeletevalue; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\Applications\Velo.exe\SupportedTypes"; ValueType: string; ValueName: ".erf"; ValueData: ""; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.erf\ShellEx\{{e357fccd-a995-4576-b01f-234630154e96}"; ValueType: string; ValueName: ""; ValueData: "{{A7D3B5F0-9C6E-4E3D-8A65-1F2C3D4E5F60}"; Flags: uninsdeletekey; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.kdc"; ValueType: string; ValueName: ""; ValueData: "Velo.Raw"; Flags: uninsdeletevalue; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.kdc\OpenWithProgids"; ValueType: none; ValueName: "Velo.Raw"; ValueData: ""; Flags: uninsdeletevalue; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\Applications\Velo.exe\SupportedTypes"; ValueType: string; ValueName: ".kdc"; ValueData: ""; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.kdc\ShellEx\{{e357fccd-a995-4576-b01f-234630154e96}"; ValueType: string; ValueName: ""; ValueData: "{{A7D3B5F0-9C6E-4E3D-8A65-1F2C3D4E5F60}"; Flags: uninsdeletekey; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.mef"; ValueType: string; ValueName: ""; ValueData: "Velo.Raw"; Flags: uninsdeletevalue; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.mef\OpenWithProgids"; ValueType: none; ValueName: "Velo.Raw"; ValueData: ""; Flags: uninsdeletevalue; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\Applications\Velo.exe\SupportedTypes"; ValueType: string; ValueName: ".mef"; ValueData: ""; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.mef\ShellEx\{{e357fccd-a995-4576-b01f-234630154e96}"; ValueType: string; ValueName: ""; ValueData: "{{A7D3B5F0-9C6E-4E3D-8A65-1F2C3D4E5F60}"; Flags: uninsdeletekey; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.mos"; ValueType: string; ValueName: ""; ValueData: "Velo.Raw"; Flags: uninsdeletevalue; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.mos\OpenWithProgids"; ValueType: none; ValueName: "Velo.Raw"; ValueData: ""; Flags: uninsdeletevalue; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\Applications\Velo.exe\SupportedTypes"; ValueType: string; ValueName: ".mos"; ValueData: ""; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.mos\ShellEx\{{e357fccd-a995-4576-b01f-234630154e96}"; ValueType: string; ValueName: ""; ValueData: "{{A7D3B5F0-9C6E-4E3D-8A65-1F2C3D4E5F60}"; Flags: uninsdeletekey; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.mrw"; ValueType: string; ValueName: ""; ValueData: "Velo.Raw"; Flags: uninsdeletevalue; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.mrw\OpenWithProgids"; ValueType: none; ValueName: "Velo.Raw"; ValueData: ""; Flags: uninsdeletevalue; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\Applications\Velo.exe\SupportedTypes"; ValueType: string; ValueName: ".mrw"; ValueData: ""; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.mrw\ShellEx\{{e357fccd-a995-4576-b01f-234630154e96}"; ValueType: string; ValueName: ""; ValueData: "{{A7D3B5F0-9C6E-4E3D-8A65-1F2C3D4E5F60}"; Flags: uninsdeletekey; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.x3f"; ValueType: string; ValueName: ""; ValueData: "Velo.Raw"; Flags: uninsdeletevalue; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.x3f\OpenWithProgids"; ValueType: none; ValueName: "Velo.Raw"; ValueData: ""; Flags: uninsdeletevalue; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\Applications\Velo.exe\SupportedTypes"; ValueType: string; ValueName: ".x3f"; ValueData: ""; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.x3f\ShellEx\{{e357fccd-a995-4576-b01f-234630154e96}"; ValueType: string; ValueName: ""; ValueData: "{{A7D3B5F0-9C6E-4E3D-8A65-1F2C3D4E5F60}"; Flags: uninsdeletekey; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.iiq"; ValueType: string; ValueName: ""; ValueData: "Velo.Raw"; Flags: uninsdeletevalue; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.iiq\OpenWithProgids"; ValueType: none; ValueName: "Velo.Raw"; ValueData: ""; Flags: uninsdeletevalue; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\Applications\Velo.exe\SupportedTypes"; ValueType: string; ValueName: ".iiq"; ValueData: ""; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.iiq\ShellEx\{{e357fccd-a995-4576-b01f-234630154e96}"; ValueType: string; ValueName: ""; ValueData: "{{A7D3B5F0-9C6E-4E3D-8A65-1F2C3D4E5F60}"; Flags: uninsdeletekey; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.rwl"; ValueType: string; ValueName: ""; ValueData: "Velo.Raw"; Flags: uninsdeletevalue; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.rwl\OpenWithProgids"; ValueType: none; ValueName: "Velo.Raw"; ValueData: ""; Flags: uninsdeletevalue; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\Applications\Velo.exe\SupportedTypes"; ValueType: string; ValueName: ".rwl"; ValueData: ""; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.rwl\ShellEx\{{e357fccd-a995-4576-b01f-234630154e96}"; ValueType: string; ValueName: ""; ValueData: "{{A7D3B5F0-9C6E-4E3D-8A65-1F2C3D4E5F60}"; Flags: uninsdeletekey; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.dcr"; ValueType: string; ValueName: ""; ValueData: "Velo.Raw"; Flags: uninsdeletevalue; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.dcr\OpenWithProgids"; ValueType: none; ValueName: "Velo.Raw"; ValueData: ""; Flags: uninsdeletevalue; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\Applications\Velo.exe\SupportedTypes"; ValueType: string; ValueName: ".dcr"; ValueData: ""; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.dcr\ShellEx\{{e357fccd-a995-4576-b01f-234630154e96}"; ValueType: string; ValueName: ""; ValueData: "{{A7D3B5F0-9C6E-4E3D-8A65-1F2C3D4E5F60}"; Flags: uninsdeletekey; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.raw"; ValueType: string; ValueName: ""; ValueData: "Velo.Raw"; Flags: uninsdeletevalue; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.raw\OpenWithProgids"; ValueType: none; ValueName: "Velo.Raw"; ValueData: ""; Flags: uninsdeletevalue; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\Applications\Velo.exe\SupportedTypes"; ValueType: string; ValueName: ".raw"; ValueData: ""; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.raw\ShellEx\{{e357fccd-a995-4576-b01f-234630154e96}"; ValueType: string; ValueName: ""; ValueData: "{{A7D3B5F0-9C6E-4E3D-8A65-1F2C3D4E5F60}"; Flags: uninsdeletekey; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.fff"; ValueType: string; ValueName: ""; ValueData: "Velo.Raw"; Flags: uninsdeletevalue; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.fff\OpenWithProgids"; ValueType: none; ValueName: "Velo.Raw"; ValueData: ""; Flags: uninsdeletevalue; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\Applications\Velo.exe\SupportedTypes"; ValueType: string; ValueName: ".fff"; ValueData: ""; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.fff\ShellEx\{{e357fccd-a995-4576-b01f-234630154e96}"; ValueType: string; ValueName: ""; ValueData: "{{A7D3B5F0-9C6E-4E3D-8A65-1F2C3D4E5F60}"; Flags: uninsdeletekey; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.gpr"; ValueType: string; ValueName: ""; ValueData: "Velo.Raw"; Flags: uninsdeletevalue; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.gpr\OpenWithProgids"; ValueType: none; ValueName: "Velo.Raw"; ValueData: ""; Flags: uninsdeletevalue; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\Applications\Velo.exe\SupportedTypes"; ValueType: string; ValueName: ".gpr"; ValueData: ""; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.gpr\ShellEx\{{e357fccd-a995-4576-b01f-234630154e96}"; ValueType: string; ValueName: ""; ValueData: "{{A7D3B5F0-9C6E-4E3D-8A65-1F2C3D4E5F60}"; Flags: uninsdeletekey; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.pxn"; ValueType: string; ValueName: ""; ValueData: "Velo.Raw"; Flags: uninsdeletevalue; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.pxn\OpenWithProgids"; ValueType: none; ValueName: "Velo.Raw"; ValueData: ""; Flags: uninsdeletevalue; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\Applications\Velo.exe\SupportedTypes"; ValueType: string; ValueName: ".pxn"; ValueData: ""; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.pxn\ShellEx\{{e357fccd-a995-4576-b01f-234630154e96}"; ValueType: string; ValueName: ""; ValueData: "{{A7D3B5F0-9C6E-4E3D-8A65-1F2C3D4E5F60}"; Flags: uninsdeletekey; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.ra2"; ValueType: string; ValueName: ""; ValueData: "Velo.Raw"; Flags: uninsdeletevalue; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.ra2\OpenWithProgids"; ValueType: none; ValueName: "Velo.Raw"; ValueData: ""; Flags: uninsdeletevalue; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\Applications\Velo.exe\SupportedTypes"; ValueType: string; ValueName: ".ra2"; ValueData: ""; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.ra2\ShellEx\{{e357fccd-a995-4576-b01f-234630154e96}"; ValueType: string; ValueName: ""; ValueData: "{{A7D3B5F0-9C6E-4E3D-8A65-1F2C3D4E5F60}"; Flags: uninsdeletekey; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.rrf"; ValueType: string; ValueName: ""; ValueData: "Velo.Raw"; Flags: uninsdeletevalue; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.rrf\OpenWithProgids"; ValueType: none; ValueName: "Velo.Raw"; ValueData: ""; Flags: uninsdeletevalue; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\Applications\Velo.exe\SupportedTypes"; ValueType: string; ValueName: ".rrf"; ValueData: ""; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.rrf\ShellEx\{{e357fccd-a995-4576-b01f-234630154e96}"; ValueType: string; ValueName: ""; ValueData: "{{A7D3B5F0-9C6E-4E3D-8A65-1F2C3D4E5F60}"; Flags: uninsdeletekey; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.rwz"; ValueType: string; ValueName: ""; ValueData: "Velo.Raw"; Flags: uninsdeletevalue; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.rwz\OpenWithProgids"; ValueType: none; ValueName: "Velo.Raw"; ValueData: ""; Flags: uninsdeletevalue; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\Applications\Velo.exe\SupportedTypes"; ValueType: string; ValueName: ".rwz"; ValueData: ""; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.rwz\ShellEx\{{e357fccd-a995-4576-b01f-234630154e96}"; ValueType: string; ValueName: ""; ValueData: "{{A7D3B5F0-9C6E-4E3D-8A65-1F2C3D4E5F60}"; Flags: uninsdeletekey; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.ai"; ValueType: string; ValueName: ""; ValueData: "Velo.AI"; Flags: uninsdeletevalue; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.ai\OpenWithProgids"; ValueType: none; ValueName: "Velo.AI"; ValueData: ""; Flags: uninsdeletevalue; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\Applications\Velo.exe\SupportedTypes"; ValueType: string; ValueName: ".ai"; ValueData: ""; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.ai\ShellEx\{{e357fccd-a995-4576-b01f-234630154e96}"; ValueType: string; ValueName: ""; ValueData: "{{A7D3B5F0-9C6E-4E3D-8A65-1F2C3D4E5F60}"; Flags: uninsdeletekey; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.eps"; ValueType: string; ValueName: ""; ValueData: "Velo.EPS"; Flags: uninsdeletevalue; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.eps\OpenWithProgids"; ValueType: none; ValueName: "Velo.EPS"; ValueData: ""; Flags: uninsdeletevalue; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\Applications\Velo.exe\SupportedTypes"; ValueType: string; ValueName: ".eps"; ValueData: ""; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.eps\ShellEx\{{e357fccd-a995-4576-b01f-234630154e96}"; ValueType: string; ValueName: ""; ValueData: "{{A7D3B5F0-9C6E-4E3D-8A65-1F2C3D4E5F60}"; Flags: uninsdeletekey; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.pdf"; ValueType: string; ValueName: ""; ValueData: "Velo.PDF"; Flags: uninsdeletevalue; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.pdf\OpenWithProgids"; ValueType: none; ValueName: "Velo.PDF"; ValueData: ""; Flags: uninsdeletevalue; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\Applications\Velo.exe\SupportedTypes"; ValueType: string; ValueName: ".pdf"; ValueData: ""; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Classes\.pdf\ShellEx\{{e357fccd-a995-4576-b01f-234630154e96}"; ValueType: string; ValueName: ""; ValueData: "{{A7D3B5F0-9C6E-4E3D-8A65-1F2C3D4E5F60}"; Flags: uninsdeletekey; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Velo\Capabilities"; ValueType: string; ValueName: "ApplicationName"; ValueData: "Velo"; Flags: uninsdeletekey; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Velo\Capabilities"; ValueType: string; ValueName: "ApplicationDescription"; ValueData: "Velo 图片与文档查看器"; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Velo\Capabilities"; ValueType: string; ValueName: "ApplicationIcon"; ValueData: "{app}\Velo.exe,0"; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Velo\Capabilities\FileAssociations"; ValueType: string; ValueName: ".png"; ValueData: "Velo.Image"; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Velo\Capabilities\FileAssociations"; ValueType: string; ValueName: ".jpg"; ValueData: "Velo.Image"; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Velo\Capabilities\FileAssociations"; ValueType: string; ValueName: ".jpeg"; ValueData: "Velo.Image"; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Velo\Capabilities\FileAssociations"; ValueType: string; ValueName: ".jpe"; ValueData: "Velo.Image"; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Velo\Capabilities\FileAssociations"; ValueType: string; ValueName: ".jfif"; ValueData: "Velo.Image"; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Velo\Capabilities\FileAssociations"; ValueType: string; ValueName: ".webp"; ValueData: "Velo.Image"; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Velo\Capabilities\FileAssociations"; ValueType: string; ValueName: ".gif"; ValueData: "Velo.Image"; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Velo\Capabilities\FileAssociations"; ValueType: string; ValueName: ".bmp"; ValueData: "Velo.Image"; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Velo\Capabilities\FileAssociations"; ValueType: string; ValueName: ".ico"; ValueData: "Velo.Image"; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Velo\Capabilities\FileAssociations"; ValueType: string; ValueName: ".tif"; ValueData: "Velo.Image"; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Velo\Capabilities\FileAssociations"; ValueType: string; ValueName: ".tiff"; ValueData: "Velo.Image"; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Velo\Capabilities\FileAssociations"; ValueType: string; ValueName: ".tga"; ValueData: "Velo.Image"; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Velo\Capabilities\FileAssociations"; ValueType: string; ValueName: ".pnm"; ValueData: "Velo.Image"; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Velo\Capabilities\FileAssociations"; ValueType: string; ValueName: ".ppm"; ValueData: "Velo.Image"; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Velo\Capabilities\FileAssociations"; ValueType: string; ValueName: ".pgm"; ValueData: "Velo.Image"; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Velo\Capabilities\FileAssociations"; ValueType: string; ValueName: ".pbm"; ValueData: "Velo.Image"; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Velo\Capabilities\FileAssociations"; ValueType: string; ValueName: ".qoi"; ValueData: "Velo.Image"; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Velo\Capabilities\FileAssociations"; ValueType: string; ValueName: ".dds"; ValueData: "Velo.Image"; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Velo\Capabilities\FileAssociations"; ValueType: string; ValueName: ".hdr"; ValueData: "Velo.Image"; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Velo\Capabilities\FileAssociations"; ValueType: string; ValueName: ".exr"; ValueData: "Velo.Image"; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Velo\Capabilities\FileAssociations"; ValueType: string; ValueName: ".ff"; ValueData: "Velo.Image"; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Velo\Capabilities\FileAssociations"; ValueType: string; ValueName: ".svg"; ValueData: "Velo.Image"; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Velo\Capabilities\FileAssociations"; ValueType: string; ValueName: ".svgz"; ValueData: "Velo.Image"; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Velo\Capabilities\FileAssociations"; ValueType: string; ValueName: ".heic"; ValueData: "Velo.Image"; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Velo\Capabilities\FileAssociations"; ValueType: string; ValueName: ".heif"; ValueData: "Velo.Image"; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Velo\Capabilities\FileAssociations"; ValueType: string; ValueName: ".avif"; ValueData: "Velo.Image"; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Velo\Capabilities\FileAssociations"; ValueType: string; ValueName: ".avifs"; ValueData: "Velo.Image"; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Velo\Capabilities\FileAssociations"; ValueType: string; ValueName: ".jxl"; ValueData: "Velo.Image"; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Velo\Capabilities\FileAssociations"; ValueType: string; ValueName: ".psd"; ValueData: "Velo.Image"; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Velo\Capabilities\FileAssociations"; ValueType: string; ValueName: ".psb"; ValueData: "Velo.Image"; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Velo\Capabilities\FileAssociations"; ValueType: string; ValueName: ".dng"; ValueData: "Velo.Raw"; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Velo\Capabilities\FileAssociations"; ValueType: string; ValueName: ".cr2"; ValueData: "Velo.Raw"; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Velo\Capabilities\FileAssociations"; ValueType: string; ValueName: ".cr3"; ValueData: "Velo.Raw"; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Velo\Capabilities\FileAssociations"; ValueType: string; ValueName: ".crw"; ValueData: "Velo.Raw"; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Velo\Capabilities\FileAssociations"; ValueType: string; ValueName: ".nef"; ValueData: "Velo.Raw"; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Velo\Capabilities\FileAssociations"; ValueType: string; ValueName: ".nrw"; ValueData: "Velo.Raw"; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Velo\Capabilities\FileAssociations"; ValueType: string; ValueName: ".arw"; ValueData: "Velo.Raw"; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Velo\Capabilities\FileAssociations"; ValueType: string; ValueName: ".srf"; ValueData: "Velo.Raw"; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Velo\Capabilities\FileAssociations"; ValueType: string; ValueName: ".sr2"; ValueData: "Velo.Raw"; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Velo\Capabilities\FileAssociations"; ValueType: string; ValueName: ".raf"; ValueData: "Velo.Raw"; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Velo\Capabilities\FileAssociations"; ValueType: string; ValueName: ".rw2"; ValueData: "Velo.Raw"; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Velo\Capabilities\FileAssociations"; ValueType: string; ValueName: ".orf"; ValueData: "Velo.Raw"; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Velo\Capabilities\FileAssociations"; ValueType: string; ValueName: ".pef"; ValueData: "Velo.Raw"; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Velo\Capabilities\FileAssociations"; ValueType: string; ValueName: ".srw"; ValueData: "Velo.Raw"; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Velo\Capabilities\FileAssociations"; ValueType: string; ValueName: ".3fr"; ValueData: "Velo.Raw"; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Velo\Capabilities\FileAssociations"; ValueType: string; ValueName: ".erf"; ValueData: "Velo.Raw"; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Velo\Capabilities\FileAssociations"; ValueType: string; ValueName: ".kdc"; ValueData: "Velo.Raw"; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Velo\Capabilities\FileAssociations"; ValueType: string; ValueName: ".mef"; ValueData: "Velo.Raw"; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Velo\Capabilities\FileAssociations"; ValueType: string; ValueName: ".mos"; ValueData: "Velo.Raw"; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Velo\Capabilities\FileAssociations"; ValueType: string; ValueName: ".mrw"; ValueData: "Velo.Raw"; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Velo\Capabilities\FileAssociations"; ValueType: string; ValueName: ".x3f"; ValueData: "Velo.Raw"; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Velo\Capabilities\FileAssociations"; ValueType: string; ValueName: ".iiq"; ValueData: "Velo.Raw"; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Velo\Capabilities\FileAssociations"; ValueType: string; ValueName: ".rwl"; ValueData: "Velo.Raw"; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Velo\Capabilities\FileAssociations"; ValueType: string; ValueName: ".dcr"; ValueData: "Velo.Raw"; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Velo\Capabilities\FileAssociations"; ValueType: string; ValueName: ".raw"; ValueData: "Velo.Raw"; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Velo\Capabilities\FileAssociations"; ValueType: string; ValueName: ".fff"; ValueData: "Velo.Raw"; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Velo\Capabilities\FileAssociations"; ValueType: string; ValueName: ".gpr"; ValueData: "Velo.Raw"; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Velo\Capabilities\FileAssociations"; ValueType: string; ValueName: ".pxn"; ValueData: "Velo.Raw"; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Velo\Capabilities\FileAssociations"; ValueType: string; ValueName: ".ra2"; ValueData: "Velo.Raw"; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Velo\Capabilities\FileAssociations"; ValueType: string; ValueName: ".rrf"; ValueData: "Velo.Raw"; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Velo\Capabilities\FileAssociations"; ValueType: string; ValueName: ".rwz"; ValueData: "Velo.Raw"; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Velo\Capabilities\FileAssociations"; ValueType: string; ValueName: ".ai"; ValueData: "Velo.AI"; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Velo\Capabilities\FileAssociations"; ValueType: string; ValueName: ".eps"; ValueData: "Velo.EPS"; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Velo\Capabilities\FileAssociations"; ValueType: string; ValueName: ".pdf"; ValueData: "Velo.PDF"; Tasks: fileassoc
Root: HKCU; Subkey: "Software\RegisteredApplications"; ValueType: string; ValueName: "Velo"; ValueData: "Software\Velo\Capabilities"; Flags: uninsdeletevalue; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\App Paths\Velo.exe"; ValueType: string; ValueName: ""; ValueData: "{app}\Velo.exe"; Flags: uninsdeletekey; Tasks: fileassoc
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\App Paths\Velo.exe"; ValueType: string; ValueName: "Path"; ValueData: "{app}"; Tasks: fileassoc

[UninstallDelete]
Type: files; Name: "{app}\*.tmp"

[Code]
const
  SupportedExts = '.png .jpg .jpeg .jpe .jfif .webp .gif .bmp .ico .tif .tiff .tga .pnm .ppm .pgm .pbm .qoi .dds .hdr .exr .ff .svg .svgz .heic .heif .avif .avifs .jxl .psd .psb .dng .cr2 .cr3 .crw .nef .nrw .arw .srf .sr2 .raf .rw2 .orf .pef .srw .3fr .erf .kdc .mef .mos .mrw .x3f .iiq .rwl .dcr .raw .fff .gpr .pxn .ra2 .rrf .rwz .ai .eps .pdf';

function RegDeleteTreeW(hKey: Integer; lpSubKey: String): Integer;
  external 'RegDeleteTreeW@advapi32.dll stdcall';

procedure ClearUserChoices;
var
  List: TStringList;
  I: Integer;
begin
  List := TStringList.Create;
  try
    List.Delimiter := ' ';
    List.StrictDelimiter := True;
    List.DelimitedText := SupportedExts;
    for I := 0 to List.Count - 1 do
    begin
      RegDeleteTreeW($80000001, 'Software\Microsoft\Windows\CurrentVersion\Explorer\FileExts\' + List[I] + '\UserChoice');
      RegDeleteTreeW($80000001, 'Software\Microsoft\Windows\CurrentVersion\Explorer\FileExts\' + List[I] + '\UserChoiceLatest');
    end;
  finally
    List.Free;
  end;
end;

procedure CurStepChanged(CurStep: TSetupStep);
begin
  if CurStep = ssPostInstall then
  begin
    if WizardIsTaskSelected('fileassoc') then
      ClearUserChoices;
  end;
end;
