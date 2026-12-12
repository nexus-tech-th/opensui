#requires -Version 5.1
[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)][string]$BundleDir,
    [Parameter(Mandatory = $true)][string]$Target,
    [Parameter(Mandatory = $true)][string]$Version,
    [Parameter(Mandatory = $true)][string]$DistDir,
    [string]$SidecarPath
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

function Assert-WindowsAmd64Pe {
    param(
        [Parameter(Mandatory = $true)][string]$FilePath,
        [Parameter(Mandatory = $true)][string]$Label
    )

    if (-not (Test-Path -LiteralPath $FilePath -PathType Leaf)) {
        throw "expected Windows $Label executable is missing: $FilePath"
    }
    $bytes = [System.IO.File]::ReadAllBytes($FilePath)
    if ($bytes.Length -lt 0x40 -or $bytes[0] -ne 0x4D -or $bytes[1] -ne 0x5A) {
        throw "Windows $Label executable does not start with PE 'MZ' header: $FilePath"
    }
    $peOffsetRaw = [System.BitConverter]::ToUInt32($bytes, 0x3C)
    if ($peOffsetRaw -lt 0x40 -or $peOffsetRaw -gt ([int]::MaxValue - 6) -or ([uint64]$peOffsetRaw + 6) -gt [uint64]$bytes.Length) {
        throw "Windows $Label executable has an invalid PE header offset ($peOffsetRaw): $FilePath"
    }
    $peOffset = [int]$peOffsetRaw
    if ($bytes[$peOffset] -ne 0x50 -or $bytes[$peOffset + 1] -ne 0x45 -or $bytes[$peOffset + 2] -ne 0x00 -or $bytes[$peOffset + 3] -ne 0x00) {
        throw "Windows $Label executable is missing 'PE\0\0' signature: $FilePath"
    }
    $machine = [System.BitConverter]::ToUInt16($bytes, $peOffset + 4)
    if ($machine -ne 0x8664) {
        throw ("Windows $Label executable PE machine mismatch: expected 0x8664 (AMD64), got 0x{0:X4}" -f $machine)
    }
}

if ($Target -ne 'x86_64-pc-windows-msvc') {
    throw "unsupported Windows desktop target triple: $Target"
}
if (-not (Test-Path -LiteralPath $BundleDir -PathType Container)) {
    throw "Tauri NSIS bundle directory does not exist: $BundleDir"
}

$resolvedBundleDir = (Resolve-Path -LiteralPath $BundleDir).Path
$bundleParentDir = Split-Path -Parent $resolvedBundleDir
$releaseDir = Split-Path -Parent $bundleParentDir
$desktopExe = Join-Path $releaseDir 'opensui-desktop.exe'
$sidecarExe = Join-Path $releaseDir 'opensui.exe'
Assert-WindowsAmd64Pe -FilePath $desktopExe -Label 'desktop host'
Assert-WindowsAmd64Pe -FilePath $sidecarExe -Label 'bundled opensui sidecar'

if (-not [string]::IsNullOrWhiteSpace($SidecarPath)) {
    Assert-WindowsAmd64Pe -FilePath $SidecarPath -Label 'staged opensui sidecar'
    $stagedHash = (Get-FileHash -LiteralPath $SidecarPath -Algorithm SHA256).Hash
    $bundledHash = (Get-FileHash -LiteralPath $sidecarExe -Algorithm SHA256).Hash
    if ($stagedHash -ne $bundledHash) {
        throw "bundled sidecar hash ($bundledHash) does not match staged sidecar ($stagedHash)"
    }
}

$nsisBuildDir = Join-Path $releaseDir 'nsis'
if (Test-Path -LiteralPath $nsisBuildDir -PathType Container) {
    $nsiScripts = @(Get-ChildItem -LiteralPath $nsisBuildDir -Filter '*.nsi' -Recurse -File)
    if ($nsiScripts.Count -gt 0) {
        $referencesSidecar = $false
        foreach ($script in $nsiScripts) {
            if (Select-String -LiteralPath $script.FullName -Pattern 'opensui\.exe' -Quiet) {
                $referencesSidecar = $true
                break
            }
        }
        if (-not $referencesSidecar) {
            throw "NSIS build scripts under $nsisBuildDir do not reference opensui.exe sidecar"
        }
    }
}

$setups = @(Get-ChildItem -LiteralPath $resolvedBundleDir -File -Filter '*-setup.exe')
if ($setups.Count -ne 1) {
    throw "expected exactly one NSIS *-setup.exe artifact under $BundleDir (found $($setups.Count))"
}

$assetName = "opensui-desktop-v$Version-$Target-setup.exe"
New-Item -ItemType Directory -Force -Path $DistDir | Out-Null
$destination = Join-Path (Resolve-Path -LiteralPath $DistDir).Path $assetName
$setupHash = (Get-FileHash -LiteralPath $setups[0].FullName -Algorithm SHA256).Hash
Copy-Item -LiteralPath $setups[0].FullName -Destination $destination -Force
if (-not (Test-Path -LiteralPath $destination -PathType Leaf) -or (Get-Item -LiteralPath $destination).Length -eq 0) {
    throw "packaged Windows desktop artifact is missing or empty: $destination"
}
if ((Get-FileHash -LiteralPath $destination -Algorithm SHA256).Hash -ne $setupHash) {
    throw 'Packaged Windows installer differs from the verified NSIS setup executable'
}
Write-Output "package-desktop-windows: verified opensui.exe sidecar and packaged $($setups[0].FullName) as $destination"
