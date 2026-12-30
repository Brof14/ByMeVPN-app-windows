# Authenticode signing for the client, the service and the payload-appended installer.
#
# Requires a real, publicly trusted code-signing certificate supplied through
# repository secrets:
#   WINDOWS_CERTIFICATE_BASE64      base64 of a .pfx that chains to a trusted CA
#   WINDOWS_CERTIFICATE_PASSWORD    its password
#   WINDOWS_TIMESTAMP_URL           optional RFC 3161 timestamp authority
#
# Without those secrets the workflow skips this script and the release is not
# described as signed. A self-signed certificate is deliberately not accepted.

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
$root = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path

$base64 = $env:WINDOWS_CERTIFICATE_BASE64
$password = $env:WINDOWS_CERTIFICATE_PASSWORD
if ([string]::IsNullOrWhiteSpace($base64) -or [string]::IsNullOrWhiteSpace($password)) {
    throw 'No Authenticode certificate is configured; refusing to pretend the build is signed.'
}

$timestamp = $env:WINDOWS_TIMESTAMP_URL
if ([string]::IsNullOrWhiteSpace($timestamp)) {
    $timestamp = 'http://timestamp.digicert.com'
}

$gui = Join-Path $root 'src-tauri/target/release/ByMeVPN.exe'
$serviceExe = Join-Path $root 'service-bin/ByMeVPNService.exe'
$setupBundle = Join-Path $root 'src-tauri/target/release/bundle/setup'

# The final package consists of exactly these three PE files. Refuse to sign
# only a subset: a valid installer with an unsigned service is not a signed build.
$installerFiles = @()
if (Test-Path -LiteralPath $setupBundle -PathType Container) {
    $installerFiles = @(Get-ChildItem -LiteralPath $setupBundle -Filter '*-setup.exe' -File)
}
if ($installerFiles.Count -ne 1) {
    throw "Expected exactly one payload-appended installer in $setupBundle; found $($installerFiles.Count)."
}

$targets = @($gui, $serviceExe, $installerFiles[0].FullName)
foreach ($target in $targets) {
    if (-not (Test-Path -LiteralPath $target -PathType Leaf)) {
        throw "Required Authenticode target is missing: $target"
    }
}

$pfx = Join-Path $env:RUNNER_TEMP 'bymevpn-codesign.pfx'
try {
    [System.IO.File]::WriteAllBytes($pfx, [System.Convert]::FromBase64String($base64))

    $signtoolRoot = Join-Path "${env:ProgramFiles(x86)}" 'Windows Kits/10/bin'
    $signtool = Get-ChildItem -Path $signtoolRoot -Recurse -Filter signtool.exe |
        Where-Object { $_.FullName -match 'x64' } |
        Sort-Object FullName -Descending |
        Select-Object -First 1
    if (-not $signtool) { throw 'signtool.exe was not found in the Windows SDK.' }

    foreach ($target in $targets) {
        & $signtool.FullName sign /fd SHA256 /f $pfx /p $password /tr $timestamp /td SHA256 $target
        if ($LASTEXITCODE -ne 0) { throw "Signing failed for $target" }

        $signature = Get-AuthenticodeSignature -LiteralPath $target
        if ($signature.Status -ne 'Valid' -or -not $signature.SignerCertificate) {
            throw "Signature for $target is not valid: $($signature.Status) $($signature.StatusMessage)"
        }
        Write-Host ("Signed {0} by {1}" -f (Split-Path -Leaf $target), $signature.SignerCertificate.Subject)
    }

    Write-Host 'All three distribution binaries have a valid Authenticode signature.'
}
finally {
    if (Test-Path -LiteralPath $pfx) {
        Remove-Item -LiteralPath $pfx -Force
    }
}
