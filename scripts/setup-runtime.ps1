$ErrorActionPreference = "Stop"

$runtimeDir = Join-Path $PSScriptRoot "..\vendor\runtime\windows-x64"
$downloadsDir = Join-Path $PSScriptRoot "..\vendor\downloads"

if (-not (Test-Path $runtimeDir)) {
    New-Item -ItemType Directory -Path $runtimeDir -Force | Out-Null
}
if (-not (Test-Path $downloadsDir)) {
    New-Item -ItemType Directory -Path $downloadsDir -Force | Out-Null
}

$xrayExe = Join-Path $runtimeDir "xray.exe"
$wintunDll = Join-Path $runtimeDir "wintun.dll"

# Official GitHub release asset SHA256, pinned from the XTLS release metadata.
$expectedXrayArchiveHash = "2e04a9995a6f2ad1b28c0bb25c708ecb2695e43a1c9c7889c4b6ac2b48cf7a6a"
$expectedWintunHash = "e5da8447dc2c320edc0fc52fa01885c103de8c118481f683643cacc3220dafce"
$routingDataRelease = "202612290344"
$expectedGeoipHash = "ee2eef2e340ee28729eb2a81929e20fc4662a98151f893f1a04bf4b275606ffc"
$expectedGeositeHash = "ec84273c9e8512618f0d0afd3b582034b35748b64d903990ba48eb7e9af694dd"

function Verify-FileHash($path, $expected) {
    if (-not (Test-Path $path)) { return $false }
    $hash = (Get-FileHash -Path $path -Algorithm SHA256).Hash.ToLower()
    return $hash -eq $expected.ToLower()
}

# The old v26.10.31 release is no longer available. Always assemble from
# the pinned official v26.10.31 archive before a build.
$needXray = $true
$needWintun = -not (Verify-FileHash $wintunDll $expectedWintunHash)

if ($needXray) {
    Write-Host "Downloading Xray-core v26.10.31..."
    $xrayZip = Join-Path $downloadsDir "xray-v26.10.31.zip"
    $xrayUrl = "https://github.com/XTLS/Xray-core/releases/download/v26.10.31/Xray-windows-64.zip"
    [Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12 -bor [Net.SecurityProtocolType]::Tls13
    Invoke-WebRequest -Uri $xrayUrl -OutFile $xrayZip -UseBasicParsing
    if (-not (Verify-FileHash $xrayZip $expectedXrayArchiveHash)) {
        throw "Xray release archive SHA256 does not match the pinned official asset. Build aborted."
    }
    
    $tempExtract = Join-Path $downloadsDir "xray_temp"
    if (Test-Path $tempExtract) { Remove-Item $tempExtract -Recurse -Force }
    Expand-Archive -Path $xrayZip -DestinationPath $tempExtract -Force
    
    Copy-Item (Join-Path $tempExtract "xray.exe") $xrayExe -Force
    if (Test-Path (Join-Path $tempExtract "geoip.dat")) {
        Copy-Item (Join-Path $tempExtract "geoip.dat") (Join-Path $runtimeDir "geoip.dat") -Force
    }
    if (Test-Path (Join-Path $tempExtract "geosite.dat")) {
        Copy-Item (Join-Path $tempExtract "geosite.dat") (Join-Path $runtimeDir "geosite.dat") -Force
    }
    if (Test-Path (Join-Path $tempExtract "LICENSE")) {
        Copy-Item (Join-Path $tempExtract "LICENSE") (Join-Path $runtimeDir "LICENSE") -Force
    }
    Remove-Item $tempExtract -Recurse -Force
}

if ($needWintun) {
    Write-Host "Downloading Wintun 0.14.1..."
    $wintunZip = Join-Path $downloadsDir "wintun-0.14.1.zip"
    $wintunUrl = "https://www.wintun.net/builds/wintun-0.14.1.zip"
    Invoke-WebRequest -Uri $wintunUrl -OutFile $wintunZip -UseBasicParsing
    
    $tempExtract = Join-Path $downloadsDir "wintun_temp"
    if (Test-Path $tempExtract) { Remove-Item $tempExtract -Recurse -Force }
    Expand-Archive -Path $wintunZip -DestinationPath $tempExtract -Force
    
    Copy-Item (Join-Path $tempExtract "wintun\bin\amd64\wintun.dll") $wintunDll -Force
    if (Test-Path (Join-Path $tempExtract "wintun\LICENSE.txt")) {
        Copy-Item (Join-Path $tempExtract "wintun\LICENSE.txt") (Join-Path $runtimeDir "LICENSE-Wintun") -Force
        Copy-Item (Join-Path $tempExtract "wintun\LICENSE.txt") (Join-Path $runtimeDir "WINTUN-LICENSE.txt") -Force
    }
    Remove-Item $tempExtract -Recurse -Force
}

function Install-PinnedRoutingData([string]$fileName, [string]$expectedHash) {
    $target = Join-Path $runtimeDir $fileName
    if (Verify-FileHash $target $expectedHash) {
        Write-Host "$fileName already matches the Android routing-data pin."
        return
    }

    $temporary = Join-Path $downloadsDir "$fileName.download"
    $sources = @(
        "https://github.com/Loyalsoldier/v2ray-rules-dat/releases/download/$routingDataRelease/$fileName",
        "https://cdn.jsdelivr.net/gh/Loyalsoldier/v2ray-rules-dat@$routingDataRelease/$fileName"
    )
    $lastError = $null
    foreach ($source in $sources) {
        try {
            if (Test-Path $temporary) { Remove-Item $temporary -Force }
            Invoke-WebRequest -Uri $source -OutFile $temporary -UseBasicParsing
            if (-not (Verify-FileHash $temporary $expectedHash)) {
                throw "$fileName SHA256 does not match the Android release pin."
            }
            Move-Item -LiteralPath $temporary -Destination $target -Force
            Write-Host "Installed Android-aligned $fileName ($expectedHash)."
            return
        } catch {
            $lastError = $_
            if (Test-Path $temporary) { Remove-Item $temporary -Force }
        }
    }
    throw "Could not install pinned $fileName from routing-data release $routingDataRelease. $lastError"
}

if (-not (Test-Path $xrayExe)) {
    throw "Official Xray release did not contain xray.exe!"
}
if (-not (Verify-FileHash $wintunDll $expectedWintunHash)) {
    throw "wintun.dll SHA256 checksum verification failed!"
}

[Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12 -bor [Net.SecurityProtocolType]::Tls13
Install-PinnedRoutingData "geoip.dat" $expectedGeoipHash
Install-PinnedRoutingData "geosite.dat" $expectedGeositeHash

if (-not (Verify-FileHash (Join-Path $runtimeDir "geoip.dat") $expectedGeoipHash)) {
    throw "geoip.dat SHA256 checksum verification failed!"
}
if (-not (Verify-FileHash (Join-Path $runtimeDir "geosite.dat") $expectedGeositeHash)) {
    throw "geosite.dat SHA256 checksum verification failed!"
}

Write-Host "Runtime and Android-aligned routing data verification passed successfully."
