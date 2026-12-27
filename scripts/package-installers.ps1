# Package the single supported ByMeVPN installer without deleting existing files.
# Set BYMEVPN_DIST_DIR to choose an output directory other than repository dist/.
$ErrorActionPreference = "Stop"
Set-StrictMode -Version Latest

$root = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
$setupBundle = Join-Path $root "src-tauri/target/release/bundle/setup"
$config = Get-Content (Join-Path $root "src-tauri/tauri.conf.json") -Raw | ConvertFrom-Json
$runtime = Join-Path $root "vendor/runtime/windows-x64"
$dist = if ([string]::IsNullOrWhiteSpace($env:BYMEVPN_DIST_DIR)) {
    Join-Path $root "dist"
} else {
    [System.IO.Path]::GetFullPath($env:BYMEVPN_DIST_DIR)
}

foreach ($required in @("xray.exe", "wintun.dll", "geoip.dat", "geosite.dat")) {
    if (-not (Test-Path (Join-Path $runtime $required) -PathType Leaf)) {
        throw "Required VPN resource is missing before packaging: $required"
    }
}

$installerName = "ByMeVPN_$($config.version)_x64-setup.exe"
$built = @(Get-ChildItem -Path $setupBundle -Filter $installerName -File -ErrorAction Stop)
if ($built.Count -ne 1) {
    throw "Expected the current installer $installerName; found $($built.Count)."
}

if (Test-Path -LiteralPath $dist) {
    $existing = @(Get-ChildItem -LiteralPath $dist -Force -ErrorAction Stop)
    if ($existing.Count -gt 0) {
        throw "Refusing to overwrite non-empty output directory: $dist"
    }
}
New-Item -ItemType Directory -Path $dist -Force | Out-Null

if ($built[0].Length -lt 5000000) {
    throw "Installer is suspiciously small: $($built[0].Name) ($($built[0].Length) bytes)."
}
Copy-Item -LiteralPath $built[0].FullName -Destination (Join-Path $dist $built[0].Name)

# No standalone executable: it lacks the verified Xray/Wintun assets and cannot connect.
$installerPath = Join-Path $dist $installerName
$installerHash = (Get-FileHash -LiteralPath $installerPath -Algorithm SHA256).Hash.ToLowerInvariant()
"$installerHash  $installerName" | Set-Content -LiteralPath (Join-Path $dist "SHA256SUMS.txt") -Encoding ascii
$sumsLength = (Get-Item -LiteralPath (Join-Path $dist "SHA256SUMS.txt")).Length

# Update manifest for the in-app updater: a second, official GitHub endpoint
# (`releases/latest/download/UPDATE.json`) that keeps updates working when the
# JSON API is rate limited or unreachable. Absolute URLs are pinned to this
# release, so the client still validates hosts and the SHA-256 before running.
$tag = $env:BYMEVPN_RELEASE_TAG
if (-not [string]::IsNullOrWhiteSpace($tag)) {
    $base = "https://github.com/Brof14/ByMeVPN-app-windows/releases/download/$tag"
    $manifest = [ordered]@{
        version = $config.version
        tag = $tag
        notes = "ByMeVPN $($config.version) для Windows. Скачанный установщик сверяется с контрольной суммой из этого же выпуска."
        assets = @(
            [ordered]@{
                name = $installerName
                url = "$base/$installerName"
                size = (Get-Item -LiteralPath $installerPath).Length
            },
            [ordered]@{
                name = "SHA256SUMS.txt"
                url = "$base/SHA256SUMS.txt"
                size = $sumsLength
            }
        )
    }
    # UTF-8 without a BOM: Windows PowerShell's `ascii` turns the Russian text
    # into question marks, and a BOM makes the manifest invalid JSON.
    $manifestPath = Join-Path $dist "UPDATE.json"
    $manifestJson = $manifest | ConvertTo-Json -Depth 5
    [System.IO.File]::WriteAllText(
        $manifestPath,
        $manifestJson,
        [System.Text.UTF8Encoding]::new($false)
    )
}

Write-Host "Verified installer artifacts ready:"
Get-ChildItem -Path $dist -File | Format-Table Name, Length
