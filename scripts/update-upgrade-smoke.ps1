# Upgrade smoke test on the disposable Windows runner:
# install the previously published release, then invoke the installer's real
# update hand-off (`--silent --update <handoff-request.json>`),
# and verify the installed payload really changed before removing everything.
#
# Baseline version comes from BYMEVPN_BASELINE_VERSION when explicitly set;
# otherwise the script discovers the previous public stable release.
# If no public stable release exists yet (HTTP 404 only), it writes an explicit
# skipped report. Other API/network failures remain fatal.
# Report path comes from BYMEVPN_UPGRADE_REPORT.
$ErrorActionPreference = "Stop"
Set-StrictMode -Version Latest

# Any failing step must leave one readable line on the run, because the job log
# is cut short by GitHub.
trap {
    $text = ($_.Exception.Message -replace "`r?`n", " | ")
    Write-Host "::error title=Upgrade smoke test::$($text.Substring(0, [Math]::Min(4000, $text.Length)))"
    exit 1
}

function Write-Stage([string] $Message) {
    Write-Host "==> $Message"
}

$root = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
$config = Get-Content (Join-Path $root "src-tauri/tauri.conf.json") -Raw | ConvertFrom-Json
$dist = Join-Path $root "dist"
$reportPath = $env:BYMEVPN_UPGRADE_REPORT
if ([string]::IsNullOrWhiteSpace($reportPath)) {
    $reportPath = Join-Path $root "update-upgrade-report.json"
}
$newVersion = [string]$config.version

# Confirm that the candidate installer was packaged before any bootstrap skip.
$newInstaller = @(Get-ChildItem -LiteralPath $dist -Filter "ByMeVPN_${newVersion}_x64-setup.exe" -File -ErrorAction Stop)
if ($newInstaller.Count -ne 1) {
    throw "Expected exactly one freshly built installer for $newVersion in $dist."
}

$baseline = $env:BYMEVPN_BASELINE_VERSION
if ([string]::IsNullOrWhiteSpace($baseline)) {
    $uri = "https://api.github.com/repos/Brof14/ByMeVPN-app-windows/releases/latest"
    try {
        $previous = Invoke-RestMethod -Uri $uri -Headers @{
            Accept = "application/vnd.github+json"
            "User-Agent" = "ByMeVPN-upgrade-validation"
        } -ErrorAction Stop
    }
    catch {
        $statusCode = 0
        if ($_.Exception.Response -and $_.Exception.Response.StatusCode) {
            $statusCode = [int]$_.Exception.Response.StatusCode
        }
        if ($statusCode -eq 404) {
            $report = [ordered]@{
                candidate_version = $newVersion
                baseline_version = $null
                verified = $false
                skipped = $true
                reason = "No previous public stable release exists; upgrade-from-previous-release acceptance starts with the next stable release."
            }
            $reportDirectory = Split-Path -Parent $reportPath
            if (-not [string]::IsNullOrWhiteSpace($reportDirectory)) {
                New-Item -ItemType Directory -Path $reportDirectory -Force | Out-Null
            }
            [System.IO.File]::WriteAllText(
                $reportPath,
                ($report | ConvertTo-Json -Depth 4),
                [System.Text.UTF8Encoding]::new($false)
            )
            Write-Stage "Upgrade smoke test skipped: no previous public stable release exists."
            Write-Host ($report | ConvertTo-Json -Depth 4)
            return
        }
        throw
    }

    if ($previous.draft -or $previous.prerelease) {
        throw "The latest-release endpoint returned a draft or prerelease."
    }
    $baseline = [string]$previous.tag_name
}
if ([string]::IsNullOrWhiteSpace($baseline)) {
    throw "No baseline version was resolved."
}
$baseline = $baseline.Trim()
$baselineVersion = $baseline.TrimStart("v")
try {
    $baselineParsed = [version]$baselineVersion
    $candidateParsed = [version]$newVersion
}
catch {
    throw "The upgrade smoke test requires numeric release versions: baseline '$baseline', candidate '$newVersion'."
}
if ($baselineParsed -ge $candidateParsed) {
    throw "The previous stable release $baseline is not older than candidate $newVersion."
}

