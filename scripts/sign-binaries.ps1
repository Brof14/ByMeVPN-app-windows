# Authenticode signing for the Windows GUI, privileged service and custom installer.
#
# Requires a real, publicly trusted code-signing certificate supplied through:
#   WINDOWS_CERTIFICATE_BASE64      base64 of a .pfx that chains to a trusted CA
#   WINDOWS_CERTIFICATE_PASSWORD    its password
#   WINDOWS_TIMESTAMP_URL           optional RFC 3161 timestamp authority
#
# The Payload phase signs the GUI and service before the custom installer embeds
# them. The Installer phase signs the completed setup executable after its
# payload archive has been appended. The workflow packages/checksums it later.
# A self-signed certificate is not an acceptable substitute.

param(
    [ValidateSet('Payload', 'Installer', 'All')]
    [string]$Phase = 'All'
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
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

$signtool = Get-ChildItem -Path "${env:ProgramFiles(x86)}\Windows Kits\10\bin" -Recurse -Filter signtool.exe |
    Where-Object { $_.FullName -match 'x64' } |
    Sort-Object FullName -Descending |
    Select-Object -First 1
if (-not $signtool) {
    throw 'signtool.exe was not found in the Windows SDK.'
}

$targets = @()
if ($Phase -in @('Payload', 'All')) {
    $payload = @(
        (Join-Path $root 'src-tauri/target/release/ByMeVPN.exe'),
        (Join-Path $root 'service-bin/ByMeVPNService.exe')
    )
    foreach ($path in $payload) {
        if (-not (Test-Path -LiteralPath $path -PathType Leaf)) {
            throw "Required payload binary is missing before signing: $path"
        }
        $targets += $path
    }
}

if ($Phase -in @('Installer', 'All')) {
    $setupBundle = Join-Path $root 'src-tauri/target/release/bundle/setup'
    $installers = @(Get-ChildItem -Path $setupBundle -Filter '*-setup.exe' -File -ErrorAction SilentlyContinue)
    if ($installers.Count -eq 0) {
        throw "The completed installer was not found in $setupBundle"
    }
    $targets += $installers.FullName
}

if ($targets.Count -eq 0) {
    throw "No binaries were found for signing phase $Phase."
}

$pfx = Join-Path $env:RUNNER_TEMP 'bymevpn-codesign.pfx'
try {
    [System.IO.File]::WriteAllBytes($pfx, [System.Convert]::FromBase64String($base64))

    foreach ($target in $targets) {
        & $signtool.FullName sign /fd SHA256 /f $pfx /p $password /tr $timestamp /td SHA256 $target
        if ($LASTEXITCODE -ne 0) {
            throw "Signing failed for $target"
        }

        $signature = Get-AuthenticodeSignature -LiteralPath $target
        if ($signature.Status -ne 'Valid') {
            throw "Signature for $target is not valid: $($signature.Status) $($signature.StatusMessage)"
        }
        Write-Host ("Signed {0} by {1}" -f (Split-Path -Leaf $target), $signature.SignerCertificate.Subject)
    }
}
finally {
    if (Test-Path -LiteralPath $pfx) {
        Remove-Item -LiteralPath $pfx -Force
    }
}
