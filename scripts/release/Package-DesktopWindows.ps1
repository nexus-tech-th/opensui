#requires -Version 5.1
[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)][string]$BundleDir,
    [Parameter(Mandatory = $true)][string]$Target,
    [Parameter(Mandatory = $true)][string]$Version,
    [Parameter(Mandatory = $true)][string]$DistDir
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

if ($Target -ne 'x86_64-pc-windows-msvc') {
    throw "unsupported Windows desktop target triple: $Target"
}
if (-not (Test-Path -LiteralPath $BundleDir -PathType Container)) {
    throw "Tauri NSIS bundle directory does not exist: $BundleDir"
}

$setups = @(Get-ChildItem -LiteralPath $BundleDir -File -Filter '*-setup.exe')
if ($setups.Count -ne 1) {
    throw "expected exactly one NSIS *-setup.exe artifact under $BundleDir (found $($setups.Count))"
}

$assetName = "opensui-desktop-v$Version-$Target-setup.exe"
New-Item -ItemType Directory -Force -Path $DistDir | Out-Null
$destination = Join-Path (Resolve-Path -LiteralPath $DistDir).Path $assetName
Copy-Item -LiteralPath $setups[0].FullName -Destination $destination -Force
if (-not (Test-Path -LiteralPath $destination -PathType Leaf) -or (Get-Item -LiteralPath $destination).Length -eq 0) {
    throw "packaged Windows desktop artifact is missing or empty: $destination"
}
Write-Output "package-desktop-windows: packaged $($setups[0].FullName) as $destination"
