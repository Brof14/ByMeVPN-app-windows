# Upgrade smoke test on the disposable Windows runner:
# install the previously published release, then apply the newly built
# installer over it exactly as the in-app updater does (`/S`), and verify the
# installed version really changed before removing everything again.
#
# Baseline version comes from BYMEVPN_BASELINE_VERSION (default v1.2.39).
# Report path comes from BYMEVPN_UPGRADE_REPORT.
$ErrorActionPreference = "Stop"
Set-StrictMode -Version Latest

$root = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
$config = Get-Content (Join-Path $root "src-tauri/tauri.conf.json") -Raw | ConvertFrom-Json
$dist = Join-Path $root "dist"
$baseline = $env:BYMEVPN_BASELINE_VERSION
if ([string]::IsNullOrWhiteSpace($baseline)) { $baseline = "v1.2.39" }
$reportPath = $env:BYMEVPN_UPGRADE_REPORT
if ([string]::IsNullOrWhiteSpace($reportPath)) {
    $reportPath = Join-Path $root "update-upgrade-report.json"
}
$runnerTemp = $env:RUNNER_TEMP
if ([string]::IsNullOrWhiteSpace($runnerTemp) -or -not (Test-Path -LiteralPath $runnerTemp -PathType Container)) {
    throw "The upgrade smoke test must run in a disposable CI runner with RUNNER_TEMP set."
}

$work = Join-Path $runnerTemp ("ByMeVPN-upgrade-" + [guid]::NewGuid().ToString("N"))
$installRoot = Join-Path $work "install"
New-Item -ItemType Directory -Path $work -Force | Out-Null

$newInstaller = @(Get-ChildItem -LiteralPath $dist -Filter "ByMeVPN_$($config.version)_x64-setup.exe" -File -ErrorAction Stop)
if ($newInstaller.Count -ne 1) {
    throw "Expected exactly one freshly built installer for $($config.version)."
}

$headers = @{ "User-Agent" = "ByMeVPN-CI"; "Accept" = "application/vnd.github+json" }
$release = Invoke-RestMethod -Uri "https://api.github.com/repos/Brof14/ByMeVPN-app-windows/releases/tags/$baseline" -Headers $headers
$oldAsset = @($release.assets | Where-Object { $_.name -like "*x64-setup.exe" })
$sumsAsset = @($release.assets | Where-Object { $_.name -eq "SHA256SUMS.txt" })
if ($oldAsset.Count -ne 1) { throw "Baseline release $baseline has no single installer asset." }
if ($sumsAsset.Count -ne 1) { throw "Baseline release $baseline has no SHA256SUMS.txt." }

$oldInstaller = Join-Path $work $oldAsset[0].name
Invoke-WebRequest -Uri $oldAsset[0].browser_download_url -OutFile $oldInstaller -UseBasicParsing
$sumsText = (Invoke-WebRequest -Uri $sumsAsset[0].browser_download_url -UseBasicParsing).Content
$entry = @($sumsText -split "`r?`n" | Where-Object { $_ -match "\s\*?$([regex]::Escape($oldAsset[0].name))\s*$" })
if ($entry.Count -ne 1) { throw "Baseline checksum file does not name $($oldAsset[0].name) exactly once." }
$expectedOld = ($entry[0].Trim() -split "\s+")[0].ToLowerInvariant()
$actualOld = (Get-FileHash -LiteralPath $oldInstaller -Algorithm SHA256).Hash.ToLowerInvariant()
if ($actualOld -ne $expectedOld) { throw "Baseline installer digest mismatch." }

$baselineVersion = $baseline.TrimStart("v")
$started = Get-Date

try {
    $baselineInstall = Start-Process -FilePath $oldInstaller `
        -ArgumentList @("/S", "/D=$installRoot") -Wait -PassThru
    if ($baselineInstall.ExitCode -ne 0) {
        throw "Baseline install failed with exit code $($baselineInstall.ExitCode)."
    }
    $exe = @(Get-ChildItem -LiteralPath $installRoot -Filter "bymevpn.exe" -File -Recurse -ErrorAction Stop)
    if ($exe.Count -ne 1) { throw "Baseline install produced $($exe.Count) executables." }
    $installedBefore = $exe[0].VersionInfo.ProductVersion
    if ($installedBefore -notlike "$baselineVersion*") {
        throw "Baseline install reports $installedBefore, expected $baselineVersion."
    }

    # What the in-app updater does after verifying the checksum.
    $upgrade = Start-Process -FilePath $newInstaller[0].FullName `
        -ArgumentList @("/S", "/D=$installRoot") -Wait -PassThru
    if ($upgrade.ExitCode -ne 0) {
        throw "Update install failed with exit code $($upgrade.ExitCode)."
    }
    $exeAfter = @(Get-ChildItem -LiteralPath $installRoot -Filter "bymevpn.exe" -File -Recurse -ErrorAction Stop)
    if ($exeAfter.Count -ne 1) { throw "Update install produced $($exeAfter.Count) executables." }
    $installedAfter = $exeAfter[0].VersionInfo.ProductVersion
    if ($installedAfter -notlike "$($config.version)*") {
        throw "After the update the installed version is $installedAfter, expected $($config.version)."
    }

    $report = [ordered]@{
        baseline_version = $baselineVersion
        baseline_installer = $oldAsset[0].name
        baseline_sha256 = $actualOld
        installed_before = $installedBefore
        new_installer = $newInstaller[0].Name
        installed_after = $installedAfter
        upgraded = ($installedAfter -notlike "$baselineVersion*")
        seconds = [math]::Round(((Get-Date) - $started).TotalSeconds, 1)
        verified = $true
    }
    $report | ConvertTo-Json -Depth 4 | Set-Content -LiteralPath $reportPath -Encoding utf8
    Write-Host "Upgrade smoke test passed: $installedBefore -> $installedAfter"
}
finally {
    $uninstaller = Join-Path $installRoot "uninstall.exe"
    if (Test-Path -LiteralPath $uninstaller -PathType Leaf) {
        $remove = Start-Process -FilePath $uninstaller -ArgumentList "/S" -Wait -PassThru
        if ($remove.ExitCode -ne 0) { Write-Warning "Uninstall exited with $($remove.ExitCode)." }
    }
    Start-Sleep -Seconds 2
    $resolvedWork = [System.IO.Path]::GetFullPath($work)
    if (Test-Path -LiteralPath $resolvedWork) {
        Remove-Item -LiteralPath $resolvedWork -Recurse -Force -ErrorAction SilentlyContinue
    }
}
