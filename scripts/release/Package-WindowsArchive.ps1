#requires -Version 5.1
[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)][string]$BinaryPath,
    [Parameter(Mandatory = $true)][string]$Target,
    [Parameter(Mandatory = $true)][string]$Version,
    [Parameter(Mandatory = $true)][string]$DistDir
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

if (-not (Test-Path -LiteralPath $BinaryPath -PathType Leaf)) {
    throw "binary does not exist: $BinaryPath"
}
$archiveName = "opensui-v$Version-$Target.zip"
New-Item -ItemType Directory -Force -Path $DistDir | Out-Null
$stageDir = Join-Path ([System.IO.Path]::GetTempPath()) ('opensui-stage-' + [guid]::NewGuid().ToString('N'))
$archivePath = Join-Path (Resolve-Path -LiteralPath $DistDir).Path $archiveName

try {
    [System.IO.Directory]::CreateDirectory($stageDir) | Out-Null
    Copy-Item -LiteralPath $BinaryPath -Destination (Join-Path $stageDir 'opensui.exe')
    if (Test-Path -LiteralPath $archivePath) {
        Remove-Item -LiteralPath $archivePath -Force
    }
    Compress-Archive -Path (Join-Path $stageDir 'opensui.exe') -DestinationPath $archivePath -Force

    Add-Type -AssemblyName System.IO.Compression.FileSystem
    $zip = [System.IO.Compression.ZipFile]::OpenRead($archivePath)
    try {
        $entries = @($zip.Entries | ForEach-Object { $_.FullName })
    } finally {
        $zip.Dispose()
    }
    if ($entries.Count -ne 1 -or $entries[0] -ne 'opensui.exe') {
        throw "archive entries must be exactly ['opensui.exe'], got $($entries -join ', ')"
    }
    Write-Output "package-windows-archive: wrote $archivePath"
} finally {
    if (Test-Path -LiteralPath $stageDir) {
        Remove-Item -LiteralPath $stageDir -Recurse -Force
    }
}