$runnerTemp = $env:RUNNER_TEMP
if ([string]::IsNullOrWhiteSpace($runnerTemp) -or -not (Test-Path -LiteralPath $runnerTemp -PathType Container)) {
    throw "The upgrade smoke test must run in a disposable CI runner with RUNNER_TEMP set."
}

$work = Join-Path $runnerTemp ("ByMeVPN-upgrade-" + [guid]::NewGuid().ToString("N"))
$installRoot = Join-Path $work "install"
New-Item -ItemType Directory -Path $work -Force | Out-Null

Write-Stage "Reading the published $baseline release"
# The same host the application downloads from: no JSON API, so a runner's
# shared IP being rate limited cannot decide whether this test runs.
$base = "https://github.com/Brof14/ByMeVPN-app-windows/releases/download/$baseline"
$sumsPath = Join-Path $work "baseline-SHA256SUMS.txt"
Invoke-WebRequest -Uri "$base/SHA256SUMS.txt" -OutFile $sumsPath -UseBasicParsing
# GitHub serves this asset as octet-stream, so read it as text from disk rather
# than relying on the response object's content type.
$sumsText = [string](Get-Content -LiteralPath $sumsPath -Raw)
$entry = @($sumsText -split "\r?\n" | Where-Object { $_ -match "x64-setup\.exe\s*$" })
if ($entry.Count -ne 1) {
    throw "Baseline checksum file does not name exactly one x64 installer; found $($entry.Count)."
}
$parts = @($entry[0].Trim() -split "\s+")
if ($parts.Count -ne 2) { throw "The baseline checksum line is not '<digest>  <file>'." }
$expectedOld = $parts[0].ToLowerInvariant()
$oldName = $parts[1].TrimStart("*")
if ($oldName -notlike "ByMeVPN_$($baselineVersion)_*") {
    throw "The baseline checksum names $oldName, which does not belong to $baseline."
}

$oldInstaller = Join-Path $work $oldName
Invoke-WebRequest -Uri "$base/$oldName" -OutFile $oldInstaller -UseBasicParsing
$actualOld = (Get-FileHash -LiteralPath $oldInstaller -Algorithm SHA256).Hash.ToLowerInvariant()
if ($actualOld -ne $expectedOld) { throw "Baseline installer digest mismatch." }

function Get-InstalledExecutable([string] $Directory) {
    $found = @(Get-ChildItem -LiteralPath $Directory -Filter "bymevpn.exe" -File -Recurse -ErrorAction SilentlyContinue)
    if ($found.Count -ne 1) {
        throw "Expected one installed bymevpn.exe in $Directory; found $($found.Count)."
    }
    return $found[0]
}

function Get-ExecutableDescription($File) {
    return [ordered]@{
        path = $File.FullName
        sha256 = (Get-FileHash -LiteralPath $File.FullName -Algorithm SHA256).Hash.ToLowerInvariant()
        size = $File.Length
        product_version = [string]$File.VersionInfo.ProductVersion
    }
}

