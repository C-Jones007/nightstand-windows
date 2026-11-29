# Builds Nightstand Player (Rust) and makes the install package (out\NightstandPlayer.msix).
#   -Version 1.2.3.0   package version (four numbers). Required: the user chooses it.
#   -Sign              sign with the local test certificate (E:\NightstandWin\cert\NightstandDev.pfx, same as the C# app)
#   -Installer         also make the setup .exe (out\NightstandPlayer-Setup-<version>.exe) that installs the package
#   -Layout            only make the folder (out\layout), for "Add-AppxPackage -Register" in Developer Mode
param([Parameter(Mandatory = $true)][string]$Version, [switch]$Sign, [switch]$Layout, [switch]$Installer)
$ErrorActionPreference = "Stop"
if ($Version -notmatch '^\d+\.\d+\.\d+\.\d+$') { throw "Version must be four numbers, like 1.2.3.0" }
$root = Resolve-Path "$PSScriptRoot\.."
$out = "$root\out"
$tools = "$env:USERPROFILE\.nuget\packages\microsoft.windows.sdk.buildtools\10.0.22621.756\bin\10.0.22621.0\x64"
$u8 = New-Object Text.UTF8Encoding $false

# 1. Build (release).
$env:RUSTUP_HOME = "E:\Tools\rustup"; $env:CARGO_HOME = "E:\Tools\cargo"
$env:Path = "E:\Tools\dlltool-shim;E:\Tools\cargo\bin;" + $env:Path
Push-Location $root
& cargo build --release
$ok = $LASTEXITCODE -eq 0
Pop-Location
if (-not $ok) { throw "build failed" }

# 2. The folder: exe, WebView2 loader, the Widgets library, pictures, manifest.
if (Test-Path "$out\layout") { Remove-Item -Recurse -Force "$out\layout" }
New-Item -ItemType Directory -Force "$out\layout\Assets", "$out\layout\Public" | Out-Null
Copy-Item "$root\target\release\NightstandPlayer.exe", "$root\target\release\WebView2Loader.dll", "$root\packaging\Microsoft.Windows.Widgets.dll" "$out\layout"
Copy-Item "$root\packaging\Assets\*" "$out\layout\Assets" -Force
if (-not (Test-Path "$out\layout\Assets\WidgetScreenshot.png")) { Copy-Item "$root\packaging\Assets\Wide310x150Logo.png" "$out\layout\Assets\WidgetScreenshot.png" }
$manifest = [IO.File]::ReadAllText("$root\packaging\AppxManifest.template.xml").Replace("{VERSION}", $Version)
[IO.File]::WriteAllText("$out\layout\AppxManifest.xml", $manifest, $u8)
if ($Layout) { "layout ready: $out\layout"; return }

# 3. Package.
& "$tools\makeappx.exe" pack /d "$out\layout" /p "$out\NightstandPlayer.msix" /o /nv | Select-String "error|Succeeded|Package creation" | ForEach-Object { $_.Line }
if ($LASTEXITCODE -ne 0) { throw "makeappx failed" }

# 4. Sign with the local test certificate (the one the C# app uses; never made or trusted here).
if ($Sign) {
    $pfx = "E:\NightstandWin\cert\NightstandDev.pfx"
    if (-not (Test-Path $pfx)) { throw "test certificate not found: $pfx" }
    & "$tools\signtool.exe" sign /fd SHA256 /f $pfx /p "nightstand-local" "$out\NightstandPlayer.msix" | Select-String "Successfully|error" | ForEach-Object { $_.Line }
}
"package: $out\NightstandPlayer.msix"

# 5. The setup .exe: carries the package and the public certificate (tools\installer).
if ($Installer) {
    Push-Location "$root\tools\installer"
    & cargo build --release
    $ok = $LASTEXITCODE -eq 0
    Pop-Location
    if (-not $ok) { throw "setup build failed" }
    $setup = "$out\NightstandPlayer-Setup-$Version.exe"
    Copy-Item "$root\tools\installer\target\release\NightstandPlayer-Setup.exe" $setup -Force
    if ($Sign) {
        & "$tools\signtool.exe" sign /fd SHA256 /f "E:\NightstandWin\cert\NightstandDev.pfx" /p "nightstand-local" $setup | Select-String "Successfully|error" | ForEach-Object { $_.Line }
    }
    "setup: $setup"
}
