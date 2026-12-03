# Verifies the update manifest the app will read from the release.
#
# The last release shipped UPDATE.json written with Windows PowerShell's
# `ascii` encoding, which turned every Russian note into "?" characters. This
# script fails the build if that (or any other metadata drift) comes back.

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$dist = Join-Path $root 'dist'
$manifestPath = Join-Path $dist 'UPDATE.json'

if (-not (Test-Path -LiteralPath $manifestPath)) {
    throw 'dist/UPDATE.json is missing; run scripts/package-installers.ps1 first.'
}

$bytes = [System.IO.File]::ReadAllBytes($manifestPath)
if ($bytes.Length -ge 3 -and $bytes[0] -eq 0xEF -and $bytes[1] -eq 0xBB -and $bytes[2] -eq 0xBF) {
    throw 'UPDATE.json starts with a UTF-8 BOM, which makes it invalid JSON for the client.'
}
$text = [System.Text.UTF8Encoding]::new($false, $true).GetString($bytes)
if ($text.Contains('?')) {
    throw 'UPDATE.json contains "?" characters; the notes were written with a lossy encoding.'
}
if ($text.Contains([char]0xFFFD)) {
    throw 'UPDATE.json contains replacement characters; it is not valid UTF-8.'
}
# UTF-8 bytes decoded as ANSI and re-encoded turn Russian into Latin-1 pairs
# like "Ð´Ð»Ñ". A "?" check alone does not catch that.
if ($text -match '[\u00C2-\u00F4][\u0080-\u00BF]') {
    throw 'UPDATE.json notes look like UTF-8 bytes decoded as a single-byte encoding (mojibake).'
}
$manifest = $text | ConvertFrom-Json
if ([string]::IsNullOrWhiteSpace($manifest.notes)) { throw 'UPDATE.json has no notes text.' }
if ($manifest.notes -notmatch '[\u0400-\u04FF]') {
    throw 'UPDATE.json notes contain no Cyrillic text; the Russian copy was lost.'
}
if ([string]::IsNullOrWhiteSpace($manifest.version)) { throw 'UPDATE.json has no version.' }
if ($manifest.version -notmatch '^\d+\.\d+\.\d+$') { throw "Unexpected version '$($manifest.version)'." }

$config = Get-Content -LiteralPath (Join-Path $root 'src-tauri/tauri.conf.json') -Raw | ConvertFrom-Json
if ($config.version -ne $manifest.version) {
    throw "UPDATE.json version $($manifest.version) does not match tauri.conf.json $($config.version)."
}
$cargo = Get-Content -LiteralPath (Join-Path $root 'src-tauri/Cargo.toml') -Raw
if ($cargo -notmatch ('(?m)^version\s*=\s*"' + [regex]::Escape($manifest.version) + '"')) {
    throw 'Cargo.toml version does not match UPDATE.json.'
}

$tag = $manifest.tag
if ([string]::IsNullOrWhiteSpace($tag)) { throw 'UPDATE.json has no tag.' }
$expectedBase = "https://github.com/Brof14/ByMeVPN-app-windows/releases/download/$tag"
$installer = $manifest.assets | Where-Object { $_.name -like 'ByMeVPN_*_x64-setup.exe' }
if (-not $installer) { throw 'UPDATE.json does not list the installer.' }
if (-not $installer.url.StartsWith($expectedBase + '/', [System.StringComparison]::Ordinal)) {
    throw "Installer URL is not pinned to $expectedBase."
}
$installerPath = Join-Path $dist $installer.name
if (-not (Test-Path -LiteralPath $installerPath)) { throw "Installer $($installer.name) is missing from dist." }
$size = (Get-Item -LiteralPath $installerPath).Length
if ([int64]$installer.size -ne $size) {
    throw "Manifest size $($installer.size) does not match the installer ($size bytes)."
}
$hash = (Get-FileHash -LiteralPath $installerPath -Algorithm SHA256).Hash.ToLowerInvariant()
$sums = Get-Content -LiteralPath (Join-Path $dist 'SHA256SUMS.txt')
$expected = ($sums | Where-Object { $_ -match [regex]::Escape($installer.name) } | Select-Object -First 1)
if (-not $expected) { throw 'SHA256SUMS.txt does not list the installer.' }
if (-not $expected.ToLowerInvariant().StartsWith($hash)) {
    throw 'SHA256SUMS.txt does not match the installer bytes.'
}

# The manifest must also parse through the same rules the client applies.
$manifest | ConvertTo-Json -Depth 5 | Out-Null
Write-Host "UPDATE.json verified: version $($manifest.version), installer $($installer.name), $size bytes, sha256 $hash"
