# Builds ByMeVPN-Setup.exe: the desktop app, its service and runtime inside one
# self-extracting executable.
#
# The layout the installer expects (see setup/src/payload.rs):
#
#   [ PE image of setup/ ][ ZIP payload ][ 80-byte footer ]
#
# The footer names the length of each part, the SHA-256 of the archive and the
# application version, so the installer can refuse a truncated download before
# it writes a single file. Nothing is bundled by Tauri: the script owns the
# whole package, which is why the release ships one branded file and no NSIS.
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

$root = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
$target = 'x86_64-pc-windows-msvc'
$config = Get-Content (Join-Path $root 'src-tauri/tauri.conf.json') -Raw | ConvertFrom-Json
$version = [string]$config.version

$app = @(Get-ChildItem -LiteralPath (Join-Path $root 'src-tauri/target/release') -Filter '*.exe' -File |
    Where-Object { $_.BaseName -ieq 'bymevpn' })
if ($app.Count -ne 1) {
    throw "Expected one built bymevpn.exe in src-tauri/target/release; found $($app.Count)."
}

$service = Join-Path $root 'service-bin/ByMeVPNService.exe'
$uninstallerTemplate = Join-Path $root "setup/target/$target/release/Uninstall.exe"
$runtime = Join-Path $root 'vendor/runtime/windows-x64'
$required = @($service, $uninstallerTemplate)
foreach ($name in @('xray.exe', 'wintun.dll', 'geoip.dat', 'geosite.dat')) {
    $required += (Join-Path $runtime $name)
}
foreach ($path in $required) {
    if (-not (Test-Path -LiteralPath $path -PathType Leaf)) {
        throw "Required file is missing before packaging: $path"
    }
}

$setup = Join-Path $root "setup/target/$target/release/bymevpn-setup.exe"
if (-not (Test-Path -LiteralPath $setup -PathType Leaf)) {
    throw "Unsigned installer PE template is missing; run scripts/build-setup-template.ps1 first: $setup"
}

$work = if ([string]::IsNullOrWhiteSpace($env:RUNNER_TEMP)) {
    Join-Path ([System.IO.Path]::GetTempPath()) ('bymevpn-setup-' + [guid]::NewGuid().ToString('N'))
} else {
    Join-Path $env:RUNNER_TEMP ('bymevpn-setup-' + [guid]::NewGuid().ToString('N'))
}
$payload = Join-Path $work 'payload'
New-Item -ItemType Directory -Force -Path $payload | Out-Null

Copy-Item -LiteralPath $app[0].FullName -Destination (Join-Path $payload 'ByMeVPN.exe')
New-Item -ItemType Directory -Force -Path (Join-Path $payload 'service') | Out-Null
Copy-Item -LiteralPath $service -Destination (Join-Path $payload 'service/ByMeVPNService.exe')
Copy-Item -LiteralPath $uninstallerTemplate -Destination (Join-Path $payload 'Uninstall.exe')
New-Item -ItemType Directory -Force -Path (Join-Path $payload 'vendor/runtime') | Out-Null
Copy-Item -LiteralPath $runtime -Destination (Join-Path $payload 'vendor/runtime/windows-x64') -Recurse
# The signed setup image is also the standalone uninstaller. Its --uninstall
# mode exits before the self-extractor attempts to read an embedded ZIP footer.
Copy-Item -LiteralPath $setup -Destination (Join-Path $payload 'Uninstall.exe')

$zip = Join-Path $work 'payload.zip'
Compress-Archive -Path (Join-Path $payload '*') -DestinationPath $zip -CompressionLevel Optimal
if (-not (Test-Path -LiteralPath $zip -PathType Leaf)) { throw 'The payload archive was not created.' }

$image = [System.IO.File]::ReadAllBytes($setup)
$archive = [System.IO.File]::ReadAllBytes($zip)
$hasher = [System.Security.Cryptography.SHA256]::Create()
try { $digest = $hasher.ComputeHash($archive) } finally { $hasher.Dispose() }

# The version is ASCII with zero padding; the installer reads it back for the
# Windows uninstall record. A version longer than 15 characters is refused here
# instead of being silently truncated.
$versionBytes = New-Object byte[] 16
$versionText = [System.Text.Encoding]::ASCII.GetBytes($version)
if ($versionText.Length -ge 16) { throw "Version '$version' does not fit the installer footer." }
[Array]::Copy($versionText, $versionBytes, $versionText.Length)

$footer = New-Object System.Collections.Generic.List[byte]
$footer.AddRange([System.Text.Encoding]::ASCII.GetBytes('BYMEVPN-PAYLOAD1'))
$footer.AddRange([System.BitConverter]::GetBytes([uint64]$image.Length))
$footer.AddRange([System.BitConverter]::GetBytes([uint64]$archive.Length))
$footer.AddRange($digest)
$footer.AddRange($versionBytes)
if ($footer.Count -ne 80) { throw "The installer footer must be 80 bytes; it is $($footer.Count)." }

$bundle = Join-Path $root 'src-tauri/target/release/bundle/setup'
New-Item -ItemType Directory -Force -Path $bundle | Out-Null
$installer = Join-Path $bundle "ByMeVPN_${version}_x64-setup.exe"
if (Test-Path -LiteralPath $installer) { Remove-Item -LiteralPath $installer -Force }

$stream = [System.IO.File]::Create($installer)
try {
    $stream.Write($image, 0, $image.Length)
    $stream.Write($archive, 0, $archive.Length)
    $footerBytes = $footer.ToArray()
    $stream.Write($footerBytes, 0, $footerBytes.Length)
    $stream.Flush()
}
finally {
    $stream.Dispose()
}

$built = Get-Item -LiteralPath $installer
if ($built.Length -lt 2000000) { throw "Installer is suspiciously small: $($built.Length) bytes." }
Remove-Item -LiteralPath $work -Recurse -Force -ErrorAction SilentlyContinue

$hash = (Get-FileHash -LiteralPath $installer -Algorithm SHA256).Hash.ToLowerInvariant()
Write-Host ("Built {0} ({1} bytes, {2} MB, sha256 {3})" -f $built.Name, $built.Length, [math]::Round($built.Length / 1MB, 1), $hash)
Write-Host "  app:     $($app[0].Name) $($app[0].Length) bytes"
Write-Host "  payload: $($archive.Length) bytes compressed"
