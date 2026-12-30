param(
    [Parameter(Mandatory = $true)]
    [ValidateSet('Payload', 'Installer')]
    [string]$Phase
)

# Sign the exact bytes that are installed.
# Payload signs the GUI, service and standalone uninstaller before ZIP embedding.
# Installer signs the completed self-extracting EXE after its payload is appended.
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
$root = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path

$base64 = $env:WINDOWS_CERTIFICATE_BASE64
$password = $env:WINDOWS_CERTIFICATE_PASSWORD
if ([string]::IsNullOrWhiteSpace($base64) -or [string]::IsNullOrWhiteSpace($password)) {
    throw 'No Authenticode certificate is configured; refusing to pretend the build is signed.'
}
if ([string]::IsNullOrWhiteSpace($env:RUNNER_TEMP) -or
    -not (Test-Path -LiteralPath $env:RUNNER_TEMP -PathType Container)) {
    throw 'RUNNER_TEMP is required to store the temporary signing certificate.'
}

$timestamp = $env:WINDOWS_TIMESTAMP_URL
if ([string]::IsNullOrWhiteSpace($timestamp)) {
    $timestamp = 'http://timestamp.digicert.com'
}

$gui = Join-Path $root 'src-tauri/target/release/ByMeVPN.exe'
$serviceExe = Join-Path $root 'service-bin/ByMeVPNService.exe'
$uninstallerExe = Join-Path $root 'setup/target/x86_64-pc-windows-msvc/release/Uninstall.exe'
$setupBundle = Join-Path $root 'src-tauri/target/release/bundle/setup'

if ($Phase -eq 'Payload') {
    $targets = @($gui, $serviceExe, $uninstallerExe)
} else {
    $installers = @()
    if (Test-Path -LiteralPath $setupBundle -PathType Container) {
        $installers = @(Get-ChildItem -LiteralPath $setupBundle -Filter '*-setup.exe' -File)
    }
    if ($installers.Count -ne 1) {
        throw ("Expected exactly one completed payload-appended installer in {0}; found {1}." -f $setupBundle, $installers.Count)
    }
    $targets = @($installers[0].FullName)
}

if ($targets.Count -eq 0) { throw "No Authenticode targets were selected for phase $Phase." }
foreach ($target in $targets) {
    if (-not (Test-Path -LiteralPath $target -PathType Leaf)) {
        throw ("Required Authenticode target is missing for phase {0}: {1}" -f $Phase, $target)
    }
}

$pfx = Join-Path $env:RUNNER_TEMP ("bymevpn-codesign-{0}.pfx" -f $Phase.ToLowerInvariant())
try {
    [System.IO.File]::WriteAllBytes($pfx, [System.Convert]::FromBase64String($base64))

    $programFilesX86 = [System.Environment]::GetEnvironmentVariable('ProgramFiles(x86)')
    if ([string]::IsNullOrWhiteSpace($programFilesX86)) { throw 'ProgramFiles(x86) is unavailable.' }
    $signtoolRoot = Join-Path $programFilesX86 'Windows Kits/10/bin'
    $signtool = Get-ChildItem -Path $signtoolRoot -Recurse -Filter signtool.exe |
        Where-Object { $_.FullName -match 'x64' } |
        Sort-Object FullName -Descending |
        Select-Object -First 1
    if (-not $signtool) { throw 'signtool.exe was not found in the Windows SDK.' }

    $expectedThumbprint = $null
    foreach ($target in $targets) {
        & $signtool.FullName sign /fd SHA256 /f $pfx /p $password /tr $timestamp /td SHA256 $target
        if ($LASTEXITCODE -ne 0) { throw "Signing failed for $target" }

        $signature = Get-AuthenticodeSignature -LiteralPath $target
        if ($signature.Status -ne 'Valid' -or -not $signature.SignerCertificate) {
            throw "Signature for $target is not valid: $($signature.Status) $($signature.StatusMessage)"
        }
        $thumbprint = $signature.SignerCertificate.Thumbprint
        if ($expectedThumbprint -and $thumbprint -ne $expectedThumbprint) {
            throw "Signing certificate changed within phase $Phase."
        }
        $expectedThumbprint = $thumbprint
        Write-Host ("Signed {0} by {1}" -f (Split-Path -Leaf $target), $signature.SignerCertificate.Subject)
    }

    Write-Host ("Authenticode phase {0} passed for {1} file(s)." -f $Phase, $targets.Count)
}
finally {
    if (Test-Path -LiteralPath $pfx) {
        Remove-Item -LiteralPath $pfx -Force
    }
}
