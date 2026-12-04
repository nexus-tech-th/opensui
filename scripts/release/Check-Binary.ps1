#requires -Version 5.1
[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)][string]$ArchivePath,
    [Parameter(Mandatory = $true)][string]$Version
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

if (-not (Test-Path -LiteralPath $ArchivePath -PathType Leaf)) {
    throw "archive does not exist: $ArchivePath"
}

$tempDir = Join-Path ([System.IO.Path]::GetTempPath()) ('opensui-check-' + [guid]::NewGuid().ToString('N'))
try {
    [System.IO.Directory]::CreateDirectory($tempDir) | Out-Null
    Expand-Archive -LiteralPath $ArchivePath -DestinationPath $tempDir -Force
    $binary = Join-Path $tempDir 'opensui.exe'
    if (-not (Test-Path -LiteralPath $binary -PathType Leaf)) {
        throw 'archive did not extract a top-level opensui.exe binary'
    }
    $versionOutput = (& $binary --version | Out-String).Trim()
    if ($LASTEXITCODE -ne 0) {
        throw "opensui --version exited with code $LASTEXITCODE"
    }
    $expected = "opensui $Version"
    if ($versionOutput -ne $expected) {
        throw "opensui --version printed '$versionOutput', expected '$expected'"
    }
    Write-Output "check-binary: version self-check passed: $versionOutput"
} finally {
    if (Test-Path -LiteralPath $tempDir) {
        Remove-Item -LiteralPath $tempDir -Recurse -Force
    }
}
