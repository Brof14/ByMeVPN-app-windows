# Install and remove the ByMeVPN installer on the disposable Windows runner.
#
# This is the only test that exercises the real installation path: the branded
# installer runs silently, writes the files, registers the service, creates the
# Windows uninstall record, and its own uninstaller removes everything again.
# It never launches the VPN window and never starts a tunnel.
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

# Any failing step, including the checks before the main block, must leave one
# readable line on the run, because the job log is cut short by GitHub.
trap {
    $text = ($_.Exception.Message -replace "`r?`n", " | ")
    Write-Host "::error title=Installer smoke test::$($text.Substring(0, [Math]::Min(4000, $text.Length)))"
    exit 1
}

$root = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
$bundle = Join-Path $root 'src-tauri/target/release/bundle/setup'
$config = Get-Content (Join-Path $root 'src-tauri/tauri.conf.json') -Raw | ConvertFrom-Json
$version = [string]$config.version
$runtimeSource = Join-Path $root 'vendor/runtime/windows-x64'
$runnerTemp = $env:RUNNER_TEMP
if ([string]::IsNullOrWhiteSpace($runnerTemp) -or -not (Test-Path -LiteralPath $runnerTemp -PathType Container)) {
    throw 'The installer smoke test must run in a disposable CI runner with RUNNER_TEMP set.'
}
$runnerTemp = (Resolve-Path -LiteralPath $runnerTemp).Path
$installRoot = Join-Path $runnerTemp ('ByMeVPN-setup-' + [guid]::NewGuid().ToString('N'))
$installer = Join-Path $bundle "ByMeVPN_${version}_x64-setup.exe"
if (-not (Test-Path -LiteralPath $installer -PathType Leaf)) {
    $found = if (Test-Path -LiteralPath $bundle) {
        (Get-ChildItem -LiteralPath $bundle | ForEach-Object { $_.Name }) -join ', '
    } else {
        'the bundle folder does not exist'
    }
    throw "Expected the built installer $installer; the bundle holds: $found"
}

function Stop-OurService {
    & sc.exe stop ByMeVPNService | Out-Null
    Start-Sleep -Milliseconds 700
    & sc.exe delete ByMeVPNService | Out-Null
}

$log = Join-Path $env:TEMP 'bymevpn-setup.log'
if (Test-Path -LiteralPath $log) { Remove-Item -LiteralPath $log -Force }
$installerSize = (Get-Item -LiteralPath $installer).Length
Write-Host "Installer: $installer ($installerSize bytes); installing into $installRoot"

