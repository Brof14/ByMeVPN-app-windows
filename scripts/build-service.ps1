# Builds the privileged ByMeVPN service and stages it for the installer.
#
# The service is a separate crate with no Tauri dependency, so it is built first
# and copied next to the app. scripts/build-setup.ps1 packs
# "service/ByMeVPNService.exe" into the installer payload, and the installer
# registers and starts it.

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$service = Join-Path $root 'service'
$stage = Join-Path $root 'service-bin'
$target = 'x86_64-pc-windows-msvc'

Push-Location $service
try {
    cargo build --release --locked --target $target
    if ($LASTEXITCODE -ne 0) { throw 'cargo build for the service failed' }
}
finally {
    Pop-Location
}

$built = Join-Path $service "target\$target\release\ByMeVPNService.exe"
if (-not (Test-Path -LiteralPath $built)) {
    throw "Service binary not found at $built"
}

New-Item -ItemType Directory -Force -Path $stage | Out-Null
Copy-Item -LiteralPath $built -Destination (Join-Path $stage 'ByMeVPNService.exe') -Force

$file = Get-Item -LiteralPath (Join-Path $stage 'ByMeVPNService.exe')
$hash = (Get-FileHash -LiteralPath $file.FullName -Algorithm SHA256).Hash.ToLowerInvariant()
Write-Host ("Staged {0} ({1} bytes, sha256 {2})" -f $file.Name, $file.Length, $hash)

& $file.FullName --version
if ($LASTEXITCODE -ne 0) { throw 'The staged service failed its version check.' }
