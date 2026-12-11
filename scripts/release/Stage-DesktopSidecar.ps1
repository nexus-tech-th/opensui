#requires -Version 5.1
[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)][string]$ArchivePath,
    [Parameter(Mandatory = $true)][string]$Target,
    [string]$DestDir
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

function Assert-WindowsAmd64Pe {
    param([Parameter(Mandatory = $true)][string]$FilePath)

    if (-not (Test-Path -LiteralPath $FilePath -PathType Leaf)) {
        throw "staged binary is missing: $FilePath"
    }
    $bytes = [System.IO.File]::ReadAllBytes($FilePath)
    if ($bytes.Length -lt 0x40 -or $bytes[0] -ne 0x4D -or $bytes[1] -ne 0x5A) {
        throw "staged binary does not start with PE 'MZ' header: $FilePath"
    }
    $peOffsetRaw = [System.BitConverter]::ToUInt32($bytes, 0x3C)
    if ($peOffsetRaw -lt 0x40 -or $peOffsetRaw -gt ([int]::MaxValue - 6) -or ([uint64]$peOffsetRaw + 6) -gt [uint64]$bytes.Length) {
        throw "staged binary has an invalid PE header offset ($peOffsetRaw): $FilePath"
    }
    $peOffset = [int]$peOffsetRaw
    if ($bytes[$peOffset] -ne 0x50 -or $bytes[$peOffset + 1] -ne 0x45 -or $bytes[$peOffset + 2] -ne 0x00 -or $bytes[$peOffset + 3] -ne 0x00) {
        throw "staged binary is missing 'PE\0\0' signature: $FilePath"
    }
    $machine = [System.BitConverter]::ToUInt16($bytes, $peOffset + 4)
    if ($machine -ne 0x8664) {
        throw ("staged binary PE machine mismatch: expected 0x8664 (AMD64), got 0x{0:X4}" -f $machine)
    }
}

if ($Target -ne 'x86_64-pc-windows-msvc') {
    throw "unsupported Windows sidecar target triple: $Target"
}
if (-not (Test-Path -LiteralPath $ArchivePath -PathType Leaf)) {
    throw "CLI archive does not exist: $ArchivePath"
}
if ([string]::IsNullOrWhiteSpace($DestDir)) {
    $repoRoot = [System.IO.Path]::GetFullPath((Join-Path (Split-Path -Parent $PSCommandPath) '..\..'))
    $DestDir = Join-Path $repoRoot 'apps\desktop\src-tauri\binaries'
}

Add-Type -AssemblyName System.IO.Compression.FileSystem
$zip = [System.IO.Compression.ZipFile]::OpenRead((Resolve-Path -LiteralPath $ArchivePath).Path)
$tempDir = Join-Path ([System.IO.Path]::GetTempPath()) ('opensui-stage-sidecar-' + [guid]::NewGuid().ToString('N'))
try {
    $entries = @($zip.Entries)
    $names = @($entries | ForEach-Object { $_.FullName })
    if ($names.Count -ne 1 -or $names[0] -ne 'opensui.exe') {
        throw "archive entries must be exactly ['opensui.exe'], got $($names -join ', ')"
    }
    $entry = $entries[0]
    $maxBytes = [int64]268435456
    $mode = ([uint32]$entry.ExternalAttributes) -shr 16
    $fileType = $mode -band 0xF000
    if ($entry.FullName.EndsWith('/') -or ($fileType -ne 0 -and $fileType -ne 0x8000)) {
        throw "archive entry 'opensui.exe' must be a regular file"
    }
    if ($entry.Length -le 0 -or $entry.Length -gt $maxBytes) {
        throw "archive entry 'opensui.exe' has invalid size: $($entry.Length)"
    }

    [System.IO.Directory]::CreateDirectory($tempDir) | Out-Null
    $extractedPath = Join-Path $tempDir 'opensui.exe'
    $inputStream = $null
    $outputStream = $null
    try {
        $inputStream = $entry.Open()
        $outputStream = [System.IO.File]::Create($extractedPath)
        $buffer = New-Object byte[] 81920
        $totalBytes = [int64]0
        while (($bytesRead = $inputStream.Read($buffer, 0, $buffer.Length)) -gt 0) {
            if (($totalBytes + $bytesRead) -gt $maxBytes) {
                throw "archive entry 'opensui.exe' exceeds 256 MiB safety limit"
            }
            $outputStream.Write($buffer, 0, $bytesRead)
            $totalBytes += $bytesRead
        }
        if ($totalBytes -ne [int64]$entry.Length) {
            throw "archive entry 'opensui.exe' extracted size ($totalBytes) did not match header ($($entry.Length))"
        }
    } finally {
        if ($null -ne $outputStream) { $outputStream.Dispose() }
        if ($null -ne $inputStream) { $inputStream.Dispose() }
    }

    Assert-WindowsAmd64Pe -FilePath $extractedPath

    New-Item -ItemType Directory -Force -Path $DestDir | Out-Null
    $resolvedDestDir = (Resolve-Path -LiteralPath $DestDir).Path
    $destPath = Join-Path $resolvedDestDir "opensui-$Target.exe"
    $tmpDestPath = Join-Path $resolvedDestDir ('.opensui-sidecar-' + [guid]::NewGuid().ToString('N') + '.tmp')
    try {
        Copy-Item -LiteralPath $extractedPath -Destination $tmpDestPath -Force
        Move-Item -LiteralPath $tmpDestPath -Destination $destPath -Force
    } catch {
        if (Test-Path -LiteralPath $tmpDestPath) {
            Remove-Item -LiteralPath $tmpDestPath -Force -ErrorAction SilentlyContinue
        }
        throw
    }

    $hash = (Get-FileHash -LiteralPath $destPath -Algorithm SHA256).Hash.ToLowerInvariant()
    $size = (Get-Item -LiteralPath $destPath).Length
    Write-Output "stage-desktop-sidecar: staged $destPath ($size bytes, sha256=$hash)"
} finally {
    $zip.Dispose()
    if (Test-Path -LiteralPath $tempDir) {
        Remove-Item -LiteralPath $tempDir -Recurse -Force -ErrorAction SilentlyContinue
    }
}