try {
    $process = Start-Process -FilePath $installer `
        -ArgumentList "--silent --dir `"$installRoot`" --no-launch" -Wait -PassThru
    Write-Host "Installer exit code: $($process.ExitCode)"
    if ($process.ExitCode -ne 0) {
        $reason = if (Test-Path -LiteralPath $log) { (Get-Content -LiteralPath $log -Raw) } else { 'no installer log' }
        throw "Installer failed with exit code $($process.ExitCode). Installer log: $reason"
    }

    $app = Join-Path $installRoot 'ByMeVPN.exe'
    if (-not (Test-Path -LiteralPath $app -PathType Leaf)) { throw 'The installer did not write ByMeVPN.exe.' }
    $service = Join-Path $installRoot 'service/ByMeVPNService.exe'
    if (-not (Test-Path -LiteralPath $service -PathType Leaf)) { throw 'The installer did not write the service.' }

    $uninstaller = Join-Path $installRoot 'Uninstall.exe'
    if (-not (Test-Path -LiteralPath $uninstaller -PathType Leaf)) { throw 'The installer did not create its uninstaller.' }

    if ($env:BYMEVPN_EXPECT_AUTHENTICODE_SIGNED -eq 'true') {
        $signatureTargets = @($installer, $app, $service, $uninstaller)
        $thumbprints = @()
        foreach ($target in $signatureTargets) {
            $signature = Get-AuthenticodeSignature -LiteralPath $target
            if ($signature.Status -ne 'Valid' -or -not $signature.SignerCertificate) {
                throw ("Authenticode verification failed for {0}: {1} {2}" -f $target, $signature.Status, $signature.StatusMessage)
            }
            $thumbprints += $signature.SignerCertificate.Thumbprint
        }
        if (($thumbprints | Select-Object -Unique).Count -ne 1) {
            throw 'The installer, GUI, service and standalone uninstaller do not share the same Authenticode signer.'
        }
        Write-Host 'Authenticode is valid on the final installer, installed GUI, service and standalone uninstaller.'
    }
    if (Test-Path -LiteralPath (Join-Path $installRoot '.setup-staging')) {
        throw 'The installer left its staging folder behind.'
    }

    foreach ($name in @('xray.exe', 'wintun.dll', 'geoip.dat', 'geosite.dat')) {
        $installed = Join-Path $installRoot "vendor/runtime/windows-x64/$name"
        if (-not (Test-Path -LiteralPath $installed -PathType Leaf)) {
            throw "The installer omitted a runtime asset: $installed"
        }
        $expected = (Get-FileHash -LiteralPath (Join-Path $runtimeSource $name) -Algorithm SHA256).Hash
        $actual = (Get-FileHash -LiteralPath $installed -Algorithm SHA256).Hash
        if ($actual -ne $expected) { throw "Installed runtime hash mismatch: $installed" }
    }

    $recordPath = 'HKLM:\Software\Microsoft\Windows\CurrentVersion\Uninstall\ByMeVPN'
    $record = Get-ItemProperty -LiteralPath $recordPath -ErrorAction Stop
    if ([string]$record.DisplayVersion -ne $version) {
        throw "The uninstall record names version $($record.DisplayVersion), expected $version."
    }
    if ([string]$record.InstallLocation -ne $installRoot) {
        throw "The uninstall record names $($record.InstallLocation), expected $installRoot."
    }
    if ([string]::IsNullOrWhiteSpace([string]$record.UninstallString)) {
        throw 'The uninstall record has no uninstall command.'
    }

    & sc.exe query ByMeVPNService | Out-Null
    if ($LASTEXITCODE -ne 0) { throw 'The protection service was not registered.' }

    # The uninstaller removes the app, the service, the record and its own folder.
    $remove = Start-Process -FilePath $uninstaller -ArgumentList @('--uninstall', '--silent') -Wait -PassThru
    if ($remove.ExitCode -ne 0) { throw "Uninstall failed with exit code $($remove.ExitCode)." }

    $deadline = (Get-Date).AddSeconds(60)
    while ((Test-Path -LiteralPath $installRoot) -and (Get-Date) -lt $deadline) {
        Start-Sleep -Milliseconds 500
    }
    if (Test-Path -LiteralPath $installRoot) { throw 'The uninstaller left files in the installation folder.' }
    if (Test-Path -LiteralPath $recordPath) { throw 'The uninstaller left its Windows uninstall record.' }
    & sc.exe query ByMeVPNService | Out-Null
    if ($LASTEXITCODE -eq 0) { throw 'The uninstaller left the protection service registered.' }

    Write-Host "Installer smoke test passed: install, runtime hashes, service, registry and uninstall."
}
catch {
    # A single-line annotation is readable from the pull request and the API,
    # where a truncated job log is not.
    $message = ($_.Exception.Message -replace "`r?`n", " | ")
    if (Test-Path -LiteralPath $log) {
        $tail = ((Get-Content -LiteralPath $log -Raw) -replace "`r?`n", " | ")
        $message = "$message | installer log: $tail"
    }
    Write-Host "::error title=Installer smoke test::$($message.Substring(0, [Math]::Min(4000, $message.Length)))"
    throw
}
finally {
    $resolvedInstallRoot = [System.IO.Path]::GetFullPath($installRoot)
    $requiredPrefix = $runnerTemp.TrimEnd([System.IO.Path]::DirectorySeparatorChar) + [System.IO.Path]::DirectorySeparatorChar
    if (-not $resolvedInstallRoot.StartsWith($requiredPrefix, [System.StringComparison]::OrdinalIgnoreCase)) {
        throw "Refusing cleanup outside RUNNER_TEMP: $resolvedInstallRoot"
    }
    & taskkill /F /IM ByMeVPN.exe /T 2>$null | Out-Null
    Stop-OurService
    Remove-Item -LiteralPath 'HKLM:\Software\Microsoft\Windows\CurrentVersion\Uninstall\ByMeVPN' -Recurse -Force -ErrorAction SilentlyContinue
    if (Test-Path -LiteralPath $resolvedInstallRoot) {
        Remove-Item -LiteralPath $resolvedInstallRoot -Recurse -Force -ErrorAction SilentlyContinue
    }
}

# A failing taskkill in the cleanup sets the last exit code, and `pwsh -Command`
# returns it. The step passed, so it must report zero.
exit 0
