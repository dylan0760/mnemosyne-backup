# Helper for building on a machine where the Rust GNU toolchain has no MinGW on PATH.
# Usage:  .\build.ps1 [cargo arguments]      e.g.  .\build.ps1 build --release
param([Parameter(ValueFromRemainingArguments = $true)] [string[]] $CargoArgs)

$mingw = $env:MNEMOSYNE_MINGW
if (-not $mingw) { $mingw = "C:\Users\Dylan\AppData\Local\Temp\opencode\tools\winlibs\mingw64\bin" }
if (Test-Path $mingw) { $env:PATH = "$mingw;$env:PATH" }
if (-not $env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR = "C:\Users\Dylan\AppData\Local\Temp\opencode\target" }
if (-not $CargoArgs) { $CargoArgs = @("build") }
cargo @CargoArgs
exit $LASTEXITCODE