$started = Get-Date
try {
    Write-Stage "Installing the published $baselineVersion build"
    $baselineInstall = Start-Process -FilePath $oldInstaller `
        -ArgumentList @("/S", "/D=$installRoot") -Wait -PassThru
    if ($baselineInstall.ExitCode -ne 0) {
        throw "Baseline install failed with exit code $($baselineInstall.ExitCode)."
    }
    $before = Get-ExecutableDescription (Get-InstalledExecutable $installRoot)
    Write-Host "installed before: version='$($before.product_version)' size=$($before.size) sha256=$($before.sha256)"

    Write-Stage "Applying the new $newVersion installer through the updater hand-off"
    # The app normally creates this request after downloading and verifying the
    # published installer, then starts this helper with --silent --update.
    # parent_pid=0 is deliberate in CI: there is no running desktop process to
    # wait for, but the helper still uses the exact run_update/install path.
    $updateDirectory = Join-Path $work "update-state"
    New-Item -ItemType Directory -Path $updateDirectory -Force | Out-Null
    $requestPath = Join-Path $updateDirectory "handoff-request.json"
    $request = [ordered]@{
        version = $newVersion
        correlation = [guid]::NewGuid().ToString("N")
        update_dir = $updateDirectory
        install_dir = $installRoot
        parent_pid = 0
    }
    [System.IO.File]::WriteAllText(
        $requestPath,
        ($request | ConvertTo-Json -Depth 4),
        [System.Text.UTF8Encoding]::new($false)
    )
    $quotedRequest = '"' + $requestPath + '"'
    $upgrade = Start-Process -FilePath $newInstaller[0].FullName `
        -ArgumentList @("--silent", "--update", $quotedRequest) -Wait -PassThru
    if ($upgrade.ExitCode -ne 0) {
        throw "Update hand-off failed with exit code $($upgrade.ExitCode)."
    }
    # The update helper launches the new app after installation. Stop it before
    # comparing the installed files and before the uninstall cleanup below.
    & taskkill /F /IM ByMeVPN.exe /T 2>$null | Out-Null
    Start-Sleep -Milliseconds 500
    $after = Get-ExecutableDescription (Get-InstalledExecutable $installRoot)
    Write-Host "installed after:  version='$($after.product_version)' size=$($after.size) sha256=$($after.sha256)"

    if ($after.sha256 -eq $before.sha256) {
        throw "The update did not replace the installed application binary."
    }
    if ($before.product_version -and $after.product_version) {
        if (-not $after.product_version.StartsWith($newVersion)) {
            throw "After the update the installed version is $($after.product_version), expected $newVersion."
        }
        if ($before.product_version -eq $after.product_version) {
            throw "The installed version did not change: $($after.product_version)."
        }
    }
    $uninstaller = Join-Path $installRoot "Uninstall.exe"
    if (-not (Test-Path -LiteralPath $uninstaller -PathType Leaf)) {
        throw "The updated installation has no uninstaller."
    }
    $record = Get-ItemProperty -LiteralPath 'HKLM:\Software\Microsoft\Windows\CurrentVersion\Uninstall\ByMeVPN' -ErrorAction Stop
    if ([string]$record.DisplayVersion -ne $newVersion) {
        throw "After the update the uninstall record names $($record.DisplayVersion), expected $newVersion."
    }

    $report = [ordered]@{
        baseline_version = $baselineVersion
        baseline_installer = $oldName
        baseline_sha256 = $actualOld
        baseline_verified = ($actualOld -eq $expectedOld)
        installed_before = $before
        new_installer = $newInstaller[0].Name
        installed_after = $after
        payload_replaced = ($after.sha256 -ne $before.sha256)
        version_checked = [bool]($before.product_version -and $after.product_version)
        seconds = [math]::Round(((Get-Date) - $started).TotalSeconds, 1)
        verified = $true
    }
    $report | ConvertTo-Json -Depth 5 | Set-Content -LiteralPath $reportPath -Encoding utf8
    Write-Host "Upgrade smoke test passed: $($before.product_version) -> $($after.product_version)"
}
finally {
    & taskkill /F /IM ByMeVPN.exe /T 2>$null | Out-Null
    $uninstaller = Join-Path $installRoot "uninstall.exe"
    if (Test-Path -LiteralPath $uninstaller -PathType Leaf) {
        # A bounded wait: an uninstaller that shows a window must never hang CI.
        $remove = Start-Process -FilePath $uninstaller -ArgumentList @("--uninstall", "--silent") -PassThru
        if (-not $remove.WaitForExit(90000)) { $remove.Kill() }
    }
    & sc.exe stop ByMeVPNService 2>$null | Out-Null
    & sc.exe delete ByMeVPNService 2>$null | Out-Null
    Start-Sleep -Seconds 2
    $resolvedWork = [System.IO.Path]::GetFullPath($work)
    if (Test-Path -LiteralPath $resolvedWork) {
        Remove-Item -LiteralPath $resolvedWork -Recurse -Force -ErrorAction SilentlyContinue
    }
}

# A failing taskkill or sc.exe in the cleanup sets the last exit code, and
# `pwsh` returns it. The step passed, so it must report zero.
exit 0
