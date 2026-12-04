#requires -Version 7.0
[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)][string]$AssetsDir,
    [Parameter(Mandatory = $true)][string]$Version,
    # The PowerShell that runs install.ps1. This harness needs PowerShell 7, but most people
    # paste the README one-liner into Windows PowerShell 5.1, so the installer is tested there too.
    [ValidateSet('pwsh', 'powershell')][string]$InstallerHost = 'pwsh'
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

function Quote-ProcessArgument {
    param([Parameter(Mandatory = $true)][string]$Value)
    return '"' + ($Value -replace '"', '\"') + '"'
}

function Restore-ProcessEnvironment {
    param(
        [Parameter(Mandatory = $true)][string]$Name,
        [string]$Value
    )
    [Environment]::SetEnvironmentVariable($Name, $Value, 'Process')
}

$scriptRoot = Split-Path -Parent $PSCommandPath
$repoRoot = [System.IO.Path]::GetFullPath((Join-Path $scriptRoot '..\..'))
$resolvedAssetsDir = [System.IO.Path]::GetFullPath($AssetsDir)
$archiveName = "opensui-$Version-x86_64-pc-windows-msvc.zip"
$archivePath = Join-Path $resolvedAssetsDir $archiveName
$manifestPath = Join-Path $resolvedAssetsDir 'SHA256SUMS.txt'

if ($Version -notmatch '^v[0-9]+\.[0-9]+\.[0-9]+([-+][0-9A-Za-z.-]+)*$') {
    throw "invalid release tag '$Version'"
}
if (-not (Test-Path -LiteralPath $archivePath -PathType Leaf)) {
    throw "missing Windows x64 archive: $archivePath"
}
if (-not (Test-Path -LiteralPath $manifestPath -PathType Leaf)) {
    throw "missing SHA256SUMS.txt in $resolvedAssetsDir"
}

$node = (Get-Command node -ErrorAction Stop).Source
$tempBase = $env:RUNNER_TEMP
if ([string]::IsNullOrWhiteSpace($tempBase)) {
    $tempBase = [System.IO.Path]::GetTempPath()
}
$workDir = Join-Path $tempBase ('opensui-windows-install-' + [guid]::NewGuid().ToString('N'))
$serveRoot = Join-Path $workDir 'serve-root'
$versionDir = Join-Path $serveRoot (Join-Path 'download' $Version)
$portFile = Join-Path $workDir 'server.port'
$installDir = Join-Path $workDir 'prefix'
$dataDir = Join-Path $workDir 'data'
$homeDir = Join-Path $workDir 'home'
$serverProcess = $null
$previousBaseUrl = [Environment]::GetEnvironmentVariable('OPENSUI_INSTALL_BASE_URL', 'Process')
$previousDataDir = [Environment]::GetEnvironmentVariable('OPENSUI_DATA_DIR', 'Process')

