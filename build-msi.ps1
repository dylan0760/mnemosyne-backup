# Builds the release executable and packages it as an MSI with the WiX Toolset (v6).
#
# Requirements (all free):
#   - Rust (rustup) with the x86_64-pc-windows-gnu or -msvc toolchain
#   - For the GNU toolchain: a MinGW-w64 toolchain on PATH (e.g. WinLibs), or set MNEMOSYNE_MINGW
#   - .NET 6+ runtime, and the WiX v6 NuGet packages "wix", "WixToolset.UI.wixext" and
#     "WixToolset.Util.wixext" (or `dotnet tool install --global wix` plus `wix extension add`)
#
# Usage:  .\build-msi.ps1            -> dist\MnemosyneBackup-<version>-x64.msi
param(
    [string]$WixDll = $env:MNEMOSYNE_WIX,
    [string]$UiExt = $env:MNEMOSYNE_WIX_UI,
    [string]$UtilExt = $env:MNEMOSYNE_WIX_UTIL
)
# Exit codes are checked explicitly; "Stop" would treat cargo's progress output on stderr as an error.
$ErrorActionPreference = "Continue"
# Plain file-system path (WiX cannot read PowerShell provider-qualified UNC paths).
$root = (Get-Item -LiteralPath $PSScriptRoot).FullName -replace '^Microsoft\.PowerShell\.Core\\FileSystem::', ''
$tools = "C:\Users\Dylan\AppData\Local\Temp\opencode\tools"
if (-not $WixDll) { $WixDll = "$tools\wix\tools\net6.0\any\wix.dll" }
if (-not $UiExt) { $UiExt = "$tools\wixui\wixext6\WixToolset.UI.wixext.dll" }
if (-not $UtilExt) { $UtilExt = "$tools\wixutil\wixext6\WixToolset.Util.wixext.dll" }

& "$root\build.ps1" build --release
if ($LASTEXITCODE -ne 0) { throw "cargo build failed" }

$target = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { "$root\target" }
$exe = Join-Path $target "release\mnemosyne.exe"
$version = (Select-String -Path "$root\Cargo.toml" -Pattern '^version\s*=\s*"([^"]+)"').Matches[0].Groups[1].Value
New-Item -ItemType Directory -Force "$root\dist" | Out-Null
$msi = "$root\dist\MnemosyneBackup-$version-x64.msi"

# WiX writes intermediate files next to the output; build locally, then copy.
$work = Join-Path ([IO.Path]::GetTempPath()) "mnemosyne-msi"
New-Item -ItemType Directory -Force $work | Out-Null
$localMsi = Join-Path $work (Split-Path $msi -Leaf)

$wixArgs = @(
    "build", "$root\installer\Package.wxs",
    "-arch", "x64",
    "-d", "Version=$version",
    "-d", "ExePath=$exe",
    "-d", "SourceDir=$root",
    "-ext", $UiExt,
    "-ext", $UtilExt,
    "-o", $localMsi
)
if (Get-Command wix -ErrorAction SilentlyContinue) { & wix @wixArgs } else { & dotnet $WixDll @wixArgs }
if ($LASTEXITCODE -ne 0) { throw "WiX build failed" }
Copy-Item $localMsi $msi -Force
Get-Item $msi | Select-Object FullName, Length
