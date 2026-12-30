# Authenticode signing for the client, the service and the installer.
#
# Requires a real, publicly trusted code-signing certificate supplied through
# repository secrets:
#   WINDOWS_CERTIFICATE_BASE64      base64 of a .pfx that chains to a trusted CA
#   WINDOWS_CERTIFICATE_PASSWORD    its password
#   WINDOWS_TIMESTAMP_URL           optional RFC 3161 timestamp authority
#
# Without those secrets the workflow skips this script and the release is not
# described as signed. A self-signed certificate is deliberately not accepted:
# it would make the signature look present while SmartScreen still warns.

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot

$base64 = $env:WINDOWS_CERTIFICATE_BASE64
$password = $env:WINDOWS_CERTIFICATE_PASSWORD
if ([string]::IsNullOrWhiteSpace($base64) -or [string]::IsNullOrWhiteSpace($password)) {
    throw 'No Authenticode certificate is configured; refusing to pretend the build is signed.'
}

$timestamp = $env:WINDOWS_TIMESTAMP_URL
if ([string]::IsNullOrWhiteSpace($timestamp)) {
    $timestamp = 'http://timestamp.digicert.com'
}

$pfx = Join-Path $env:RUNNER_TEMP 'bymevpn-codesign.pfx'
[System.IO.File]::WriteAllBytes($pfx, [System.Convert]::FromBase64String($base64))

$signtool = Get-ChildItem -Path "${env:ProgramFiles(x86)}\Windows Kits\10\bin" -Recurse -Filter signtool.exe |
    Where-Object { $_.FullName -match 'x64' } |
    Sort-Object FullName -Descending |
    Select-Object -First 1
if (-not $signtool) { throw 'signtool.exe was not found in the Windows SDK.' }

$targets = @()
$gui = Join-Path $root 'src-tauri/target/release/ByMeVPN.exe'
$serviceExe = Join-Path $root 'service-bin/ByMeVPNService.exe'
foreach ($path in @($serviceExe, $gui)) {
    if (Test-Path -LiteralPath $path) { $targets += $path }
}
# build-setup.ps1 writes the payload-appended installer here. Signing must
# happen before package-installers.ps1 copies it and computes SHA256SUMS.txt.
$setupBundle = Join-Path $root 'src-tauri/target/release/bundle/setup'
$installers = @()
if (Test-Path -LiteralPath $setupBundle -PathType Container) {
    $installers += Get-ChildItem -LiteralPath $setupBundle -Filter '*-setup.exe' -File
}
$distInstallers = Join-Path $root 'dist'
if (Test-Path -LiteralPath $distInstallers -PathType Container) {
    $installers += Get-ChildItem -LiteralPath $distInstallers -Filter '*-setup.exe' -File
}
$targets += $installers.FullName

if ($targets.Count -eq 0) { throw 'No binaries were found to sign.' }

foreach ($target in $targets) {
    & $signtool.FullName sign /fd SHA256 /f $pfx /p $password /tr $timestamp /td SHA256 $target
    if ($LASTEXITCODE -ne 0) { throw "Signing failed for $target" }
    $signature = Get-AuthenticodeSignature -LiteralPath $target
    if ($signature.Status -ne 'Valid') {
        throw "Signature for $target is not valid: $($signature.Status) $($signature.StatusMessage)"
    }
    Write-Host ("Signed {0} by {1}" -f (Split-Path -Leaf $target), $signature.SignerCertificate.Subject)
}

Remove-Item -LiteralPath $pfx -Force