try {
    [System.IO.Directory]::CreateDirectory($versionDir) | Out-Null
    [System.IO.Directory]::CreateDirectory($homeDir) | Out-Null
    Copy-Item -Path (Join-Path $resolvedAssetsDir '*') -Destination $versionDir -Recurse

    $serverScript = Join-Path $repoRoot 'scripts\release\serve-release.mjs'
    $processInfo = [System.Diagnostics.ProcessStartInfo]::new()
    $processInfo.FileName = $node
    $processInfo.UseShellExecute = $false
    if ($PSVersionTable.PSVersion.Major -ge 7) {
        $processInfo.ArgumentList.Add($serverScript)
        $processInfo.ArgumentList.Add('--root')
        $processInfo.ArgumentList.Add($serveRoot)
        $processInfo.ArgumentList.Add('--port-file')
        $processInfo.ArgumentList.Add($portFile)
    } else {
        $processInfo.Arguments = (@($serverScript, '--root', $serveRoot, '--port-file', $portFile) | ForEach-Object { Quote-ProcessArgument $_ }) -join ' '
    }
    $serverProcess = [System.Diagnostics.Process]::Start($processInfo)

    $deadline = (Get-Date).AddSeconds(15)
    while (-not (Test-Path -LiteralPath $portFile -PathType Leaf)) {
        if ($serverProcess.HasExited) {
            throw 'loopback release server exited before reporting its port'
        }
        if ((Get-Date) -gt $deadline) {
            throw 'loopback release server did not report its port within 15 seconds'
        }
        Start-Sleep -Milliseconds 100
    }
    $serverPort = (Get-Content -LiteralPath $portFile -Raw).Trim()
    $baseUrl = "http://127.0.0.1:$serverPort"

    $servedManifest = Join-Path $workDir 'served-SHA256SUMS.txt'
    Invoke-WebRequest -Uri "$baseUrl/download/$Version/SHA256SUMS.txt" -OutFile $servedManifest -UseBasicParsing -TimeoutSec 10 | Out-Null
    $expectedHash = (Get-FileHash -LiteralPath $manifestPath -Algorithm SHA256).Hash
    $servedHash = (Get-FileHash -LiteralPath $servedManifest -Algorithm SHA256).Hash
    if ($expectedHash -ne $servedHash) {
        throw 'loopback server returned a different SHA256SUMS.txt'
    }

    [Environment]::SetEnvironmentVariable('OPENSUI_INSTALL_BASE_URL', $baseUrl, 'Process')
    [Environment]::SetEnvironmentVariable('OPENSUI_DATA_DIR', $dataDir, 'Process')
    $installerScript = Join-Path $repoRoot 'scripts\install.ps1'
    $global:LASTEXITCODE = 0
    if ($InstallerHost -eq 'powershell') {
        # A separate Windows PowerShell 5.1 process; it inherits the process environment above.
        & powershell.exe -NoProfile -NonInteractive -ExecutionPolicy Bypass -File $installerScript `
            -Version $Version `
            -Mode cli `
            -Prefix $installDir `
            -NoService `
            -NoModifyPath `
            -Yes
    } else {
        & $installerScript `
            -Version $Version `
            -Mode cli `
            -Prefix $installDir `
            -NoService `
            -NoModifyPath `
            -Yes
    }
    if ($LASTEXITCODE -ne 0) {
        throw "install.ps1 failed with exit code $LASTEXITCODE"
    }

    $installBin = Join-Path $installDir 'opensui.exe'
    if (-not (Test-Path -LiteralPath $installBin -PathType Leaf)) {
        throw 'installer did not produce opensui.exe'
    }
    $versionOutput = (& $installBin --version | Out-String).Trim()
    if ($LASTEXITCODE -ne 0) {
        throw "opensui --version exited with code $LASTEXITCODE"
    }
    $expectedVersionOutput = "opensui $($Version.TrimStart('v'))"
    if ($versionOutput -ne $expectedVersionOutput) {
        throw "opensui --version printed '$versionOutput', expected '$expectedVersionOutput'"
    }

    $checkDaemon = Join-Path $repoRoot 'scripts\release\check-daemon.mjs'
    & $node $checkDaemon --binary $installBin --data-dir $dataDir --home $homeDir
    if ($LASTEXITCODE -ne 0) {
        throw 'installed daemon did not report the expected /health service identity'
    }

    Write-Output 'test-windows-installer: loopback install, checksum, version, and daemon health checks passed'
} finally {
    Restore-ProcessEnvironment -Name 'OPENSUI_INSTALL_BASE_URL' -Value $previousBaseUrl
    Restore-ProcessEnvironment -Name 'OPENSUI_DATA_DIR' -Value $previousDataDir
    if ($null -ne $serverProcess -and -not $serverProcess.HasExited) {
        $serverProcess.Kill()
        $serverProcess.WaitForExit(5000) | Out-Null
    }
    if (Test-Path -LiteralPath $workDir) {
        Remove-Item -LiteralPath $workDir -Recurse -Force -ErrorAction SilentlyContinue
    }
}
