# Builds the unsigned PE template for the self-extracting installer and a
# separate PE image that becomes the installed standalone uninstaller.
# The uninstaller is signed in the payload phase; the outer installer template
# remains unsigned until its ZIP and footer have been appended and it is signed.
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

$root = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
$target = 'x86_64-pc-windows-msvc'
Push-Location (Join-Path $root 'setup')
try {
    cargo build --release --target $target
    if ($LASTEXITCODE -ne 0) { throw 'cargo build for the installer template failed' }
}
finally {
    Pop-Location
}

$built = Join-Path $root "setup/target/$target/release/bymevpn-setup.exe"
if (-not (Test-Path -LiteralPath $built -PathType Leaf)) {
    throw "Unsigned installer PE template was not built: $built"
}
$uninstaller = Join-Path $root "setup/target/$target/release/Uninstall.exe"
Copy-Item -LiteralPath $built -Destination $uninstaller -Force
if ((Get-Item -LiteralPath $uninstaller).Length -lt 1000000) {
    throw 'The standalone uninstaller template is suspiciously small.'
}
Write-Host "Unsigned self-extractor template ready: $built"
Write-Host "Standalone uninstaller template ready: $uninstaller"
